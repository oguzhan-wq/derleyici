use crate::{
    native_path,
    profile::{contained, relative, Plan, Step, Target},
    AppResult, BuildResult, BuildStop, Reporter,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime},
};

pub struct CancelToken(Option<PathBuf>);

impl CancelToken {
    pub fn new(path: Option<&Path>) -> AppResult<Self> {
        let Some(path) = path else {
            return Ok(Self(None));
        };
        let name = path
            .file_name()
            .ok_or("İptal yolu bir dosya adı içermeli.")?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = native_path(
            parent
                .canonicalize()
                .map_err(|e| format!("İptal dizini açılamadı: {e}"))?,
        );
        if !dir.is_dir() {
            return Err("İptal üst yolu bir dizin olmalı.".into());
        }
        Ok(Self(Some(dir.join(name))))
    }

    pub fn checkpoint(&self) -> BuildResult<()> {
        let Some(p) = &self.0 else { return Ok(()) };
        match p.symlink_metadata() {
            Ok(m) if m.is_file() && m.len() == 0 => Err(BuildStop::Canceled),
            Ok(_) => Err("Geçersiz iptal işareti: bağlantı olmayan boş bir dosya gerekli.".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("İptal dosyası denetlenemedi: {e}").into()),
        }
    }

    fn enabled(&self) -> bool {
        self.0.is_some()
    }
}

fn read_pipe(
    pipe: impl Read + Send + 'static,
    is_out: bool,
    to: mpsc::SyncSender<(bool, String)>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut r = BufReader::new(pipe);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            // A malformed build script must not accumulate megabytes in a single unbounded line.
            match Read::by_ref(&mut r)
                .take(1024 * 1024)
                .read_until(b'\n', &mut buf)
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if to
                        .send((is_out, String::from_utf8_lossy(&buf).trim_end().to_owned()))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    })
}
#[derive(Default)]
struct Evidence {
    bins: BTreeSet<PathBuf>,
    cargo_fresh: BTreeSet<PathBuf>,
    gradle_cached: bool,
    shared_zip: bool,
    python_environment: Option<String>,
    python_dynamic_imports: bool,
    python_data_verified: bool,
    provision_python: bool,
    provision_jdk: bool,
    prepared_python: bool,
    android_tools: Option<crate::android_tools::AndroidTools>,
}

