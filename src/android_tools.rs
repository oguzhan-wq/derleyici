//! Android preparation: inspect data, never run a project/Java command in plan.
//! Only the explicitly approved, trusted build may fetch a pinned portable JDK.
//! SDK packages and licences remain under the user's/Android Studio's control.
use crate::{
    archive::{checked_name, plain, stream},
    engine::CancelToken,
    native_path,
    profile::Step,
    AppResult, BuildResult, Reporter,
};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    process::Command,
};

pub struct AndroidTools {
    pub jdk_home: PathBuf,
    pub java_major: u32,
    pub sdk_home: Option<PathBuf>,
    pub notes: Vec<String>,
}
impl AndroidTools {
    pub fn apply(&self, cmd: &mut Command) {
        cmd.env("JAVA_HOME", &self.jdk_home);
        let path = env::var_os("PATH").unwrap_or_default();
        if let Ok(path) = env::join_paths(
            std::iter::once(self.jdk_home.join("bin")).chain(env::split_paths(&path)),
        ) {
            cmd.env("PATH", path);
        }
        if let Some(sdk) = &self.sdk_home {
            cmd.env("ANDROID_HOME", sdk).env("ANDROID_SDK_ROOT", sdk);
        }
    }
}

// Only fixed relative source filenames reach this reader. Refuse project links,
// including intermediary junctions. Never explore a path from local.properties.
fn regular(root: &Path, relative: &str) -> Option<PathBuf> {
    let mut p = root.to_owned();
    for segment in relative.split('/') {
        p.push(segment);
        if !plain(&p.symlink_metadata().ok()?) {
            return None;
        }
    }
    p.is_file().then_some(p)
}
fn text(root: &Path, relative: &str) -> Option<String> {
    let mut s = String::new();
    let f = fs::File::open(regular(root, relative)?).ok()?;
    let n = f.take(512 * 1024 + 1).read_to_string(&mut s).ok()?;
    (n <= 512 * 1024).then_some(s)
}

type Version = (u32, u32);
fn version(s: &str) -> Option<Version> {
    let mut parts = s.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    if let Some(patch) = parts.next() {
        patch.parse::<u32>().ok()?;
    }
    parts.next().is_none().then_some((major, minor))
}

fn wrapper(properties: &str) -> Option<Version> {
    let mut urls = properties
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let line = line.trim().strip_prefix("distributionUrl")?.trim_start();
            line.strip_prefix('=').map(str::trim)
        });
    let url = urls.next()?.replace("\\:", ":");
    if urls.next().is_some() {
        return None;
    }
    // These strings are for recognising a wrapper only. No project-specified
    // URL is ever passed to the JDK downloader.
    let filename = [
        "https://services.gradle.org/distributions/gradle-",
        "https://downloads.gradle.org/distributions/gradle-",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))?;
    let v = version(
        filename
            .strip_suffix("-bin.zip")
            .or_else(|| filename.strip_suffix("-all.zip"))?,
    )?;
    ((2..=9).contains(&v.0)).then_some(v)
}

// Gradle JVM runtime matrix, not the Java compiler toolchain matrix.
// https://docs.gradle.org/current/userguide/compatibility.html#java_runtime
fn compatible(gradle: Version, java: u32) -> bool {
    if java < 17 && gradle > (8, 14) {
        return false;
    }
    gradle
        >= match java {
            8 => (2, 0),
            9 => (4, 3),
            10 => (4, 7),
            11 => (5, 0),
            12 => (5, 4),
            13 => (6, 0),
            14 => (6, 3),
            15 => (6, 7),
            16 => (7, 0),
            17 => (7, 3),
            18 => (7, 5),
            19 => (7, 6),
            20 => (8, 3),
            21 => (8, 5),
            22 => (8, 8),
            23 => (8, 10),
            24 => (8, 14),
            25 => (9, 1),
            26 => (9, 4),
            27 => (9, 8),
            _ => return false,
        }
}

