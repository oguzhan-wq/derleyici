use crate::{
    native_path,
    profile::{contained, relative, Plan, Step, Target},
    AppResult, Reporter,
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
    time::SystemTime,
};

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
}

fn invoke(
    root: &Path,
    step: &Step,
    target: &Target,
    e: &mut Evidence,
    r: Reporter,
) -> AppResult<()> {
    let mut command = Command::new(&step.program);
    let mut diagnosis = None;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    command
        .current_dir(root)
        .args(&step.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if matches!(target, Target::Python { .. }) {
        command.env("PYTHONUTF8", "1");
    }
    let mut child = command.spawn().map_err(|er| {
        if er.kind() == std::io::ErrorKind::NotFound && matches!(target, Target::CMake { .. }) {
            return "CMake bulunamadı. CMake 3.15+ ve bir C/C++ derleyicisi kurun, PATH ayarını kontrol edin.".to_owned();
        }
        format!(
            "{} başlatılamadı: {er}. Kurulumu ve PATH ayarını kontrol edin.",
            step.program.display()
        )
    })?;
    let (tx, rx) = mpsc::sync_channel(128);
    let out = read_pipe(child.stdout.take().expect("stdout"), true, tx.clone());
    let err = read_pipe(child.stderr.take().expect("stderr"), false, tx);
    for (is_out, line) in rx {
        if is_out && matches!(target, Target::Cargo) {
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
    let exit = child.wait().map_err(|e| e.to_string())?;
    if !exit.success() {
        let hint = match target {
            Target::CMake {..} if step.args.first().is_some_and(|a|a=="-S") => {
                "CMake yapılandırması başarısız. CMakeLists.txt, C/C++ araç zinciri ve üretici ayarını kontrol edin."
            }
            Target::CMake {..} => "C/C++ hedefi derlenemedi. Önceki çıktı kullanılmadı.",
            Target::Python { .. } if step.args.iter().any(|arg|arg=="-I") => {
                "Python giriş dosyası denetlenemedi. Yukarıdaki dosya ve satır bilgisini veya Python kurulumunu kontrol edin."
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
        ));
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

pub fn execute(root: &Path, plan: &Plan, r: Reporter) -> AppResult<Vec<PathBuf>> {
    // Lock through output validation: two overlapping builds must not certify each other's files.
    let _guard = build_lock(root)?;
    let mut before = std::collections::HashMap::new();
    match &plan.target {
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
        Target::Python { out } | Target::Sea { out, .. } => {
            let dir = out.parent().ok_or("Çıktı klasörü bulunamadı.")?;
            for part in [".tezgah", ".tezgah/dist", ".tezgah/spec", ".tezgah/py-work"] {
                let p = root.join(part);
                if p.exists() {
                    contained(root, &p)?;
                }
            }
            fs::create_dir_all(dir.parent().unwrap())
                .and_then(|_| fs::create_dir(dir))
                .map_err(|e| format!("Yeni çıktı klasörü oluşturulamadı: {e}"))?;
            if let Target::Sea { main, config, .. } = &plan.target {
                let json = json!({"main":main,"output":out,"disableExperimentalSEAWarning":true});
                fs::write(config, json.to_string())
                    .map_err(|e| format!("SEA ayarı yazılamadı: {e}"))?;
            }
        }
        Target::CMake { bin, run_id } => {
            return cmake::build(root, plan, bin.as_deref(), run_id, r)
        }
        Target::Cargo => {}
    }
    let mut e = Evidence::default();
    for step in &plan.steps {
        invoke(root, step, &plan.target, &mut e, r)?;
    }
    let outputs = match &plan.target {
        Target::CMake { .. } => unreachable!("CMake uses target-specific execution"),
        Target::Cargo => e.bins.into_iter().collect::<Vec<_>>(),
        Target::Android { dir, .. } => apks(root, dir)?,
        Target::Custom(files) => files.clone(),
        Target::Python { out } | Target::Sea { out, .. } => vec![out.clone()],
    };
    if outputs.is_empty() {
        return Err("Araç tamamlandı fakat çalıştırılabilir çıktı bildirmedi. Kütüphane yerine uygulama hedefi seçin.".into());
    }
    for p in &outputs {
        if !matches!(plan.target, Target::Cargo) {
            contained(root, p)?;
        }
        if before.get(p).is_some_and(|s| *s == stamp(p)) && !e.gradle_cached {
            return Err(format!(
                "Eski çıktı değişmemiş: {}. Yeni sonuç olarak sunulmadı.",
                p.display()
            ));
        }
        validate(
            p,
            !matches!(plan.target, Target::Custom(_) | Target::Android { .. }),
        )?;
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

    const API: &str = ".tezgah/cmake/.cmake/api/v1";
    const QUERY: &str = "client-tezgah";
    const MISSING: &str = "Bu derlemeye ait CMake File API yanıtı yok. CMake 3.15+ ve Release yapılandırması gerekli.";
    #[derive(Debug, PartialEq)]
    struct Application {
        name: String,
        artifact: PathBuf,
    }

    fn query(root: &Path, run_id: &str) -> AppResult<()> {
        let mut dir = root.to_owned();
        for part in Path::new(API)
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
        let tmp = path.with_extension(format!("{run_id}.tmp"));
        let write = || -> std::io::Result<()> {
            let mut f = File::create_new(&tmp)?;
            f.write_all(value.to_string().as_bytes())?;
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

    fn selected(root: &Path, bin: Option<&str>, run_id: &str) -> AppResult<Application> {
        let build = root.join(".tezgah/cmake");
        let reply = contained(root, &root.join(API).join("reply")).map_err(|_| MISSING)?;
        let index = fs::read_dir(&reply)
            .map_err(|_| MISSING)?
            .flatten()
            .filter_map(|f| f.file_name().into_string().ok())
            .filter(|s| s.starts_with("index-") && s.ends_with(".json"))
            .max()
            .ok_or(MISSING)?;
        let index = read_model(&reply, &index)?;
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
            .find(|c| c["name"] == "Release")
            .ok_or(MISSING)?;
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
        contained(root, parent)?;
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
        bin: Option<&str>,
        run_id: &str,
        r: Reporter,
    ) -> AppResult<Vec<PathBuf>> {
        let [configure, compile] = plan.steps.as_slice() else {
            return Err("CMake adımları eksik.".into());
        };
        query(root, run_id)?;
        let mut evidence = Evidence::default();
        invoke(root, configure, &plan.target, &mut evidence, r)?;
        let app = selected(root, bin, run_id)?;
        let mut step = compile.clone();
        if bin.is_none() {
            step.args.extend(["--target".into(), app.name.clone()]);
        }
        r.say("log", format!("CMake hedefi: {} • Release", app.name));
        let before = if app.artifact.exists() {
            Some(hash(&app.artifact)?)
        } else {
            None
        };
        invoke(root, &step, &plan.target, &mut evidence, r)?;
        // The build tool can re-run configuration. Never certify a target whose output moved.
        if selected(root, Some(&app.name), run_id)? != app {
            return Err("CMake hedefi derleme sırasında değişti. Yeniden deneyin.".into());
        }
        let out = contained(root, &app.artifact)?;
        validate(&out, true)?;
        let digest = hash(&out)?;
        let dir = root.join(".tezgah/cmake");
        let key = format!("tezgah-{:x}.json", Sha256::digest(app.name.as_bytes()));
        let receipt = json!({"target":app.name,"artifact":out,"sha256":digest});
        if before.as_ref() == Some(&digest) {
            if !read_model(&dir, &key).is_ok_and(|last| last == receipt) {
                return Err(format!("Önceki çıktının doğrulama kaydı eksik veya içerik değişmiş. {} dosyasını yedekleyip çıktı klasöründen taşıyın ve yeniden derleyin.",out.display()));
            }
            r.say(
                "log",
                "CMake artımlı derleme: çıktı önceki doğrulanmış sürümle aynı (SHA-256).",
            );
        } else {
            write_state(&dir.join(key), run_id, &receipt)?;
        }
        Ok(vec![out])
    }
}