fn invoke(
    root: &Path,
    step: &Step,
    target: &Target,
    e: &mut Evidence,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<()> {
    cancel.checkpoint()?;
    let started = Instant::now();
    let stage = step_stage(step, target);
    // Early I/O and tool failures still emit a timing event, but never a result.
    let result = invoke_inner(root, step, target, e, cancel, r);
    let state = match &result {
        Ok(()) => "tamamlandı",
        Err(BuildStop::Canceled) => "iptal edildi",
        Err(_) => "başarısız",
    };
    r.timing(
        stage,
        &format!(
            "{stage} • {} • {state}",
            step.program
                .file_name()
                .unwrap_or(step.program.as_os_str())
                .to_string_lossy()
        ),
        started.elapsed().as_millis(),
    );
    result
}

// Provisioners use the same process-tree management as the build. A setup
// subprocess must never emit evidence that can be mistaken for a build result.
pub(crate) fn provision_step(
    cwd: &Path,
    step: &Step,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<()> {
    setup_step(cwd, step, true, "Python bağımlılık hazırlığı", cancel, r)
}

pub(crate) fn jdk_download_step(
    cwd: &Path,
    step: &Step,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<()> {
    setup_step(cwd, step, false, "Android JDK indirme", cancel, r)
}

fn setup_step(
    cwd: &Path,
    step: &Step,
    python: bool,
    stage: &str,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<()> {
    cancel.checkpoint()?;
    let started = Instant::now();
    let mut evidence = Evidence {
        provision_python: python,
        provision_jdk: !python,
        ..Default::default()
    };
    let target = Target::Custom(Vec::new());
    let result = invoke_inner(cwd, step, &target, &mut evidence, cancel, r);
    let state = match &result {
        Ok(()) => "tamamlandı",
        Err(BuildStop::Canceled) => "iptal edildi",
        Err(_) => "başarısız",
    };
    r.timing(
        stage,
        &format!("{stage} • {state}"),
        started.elapsed().as_millis(),
    );
    result
}

fn step_stage(step: &Step, target: &Target) -> &'static str {
    match target {
        Target::CMake { .. } if step.args.first().is_some_and(|s| s == "-S") => {
            "CMake yapılandırma"
        }
        Target::CMake { .. } => "CMake derleme",
        Target::Cargo { .. } => "Cargo derleme",
        Target::Go { .. } => "Go derleme",
        Target::Python { .. } if step.args.iter().any(|s| s == "-I") => "Python sözdizimi",
        Target::Python { .. } if step.python_probe() => "Python ortamı",
        Target::Python { .. } if step.python_resource_check() => "Python veri doğrulama",
        Target::Python { .. } => "Python paketleme",
        Target::Sea { .. } if step.args.first().is_some_and(|s| s == "--check") => "Node sözdizimi",
        Target::Sea { .. } if step.args.first().is_some_and(|s| s == "--build-sea") => {
            "Node paketleme"
        }
        Target::Sea { .. } => "Node birleştirme",
        Target::Android { .. } => "Gradle paketleme",
        Target::Custom(_) => "Özel derleme",
    }
}

fn stage_is_python_packaging(step: &Step, target: &Target) -> bool {
    matches!(target, Target::Python { .. }) && step.args.iter().any(|arg| arg == "PyInstaller")
}

fn invoke_inner(
    root: &Path,
    step: &Step,
    target: &Target,
    e: &mut Evidence,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<()> {
    #[cfg(windows)]
    let mut command = if cancel.enabled() {
        win_tree::gated_command(&step.program)?
    } else {
        Command::new(&step.program)
    };
    #[cfg(not(windows))]
    let mut command = Command::new(&step.program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    #[cfg(unix)]
    if cancel.enabled() {
        use std::os::unix::process::CommandExt;
        command.process_group(0); // std uses setpgid before exec, no after-spawn race.
    }
    command
        .current_dir(root)
        .args(&step.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if e.provision_python {
        crate::provision_python::isolate(&mut command, root);
    }
    if e.provision_jdk {
        for (key, _) in std::env::vars_os() {
            let token = key.to_string_lossy().to_ascii_uppercase();
            if token.starts_with("CURL_")
                || matches!(
                    token.as_str(),
                    "SSL_CERT_FILE"
                        | "SSL_CERT_DIR"
                        | "SSLKEYLOGFILE"
                        | "OPENSSL_CONF"
                        | "HTTP_PROXY"
                        | "HTTPS_PROXY"
                        | "ALL_PROXY"
                        | "FTP_PROXY"
                        | "NO_PROXY"
                        | "HOME"
                        | "XDG_CONFIG_HOME"
                )
            {
                command.env_remove(key);
            }
        }
    }
    if let Some(tools) = &e.android_tools {
        tools.apply(&mut command);
    }
    if e.prepared_python {
        command
            .env_remove("PYTHONHOME")
            .env_remove("PYTHONPATH")
            .env_remove("VIRTUAL_ENV")
            .env("PYTHONNOUSERSITE", "1");
    }
    if let Target::Go { workers, .. } = target {
        crate::golang::configure(&mut command, workers)?;
    }
    if matches!(target, Target::Android { .. }) && cancel.enabled() {
        // Do not reuse an unrelated Gradle daemon outside the owned process tree.
        command.arg("--no-daemon");
    }
    #[cfg(windows)]
    let job = if cancel.enabled() {
        command.stdin(Stdio::piped());
        Some(win_tree::Job::new()?)
    } else {
        None
    };
    #[cfg(not(any(unix, windows)))]
    if cancel.enabled() {
        return Err("Bu platform güvenli derleme iptalini desteklemiyor.".into());
    }
    if matches!(target, Target::CMake { ccache: true, .. }) {
        // Do not inherit environment variables or user/system configuration
        // that might select a remote cache. Do preserve compiler toolchain env.
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("CCACHE_")
            {
                command.env_remove(key);
            }
        }
        let dir = root.join(".tezgah/ccache");
        command
            .env("CCACHE_DIR", &dir)
            .env("CCACHE_CONFIGPATH", dir.join("tezgah-local.conf"))
            .env("CCACHE_REMOTE_STORAGE", "")
            .env("CCACHE_MAXSIZE", "1G");
    }
    let mut diagnosis = None;
    let mut missing_python_import = None;
    if let Target::Python { resources, .. } = target {
        if !resources.imports.is_empty() && stage_is_python_packaging(step, target) {
            // PyInstaller can report a missing hidden import but still exit 0.
            // An inherited FATAL log filter must not hide this evidence.
            command.env("PYI_LOG_LEVEL", "INFO");
        }
    }
    if let Target::Python { compression, .. } = target {
        // Scope the option to the selected interpreter's probe and packager.
        // Never mutate the parent process environment or subsequent jobs.
        if step.python_probe() || stage_is_python_packaging(step, target) {
            const LEVEL: &str = "PYINSTALLER_ZLIB_COMPRESSION_LEVEL";
            match compression {
                Some(crate::profile::Compression::Fast) => {
                    command.env(LEVEL, "1");
                }
                Some(crate::profile::Compression::Standard) => {
                    command.env_remove(LEVEL);
                }
                None => {}
            }
        }
        command.env("PYTHONUTF8", "1");
        if e.shared_zip {
            command.env("PYTHONDONTWRITEBYTECODE", "1");
        }
    }
    let mut child = command.spawn().map_err(|er| {
        if er.kind() == std::io::ErrorKind::NotFound && matches!(target,Target::Go{..}){
            return "Go bulunamadı. Go 1.18+ kurulumu ve PATH ayarını kontrol edin.".to_owned();
        }
        if er.kind() == std::io::ErrorKind::NotFound && matches!(target, Target::CMake { .. }) {
            return "CMake bulunamadı. CMake 3.15+ ve bir C/C++ derleyicisi kurun, PATH ayarını kontrol edin.".to_owned();
        }
        format!(
            "{} başlatılamadı: {er}. Kurulumu ve PATH ayarını kontrol edin.",
            step.program.display()
        )
    })?;
    #[cfg(windows)]
    if let Some(ref job) = job {
        job.release(&mut child)?;
    }
    let (tx, rx) = mpsc::sync_channel(128);
    let out = read_pipe(child.stdout.take().expect("stdout"), true, tx.clone());
    let err = read_pipe(child.stderr.take().expect("stderr"), false, tx);
    let poll = Duration::from_millis(80);
    let mut next_poll = Instant::now();
    let check = |cancel: &CancelToken, child: &mut std::process::Child| {
        cancel.checkpoint().map_err(|e| {
            #[cfg(unix)]
            stop_group(child);
            #[cfg(windows)]
            if let Some(ref job) = job {
                job.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
            e
        })
    };
    loop {
        let (is_out, line) = if cancel.enabled() {
            if Instant::now() >= next_poll {
                check(cancel, &mut child)?;
                next_poll = Instant::now() + poll;
            }
            match rx.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(msg) => msg,
                Err(_) => break,
            }
        };
        if is_out && matches!(target, Target::Python { .. }) && step.python_probe() {
            if line == "TEZGAH_DYNAMIC_IMPORTS" {
                e.python_dynamic_imports = true;
                continue;
            }
            if let Some(id) = line
                .strip_prefix("TEZGAH_ENV:")
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                e.python_environment = Some(id.to_owned());
                continue;
            }
        }
        if is_out && step.python_resource_check() && line == "TEZGAH_DATA_VERIFIED" {
            e.python_data_verified = true;
            continue;
        }
        if stage_is_python_packaging(step, target) {
            if let Target::Python { resources, .. } = target {
                if let Some(name) = resources.missing_import(&line) {
                    missing_python_import.get_or_insert_with(|| name.to_owned());
                }
            }
        }
        if is_out && matches!(target, Target::Cargo { .. }) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if v["reason"] == "compiler-artifact"
                    && v["target"]["kind"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|x| x == "bin"))
                    && v["profile"]["test"] != true
                {
                    if let Some(path) = v["executable"].as_str() {
                        let bin = native_path(PathBuf::from(path));
                        if v["fresh"] == true {
                            e.cargo_fresh.insert(bin.clone());
                        }
                        e.bins.insert(bin);
                    }
                }
                if let Some(rendered) = v["message"]["rendered"].as_str() {
                    if v["message"]["level"] == "error" && diagnosis.is_none() {
                        diagnosis = rendered
                            .lines()
                            .next()
                            .map(|l| l.chars().take(240).collect::<String>());
                    }
                    r.say("log", rendered);
                }
                if v.get("reason").is_some() {
                    continue;
                }
            }
        }
        if let Target::Android { task, .. } = target {
            let package = task.replace(":assemble", ":package");
            if line == format!("> Task {package} UP-TO-DATE")
                || line == format!("> Task {package} FROM-CACHE")
            {
                e.gradle_cached = true
            }
        }
        if diagnosis.is_none() {
            let lower = line.to_ascii_lowercase();
            if [
                "error:",
                "cmake error",
                "error c",
                "error lnk",
                "error msb",
                "could not find",
                "no module named",
                "unable to find",
                "no such file or directory",
                "not recognized as an internal",
            ]
            .iter()
            .any(|s| lower.contains(s))
            {
                diagnosis = Some(line.trim().chars().take(240).collect());
            }
        }
        r.say("log", format!("│ {line}"));
    }
    let _ = out.join();
    let _ = err.join();
    let exit = if cancel.enabled() {
        loop {
            check(cancel, &mut child)?;
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            thread::sleep(poll);
        }
    } else {
        child.wait().map_err(|e| e.to_string())?
    };
    cancel.checkpoint()?;
    if let Some(name) = missing_python_import {
        return Err(format!(
            "python_hidden_imports: PyInstaller belirtilen modülü bulamadı: {name}"
        )
        .into());
    }
    if !exit.success() {
        let hint = match target {
            Target::Go {..} => "Go 1.18+ ve seçilen dizinde package main ile func main() gerekli. go.mod, bağımlılıklar ve gerekirse tezgah.json içindeki entry yolunu kontrol edin.",
            Target::CMake { ninja: true, .. } if step.args.first().is_some_and(|a|a=="-S") => {
                if cfg!(windows) {
                    "Ninja için CMake yapılandırması başarısız. CMakeLists.txt ve C/C++ derleyicisini kontrol edin. MSVC için Tezgâh’ı Visual Studio x64 geliştirici komut isteminden başlatın veya cmake_generator ayarını kaldırın."
                } else {
                    "Ninja için CMake yapılandırması başarısız. CMakeLists.txt, C/C++ derleyicisi ve CC/CXX ortam ayarlarını kontrol edin."
                }
            }
            Target::CMake {..} if step.args.first().is_some_and(|a|a=="-S") => {
                "CMake yapılandırması başarısız. CMakeLists.txt, C/C++ araç zinciri ve üretici ayarını kontrol edin."
            }
            Target::CMake {..} => "C/C++ hedefi derlenemedi. Önceki çıktı kullanılmadı.",
            Target::Python { .. } if step.args.iter().any(|arg|arg=="-I") => {
                "Python giriş dosyası denetlenemedi. Yukarıdaki dosya ve satır bilgisini veya Python kurulumunu kontrol edin."
            }
            Target::Python { app_dir: Some(_), .. } => {
                "Hızlı Python paketlemesi için seçilen ortamda PyInstaller 6+ ve proje bağımlılıkları gerekli."
            }
            Target::Python { .. } => {
                "Seçilen Python ortamında PyInstaller ve proje bağımlılıklarını kontrol edin."
            }
            Target::Sea { .. } => {
                "Node 25.5+ ve tek dosyalık CommonJS girişi veya yerel esbuild gerekir."
            }
            Target::Android { .. } => {
                "JDK, Android SDK, Gradle Wrapper ile proje bağımlılıklarını kontrol edin."
            }
            _ => "Önceki çıktılar bu çalıştırmanın sonucu değildir.",
        };
        let detail = diagnosis.map(|d| format!(" {d}")).unwrap_or_default();
        return Err(format!(
            "{} başarısız ({exit}).{detail} {hint}",
            step.program.display()
        )
        .into());
    }
    Ok(())
}
fn stamp(file: &Path) -> Option<(u64, SystemTime)> {
    let meta = file.metadata().ok()?;
    Some((meta.len(), meta.modified().ok()?))
}
fn validate(path: &Path, executable: bool) -> AppResult<()> {
    let invalid = || {
        format!(
            "Çıktı bozuk, boş veya beklenen biçimde değil: {}",
            path.display()
        )
    };
    let meta = path
        .metadata()
        .map_err(|_| format!("Beklenen çıktı oluşmadı: {}", path.display()))?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(invalid());
    }
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "apk" {
        let mut apk = zip::ZipArchive::new(f).map_err(|_| invalid())?;
        if apk
            .by_name("AndroidManifest.xml")
            .map_err(|_| invalid())?
            .size()
            == 0
        {
            return Err(invalid());
        }
    } else if ext == "exe" || cfg!(windows) && executable {
        let mut head = [0u8; 64];
        f.read_exact(&mut head).map_err(|_| invalid())?;
        if head[..2] != *b"MZ" {
            return Err(invalid());
        }
        let offset = u32::from_le_bytes(head[60..64].try_into().unwrap());
        f.seek(SeekFrom::Start(offset as u64))
            .map_err(|_| invalid())?;
        let mut pe = [0; 24];
        f.read_exact(&mut pe).map_err(|_| invalid())?;
        if pe[..4] != *b"PE\0\0" || pe[22] & 2 == 0 || pe[23] & 32 != 0 {
            return Err(invalid());
        }
    } else if cfg!(target_os = "linux") && executable {
        let mut magic = [0; 4];
        f.read_exact(&mut magic).map_err(|_| invalid())?;
        if magic != *b"\x7fELF" {
            return Err(invalid());
        }
    }
    Ok(())
}
fn apks(root: &Path, dir: &Path) -> AppResult<Vec<PathBuf>> {
    let metadata = dir.join("output-metadata.json");
    let data = fs::read(contained(root, &metadata)?).map_err(|e| e.to_string())?;
    let m: Value =
        serde_json::from_slice(&data).map_err(|e| format!("Gradle APK kaydı okunamadı: {e}"))?;
    let mut paths = vec![];
    for item in m["elements"]
        .as_array()
        .ok_or("Gradle APK çıktı listesi yok.")?
    {
        let name = item["outputFile"]
            .as_str()
            .filter(|s| s.ends_with(".apk"))
            .ok_or("APK adı geçersiz.")?;
        paths.push(contained(root, &dir.join(relative(name)?))?);
    }
    Ok(paths)
}