#[derive(Default)]
struct Declarations {
    agp: Option<Version>,
    sdk: Option<u32>,
    conflicting: bool,
}
impl Declarations {
    fn inspect(&mut self, input: &str, catalog: bool) {
        // Recognise only conventional literal declarations, not interpolation,
        // calculations or dynamic plugin resolution.
        let mut comment = false;
        let mut versions = false;
        for line in input.lines() {
            let mut line = line.trim();
            if comment {
                if let Some((_, tail)) = line.split_once("*/") {
                    line = tail.trim_start();
                    comment = false;
                } else {
                    continue;
                }
            }
            let line = line
                .split("//")
                .next()
                .unwrap_or_default()
                .split('#')
                .next()
                .unwrap_or_default();
            let line = if let Some((head, tail)) = line.split_once("/*") {
                comment = !tail.contains("*/");
                head
            } else {
                line
            };
            if catalog && line.starts_with('[') {
                versions = line.trim() == "[versions]";
            }
            let mut words = line
                .split(|c: char| c.is_whitespace() || "(){}='\";,".contains(c))
                .filter(|w| !w.is_empty());
            while let Some(token) = words.next() {
                let agp = match token {
                    "compileSdk" | "compileSdkVersion" if !catalog => {
                        if let Some(n) = words
                            .next()
                            .and_then(|s| s.parse::<u32>().ok())
                            .filter(|n| (1..=999).contains(n))
                        {
                            self.sdk = Some(self.sdk.unwrap_or(0).max(n));
                        }
                        None
                    }
                    "com.android.application" | "com.android.library" if !catalog => {
                        if words.next() == Some("version") {
                            words.next().and_then(version)
                        } else {
                            None
                        }
                    }
                    "agp" if catalog && versions && input.contains("com.android.application") => {
                        words.next().and_then(version)
                    }
                    text if !catalog => text
                        .strip_prefix("com.android.tools.build:gradle:")
                        .and_then(version),
                    _ => None,
                };
                if let Some(v) = agp {
                    self.conflicting |= self.agp.is_some_and(|old| old != v);
                    self.agp = Some(v);
                }
            }
        }
    }
}

fn java_version(release: &str) -> Option<u32> {
    let value = release
        .lines()
        .find_map(|line| line.trim().strip_prefix("JAVA_VERSION="))?
        .trim_matches('"');
    value
        .strip_prefix("1.")
        .unwrap_or(value)
        .split(['.', '-', '+', '_'])
        .next()?
        .parse()
        .ok()
}

fn local(p: &Path) -> bool {
    p.is_absolute() && (!cfg!(windows) || !p.as_os_str().to_string_lossy().starts_with(r"\\"))
}
fn local_env(name: &str) -> Option<PathBuf> {
    env::var_os(name).map(PathBuf::from).filter(|p| local(p))
}
fn jdk_major(home: &Path) -> Option<u32> {
    for tool in ["java", "javac"] {
        if !home
            .join("bin")
            .join(format!("{tool}{}", env::consts::EXE_SUFFIX))
            .is_file()
        {
            return None;
        }
    }
    java_version(&text(home, "release")?)
}

fn add_vendors(out: &mut Vec<PathBuf>, base: &Path) {
    let Ok(dirs) = base.read_dir() else {
        return;
    };
    let mut paths: Vec<_> = dirs.take(128).flatten().map(|d| d.path()).collect();
    paths.sort();
    out.extend(paths.into_iter().rev());
}

fn candidates(ideal: u32) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for key in [
        &format!("JAVA_HOME_{ideal}_X64")[..],
        "JDK_HOME",
        "STUDIO_JDK",
        "JAVA_HOME_17_X64",
        "JAVA_HOME_11_X64",
        "JAVA_HOME_21_X64",
        "JAVA_HOME_8_X64",
    ] {
        if let Some(value) = local_env(key) {
            paths.push(value);
        }
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path).filter(|p| local(p)).take(256) {
            let java = dir.join(format!("java{}", env::consts::EXE_SUFFIX));
            if java.is_file() {
                if let Some(home) = dir.parent() {
                    paths.push(home.to_owned());
                }
                if let Ok(exe) = java.canonicalize() {
                    if let Some(home) = exe.ancestors().nth(2) {
                        paths.push(native_path(home.to_owned()));
                    }
                }
            }
        }
    }
    if cfg!(windows) {
        for dir in [
            local_env("ProgramFiles"),
            local_env("ProgramW6432"),
            local_env("LOCALAPPDATA").map(|p| p.join("Programs")),
        ]
        .into_iter()
        .flatten()
        {
            paths.push(dir.join("Android/Android Studio/jbr"));
            paths.push(dir.join("Android/Android Studio/jre"));
            for vendor in [
                "Java",
                "Eclipse Adoptium",
                "Microsoft",
                "Amazon Corretto",
                "BellSoft",
                "Zulu",
            ] {
                add_vendors(&mut paths, &dir.join(vendor));
            }
        }
        if let Some(home) = local_env("USERPROFILE") {
            add_vendors(&mut paths, &home.join(".jdks"));
        }
    } else {
        add_vendors(&mut paths, Path::new("/usr/lib/jvm"));
        paths.push(PathBuf::from("/opt/android-studio/jbr"));
        paths.push(PathBuf::from(
            "/Applications/Android Studio.app/Contents/jbr/Contents/Home",
        ));
    }
    paths
}

