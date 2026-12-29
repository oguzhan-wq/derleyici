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
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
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
                        e.bins.insert(native_path(PathBuf::from(path)));
                    }
                }
                if let Some(rendered) = v["message"]["rendered"].as_str() {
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
        r.say("log", format!("│ {line}"));
    }
    let _ = out.join();
    let _ = err.join();
    let exit = child.wait().map_err(|e| e.to_string())?;
    if !exit.success() {
        let hint = match target {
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
        return Err(format!(
            "{} başarısız ({exit}). {hint}",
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
    let _guard = if matches!(plan.target, Target::Python { .. } | Target::Sea { .. }) {
        Some(build_lock(root)?)
    } else {
        None
    };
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
        Target::Cargo => {}
    }
    let mut e = Evidence::default();
    for step in &plan.steps {
        invoke(root, step, &plan.target, &mut e, r)?;
    }
    let outputs = match &plan.target {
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
    Ok(outputs)
}