// Keep the handle alive through verification. The OS releases the lock on exit,
// including abnormal termination; left-over empty files are not stale locks.
fn build_lock(root: &Path) -> AppResult<File> {
    let cache = root.join(".tezgah");
    fs::create_dir_all(&cache).map_err(|e| format!("Proje önbelleği oluşturulamadı: {e}"))?;
    contained(root, &cache)?;
    let path = cache.join("build.lock");
    if path.symlink_metadata().is_ok() {
        contained(root, &path)?;
        if !path.is_file() || path.is_symlink() {
            return Err("Geçersiz kilit dosyası.".into());
        }
    }
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("Derleme kilidi açılamadı: {e}"))?;
    f.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => {
            "Bu projede başka bir derleme devam ediyor.".to_string()
        }
        std::fs::TryLockError::Error(err) => format!("Derleme kilidi alınamadı: {err}"),
    })?;
    Ok(f)
}

// Only arm cleanup after an *exclusive* create. The guard lives under the
// project build lock, through all tool, validation and cancellation paths.
// Never apply it to Cargo/CMake work trees, Gradle or custom project outputs.
struct PendingOutput {
    path: PathBuf,
    identity: Option<crate::batch::Identity>,
    reporter: Reporter,
    published: bool,
}

impl PendingOutput {
    fn create(root: &Path, path: &Path, reporter: Reporter) -> AppResult<Self> {
        let parent = path.parent().ok_or("Çıktı üst dizini eksik.")?;
        fs::create_dir_all(parent).map_err(|e| format!("Çıktı üst dizini oluşturulamadı: {e}"))?;
        if contained(root, parent)? != parent {
            return Err(
                "Çıktı üst dizini doğrudan bir klasör olmalı; bağlantı kullanmayın.".into(),
            );
        }
        fs::create_dir(path).map_err(|e| format!("Yeni çıktı klasörü oluşturulamadı: {e}"))?;
        Ok(Self {
            path: path.to_owned(),
            identity: crate::batch::directory_identity(path),
            reporter,
            published: false,
        })
    }