fn find_sdk() -> Option<PathBuf> {
    let usual = if cfg!(windows) {
        local_env("LOCALAPPDATA").map(|p| p.join("Android/Sdk"))
    } else if cfg!(target_os = "macos") {
        local_env("HOME").map(|p| p.join("Library/Android/sdk"))
    } else {
        local_env("HOME").map(|p| p.join("Android/Sdk"))
    };
    [
        local_env("ANDROID_HOME"),
        local_env("ANDROID_SDK_ROOT"),
        usual,
    ]
    .into_iter()
    .flatten()
    .find(|dir| {
        ["platforms", "build-tools", "cmdline-tools"]
            .iter()
            .any(|entry| dir.join(entry).is_dir())
    })
}

struct Scan {
    sdk: Option<PathBuf>,
    local_sdk: bool,
    jar: bool,
    jdk: Option<(PathBuf, u32)>,
    ideal: u32,
    notes: Vec<String>,
}
fn inspect(root: &Path) -> AppResult<Scan> {
    let gradle = text(root,"gradle/wrapper/gradle-wrapper.properties").as_deref().and_then(wrapper)
        .ok_or("Gradle sürümü belirlenemedi. Otomatik hazırlık için gradle/wrapper/gradle-wrapper.properties içinde resmî HTTPS Gradle dağıtımı ve sabit bir sürüm gerekli. Özel Wrapper için hazırlığı kapatın.")?;
    let mut decl = Declarations::default();
    for name in [
        "settings.gradle",
        "settings.gradle.kts",
        "build.gradle",
        "build.gradle.kts",
        "app/build.gradle",
        "app/build.gradle.kts",
        "gradle/libs.versions.toml",
    ] {
        if let Some(input) = text(root, name) {
            decl.inspect(&input, name.ends_with(".toml"));
        }
    }
    let mut notes=vec![format!("Gradle {}.{} • {}",gradle.0,gradle.1,
        decl.agp.map(|(a,b)|format!("Android Gradle Plugin {a}.{b}")).unwrap_or_else(||"Android eklentisinin sürümü sabit değil veya okunamadı; yalnızca Gradle çalışma zamanı denetlenir.".to_string()))];
    if decl.conflicting || decl.agp.is_some_and(|v| !(1..=9).contains(&v.0)) {
        return Err("Birden fazla veya bilinmeyen Android Gradle Plugin sürümü bulundu. Sürümü sabitleyin veya hazırlığı kapatın.".into());
    }
    // https://developer.android.com/build/jdks
    let minimum = match decl.agp {
        Some((8..=9, _)) => 17,
        Some((7, _)) => 11,
        _ => 8,
    };
    if decl.agp.is_some_and(|v| v.0 >= 7 && gradle.0 < v.0) {
        return Err(format!("Android Gradle Plugin ve Gradle ana sürümleri uyumsuz. {}.{} için projenin Gradle Wrapper sürümünü kontrol edin.", gradle.0,gradle.1));
    }
    let ideal = if gradle.0 >= 8 {
        17
    } else if gradle.0 >= 5 {
        11
    } else {
        8
    };
    let eligible = |major| major >= minimum && compatible(gradle, major);
    let jar = regular(root, "gradle/wrapper/gradle-wrapper.jar").is_some();
    if !jar {
        notes.push("Gradle Wrapper JAR eksik: gradle/wrapper/gradle-wrapper.jar gerekli.".into());
    }
    if text(root, "gradle.properties").is_some_and(|s| {
        s.lines()
            .any(|l| l.trim_start().starts_with("org.gradle.java.home"))
    }) || regular(root, "gradle/gradle-daemon-jvm.properties").is_some()
    {
        notes.push(
            "Proje Gradle JVM’sini ayrıca seçiyor. Tezgâh sadece başlatıcı için JAVA_HOME ayarlar."
                .into(),
        );
    }
    let sdk = find_sdk();
    let local_sdk = text(root, "local.properties").is_some_and(|data| {
        data.lines().any(|l| {
            l.split_once('=')
                .is_some_and(|(k, v)| k.trim() == "sdk.dir" && !v.trim().is_empty())
        })
    });
    if local_sdk {
        notes.push("Projenin local.properties dosyasındaki sdk.dir değerini Gradle denetleyecek. Tezgâh bu yolu açmaz.".into());
    } else if let Some(home) = &sdk {
        notes.push(format!("Android SDK: {}", home.display()));
        if let Some(n) = decl.sdk {
            if !home
                .join(format!("platforms/android-{n}/android.jar"))
                .is_file()
            {
                notes.push(format!("Android SDK Platform {n} eksik. Android Studio → SDK Manager → SDK Platforms bölümünü kontrol edin. Lisanslar otomatik kabul edilmez."));
            }
        }
        if !home.join("build-tools").is_dir() {
            notes.push("Android SDK Build-Tools bulunamadı; SDK Manager → SDK Tools bölümünü kontrol edin.".into());
        }
    } else {
        notes.push(NO_SDK.into());
    }
    let source = root
        .canonicalize()
        .map(native_path)
        .map_err(|e| e.to_string())?;
    let mut jdk = None;
    let mut known = std::collections::HashSet::new();
    let managed = managed_base();
    let homes = local_env("JAVA_HOME")
        .map(|p| (p, true))
        .into_iter()
        .chain(candidates(ideal).into_iter().map(|p| (p, false)));
    for (p, explicit) in homes {
        let Some(home) = p.canonicalize().ok().map(native_path).filter(|p| local(p)) else {
            continue;
        };
        if !known.insert(home.clone())
            || home.starts_with(&source)
            || managed.as_ref().is_some_and(|m| home.starts_with(m))
        {
            continue;
        }
        let Some(major) = jdk_major(&home) else {
            continue;
        };
        if !eligible(major) {
            if explicit {
                notes.push(format!(
                    "JAVA_HOME: JDK {major} bu proje ile uyumsuz; başka kurulumlar denetleniyor."
                ));
            }
            continue;
        }
        if explicit || major == ideal {
            jdk = Some((home, major));
            break;
        }
        jdk.get_or_insert((home, major));
    }
    if let Some((p, major)) = &jdk {
        notes.push(format!("Kullanılabilir JDK {major}: {}", p.display()));
    } else if let Some(pkg) = package(ideal).filter(|_| managed.is_some()) {
        let cached = managed.as_ref().is_some_and(|m| m.join(pkg.dir).exists());
        notes.push(if cached {format!("Yerel Microsoft JDK {ideal} kullanılmadan önce dosyaları doğrulanacak.")}
        else {format!("Uyumlu JDK yok. Güvenilen derlemede Microsoft JDK {ideal} ({} MiB) indirilip SHA-256 ile doğrulanabilir.",pkg.size.div_ceil(1024*1024))});
    } else {
        notes.push(no_java(ideal));
    }
    Ok(Scan {
        sdk,
        local_sdk,
        jar,
        jdk,
        ideal,
        notes,
    })
}