    fn same_directory(&self) -> bool {
        self.identity.is_some() && crate::batch::directory_identity(&self.path) == self.identity
    }

    fn publish(mut self) -> AppResult<()> {
        if self.identity.is_some() && !self.same_directory() {
            return Err("Çıktı klasörü işlem sırasında değişti; sonuç yayımlanmadı.".into());
        }
        self.published = true;
        Ok(())
    }
}

impl Drop for PendingOutput {
    fn drop(&mut self) {
        if self.published || self.path.try_exists().is_ok_and(|exists| !exists) {
            return;
        }
        // A moved run can leave an unrelated directory at the same name.
        // Prefer leaving the partial files over touching an unknown owner.
        if self.same_directory() && fs::remove_dir_all(&self.path).is_ok() {
            return;
        }
        if !thread::panicking() {
            self.reporter.say("log", "Bu işin çıktı klasörü değişti veya temizlenemedi. İçeriğini tamamlanmış paket olarak kullanmayın.");
        }
    }
}

fn check_batch_cargo_dirs(root: &Path, target: &Path) -> AppResult<()> {
    let cache = root.join(".tezgah");
    if target.parent() != Some(cache.as_path()) {
        return Err("Cargo kuyruk çıktı yolu beklenen proje dizininde değil.".into());
    }
    for dir in [cache.as_path(), target, &target.join("release")] {
        match dir.symlink_metadata() {
            Ok(metadata) => {
                if !metadata.is_dir()
                    || !crate::archive::plain(&metadata)
                    || contained(root, dir)? != dir
                {
                    return Err("Cargo kuyruk çıktı dizini doğrudan bir klasör olmalı; bağlantı kullanmayın.".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cargo kuyruk çıktı dizini denetlenemedi: {e}")),
        }
    }
    Ok(())
}

pub fn execute(
    workspace: &crate::archive::Workspace,
    plan: &mut Plan,
    python_setup: Option<crate::provision_python::Setup>,
    prepare_android: bool,
    cancel: &CancelToken,
    r: Reporter,
) -> BuildResult<Vec<PathBuf>> {
    cancel.checkpoint()?;
    let root = &workspace.root;
    if matches!(plan.target, Target::Go { .. }) {
        crate::golang::check_cache(root)?;
        if !plan.steps.first().is_some_and(|s| s.program.is_absolute()) {
            return Err("Go bulunamadı. Go 1.18+ kurulumu ve PATH ayarını kontrol edin.".into());
        }
    }
    if let Target::Cargo {
        batch_dir: Some(dir),
        ..
    } = &plan.target
    {
        // Check before build_lock has a chance to create/open .tezgah.
        check_batch_cargo_dirs(root, dir)?;
    }
    // Lock through output validation: two overlapping builds must not certify each other's files.
    let _guard = build_lock(root)?;
    let prepared_python = python_setup.is_some();
    if let Some(setup) = python_setup {
        setup.prepare(root, &mut plan.steps, cancel, r)?;
        if let Some(step) = plan.steps.first() {
            r.say(
                "log",
                format!("Hazırlanan Python: {}", step.program.display()),
            );
        }
    }
    let android_tools = if prepare_android {
        let tools = crate::android_tools::prepare(root, true, cancel, r)?;
        for note in &tools.notes {
            r.say("log", note);
        }
        Some(tools)
    } else {
        None
    };

    let mut go_snapshot = None;
    let mut pending = None;
    let mut before = std::collections::HashMap::new();
    match &plan.target {
        Target::Go { out, manifest, .. } => {
            let dir = out.parent().ok_or("Go çıktı klasörü bulunamadı.")?;
            pending = Some(PendingOutput::create(root, dir, r)?);
            go_snapshot = Some(crate::golang::Snapshot::stage(root, manifest, cancel)?);
        }
        Target::Custom(outputs) => {
            for file in outputs {
                before.insert(file.clone(), stamp(file));
            }
        }
        Target::Android { dir, .. } => {
            if let Ok(files) = fs::read_dir(dir) {
                for p in files.flatten().map(|e| e.path()) {
                    before.insert(p.clone(), stamp(&p));
                }
            }
        }
        Target::Python { out, .. } | Target::Sea { out, .. } => {
            let quick_dir = match &plan.target {
                Target::Python {
                    app_dir: Some(dir), ..
                } => Some(dir),
                _ => None,
            };
            let dir = quick_dir
                .unwrap_or(out)
                .parent()
                .ok_or("Çıktı klasörü bulunamadı.")?;
            let paths = if quick_dir.is_some() {
                [
                    ".tezgah/dist-quick",
                    ".tezgah/spec-quick",
                    ".tezgah/py-work-quick",
                ]
            } else {
                [".tezgah/dist", ".tezgah/spec", ".tezgah/py-work"]
            };
            for part in paths {
                let p = root.join(part);
                if p.exists() {
                    contained(root, &p)?;
                    if quick_dir.is_some() && contained(root, &p)? != p {
                        return Err("Hızlı deneme dizini başka bir çıktı konumuna bağlı.".into());
                    }
                }
            }
            pending = Some(PendingOutput::create(root, dir, r)?);
            if let Target::Sea { main, config, .. } = &plan.target {
                let json = json!({"main":main,"output":out,"disableExperimentalSEAWarning":true});
                fs::write(config, json.to_string())
                    .map_err(|e| format!("SEA ayarı yazılamadı: {e}"))?;
            }
        }
        Target::CMake { .. } => return cmake::build(root, plan, cancel, r),
        Target::Cargo {
            batch_dir: Some(dir),
            ..
        } => {
            check_batch_cargo_dirs(root, dir)?;
            match fs::create_dir(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("Cargo kuyruk çıktı dizini açılamadı: {e}").into()),
            }
            check_batch_cargo_dirs(root, dir)?;
        }
        Target::Cargo {
            quick_dir: Some(dir),
            ..
        } => {
            fs::create_dir_all(dir).map_err(|e| format!("Hızlı Cargo dizini açılamadı: {e}"))?;
            if contained(root, dir)? != *dir || !dir.is_dir() {
                return Err("Hızlı Cargo derleme dizini doğrudan bir klasör olmalı.".into());
            }
        }
        Target::Cargo {
            quick_dir: None,
            batch_dir: None,
        } => {}
    }
    let mut e = Evidence {
        shared_zip: workspace.shared(),
        prepared_python,
        android_tools,
        ..Default::default()
    };
    let mut folder_stamp = None;
    let mut python_resource_source = None;
    let mut python_resource_snapshot = None;
    let mut allow_python_reuse = true;
    for step in &plan.steps {
        invoke(root, step, &plan.target, &mut e, cancel, r)?;
        if let Target::Python {
            out,
            resources,
            configured_compression,
            ..
        } = &plan.target
        {
            if step.python_probe() {
                let environment = e
                    .python_environment
                    .as_deref()
                    .ok_or("Python ortamı doğrulanamadı; paketleme durduruldu.")?;
                if e.python_dynamic_imports {
                    r.say("log", "Python dış kaynak yolu veya düzenlenebilir paket algılandı. Ara dosyalar yeniden kullanılmayacak.");
                }
                if resources.has_data() {
                    r.say("log", "python_data: açıkça seçilen dosyalar bu çalıştırmaya kopyalanacak; Python ara dosyaları yeniden kullanılmayacak.");
                }
                allow_python_reuse = !e.python_dynamic_imports && !resources.has_data();
                crate::profile::verify_python_resources(root, resources, *configured_compression)?;
                python_resource_snapshot = resources.stage(root, cancel)?;
                if resources.has_data() {
                    if !workspace.shared() {
                        python_resource_source =
                            Some(crate::python_stamp::fingerprint(root, environment, cancel)?);
                    }
                } else if workspace.shared() {
                    workspace.prepare_python(
                        plan.mode,
                        environment,
                        allow_python_reuse,
                        cancel,
                        r,
                    )?;
                } else {
                    folder_stamp = Some(crate::python_stamp::Stamp::prepare(
                        root,
                        plan.mode,
                        out,
                        environment,
                        allow_python_reuse,
                        cancel,
                        r,
                    )?);
                }
            }
        }
    }
    cancel.checkpoint()?;
    let validation = Instant::now();
    let mut outputs = match &plan.target {
        Target::CMake { .. } => unreachable!("CMake uses target-specific execution"),
        Target::Cargo { .. } => std::mem::take(&mut e.bins).into_iter().collect::<Vec<_>>(),
        Target::Android { dir, .. } => apks(root, dir)?,
        Target::Custom(files) => files.clone(),
        Target::Go { out, .. } | Target::Python { out, .. } | Target::Sea { out, .. } => {
            vec![out.clone()]
        }
    };
    if let Some(snapshot) = go_snapshot {
        snapshot.verify(cancel)?;
    }
    if outputs.is_empty() {
        return Err("Araç tamamlandı fakat çalıştırılabilir çıktı bildirmedi. Kütüphane yerine uygulama hedefi seçin.".into());
    }
    for p in &outputs {
        match &plan.target {
            Target::Go { .. } => {
                let meta = p.symlink_metadata().map_err(|_| {
                    "Go, çalıştırılabilir bir dosya üretmedi. Seçilen dizin bir main paketi olmalı."
                })?;
                if !meta.is_file() || !crate::archive::plain(&meta) || contained(root, p)? != *p {
                    return Err("Geçersiz Go çıktısı.".into());
                }
            }
            Target::Python { resources, .. } if !resources.is_empty() => {
                let metadata = p.symlink_metadata().map_err(|_| "Python paketi eksik.")?;
                if !metadata.is_file()
                    || !crate::archive::plain(&metadata)
                    || contained(root, p)? != *p
                {
                    return Err("Python paketi ayrı, doğrudan bir dosya olmalı.".into());
                }
            }
            Target::Cargo {
                batch_dir: Some(dir),
                ..
            } => {
                let metadata = p
                    .symlink_metadata()
                    .map_err(|_| "Cargo kuyruk çıktısı eksik.")?;
                // Cargo can legitimately hard-link release/<bin> to its
                // same-target deps/<bin>-<hash>. Reject path redirects, not
                // this normal build output layout.
                if !metadata.is_file()
                    || (cfg!(windows) && !crate::archive::plain(&metadata))
                    || contained(dir, p)? != *p
                {
                    return Err(
                        "Cargo kuyruk çıktısı proje hedefinde doğrudan bir dosya olmalı.".into(),
                    );
                }
            }
            Target::Cargo {
                quick_dir: None,
                batch_dir: None,
            } => {}
            Target::Cargo {
                quick_dir: Some(dir),
                ..
            } => {
                let real = contained(dir, p)?;
                if p.parent()
                    .and_then(Path::file_name)
                    .and_then(|n| n.to_str())
                    != Some("debug")
                    || real
                        .parent()
                        .and_then(Path::file_name)
                        .and_then(|n| n.to_str())
                        != Some("debug")
                {
                    return Err("Cargo hızlı deneme çıktısı beklenen debug dizininde değil.".into());
                }
            }
            _ => {
                contained(root, p)?;
            }
        }
        if before.get(p).is_some_and(|s| *s == stamp(p)) && !e.gradle_cached {
            return Err(format!(
                "Eski çıktı değişmemiş: {}. Yeni sonuç olarak sunulmadı.",
                p.display()
            )
            .into());
        }
        validate(
            p,
            !matches!(plan.target, Target::Custom(_) | Target::Android { .. }),
        )?;
    }
    let mut python_runtime = None;
    if let Target::Python {
        app_dir: Some(app_dir),
        out,
        resources,
        ..
    } = &plan.target
    {
        let real = contained(root, app_dir)?;
        if real != *app_dir {
            return Err("Python hızlı deneme klasörü beklenen çıktı dizininde değil.".into());
        }
        contained(&real, out)?;
        let runtime = contained(&real, &real.join("_internal"))
            .map_err(|_| "Python paketinin _internal çalışma zamanı dizini eksik.".to_owned())?;
        if !runtime.is_dir()
            || (!resources.is_empty() && runtime != real.join("_internal"))
            || fs::read_dir(&runtime)
                .ok()
                .and_then(|mut files| files.find_map(Result::ok))
                .is_none()
        {
            return Err(
                "Python paketinin _internal çalışma zamanı dizini boş veya geçersiz.".into(),
            );
        }
        python_runtime = Some(runtime);
        outputs = vec![real];
    }
    if let Target::Android {
        quick_publish: Some(dir),
        ..
    } = &plan.target
    {
        pending = Some(PendingOutput::create(root, dir, r)?);
        let mut copies = Vec::with_capacity(outputs.len());
        for file in outputs {
            cancel.checkpoint()?;
            let target = dir.join(file.file_name().ok_or("APK adı eksik.")?);
            let src = File::open(&file).map_err(|e| format!("APK açılamadı: {e}"))?;
            let size = src
                .metadata()
                .map_err(|e| format!("APK boyutu okunamadı: {e}"))?
                .len();
            let dst = File::create_new(&target)
                .map_err(|e| format!("APK kopyası oluşturulamadı: {e}"))?;
            // Check cancellation during large copies as well as between APKs.
            if crate::archive::stream(src, dst, size, false, cancel)?.0 != size {
                return Err("APK kopyalanırken boyutu değişti.".into());
            }
            validate(&target, false)?;
            copies.push(target);
        }
        outputs = copies;
    }
    if let Target::Python {
        resources,
        out,
        configured_compression,
        ..
    } = &plan.target
    {
        crate::profile::verify_python_resources(root, resources, *configured_compression)?;
        if let Some(snapshot) = python_resource_snapshot {
            if python_runtime.is_none() {
                let verifier = plan
                    .steps
                    .last()
                    .ok_or("Python paketleme adımı yok.")?
                    .resource_check(out, snapshot.verify_args());
                invoke(root, &verifier, &plan.target, &mut e, cancel, r)?;
                if !e.python_data_verified {
                    return Err("python_data: tek dosyalık paket doğrulanamadı.".into());
                }
            }
            snapshot.verify(root, python_runtime.as_deref(), cancel)?;
        }
    }
    if let Some(env) = &e.python_environment {
        if let Some(stamp) = folder_stamp {
            stamp.finish(root, env, cancel)?;
        } else if let Some(expected) = python_resource_source {
            if crate::python_stamp::fingerprint(root, env, cancel)? != expected {
                return Err(
                    "Python kaynakları paketleme sırasında değişti. Tekrar derleyin.".into(),
                );
            }
        } else {
            workspace.finish_python(plan.mode, env, allow_python_reuse, cancel)?;
        }
    }
    if !e.cargo_fresh.is_empty() {
        r.say(
            "log",
            format!(
                "Cargo: {} güncel uygulama çıktısı doğrulandı, yeniden derlenmedi.",
                e.cargo_fresh.len()
            ),
        );
    }
    cancel.checkpoint()?;
    if let Some(slot) = pending {
        slot.publish()?;
    }
    r.timing(
        "verify",
        "Çıktılar doğrulandı",
        validation.elapsed().as_millis(),
    );
    Ok(outputs)
}

// A filename search cannot distinguish a built executable from another target,
// an old Release directory or CMake's compiler probes. Bind the query to this
// invocation and build only the target selected from that exact codemodel.
mod cmake {
    use super::*;
    use crate::profile::identifier;
    use sha2::{Digest, Sha256};
    use std::io::Write;
    use std::path::Component;

    const API: &str = ".cmake/api/v1";
    const QUERY: &str = "client-tezgah";
    const MISSING: &str = "Bu derlemeye ait CMake File API yanıtı yok. CMake 3.15+ gerekli.";
    #[derive(Debug, PartialEq)]
    struct Application {
        name: String,
        artifact: PathBuf,
    }

    fn query(root: &Path, build: &Path, run_id: &str) -> AppResult<()> {
        let mut dir = root.to_owned();
        let query = build.join(API);
        for part in query
            .strip_prefix(root)
            .map_err(|_| MISSING)?
            .iter()
            .chain([std::ffi::OsStr::new("query"), std::ffi::OsStr::new(QUERY)])
        {
            dir.push(part);
            if !dir.exists() {
                fs::create_dir(&dir)
                    .map_err(|e| format!("CMake çalışma dizini oluşturulamadı: {e}"))?;
            }
            if contained(root, &dir)? != dir || !dir.is_dir() {
                return Err("CMake çalışma dizini geçersiz veya bağlantı.".into());
            }
        }
        let request = json!({"requests":[{"kind":"codemodel","version":2}],"client":{"id":run_id}});
        write_state(&dir.join("query.json"), run_id, &request)
    }

    // Publish metadata only when completely written. Never truncate or follow a pre-existing file.
    fn write_state(path: &Path, run_id: &str, value: &Value) -> AppResult<()> {
        write_atomic(path, run_id, value.to_string().as_bytes())
    }

    fn write_atomic(path: &Path, run_id: &str, bytes: &[u8]) -> AppResult<()> {
        let tmp = path.with_extension(format!("{run_id}.tmp"));
        let write = || -> std::io::Result<()> {
            let mut f = File::create_new(&tmp)?;
            f.write_all(bytes)?;
            f.flush()?;
            drop(f);
            fs::rename(&tmp, path)
        };
        write().map_err(|e| format!("CMake işlem kaydı yazılamadı: {e}"))
    }

    fn read_model(dir: &Path, name: &str) -> AppResult<Value> {
        if !name.ends_with(".json") || name.contains(['/', '\\', ':']) {
            return Err("CMake model dosyasının adı geçersiz.".into());
        }
        let p = contained(dir, &dir.join(name))?;
        let meta = fs::metadata(&p).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > 32 * 1024 * 1024 {
            return Err(format!(
                "CMake model dosyası geçersiz veya çok büyük: {name}"
            ));
        }
        let file = File::open(&p).map_err(|e| e.to_string())?;
        serde_json::from_reader(BufReader::new(file.take(32 * 1024 * 1024)))
            .map_err(|e| format!("CMake model kaydı okunamadı ({name}): {e}"))
    }

    fn selected(
        root: &Path,
        build: &Path,
        bin: Option<&str>,
        run_id: &str,
        ninja: bool,
        ccache: bool,
        configuration: &str,
    ) -> AppResult<Application> {
        let reply = contained(root, &build.join(API).join("reply")).map_err(|_| MISSING)?;
        let index = fs::read_dir(&reply)
            .map_err(|_| MISSING)?
            .flatten()
            .filter_map(|f| f.file_name().into_string().ok())
            .filter(|s| s.starts_with("index-") && s.ends_with(".json"))
            .max()
            .ok_or(MISSING)?;
        let index = read_model(&reply, &index)?;
        let generator = index["cmake"]["generator"]["name"]
            .as_str()
            .unwrap_or_default();
        if ninja && generator != "Ninja" {
            return Err("CMake istenen Ninja üreticisini kullanmadı.".into());
        }
        if ccache {
            if !(generator.starts_with("Ninja")
                || generator.ends_with("Makefiles")
                || generator == "NMake Makefiles JOM")
            {
                return Err(format!("'{generator}' derleyici önbelleği başlatıcısını desteklemiyor. CMake için Ninja/Makefiles seçin veya ccache seçeneğini kaldırın."));
            }
        }
        let q = &index["reply"][QUERY]["query.json"];
        let response = &q["responses"][0];
        if q["client"]["id"] != run_id
            || response["kind"] != "codemodel"
            || response["version"]["major"] != 2
        {
            return Err(MISSING.into());
        }
        let model = read_model(&reply, response["jsonFile"].as_str().ok_or(MISSING)?)?;
        let configs = model["configurations"].as_array().ok_or(MISSING)?;
        let config = configs
            .iter()
            .find(|c| c["name"] == configuration)
            .ok_or_else(||format!("CMake modelinde {configuration} yapılandırması bulunamadı. Proje bu yapılandırmayı desteklemeli."))?;
        let targets = config["targets"].as_array().ok_or(MISSING)?;
        let mut apps = vec![];
        for t in targets {
            let name = t["name"].as_str().ok_or(MISSING)?;
            if bin.is_some_and(|b| name != b) {
                continue;
            }
            let target = read_model(&reply, t["jsonFile"].as_str().ok_or(MISSING)?)?;
            if target["type"] == "EXECUTABLE"
                && target["isGeneratorProvided"] != true
                && target["name"] == name
            {
                apps.push((name, target));
            }
        }
        let [(name, target)] = apps.as_slice() else {
            return Err(if apps.is_empty() {
                bin.map(|b|format!("'{b}' adlı çalıştırılabilir CMake hedefi bulunamadı. bin için add_executable hedef adını seçin."))
                .unwrap_or_else(||"CMake projesinde add_executable hedefi bulunamadı.".to_owned())
            } else {
                let names = apps
                    .iter()
                    .take(12)
                    .map(|(s, _)| *s)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Birden fazla CMake uygulaması: {names}. tezgah.json içinde bin ile bir hedef seçin.")
            });
        };
        identifier(name)?;
        let on_disk = target["nameOnDisk"]
            .as_str()
            .ok_or("CMake uygulamanın dosya adını bildirmedi.")?;
        let mut paths = target["artifacts"]
            .as_array()
            .ok_or(MISSING)?
            .iter()
            .filter_map(|a| a["path"].as_str())
            .map(Path::new)
            .filter(|a| a.file_name().and_then(|n| n.to_str()) == Some(on_disk));
        let path = paths
            .next()
            .ok_or("CMake ana uygulama dosyasını bildirmedi.")?;
        if paths.next().is_some() || path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("CMake çıktı yolu belirsiz veya geçersiz.".into());
        }
        let artifact = build.join(path);
        if !artifact.starts_with(root) {
            return Err(format!(
                "CMake çıktı yolu proje dışında: {}",
                artifact.display()
            ));
        }
        let parent = artifact.ancestors().find(|p| p.exists()).ok_or(MISSING)?;
        let real = contained(root, parent)?;
        // A project can override RUNTIME_OUTPUT_DIRECTORY. Check the requested
        // path and its nearest existing ancestor before invoking the linker.
        if !artifact.starts_with(build) || !real.starts_with(build) {
            if configuration == "Debug" {
                return Err("Hızlı CMake derlemesi için Debug çıktı yolu ayrı derleme dizini içinde olmalı. Projede sabit bir ortak çıktı yolu varsa standart modu kullanın.".into());
            }
            if ninja {
                return Err("Ninja çıktı yolu kendi derleme dizininde kalmalı. Ortak bir çıktı yolu yerine CMAKE_BINARY_DIR kullanın.".into());
            }
            // Legacy Release builds may still publish to a project-specific
            // folder, but not into any other managed CMake workspace.
            if [&artifact, &real].into_iter().any(|path| {
                let Ok(relative) = path.strip_prefix(root) else {
                    return false;
                };
                let mut parts = relative.iter();
                parts
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case(".tezgah"))
                    && parts.next().is_some_and(|s| {
                        let name = s.to_string_lossy().to_ascii_lowercase();
                        name == "cmake" || name.starts_with("cmake-")
                    })
            }) {
                return Err(
                    "Release hedefi başka bir CMake çalışma alanının çıktı dizinini kullanamaz."
                        .into(),
                );
            }
        }
        Ok(Application {
            name: name.to_string(),
            artifact,
        })
    }

    fn hash(file: &Path) -> AppResult<String> {
        let mut data = File::open(file).map_err(|e| format!("Uygulama açılamadı: {e}"))?;
        let mut sha = Sha256::new();
        std::io::copy(&mut data, &mut sha).map_err(|e| format!("Uygulama okunamadı: {e}"))?;
        Ok(format!("{:x}", sha.finalize()))
    }

    pub(super) fn build(
        root: &Path,
        plan: &Plan,
        cancel: &CancelToken,
        r: Reporter,
    ) -> BuildResult<Vec<PathBuf>> {
        let Target::CMake {
            bin,
            run_id,
            build,
            configuration,
            ninja,
            ccache,
        } = &plan.target
        else {
            return Err("CMake derleme planı eksik.".into());
        };
        let build = root.join(build);
        let bin = bin.as_deref();
        let (ninja, ccache) = (*ninja, *ccache);
        let [configure, compile] = plan.steps.as_slice() else {
            return Err("CMake adımları eksik.".into());
        };
        query(root, &build, run_id)?;
        if ccache {
            let dir = root.join(".tezgah/ccache");
            fs::create_dir_all(&dir).map_err(|e| format!("ccache dizini oluşturulamadı: {e}"))?;
            if contained(root, &dir)? != dir || !dir.is_dir() {
                return Err("ccache dizini bir bağlantı veya geçersiz.".into());
            }
            write_atomic(
                &dir.join("tezgah-local.conf"),
                run_id,
                b"# Tezgah: local-only compiler cache\n",
            )?;
        }
        let mut evidence = Evidence::default();
        invoke(root, configure, &plan.target, &mut evidence, cancel, r)?;
        let app = selected(root, &build, bin, run_id, ninja, ccache, configuration)?;
        let mut step = compile.clone();
        if bin.is_none() {
            step.args.extend(["--target".into(), app.name.clone()]);
        }
        r.say(
            "log",
            format!("CMake hedefi: {} • {configuration}", app.name),
        );
        let before = if app.artifact.exists() {
            Some(hash(&app.artifact)?)
        } else {
            None
        };
        invoke(root, &step, &plan.target, &mut evidence, cancel, r)?;
        let validation = Instant::now();
        // The build tool can re-run configuration. Never certify a target whose output moved.
        if selected(
            root,
            &build,
            Some(&app.name),
            run_id,
            ninja,
            ccache,
            configuration,
        )? != app
        {
            return Err("CMake hedefi derleme sırasında değişti. Yeniden deneyin.".into());
        }
        let out = contained(root, &app.artifact)?;
        validate(&out, true)?;
        let digest = hash(&out)?;
        let dir = build;
        let key = format!("tezgah-{:x}.json", Sha256::digest(app.name.as_bytes()));
        let receipt = json!({"target":app.name,"artifact":out,"sha256":digest});
        if before.as_ref() == Some(&digest) {
            if !read_model(&dir, &key).is_ok_and(|last| last == receipt) {
                return Err(format!("Önceki çıktının doğrulama kaydı eksik veya içerik değişmiş. {} dosyasını yedekleyip çıktı klasöründen taşıyın ve yeniden derleyin.",out.display()).into());
            }
            r.say(
                "log",
                "CMake artımlı derleme: çıktı önceki doğrulanmış sürümle aynı (SHA-256).",
            );
        } else {
            write_state(&dir.join(key), run_id, &receipt)?;
        }
        cancel.checkpoint()?;
        r.timing(
            "verify",
            "CMake uygulaması doğrulandı",
            validation.elapsed().as_millis(),
        );
        Ok(vec![out])
    }
}

#[cfg(unix)]
fn stop_group(child: &std::process::Child) {
    extern "C" {
        fn kill(pid: std::ffi::c_int, signal: std::ffi::c_int) -> std::ffi::c_int;
    }
    // The group was created for this child, with pgid == pid. Never signal our
    // own process group, and don't reap this child before sending the signal.
    if let Ok(id) = std::ffi::c_int::try_from(child.id()) {
        if id > 1 {
            // SAFETY: POSIX kill takes only scalar values; negative PID selects this group.
            unsafe {
                kill(-id, 9);
            }
        }
    }
}

#[cfg(windows)]
pub fn maybe_run_trampoline() {
    win_tree::maybe_run_trampoline();
}

#[cfg(windows)]
mod win_tree {
    use crate::AppResult;
    use std::{
        ffi::{c_void, OsStr},
        io::{self, Read, Write},
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        path::Path,
        process::{self, Child, Command, Stdio},
    };

    const TRAMPOLINE: &str = "__tezgah_job_gate_v1";
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const READY: u8 = 0xd1;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInformation {
        basic: BasicLimitInformation,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            kind: i32,
            data: *const c_void,
            size: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn TerminateJobObject(job: RawHandle, status: u32) -> i32;
    }

    pub struct Job(OwnedHandle);
    impl Job {
        pub fn new() -> AppResult<Self> {
            // SAFETY: null attributes create a private, non-inheritable job handle.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(format!(
                    "Güvenli iptal için Windows Job Object oluşturulamadı: {}",
                    io::Error::last_os_error()
                ));
            }
            // SAFETY: success transferred sole ownership of a Win32 HANDLE.
            let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
            let cfg = ExtendedLimitInformation {
                basic: BasicLimitInformation {
                    limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: cfg has the documented JOBOBJECT_EXTENDED_LIMIT_INFORMATION layout.
            if unsafe {
                SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    (&cfg as *const ExtendedLimitInformation).cast(),
                    std::mem::size_of_val(&cfg) as u32,
                )
            } == 0
            {
                return Err(format!(
                    "Windows Job Object yapılandırılamadı: {}",
                    io::Error::last_os_error()
                ));
            }
            Ok(job)
        }

        pub fn release(&self, child: &mut Child) -> AppResult<()> {
            // The gate is blocked reading a byte. Assign first, then send the byte.
            // SAFETY: the borrowed handles stay valid for the duration of the call.
            if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) }
                == 0
            {
                let err = io::Error::last_os_error();
                // EOF closes the gate before it can spawn third-party code.
                drop(child.stdin.take());
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Derleme güvenli iptal alanına alınamadı: {err}. Hiçbir derleyici başlatılmadı."));
            }
            let mut gate = child
                .stdin
                .take()
                .ok_or("Derleme iptal bağlantısı açılamadı.")?;
            gate.write_all(&[READY])
                .map_err(|e| format!("Derleme iptal bağlantısı başarısız: {e}"))
        }

        pub fn terminate(&self) {
            // SAFETY: valid owned handle. Killing the job only affects its own members.
            let _ = unsafe { TerminateJobObject(self.0.as_raw_handle(), 130) };
        }
    }

    pub fn gated_command(program: &Path) -> AppResult<Command> {
        let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        command.arg(TRAMPOLINE).arg(program);
        Ok(command)
    }

    pub fn maybe_run_trampoline() {
        let mut args = std::env::args_os();
        let _ = args.next();
        if args.next().as_deref() != Some(OsStr::new(TRAMPOLINE)) {
            return;
        }
        let Some(program) = args.next() else {
            process::exit(125)
        };
        let mut grant = [0u8; 1];
        if io::stdin().read_exact(&mut grant).is_err() || grant[0] != READY {
            process::exit(125);
        }
        // This runs only after the parent restricted the tree. Avoid leaking the
        // gate pipe, avoid a new console, and preserve the normal tool argv.
        use std::os::windows::process::CommandExt;
        let mut child = Command::new(&program);
        child
            .args(args)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        match child.status() {
            Ok(s) => process::exit(s.code().unwrap_or(125)),
            Err(e) => {
                eprintln!(
                    "{} başlatılamadı: {e}. Kurulumu ve PATH ayarını kontrol edin.",
                    program.to_string_lossy()
                );
                process::exit(125);
            }
        }
    }
}