const NO_SDK:&str="Android SDK bulunamadı. Android Studio → SDK Manager’dan SDK’yı kurun veya ANDROID_HOME’u seçin. Tezgâh lisansları otomatik kabul etmez.";
fn no_java(ideal: u32) -> String {
    format!("Uyumlu JDK bulunamadı. JDK {ideal} kurup JAVA_HOME’u JDK ana klasörüne ayarlayın (bin değil). Otomatik indirme yalnız Windows x64 için JDK 11 ve 17’yi destekler.")
}

pub fn preview(root: &Path) -> AppResult<Vec<String>> {
    Ok(inspect(root)?.notes)
}

pub fn prepare(
    root: &Path,
    allow_download: bool,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<AndroidTools> {
    cancel.checkpoint()?;
    let scan = inspect(root)?;
    if !scan.jar {
        return Err("Gradle Wrapper JAR eksik. Projeye güvenilir gradle/wrapper/gradle-wrapper.jar dosyasını ekleyin.".into());
    }
    if scan.sdk.is_none() && !scan.local_sdk {
        return Err(NO_SDK.into());
    }
    let (jdk_home, java_major) = match scan.jdk {
        Some(home) => home,
        None => {
            let pkg = package(scan.ideal).ok_or_else(|| no_java(scan.ideal))?;
            let base = managed_base().ok_or_else(|| no_java(scan.ideal))?;
            if base.starts_with(root) {
                return Err("Taşınabilir JDK klasörü proje içinde olamaz.".into());
            }
            (
                managed_jdk(&base, pkg, allow_download, cancel, r)?,
                scan.ideal,
            )
        }
    };
    let mut tools = AndroidTools {
        jdk_home,
        java_major,
        sdk_home: scan.sdk,
        notes: vec![],
    };
    tools.notes.push(format!(
        "Gradle için JDK {}: {} (yalnızca bu işlem)",
        tools.java_major,
        tools.jdk_home.display()
    ));
    Ok(tools)
}

// Source: https://learn.microsoft.com/en-us/java/openjdk/download (Windows x64 ZIP).
// Microsoft publishes ZIP SHA-256; tree is computed from those verified bytes:
// SHA-256 of each sorted UTF-8 relative path + NUL + raw file SHA-256, concatenated.
// Recheck on reuse; a mutable manifest beside java.exe is not evidence.
struct Package {
    major: u32,
    dir: &'static str,
    url: &'static str,
    size: u64,
    sha: &'static str,
    tree: &'static str,
}
const PACKAGES:[Package;2]=[
    Package {major:17,dir:"jdk-17.0.21.1+2",url:"https://download.visualstudio.microsoft.com/download/pr/0c51dbc9-60e3-4f86-8bb5-c028c9b7fc63/b628e110a3ef603aa695752b657879ae/microsoft-jdk-17.0.21.1-windows-x64.zip",size:187838519,
    sha:"364901796b376c427b4a0ff1caebc7ed37c0b055d6a1846b2e2258fc3b166683",
    tree:"842aa8237c63ae67ac2cea2689d1ecf727a015b88b196baf33075a2cfd4afa67"},
    Package {major:11,dir:"jdk-11.0.33.1+1",url:"https://download.visualstudio.microsoft.com/download/pr/a809f95d-c8f3-491d-950b-cf017329dddf/ba67c671843299f841d03bd7e8d52b25/microsoft-jdk-11.0.33.1-windows-x64.zip",size:191890655,
    sha:"6311c3ddaddb458c72b2bdfdb4c1e8f457b0f5b9d21d0121c34551bb740f4a11",
    tree:"838e0de4b482e9002dc64050895414b15ca3df7effeaf4d5b9fa9a064616ab79"},
];

fn package(major: u32) -> Option<&'static Package> {
    PACKAGES.iter().find(|p| p.major == major)
}
fn managed_base() -> Option<PathBuf> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return None;
    }
    let local = local_env("LOCALAPPDATA")?
        .canonicalize()
        .ok()
        .map(native_path)?;
    if !self::local(&local) {
        return None;
    }
    Some(local.join("Tezgah/Jdk"))
}

fn io_error(e: impl std::fmt::Display) -> String {
    format!("Taşınabilir JDK dosya hatası: {e}")
}
const BAD:&str="Taşınabilir JDK bütünlük denetimini geçemedi. Hiçbir dosya çalıştırılmadı. Tezgah/Jdk klasöründeki bu sürümü inceleyin.";
const MAX_TREE: u64 = 384 * 1024 * 1024;
fn verify_tree(home: &Path, expected: &str, cancel: &CancelToken) -> BuildResult<()> {
    let mut stack = vec![home.to_owned()];
    let mut files = Vec::new();
    let mut total = 0;
    let mut nodes = 1;
    while let Some(dir) = stack.pop() {
        cancel.checkpoint()?;
        let m = dir.symlink_metadata().map_err(io_error)?;
        if !m.is_dir() || !plain(&m) {
            return Err(BAD.into());
        }
        for entry in fs::read_dir(dir).map_err(io_error)? {
            nodes += 1;
            if nodes > 1500 {
                return Err(BAD.into());
            }
            let path = entry.map_err(io_error)?.path();
            let m = path.symlink_metadata().map_err(io_error)?;
            if !plain(&m) {
                return Err(BAD.into());
            }
            if m.is_dir() {
                stack.push(path);
                continue;
            }
            let name = path
                .strip_prefix(home)
                .map_err(io_error)?
                .to_str()
                .ok_or(BAD)?
                .replace('\\', "/");
            total += m.len().min(MAX_TREE + 1);
            if total > MAX_TREE {
                return Err(BAD.into());
            }
            files.push((name, path, m.len()));
        }
    }
    files.sort_unstable();
    let mut hash = Sha256::new();
    for (name, path, size) in files {
        let (len, digest) = stream(
            fs::File::open(path).map_err(io_error)?,
            io::sink(),
            size,
            true,
            cancel,
        )?;
        if len != size {
            return Err(BAD.into());
        }
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(digest);
    }
    if format!("{:x}", hash.finalize()) != expected {
        return Err(BAD.into());
    }
    Ok(())
}

fn unpack(file: &Path, stage: &Path, pkg: &Package, cancel: &CancelToken) -> BuildResult<PathBuf> {
    let meta = file.symlink_metadata().map_err(io_error)?;
    if !plain(&meta) || !meta.is_file() || meta.len() != pkg.size {
        return Err(BAD.into());
    }
    let mut input = fs::File::open(file).map_err(io_error)?;
    let (_, digest) = stream(&mut input, io::sink(), pkg.size, true, cancel)?;
    if digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        != pkg.sha
    {
        return Err(BAD.into());
    }
    input.rewind().map_err(io_error)?;
    let mut z = zip::ZipArchive::new(io::BufReader::new(input)).map_err(io_error)?;
    if z.is_empty() || z.len() > 1500 {
        return Err(BAD.into());
    }
    let home = stage.join(pkg.dir);
    fs::create_dir(&home).map_err(io_error)?;
    let mut left = MAX_TREE;
    for i in 0..z.len() {
        cancel.checkpoint()?;
        let mut item = z.by_index(i).map_err(io_error)?;
        let (relative, _) = checked_name(item.name())?;
        if !relative.starts_with(pkg.dir) || item.is_symlink() || item.size() > left {
            return Err(BAD.into());
        }
        let out = stage.join(relative);
        if item.is_dir() {
            fs::create_dir_all(out).map_err(io_error)?;
            continue;
        }
        fs::create_dir_all(out.parent().ok_or(BAD)?).map_err(io_error)?;
        let handle = fs::File::create_new(out).map_err(io_error)?;
        let (len, _) = stream(&mut item, handle, left, false, cancel)?;
        if len != item.size() {
            return Err(BAD.into());
        }
        left -= len;
    }
    verify_tree(&home, pkg.tree, cancel)?;
    Ok(home)
}

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn temporary(base: &Path) -> BuildResult<Stage> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage = base.join(format!(".tmp-{}-{suffix}", std::process::id()));
    fs::create_dir(&stage).map_err(io_error)?;
    Ok(Stage(stage))
}

#[cfg(windows)]
fn system_curl() -> AppResult<PathBuf> {
    // Do not search PATH, the current directory or SystemRoot from a project.
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, len: u32) -> u32;
    }
    let mut buffer = [0u16; 512];
    // SAFETY: the writable buffer has exactly the number of u16s passed.
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if n > 0 && n < buffer.len() {
        let curl = PathBuf::from(String::from_utf16_lossy(&buffer[..n])).join("curl.exe");
        if curl.is_file() {
            return Ok(curl);
        }
    }
    Err("Windows sistemindeki curl.exe bulunamadı. JDK’yı elle kurup JAVA_HOME’u ayarlayın.".into())
}
#[cfg(not(windows))]
fn system_curl() -> AppResult<PathBuf> {
    Err("Taşınabilir JDK indirme yalnızca Windows x64 için destekleniyor.".into())
}

fn managed_jdk(
    base: &Path,
    pkg: &Package,
    allow_download: bool,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<PathBuf> {
    let home = base.join(pkg.dir);
    for p in [base.parent().ok_or(BAD)?, base] {
        match p.symlink_metadata() {
            Ok(m) if plain(&m) && m.is_dir() => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound && allow_download => {
                fs::create_dir(p).map_err(io_error)?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(no_java(pkg.major).into()),
            _ => return Err(BAD.into()),
        }
    }
    if home.try_exists().map_err(io_error)? {
        r.say(
            "log",
            format!("Taşınabilir JDK {} doğrulanıyor…", pkg.major),
        );
        verify_tree(&home, pkg.tree, cancel)?;
        return Ok(home);
    }
    if !allow_download {
        return Err(no_java(pkg.major).into());
    }
    let curl = system_curl()?;
    let stage = temporary(base)?;
    let step = Step {
        program: curl,
        args: [
            "--disable",
            "--proto",
            "=https",
            "--silent",
            "--show-error",
            "--fail",
            "--connect-timeout",
            "20",
            "--max-time",
            "600",
            "--max-filesize",
            &pkg.size.to_string(),
            "--output",
            "jdk.zip",
            "--url",
            pkg.url,
        ]
        .map(str::to_owned)
        .into(),
    };
    r.say(
        "log",
        format!(
            "Microsoft JDK {} indiriliyor ({} MiB). Sistem ayarları değişmez.",
            pkg.major,
            pkg.size.div_ceil(1024 * 1024)
        ),
    );
    crate::engine::jdk_download_step(&stage.0, &step, cancel, r)?;
    r.say(
        "log",
        "JDK ZIP ve çıkarılan dosyalar SHA-256 ile doğrulanıyor…",
    );
    let ready = unpack(&stage.0.join("jdk.zip"), &stage.0, pkg, cancel)?;
    cancel.checkpoint()?;
    // Same-volume publication; another build may have published first.
    if let Err(e) = fs::rename(&ready, &home) {
        if !home.is_dir() {
            return Err(io_error(e).into());
        }
        verify_tree(&home, pkg.tree, cancel)?;
    }
    Ok(home)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn get<T>(r: BuildResult<T>) -> T {
        match r {
            Ok(v) => v,
            Err(crate::BuildStop::Error(e)) => panic!("{e}"),
            Err(crate::BuildStop::Canceled) => panic!("unexpected cancellation"),
        }
    }
    fn scratch() -> Stage {
        get(temporary(&env::temp_dir()))
    }
    fn cancel() -> CancelToken {
        CancelToken::new(None).unwrap()
    }
    fn fixture(root: &Path, version: &str) {
        let dir = root.join("gradle/wrapper");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("gradle-wrapper.properties"),
            format!(r"distributionUrl=https\://services.gradle.org/distributions/gradle-{version}-bin.zip")).unwrap();
    }
    #[test]
    fn only_stable_gradle_distributions_are_recognized() {
        let good =
            r"distributionUrl=https\://services.gradle.org/distributions/gradle-8.12.1-bin.zip";
        assert_eq!(wrapper(good), Some((8, 12)));
        assert_eq!(wrapper("distributionUrl = https://downloads.gradle.org/distributions/gradle-6.8-all.zip\r\n"),Some((6,8)));
        assert_eq!(wrapper(&format!("{good}\n{good}")), None);
        for s in [
            good.replace("services.gradle.org", "services.gradle.org.evil"),
            good.replace("8.12.1", "8.12-rc1"),
            good.replace("8.12.1", "8.12.$patch"),
            good.replace("https", "http"),
            good.replace("8.12.1", "10.0"),
        ] {
            assert_eq!(wrapper(&s), None);
        }
    }
    #[test]
    fn launcher_not_compiler_matrix() {
        for (v, j, expected) in [
            ((4, 10), 8, true),
            ((4, 10), 11, false),
            ((6, 8), 11, true),
            ((7, 2), 17, false),
            ((7, 3), 17, true),
            ((8, 4), 21, false),
            ((8, 5), 21, true),
            ((9, 0), 11, false),
            ((9, 0), 17, true),
            ((8, 12), 25, false),
        ] {
            assert_eq!(compatible(v, j), expected);
        }
    }
    #[test]
    fn sdk_and_plugin_literals() {
        let mut d = Declarations::default();
        d.inspect(
            r#"// id 'com.android.application' version '7.4.2'
/*
classpath "com.android.tools.build:gradle:4.1.0"
*/
plugins { id("com.android.application") version "8.7.3" apply false }
android { compileSdk = 35 }"#,
            false,
        );
        assert_eq!(d.agp, Some((8, 7)));
        assert_eq!(d.sdk, Some(35));
        assert!(!d.conflicting);
        d.inspect("classpath 'com.android.tools.build:gradle:7.4.0'", false);
        assert!(d.conflicting);
        let mut d = Declarations::default();
        d.inspect(
            "plugins { id 'com.android.application' version '8.7.3' }\ncompileSdkVersion 34",
            false,
        );
        assert_eq!(d.agp, Some((8, 7)));
        assert_eq!(d.sdk, Some(34));
        let mut d = Declarations::default();
        d.inspect("[versions]\nagp = \"8.5.0\"\n[plugins]\nandroid-app = { id = \"com.android.application\", version.ref = \"agp\" }",true);
        assert_eq!(d.agp, Some((8, 5)));
    }
    #[test]
    fn distinguish_jdk_from_jre_without_starting_either() {
        let dir = scratch();
        fs::create_dir(dir.0.join("bin")).unwrap();
        fs::write(dir.0.join("release"), "JAVA_VERSION=\"17.0.12+5\"\r\n").unwrap();
        let bin = |name: &str| {
            dir.0
                .join("bin")
                .join(format!("{name}{}", env::consts::EXE_SUFFIX))
        };
        fs::write(bin("java"), b"not a program").unwrap();
        assert!(jdk_major(&dir.0).is_none());
        fs::write(bin("javac"), b"not a program").unwrap();
        assert_eq!(jdk_major(&dir.0), Some(17));
        assert_eq!(java_version("JAVA_VERSION=\"1.8.0_383\""), Some(8));
        assert_eq!(java_version("JAVA_VERSION=\"invalid\""), None);
    }
    #[test]
    fn preview_explains_missing_wrapper_without_opening_sdk_dir() {
        let root = scratch();
        fixture(&root.0, "8.9");
        fs::write(root.0.join("gradlew"), "exit 71").unwrap();
        fs::write(root.0.join("local.properties"), "sdk.dir=//not-a-host/sdk").unwrap();
        let lines = preview(&root.0).unwrap().join(" ");
        assert!(lines.contains("Gradle 8.9") && lines.contains("JAR eksik"));
        assert!(lines.contains("sdk.dir") && !lines.contains("not-a-host"));
        assert_eq!(root.0.read_dir().unwrap().count(), 3);
        assert!(prepare(&root.0, false, &cancel(), Reporter::new(false)).is_err());
    }
    #[test]
    fn incompatible_agp_stops_before_network() {
        let root = scratch();
        fixture(&root.0, "6.8.3");
        fs::write(
            root.0.join("build.gradle"),
            "plugins {id 'com.android.application' version '8.1.0'}",
        )
        .unwrap();
        assert!(preview(&root.0).unwrap_err().contains("uyumsuz"));
    }
    #[test]
    fn apply_scopes_environment_to_child_only() {
        let before = env::var_os("JAVA_HOME");
        let t = AndroidTools {
            java_major: 17,
            jdk_home: "dummy-jdk".into(),
            sdk_home: Some("dummy-sdk".into()),
            notes: vec![],
        };
        let mut c = Command::new("gradlew");
        t.apply(&mut c);
        let vars = c.get_envs().collect::<std::collections::BTreeMap<_, _>>();
        for (key, value) in [
            ("JAVA_HOME", "dummy-jdk"),
            ("ANDROID_HOME", "dummy-sdk"),
            ("ANDROID_SDK_ROOT", "dummy-sdk"),
        ] {
            assert_eq!(vars[std::ffi::OsStr::new(key)].unwrap(), value);
        }
        assert_eq!(before, env::var_os("JAVA_HOME"));
    }
    #[test]
    fn tree_pin_rejects_changes_additions_and_links() {
        let s = scratch();
        fs::write(s.0.join("java.exe"), b"data").unwrap();
        let mut h = Sha256::new();
        h.update(b"java.exe\0");
        h.update(Sha256::digest(b"data"));
        let pin = format!("{:x}", h.finalize());
        get(verify_tree(&s.0, &pin, &cancel()));
        fs::write(s.0.join("java.exe"), b"edit").unwrap();
        assert!(verify_tree(&s.0, &pin, &cancel()).is_err());
        fs::write(s.0.join("java.exe"), b"data").unwrap();
        fs::write(s.0.join("extra.dll"), b"x").unwrap();
        assert!(verify_tree(&s.0, &pin, &cancel()).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(s.0.join("extra.dll")).unwrap();
            std::os::unix::fs::symlink(&s.0, s.0.join("loop")).unwrap();
            assert!(verify_tree(&s.0, &pin, &cancel()).is_err());
        }
    }
    #[test]
    fn canceled_and_unapproved_installs_do_not_publish() {
        let s = scratch();
        let base = s.0.join("Tezgah/Jdk");
        assert!(managed_jdk(&base, &PACKAGES[0], false, &cancel(), Reporter::new(false)).is_err());
        assert!(!base.exists());
        let canceled = s.0.join("stop");
        fs::write(&canceled, b"").unwrap();
        let c = CancelToken::new(Some(&canceled)).unwrap();
        assert!(matches!(
            prepare(&s.0, true, &c, Reporter::new(false)),
            Err(crate::BuildStop::Canceled)
        ));
        assert!(!base.exists());
    }
    #[test]
    fn unverified_archive_never_extracted() {
        let s = scratch();
        let bad = s.0.join("bad.zip");
        fs::write(&bad, b"not an archive").unwrap();
        let p = Package {
            size: 14,
            ..PACKAGES[0]
        };
        assert!(unpack(&bad, &s.0, &p, &cancel()).is_err());
        assert!(!s.0.join(p.dir).exists());
    }
    #[test]
    #[ignore = "Set TEZGAH_TEST_JDK_DIR to a folder containing both pinned Microsoft ZIP files. No network."]
    fn official_archives_validate_and_reopen() {
        let root = PathBuf::from(env::var_os("TEZGAH_TEST_JDK_DIR").unwrap());
        for p in &PACKAGES {
            let archive = root.join(p.url.rsplit('/').next().unwrap());
            let temp = scratch();
            let home = get(unpack(&archive, &temp.0, p, &cancel()));
            assert_eq!(
                java_version(&text(&home, "release").unwrap()),
                Some(p.major)
            );
            assert!(home.join("bin/java.exe").is_file() && home.join("bin/javac.exe").is_file());
            get(verify_tree(&home, p.tree, &cancel()));
        }
    }
}
