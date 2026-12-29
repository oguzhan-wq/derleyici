#![cfg_attr(windows, windows_subsystem = "windows")]
// Tezgâh's desktop process owns the UI. The sibling CLI is authoritative for
// project validation and build execution. No action is triggered by a drop.
#[cfg(not(windows))]
fn main() {
    eprintln!("Bu masaüstü uygulaması Windows içindir. Komut satırı: tezgah --help");
}
#[cfg(windows)]
fn main() {
    unsafe { gui::run() }
}

#[cfg(any(windows, test))]
mod runner {
    use std::{
        ffi::OsString,
        fs::{self, OpenOptions},
        io::{self, BufRead, BufReader, Read},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::{
            atomic::{AtomicU64, Ordering},
            mpsc::SyncSender,
        },
        thread,
        time::{SystemTime, UNIX_EPOCH},
    };

    // The index is the requested worker count. Zero keeps the CLI's
    // adaptive default; this is parallelism, not an OS CPU percentage cap.
    pub const WORKERS: [&str; 3] = ["Otomatik", "1 işçi (en az)", "2 işçi"];
    pub const PROFILES: [(&str, &str); 7] = [
        ("auto", "Otomatik algıla"),
        ("rust", "Rust  /  Cargo"),
        ("python", "Python  /  PyInstaller"),
        ("node", "Node.js  /  SEA"),
        ("android", "Android  /  APK"),
        ("cmake", "C ve C++  /  CMake"),
        ("custom", "Özel  /  tezgah.json"),
    ];

    // A dropped manifest selects the *project*, never an executable or an
    // arbitrary source file's parent. Show this exact root before consent.
    const MANIFESTS: &[&str] = &[
        "tezgah.json",
        "Cargo.toml",
        "pyproject.toml",
        "package.json",
        "settings.gradle",
        "settings.gradle.kts",
        "gradlew.bat",
        "gradlew",
        "CMakeLists.txt",
    ];
    fn unsafe_display(s: &str) -> bool {
        s.chars().any(|c| {
            c.is_control()
                || matches!(c,
            '"' | '\u{061c}' | '\u{200e}' | '\u{200f}' |
            '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    }
    fn local_path(path: &Path) -> bool {
        let Some(s) = path.to_str() else { return false };
        path.is_absolute()
            && !unsafe_display(s)
            && ![r"\\", "//", r"\/", r"/\"].iter().any(|p| s.starts_with(p))
    }
    pub fn source(raw: &str) -> Result<PathBuf, String> {
        let value = raw.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if value.is_empty() {
            return Err("Önce bir proje klasörü, proje dosyası veya ZIP seçin.".into());
        }
        let path = Path::new(value);
        if value.encode_utf16().count() > 32767 || !local_path(path) {
            return Err("Tek bir yerel tam yol girin. Örnek: C:\\Projeler\\Ödev".into());
        }
        let meta = path
            .metadata()
            .map_err(|_| "Kaynak bulunamadı veya okunamadı. Yolu ve dosya erişimini denetleyin.")?;
        if meta.is_dir()
            || (meta.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip")))
        {
            return Ok(path.to_owned());
        }
        if meta.is_file()
            && path
                .file_name()
                .is_some_and(|n| MANIFESTS.iter().any(|m| n.eq_ignore_ascii_case(m)))
        {
            if let Some(root) = path.parent() {
                return Ok(root.to_owned());
            }
        }
        Err("Bu dosya doğrudan alınamıyor. Kodun bulunduğu proje klasörünü, proje tanım dosyasını veya ZIP arşivini seçin.".into())
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Job {
        Plan,
        Build,
        Doctor,
    }
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum Mode {
        #[default]
        Standard,
        Quick,
    }
    impl Mode {
        pub fn cli(self) -> &'static str {
            match self {
                Self::Standard => "standard",
                Self::Quick => "quick",
            }
        }
        pub fn label(self) -> &'static str {
            match self {
                Self::Standard => "Standart",
                Self::Quick => "Hızlı deneme",
            }
        }
        pub fn supported(self, profile: &str) -> bool {
            self == Self::Standard || !matches!(profile, "node" | "custom")
        }
    }
    pub const MODES: [Mode; 2] = [Mode::Standard, Mode::Quick];

    #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
    #[serde(rename_all = "kebab-case")]
    pub enum ArtifactKind {
        Files,
        ApplicationDirectory,
    }
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Artifacts {
        pub mode: Mode,
        pub kind: ArtifactKind,
        pub paths: Vec<PathBuf>,
    }
    #[derive(Debug, PartialEq, Eq)]
    pub enum Completion {
        Finished(Option<Artifacts>),
        Canceled,
    }
    pub enum Event {
        Output(String),
        Done(Result<Completion, String>),
    }

    // Only the GUI creates this per-job directory. Until a user asks to
    // stop the job, the signal file does not exist. Nothing in the project
    // or compiler output is ever interpreted as a path to cancel.
    pub struct CancelFile {
        dir: PathBuf,
        path: PathBuf,
        signaled: bool,
    }
    impl CancelFile {
        pub fn reserve() -> io::Result<Self> {
            static SERIAL: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir();
            if !local_path(&base) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Yerel bir geçici klasör gerekli.",
                ));
            }
            for _ in 0..32 {
                let time = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let n = SERIAL.fetch_add(1, Ordering::Relaxed);
                let dir = base.join(format!("Tezgah-stop-{}-{time:x}-{n:x}", std::process::id()));
                let mut make = fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    make.mode(0o700);
                }
                #[cfg(not(unix))]
                let _ = &mut make;
                match make.create(&dir) {
                    Ok(()) => {
                        return Ok(Self {
                            path: dir.join("iptal"),
                            dir,
                            signaled: false,
                        })
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "İş için yeni çalışma klasörü açılamadı.",
            ))
        }
        pub fn request(&mut self) -> io::Result<()> {
            if !self.signaled {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&self.path)?;
                self.signaled = true;
            }
            Ok(())
        }
        pub fn pending(&self) -> bool {
            self.signaled
        }
    }
    impl Drop for CancelFile {
        fn drop(&mut self) {
            if self.signaled {
                let _ = fs::remove_file(&self.path);
            }
            let _ = fs::remove_dir(&self.dir);
        }
    }
    pub fn arguments(
        job: Job,
        path: &Path,
        profile: usize,
        workers: usize,
        mode: Mode,
        trust: bool,
        cancel: Option<&CancelFile>,
    ) -> Result<Vec<OsString>, String> {
        if job == Job::Doctor {
            return Ok(vec!["doctor".into(), "--json".into()]);
        }
        if job == Job::Build && !trust {
            return Err("Derleme için proje onayı gerekli.".into());
        }
        if path.as_os_str().is_empty() {
            return Err("Önce kaynak seçin.".into());
        }
        let (p, _) = *PROFILES.get(profile).ok_or("Geçersiz profil.")?;
        if !mode.supported(p) {
            return Err("Bu profil hızlı denemeyi desteklemiyor. Standart derlemeyi seçin.".into());
        }
        let mut a: Vec<OsString> = vec![
            if job == Job::Build { "build" } else { "plan" }.into(),
            "--project".into(),
            path.as_os_str().to_owned(),
            "--profile".into(),
            p.into(),
        ];
        if job == Job::Build {
            a.push("--trusted".into());
            if let Some(cancel) = cancel {
                a.push("--cancel-file".into());
                a.push(cancel.path.as_os_str().to_owned());
            }
        }
        if workers >= WORKERS.len() {
            return Err("Geçersiz işçi sayısı.".into());
        }
        if workers > 0 {
            a.push("--jobs".into());
            a.push(workers.to_string().into());
        }
        a.push("--mode".into());
        a.push(mode.cli().into());
        a.push("--json".into());
        Ok(a)
    }
    #[derive(serde::Deserialize)]
    struct Record {
        kind: String,
        message: String,
        #[serde(default)]
        outputs: Vec<PathBuf>,
        elapsed_ms: Option<u64>,
        mode: Option<Mode>,
        artifact_type: Option<ArtifactKind>,
    }

    #[derive(Default)]
    struct Summary {
        outputs: Option<Artifacts>,
        error: Option<String>,
        canceled: bool,
    }

    impl Summary {
        fn record(&mut self, row: Record) -> String {
            match row.kind.as_str() {
                "result" => {
                    if self.canceled {
                        return "İptal edilen işin çıktısı gösterilmedi.".into();
                    }
                    if self.outputs.is_some()
                        || row.outputs.is_empty()
                        || row.outputs.iter().any(|path| !local_path(path))
                    {
                        self.error = Some(
                            "Geçerli bir yerel çıktı listesi alınamadı. Günlüğü denetleyin.".into(),
                        );
                        return "Çıktı listesi doğrulanamadı.".into();
                    }
                    let (Some(mode), Some(kind)) = (row.mode, row.artifact_type) else {
                        self.error = Some("Derleme türü doğrulanamadı. tezgah.exe ile masaüstü sürümü aynı olmalı.".into());
                        return "Çıktı türü eksik.".into();
                    };
                    if kind == ArtifactKind::ApplicationDirectory
                        && (mode != Mode::Quick || row.outputs.len() != 1)
                    {
                        self.error =
                            Some("Bu derleme için çıktı biçimi beklenenle eşleşmedi.".into());
                        return "Çıktı türü doğrulanamadı.".into();
                    }
                    self.outputs = Some(Artifacts {
                        mode,
                        kind,
                        paths: row.outputs,
                    });
                    if row.message.trim().is_empty() {
                        "Çıktı doğrulanıyor…".into()
                    } else {
                        row.message
                    }
                }
                "canceled" => {
                    self.canceled = true;
                    self.outputs = None;
                    row.message
                }
                "timing" => match row.elapsed_ms {
                    Some(ms) if ms < 1000 => format!("Süre  |  {}: {ms} ms", row.message),
                    Some(ms) => format!(
                        "Süre  |  {}: {},{:02} sn",
                        row.message,
                        ms / 1000,
                        (ms % 1000) / 10
                    ),
                    None => row.message,
                },
                "error" => {
                    let m = row.message;
                    let tip = if m.contains("Birden fazla proje") {
                        "Hedef profilini elle seçin, ardından Ctrl+P ile planı inceleyin."
                    } else if m.contains("PATH") || m.contains("bulunamadı") {
                        "Kaynağı ve «Araçları denetle» listesini kontrol edin."
                    } else {
                        "Ayrıntı için yukarıdaki ilk hataya bakın."
                    };
                    self.error = Some(tip.into());
                    m
                }
                _ => row.message,
            }
        }
        fn finish(
            self,
            success: bool,
            code: Option<i32>,
            build: Option<Mode>,
            status: impl std::fmt::Display,
        ) -> Result<Completion, String> {
            if self.canceled {
                if build.is_some() && code == Some(130) && !success {
                    return Ok(Completion::Canceled);
                }
                return Err("İptal durumu doğrulanamadı. Çıktı yayımlanmadı.".into());
            }
            if let Some(error) = self.error {
                return Err(error);
            }
            if !success {
                return Err(format!("İşlem başarısız ({status}). Ayrıntılar yukarıda."));
            }
            if let Some(expected) = build {
                let result = self
                    .outputs
                    .ok_or("Çıktı doğrulanamadı. tezgah.exe ile masaüstü sürümü aynı olmalı.")?;
                if result.mode != expected {
                    return Err(
                        "İstenen derleme türü ile sonuç eşleşmedi. Çıktı gösterilmedi.".into(),
                    );
                }
                Ok(Completion::Finished(Some(result)))
            } else {
                Ok(Completion::Finished(None))
            }
        }
    }

    // Bound both raw input and the queued UI update. Never parse a truncated
    // suffix as a new record. The CLI escapes build-tool text inside 'log'.
    const MAX_RECORD: u64 = 8 * 1024 * 1024;
    const MAX_UPDATE: usize = 32768;
    fn stream(input: impl Read, tx: SyncSender<Event>, json: bool) -> std::io::Result<Summary> {
        let mut report = Summary::default();
        let mut reader = BufReader::new(input);
        let mut bytes = Vec::with_capacity(1024);
        let mut skip = false;
        loop {
            bytes.clear();
            let n = Read::by_ref(&mut reader)
                .take(MAX_RECORD)
                .read_until(b'\n', &mut bytes)?;
            if n == 0 {
                return Ok(report);
            }
            let oversized = n as u64 == MAX_RECORD && !bytes.ends_with(b"\n");
            if skip {
                skip = oversized;
                continue;
            }
            skip = oversized;
            let mut line = if oversized {
                "Çok uzun günlük satırı atlandı.".to_string()
            } else if let Some(row) = json
                .then(|| serde_json::from_slice::<Record>(&bytes).ok())
                .flatten()
            {
                report.record(row)
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            };
            if line.len() > MAX_UPDATE {
                let mut end = MAX_UPDATE;
                while !line.is_char_boundary(end) {
                    end -= 1;
                }
                line.truncate(end);
                line.push_str("… [satır kısaltıldı]");
            }
            let line = line
                .trim_end_matches(['\r', '\n'])
                .replace('\0', "�")
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\n', "\r\n");
            if tx.send(Event::Output(line)).is_err() {
                return Ok(report);
            }
        }
    }
    pub fn execute(
        exe: PathBuf,
        args: Vec<OsString>,
        tx: SyncSender<Event>,
    ) -> Result<Completion, String> {
        let build = args.first().is_some_and(|a| a == "build").then(|| {
            if args.windows(2).any(|a| a[0] == "--mode" && a[1] == "quick") {
                Mode::Quick
            } else {
                Mode::Standard
            }
        });
        let mut cmd = Command::new(&exe);
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut c = cmd
            .spawn()
            .map_err(|e| format!("{} başlatılamadı: {e}. Kurulumu denetleyin.", exe.display()))?;
        let stdout = c.stdout.take().ok_or("Standart çıktı yok.")?;
        let stderr = c.stderr.take().ok_or("Hata çıkışı yok.")?;
        let tx2 = tx.clone();
        let bg = thread::spawn(move || stream(stderr, tx2, false));
        let out = stream(stdout, tx, true);
        let status = c.wait().map_err(|e| format!("İşlem beklenemedi: {e}"))?;
        let err = bg
            .join()
            .map_err(|_| "Günlük okuma iş parçacığı sonlandı.")?;
        let report = out.map_err(|e| format!("Günlük okunamadı: {e}"))?;
        err.map_err(|e| format!("Hata günlüğü okunamadı: {e}"))?;
        report.finish(status.success(), status.code(), build, status)
    }

    #[cfg(test)]
    mod protocol {
        use super::*;
        use serde_json::json;
        use std::sync::mpsc::sync_channel;

        fn parse(records: &str, json: bool) -> (Summary, Vec<String>) {
            let (tx, rx) = sync_channel(16);
            let summary = stream(records.as_bytes(), tx, json).unwrap();
            let lines = rx
                .into_iter()
                .map(|event| match event {
                    Event::Output(s) => s,
                    _ => panic!("unexpected event"),
                })
                .collect();
            (summary, lines)
        }

        fn example() -> (String, Vec<PathBuf>) {
            let dir = std::env::temp_dir();
            let paths = vec![dir.join("ödev & not.exe"), dir.join("İkinci.apk")];
            let record =
                json!({"kind":"result", "message":"Hazır", "outputs":paths, "elapsed_ms":28, "mode":"standard", "artifact_type":"files"})
                    .to_string();
            (record, paths)
        }

        #[test]
        fn successful_exit_and_structured_result_are_both_required() {
            let (record, paths) = example();
            let (ok, lines) = parse(&record, true);
            assert_eq!(
                ok.finish(true, Some(0), Some(Mode::Standard), 0).unwrap(),
                Completion::Finished(Some(Artifacts {
                    mode: Mode::Standard,
                    kind: ArtifactKind::Files,
                    paths
                }))
            );
            assert_eq!(lines, vec!["Hazır"]);
            assert!(parse(&record, true)
                .0
                .finish(false, Some(1), Some(Mode::Standard), 1)
                .is_err());
            assert!(parse("", true)
                .0
                .finish(true, Some(0), Some(Mode::Standard), 0)
                .is_err());
            assert_eq!(
                parse("", true).0.finish(true, Some(0), None, 0).unwrap(),
                Completion::Finished(None)
            );
            assert!(parse(&format!("{record}\n{record}\n"), true)
                .0
                .finish(true, Some(0), Some(Mode::Standard), 0)
                .is_err());
        }

        #[test]
        fn stderr_and_nested_project_logs_cannot_offer_artifacts() {
            let (record, _) = example();
            let fake = json!({"kind":"log", "message":record}).to_string();
            for (line, structured) in [(&record, false), (&fake, true)] {
                let (summary, lines) = parse(line, structured);
                assert_eq!(lines, vec![record.clone()]);
                assert!(summary
                    .finish(true, Some(0), Some(Mode::Standard), 0)
                    .is_err());
            }
        }

        #[test]
        fn paths_and_errors_must_not_be_silently_accepted() {
            for p in [
                "abc.exe",
                r"\\share\file.exe",
                r"\\?\C:\a.exe",
                "//srv/share.exe",
                "a\nb",
            ] {
                let row = json!({"kind":"result","message":"tamam","outputs":[p]}).to_string();
                assert!(parse(&row, true)
                    .0
                    .finish(true, Some(0), Some(Mode::Standard), 0)
                    .is_err());
            }
            let row = json!({"kind":"error","message":"Birden fazla proje bulundu"}).to_string();
            let (error, logs) = parse(&row, true);
            assert_eq!(logs, vec!["Birden fazla proje bulundu"]);
            assert!(error
                .finish(false, Some(1), Some(Mode::Standard), 1)
                .unwrap_err()
                .contains("Ctrl+P"));
        }

        #[test]
        fn very_long_lines_have_bounded_ui_cost_and_no_trusted_suffix() {
            let (record, _) = example();
            let row = format!(
                "{}{record}\n{}",
                "x".repeat(MAX_RECORD as usize),
                "ğ".repeat(MAX_UPDATE)
            );
            let (summary, lines) = parse(&row, true);
            assert!(summary
                .finish(true, Some(0), Some(Mode::Standard), 0)
                .is_err());
            assert_eq!(lines.len(), 2);
            assert!(lines[0].contains("atlandı"));
            assert!(lines[1].len() < MAX_UPDATE + 64);
        }

        #[test]
        fn quick_result_mode_is_verified_and_directory_retained_as_directory() {
            let root = std::env::temp_dir().join("Tezgâh Deneme");
            let data = json!({
                "kind": "result", "message": "Hızlı deneme", "mode": "quick",
                "artifact_type": "application-directory", "outputs": [root]
            })
            .to_string();
            let expected = Artifacts {
                mode: Mode::Quick,
                kind: ArtifactKind::ApplicationDirectory,
                paths: vec![root],
            };
            assert_eq!(
                parse(&data, true)
                    .0
                    .finish(true, Some(0), Some(Mode::Quick), 0),
                Ok(Completion::Finished(Some(expected))),
            );
            assert!(parse(&data, true)
                .0
                .finish(true, Some(0), Some(Mode::Standard), 0)
                .unwrap_err()
                .contains("eşleşmedi"));
            let (standard, _) = example();
            assert!(parse(&standard, true)
                .0
                .finish(true, Some(0), Some(Mode::Quick), 0)
                .is_err());
        }

        #[test]
        fn unknown_mode_missing_artifact_or_multiple_directories_are_not_revealable() {
            let root = std::env::temp_dir().join("Tezgâh Deneme");
            let valid = json!({
                "kind": "result", "message": "Hızlı deneme", "mode": "quick",
                "artifact_type": "application-directory", "outputs": [root]
            });
            for (field, val) in [
                ("mode", json!("other")),
                ("mode", json!(null)),
                ("mode", json!("standard")),
                ("artifact_type", json!(null)),
                ("outputs", json!([root, root.join("diğer")])),
            ] {
                let mut bad = valid.clone();
                bad[field] = val;
                assert!(parse(&bad.to_string(), true)
                    .0
                    .finish(true, Some(0), Some(Mode::Quick), 0)
                    .is_err());
            }
        }

        #[test]
        fn cancellation_requires_the_terminal_record_and_exit_status() {
            let (result, _) = example();
            let end = json!({"kind":"canceled","message":"Derleme durduruldu"}).to_string();
            let data = format!("{result}\n{end}\n{result}\n");
            let (summary, lines) = parse(&data, true);
            assert!(summary.outputs.is_none());
            assert_eq!(
                summary.finish(false, Some(130), Some(Mode::Standard), 130),
                Ok(Completion::Canceled)
            );
            assert!(lines[1].contains("Derleme durduruldu"));
            assert!(lines.iter().all(|line| !line.contains(".exe")));
            assert!(parse(&end, true)
                .0
                .finish(true, Some(0), Some(Mode::Standard), 0)
                .is_err());
            assert!(parse(&end, true)
                .0
                .finish(false, Some(130), None, 130)
                .is_err());
            assert!(parse("", true)
                .0
                .finish(false, Some(130), Some(Mode::Standard), 130)
                .is_err());
            assert!(parse(&end, false)
                .0
                .finish(false, Some(130), Some(Mode::Standard), 130)
                .is_err());
        }

        #[test]
        fn timings_read_structured_milliseconds_only() {
            let short = json!({"kind":"timing","message":"Girdi denetimi","elapsed_ms":73});
            let long =
                json!({"kind":"timing","message":"Paketleme","elapsed_ms":1452,"stage":"pack"});
            let log = json!({"kind":"log","message":short.to_string()});
            let input = format!("{short}\n{long}\n{log}\n");
            let (result, lines) = parse(&input, true);
            assert_eq!(lines[0], "Süre  |  Girdi denetimi: 73 ms");
            assert_eq!(lines[1], "Süre  |  Paketleme: 1,45 sn");
            assert_eq!(lines[2], short.to_string());
            assert!(result
                .finish(true, Some(0), Some(Mode::Standard), 0)
                .is_err());
        }

        #[test]
        fn stop_token_is_isolated_one_shot_and_removed_after_job() {
            let mut first = CancelFile::reserve().unwrap();
            let other = CancelFile::reserve().unwrap();
            let path = first.path.clone();
            let dir = first.dir.clone();
            assert_ne!(first.path, other.path);
            assert!(!path.exists());
            assert!(!first.pending());
            assert!(first.request().is_ok());
            assert!(first.pending());
            assert_eq!(path.metadata().unwrap().len(), 0);
            assert!(!other.path.exists());
            assert!(first.request().is_ok());
            drop(first);
            assert!(!path.exists());
            assert!(!dir.exists());
            assert!(other.dir.is_dir());
        }

        #[test]
        fn only_a_confirmed_build_receives_its_token_argument() {
            let cancel = CancelFile::reserve().unwrap();
            let path = Path::new(r"C:\Benim Projem");
            let args =
                arguments(Job::Build, path, 0, 0, Mode::Standard, true, Some(&cancel)).unwrap();
            let i = args.iter().position(|a| a == "--cancel-file").unwrap();
            assert_eq!(args[i + 1], cancel.path.as_os_str());
            assert!(!cancel.path.exists());
            assert!(
                arguments(Job::Build, path, 0, 0, Mode::Standard, false, Some(&cancel)).is_err()
            );
            for job in [Job::Plan, Job::Doctor] {
                assert!(
                    !arguments(job, path, 0, 0, Mode::Standard, false, Some(&cancel))
                        .unwrap()
                        .iter()
                        .any(|a| a == "--cancel-file")
                );
            }
        }

        #[test]
        fn win32_edit_line_endings_and_nuls_are_normalized() {
            let row = json!({"kind":"log","message":"a\nb\r\nc\rd\0e"}).to_string();
            assert_eq!(parse(&row, true).1, vec!["a\r\nb\r\nc\r\nd�e"]);
        }
    }
}

#[cfg(windows)]
#[allow(non_snake_case)]
mod gui {
    use super::runner::*;
    use std::{
        cell::{Cell, RefCell},
        ffi::c_void,
        mem::zeroed,
        path::{Path, PathBuf},
        ptr::{null, null_mut},
        sync::mpsc::{self, Receiver, TryRecvError},
        thread,
        time::Instant,
    };
    type H = isize;
    type P = *const u16;
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Rect {
        l: i32,
        t: i32,
        r: i32,
        b: i32,
    }
    #[repr(C)]
    struct Wc {
        style: u32,
        proc: unsafe extern "system" fn(H, u32, usize, H) -> H,
        ce: i32,
        we: i32,
        instance: H,
        icon: H,
        cursor: H,
        background: H,
        menu: P,
        name: P,
    }
    #[repr(C)]
    struct Msg {
        h: H,
        m: u32,
        w: usize,
        l: H,
        time: u32,
        x: i32,
        y: i32,
        priv_: u32,
    }
    #[repr(C)]
    struct Paint {
        dc: H,
        erase: i32,
        r: Rect,
        restore: i32,
        inc: i32,
        reserved: [u8; 32],
    }
    #[repr(C)]
    struct Item {
        kind: u32,
        id: u32,
        item_id: u32,
        action: u32,
        state: u32,
        control: H,
        dc: H,
        r: Rect,
        data: usize,
    }
    #[repr(C)]
    struct Browse {
        owner: H,
        root: H,
        display: *mut u16,
        title: P,
        flags: u32,
        callback: H,
        data: H,
        image: i32,
    }
    #[repr(C)]
    struct Open {
        size: u32,
        owner: H,
        instance: H,
        filter: P,
        custom: *mut u16,
        custom_max: u32,
        index: u32,
        file: *mut u16,
        max: u32,
        filetitle: *mut u16,
        title_max: u32,
        dir: P,
        title: P,
        flags: u32,
        offset: u16,
        extension: u16,
        defext: P,
        data: H,
        hook: H,
        template: P,
        reserved: H,
        dwreserved: u32,
        flagsex: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(c: *const Wc) -> u16;
        fn CreateWindowExW(
            ex: u32,
            class: P,
            title: P,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: H,
            menu: H,
            instance: H,
            param: *mut c_void,
        ) -> H;
        fn ShowWindow(h: H, s: i32) -> i32;
        fn UpdateWindow(h: H) -> i32;
        fn GetMessageW(m: *mut Msg, h: H, f: u32, t: u32) -> i32;
        fn TranslateMessage(m: *const Msg) -> i32;
        fn DispatchMessageW(m: *const Msg) -> H;
        fn IsDialogMessageW(h: H, m: *mut Msg) -> i32;
        fn DefWindowProcW(h: H, m: u32, w: usize, l: H) -> H;
        fn PostQuitMessage(code: i32);
        fn LoadCursorW(h: H, id: P) -> H;
        fn LoadIconW(h: H, id: P) -> H;
        fn GetDlgItem(h: H, id: i32) -> H;
        fn GetClientRect(h: H, r: *mut Rect) -> i32;
        fn MoveWindow(h: H, x: i32, y: i32, w: i32, b: i32, redraw: i32) -> i32;
        fn SetWindowTextW(h: H, t: P) -> i32;
        fn GetWindowTextLengthW(h: H) -> i32;
        fn GetWindowTextW(h: H, b: *mut u16, n: i32) -> i32;
        fn SetFocus(h: H) -> H;
        fn GetFocus() -> H;
        fn GetKeyState(key: i32) -> i16;
        fn OpenClipboard(h: H) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(kind: u32) -> H;
        fn CreatePopupMenu() -> H;
        fn DestroyMenu(menu: H) -> i32;
        fn AppendMenuW(menu: H, flags: u32, id: usize, text: P) -> i32;
        fn GetWindowRect(h: H, r: *mut Rect) -> i32;
        fn TrackPopupMenu(
            menu: H,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            h: H,
            r: *const Rect,
        ) -> u32;
        fn EnableWindow(h: H, v: i32) -> i32;
        fn SetTimer(h: H, id: usize, t: u32, cb: H) -> usize;
        fn KillTimer(h: H, id: usize) -> i32;
        fn SendMessageW(h: H, msg: u32, w: usize, l: H) -> H;
        fn MessageBoxW(h: H, text: P, caption: P, flags: u32) -> i32;
        fn BeginPaint(h: H, p: *mut Paint) -> H;
        fn EndPaint(h: H, p: *const Paint) -> i32;
        fn DrawTextW(dc: H, text: P, n: i32, r: *mut Rect, style: u32) -> i32;
        fn DrawFocusRect(dc: H, r: *const Rect) -> i32;
        fn FillRect(dc: H, r: *const Rect, b: H) -> i32;
        fn InvalidateRect(h: H, r: *const Rect, erase: i32) -> i32;
        fn FrameRect(dc: H, r: *const Rect, b: H) -> i32;
        fn SetProcessDPIAware() -> i32;
        fn GetDC(h: H) -> H;
        fn ReleaseDC(h: H, d: H) -> i32;
        fn AdjustWindowRect(r: *mut Rect, style: u32, menu: i32) -> i32;
        fn SystemParametersInfoW(action: u32, n: u32, data: *mut Rect, flags: u32) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(c: u32) -> H;
        fn DeleteObject(h: H) -> i32;
        fn SetBkMode(dc: H, m: i32) -> i32;
        fn SetTextColor(dc: H, c: u32) -> u32;
        fn SetBkColor(dc: H, c: u32) -> u32;
        fn SelectObject(dc: H, o: H) -> H;
        fn CreateFontW(
            height: i32,
            width: i32,
            esc: i32,
            ori: i32,
            weight: i32,
            italic: u32,
            under: u32,
            strike: u32,
            charset: u32,
            out: u32,
            clip: u32,
            quality: u32,
            family: u32,
            name: P,
        ) -> H;
        fn GetDeviceCaps(dc: H, i: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(s: P) -> H;
        fn GlobalSize(handle: H) -> usize;
        fn GlobalLock(handle: H) -> *const u16;
        fn GlobalUnlock(handle: H) -> i32;
    }
    #[link(name = "shell32")]
    extern "system" {
        fn DragAcceptFiles(h: H, enabled: i32);
        fn DragQueryFileW(h: H, i: u32, p: *mut u16, len: u32) -> u32;
        fn DragFinish(h: H);
        fn SHParseDisplayName(path: P, ctx: H, id: *mut H, attr: u32, out: *mut u32) -> i32;
        fn SHOpenFolderAndSelectItems(folder: H, n: u32, items: *const H, flags: u32) -> i32;
        fn SHBrowseForFolderW(info: *mut Browse) -> H;
        fn SHGetPathFromIDListW(item: H, out: *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn OleInitialize(r: H) -> i32;
        fn OleUninitialize();
        fn CoTaskMemFree(p: H);
    }
    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(f: *mut Open) -> i32;
    }

    const PATH: i32 = 101;
    const DIR: i32 = 102;
    const ARCHIVE: i32 = 103;
    const PROFILE: i32 = 104;
    const PLAN: i32 = 105;
    const BUILD: i32 = 106;
    const DOCTOR: i32 = 107;
    const LOG: i32 = 108;
    const PASTE: i32 = 109;
    const REVEAL: i32 = 110;
    const SOURCE_LABEL: i32 = 111;
    const PROFILE_LABEL: i32 = 112;
    const LOG_LABEL: i32 = 113;
    const STATUS_LABEL: i32 = 114;
    const JOBS_LABEL: i32 = 115;
    const JOBS: i32 = 116;
    const STOP: i32 = 117;
    const MODE_LABEL: i32 = 118;
    const MODE: i32 = 119;
    const MODE_HINT: i32 = 120;
    const INK: u32 = 0x292821;
    const MUTED: u32 = 0x696960;
    const TEAL: u32 = 0x655007;
    const PAPER: u32 = 0xf6f7f8;
    const WHITE: u32 = 0xffffff;
    const HAIR: u32 = 0xd5d8d8;
    const COPPER: u32 = 0x286ecb;
    const INVERSE: u32 = 0xeef6ee;
    const DARK: u32 = 0x282620;
    const BUTTONS: [i32; 10] = [
        PATH, PASTE, DIR, ARCHIVE, PROFILE, JOBS, MODE, PLAN, BUILD, DOCTOR,
    ];
    struct Running {
        channel: Receiver<Event>,
        start: Instant,
        job: Job,
        mode: Mode,
        label: &'static str,
        seconds: u64,
        cancel: Option<CancelFile>,
    }
    impl Running {
        fn pending(&self) -> bool {
            self.cancel.as_ref().is_some_and(CancelFile::pending)
        }
    }
    thread_local! {
    static SCALE:Cell<i32>=const{Cell::new(96)};
    static FONTS:Cell<[H;5]>=const{Cell::new([0;5])};
    static BRUSH:Cell<[H;3]>=const{Cell::new([0;3])};
    static TASK:RefCell<Option<Running>>=const{RefCell::new(None)};
    static BUSY:Cell<bool>=const{Cell::new(false)};
    static OUTPUTS:RefCell<Option<Artifacts>>=const{RefCell::new(None)};
    static FAILURE:Cell<bool>=const{Cell::new(false)};
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn dp(n: i32) -> i32 {
        (n * SCALE.with(|x| x.get()) + 48) / 96
    }
    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            l: x,
            t: y,
            r: x + w,
            b: y + h,
        }
    }
    fn busy() -> bool {
        BUSY.with(|b| b.get())
    }
    fn font(k: usize) -> H {
        FONTS.with(|f| f.get()[k])
    }
    unsafe fn set(h: H, t: &str) {
        SetWindowTextW(h, wide(t).as_ptr());
    }
    unsafe fn get(h: H) -> String {
        let mut out = vec![0u16; (GetWindowTextLengthW(h).max(0) + 1) as usize];
        let n = GetWindowTextW(h, out.as_mut_ptr(), out.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&out[..n])
    }
    unsafe fn control(h: H, cls: &str, id: i32, text: &str, style: u32, k: usize) -> H {
        let child = CreateWindowExW(
            0,
            wide(cls).as_ptr(),
            wide(text).as_ptr(),
            0x50010000 | style,
            0,
            0,
            10,
            10,
            h,
            id as H,
            GetModuleHandleW(null()),
            null_mut(),
        );
        if child != 0 {
            SendMessageW(child, 0x30, font(k) as usize, 1);
        }
        child
    }
    unsafe fn label(h: H, id: i32, s: &str, style: u32, k: usize) {
        let child = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(s).as_ptr(),
            0x5000_0000 | 0x200 | 0x4000 | style,
            0,
            0,
            1,
            1,
            h,
            id as H,
            GetModuleHandleW(null()),
            null_mut(),
        );
        SendMessageW(child, 0x30, font(k) as usize, 0);
    }
    unsafe fn popup(h: H, msg: &str) {
        MessageBoxW(h, wide(msg).as_ptr(), wide("Tezgâh").as_ptr(), 0x30);
    }
    unsafe fn status(h: H, msg: String, bad: bool) {
        FAILURE.with(|x| x.set(bad));
        set(GetDlgItem(h, STATUS_LABEL), &msg);
    }
    unsafe fn selected_index(h: H, id: i32) -> usize {
        SendMessageW(GetDlgItem(h, id), 0x147, 0, 0) as usize
    }

    unsafe fn chosen(h: H) -> (Mode, &'static str) {
        let mode = MODES
            .get(selected_index(h, MODE))
            .copied()
            .unwrap_or_default();
        let profile = PROFILES
            .get(selected_index(h, PROFILE))
            .map_or("auto", |p| p.0);
        (mode, profile)
    }
    unsafe fn update_actions(h: H) {
        let (mode, profile) = chosen(h);
        let ready =
            !busy() && mode.supported(profile) && !get(GetDlgItem(h, PATH)).trim().is_empty();
        for id in [PLAN, BUILD] {
            EnableWindow(GetDlgItem(h, id), ready as i32);
        }
        let hint = match (mode, profile) {
            (Mode::Standard, _) => "Normal paketleme. Sonuç, seçili profile göre hazırlanır.",
            (Mode::Quick, "node" | "custom") => "Bu profilde hızlı deneme yok. Standartı seçin.",
            (Mode::Quick, "rust" | "cmake") => "Debug derlemesi. Dağıtım için Standartı seçin.",
            (Mode::Quick, "android") => "Debug APK; standart debug ise ek hız beklemeyin.",
            (Mode::Quick, "python") => "Deneme için uygulama klasörü; tek EXE değil.",
            (Mode::Quick, _) => "Debug veya uygulama klasörü. Dağıtım için değil.",
        };
        set(GetDlgItem(h, MODE_HINT), hint);
        let stop = TASK.with(|t| {
            t.borrow()
                .as_ref()
                .is_some_and(|j| j.cancel.is_some() && !j.pending())
        });
        EnableWindow(GetDlgItem(h, STOP), stop as i32);
        let (show, label) = OUTPUTS.with(|slot| match slot.borrow().as_ref() {
            Some(out) if out.paths.len() > 1 => {
                let prefix = if out.mode == Mode::Quick {
                    "Deneme"
                } else {
                    "Çıktılar"
                };
                (true, format!("{prefix} ({})…", out.paths.len()))
            }
            Some(out) if out.kind == ArtifactKind::ApplicationDirectory => {
                (true, "Deneme klasörü".into())
            }
            Some(out) if out.mode == Mode::Quick => (true, "Denemeyi göster".into()),
            Some(_) => (true, "Çıktıyı göster".into()),
            None => (false, "Çıktıyı göster".into()),
        });
        let button = GetDlgItem(h, REVEAL);
        EnableWindow(button, (!busy() && show) as i32);
        set(button, &label);
    }
    unsafe fn clear_outputs(h: H) {
        OUTPUTS.with(|slot| *slot.borrow_mut() = None);
        update_actions(h);
    }
    unsafe fn log(h: H, msg: &str) {
        let e = GetDlgItem(h, LOG);
        let mut n = GetWindowTextLengthW(e);
        if n > 140000 {
            SendMessageW(e, 0xb1, 0, 65000);
            SendMessageW(e, 0xc2, 0, wide("").as_ptr() as H);
            n = GetWindowTextLengthW(e);
        }
        SendMessageW(e, 0xb1, n as usize, n as H);
        SendMessageW(e, 0xc2, 0, wide(msg).as_ptr() as H);
        SendMessageW(e, 0xb7, 0, 0);
    }
    unsafe fn display_path(h: H, value: &str) {
        if busy() {
            return;
        }
        let path = match source(value) {
            Ok(path) => path,
            Err(e) => {
                popup(h, &e);
                return;
            }
        };
        let path = path.to_string_lossy();
        let e = GetDlgItem(h, PATH);
        set(e, &path);
        SendMessageW(e, 0xb1, path.encode_utf16().count(), -1);
        SendMessageW(e, 0xb7, 0, 0);
        status(h, "Kaynak seçildi".into(), false);
        let (mode, profile) = chosen(h);
        SetFocus(GetDlgItem(
            h,
            if mode.supported(profile) { PLAN } else { MODE },
        ));
    }

    // CF_HDROP from the clipboard is borrowed. Only WM_DROPFILES transfers
    // ownership of the handle and requires DragFinish.
    unsafe fn dropped_path(drop: H) -> Result<String, &'static str> {
        if DragQueryFileW(drop, u32::MAX, null_mut(), 0) != 1 {
            return Err("Tek bir klasör, proje dosyası veya ZIP seçin.");
        }
        let sz = DragQueryFileW(drop, 0, null_mut(), 0);
        if !(1..=32767).contains(&sz) {
            return Err("Dosya yolu okunamadı veya çok uzun.");
        }
        let mut b = vec![0u16; sz as usize + 1];
        if DragQueryFileW(drop, 0, b.as_mut_ptr(), sz + 1) != sz {
            return Err("Dosya yolu okunamadı.");
        }
        String::from_utf16(&b[..sz as usize]).map_err(|_| "Dosya adındaki karakterler okunamadı.")
    }
    unsafe fn on_drop(h: H, drop: H) {
        let path = dropped_path(drop);
        DragFinish(drop);
        if busy() {
            popup(h, "İşlem bitene kadar kaynak değiştirilemez.");
            return;
        }
        match path {
            Ok(p) => display_path(h, &p),
            Err(e) => popup(h, e),
        }
    }
    unsafe fn clipboard_path() -> Result<String, &'static str> {
        let files = GetClipboardData(15); // CF_HDROP
        if files != 0 {
            return dropped_path(files);
        }
        let txt = GetClipboardData(13); // CF_UNICODETEXT
        if txt == 0 {
            return Err("Panoya bir klasör, proje dosyası, ZIP veya tam yol kopyalayın.");
        }
        let len = (GlobalSize(txt) / 2).min(32770);
        let p = GlobalLock(txt);
        if p.is_null() {
            return Err("Pano okunamadı. Yeniden deneyin.");
        }
        let units = std::slice::from_raw_parts(p, len);
        let result = units
            .iter()
            .position(|u| *u == 0)
            .and_then(|n| String::from_utf16(&units[..n]).ok());
        GlobalUnlock(txt);
        result.ok_or("Panodaki yol çok uzun veya okunamadı.")
    }
    unsafe fn paste(h: H) {
        if OpenClipboard(h) == 0 {
            popup(h, "Pano kullanımda. Kısa süre sonra yeniden deneyin.");
            return;
        }
        let value = clipboard_path();
        CloseClipboard();
        match value {
            Ok(p) => display_path(h, &p),
            Err(e) => popup(h, e),
        }
    }

    // Ask Explorer to select a filesystem item by PIDL. Never run the built
    // file, pass its name as a command, or trust a path extracted from a log.
    unsafe fn reveal(h: H) {
        if busy() {
            return;
        }
        let Some(output) = OUTPUTS.with(|slot| slot.borrow().clone()) else {
            return;
        };
        let items = output.paths;
        if items.is_empty() {
            return;
        }
        let path = if items.len() == 1 {
            &items[0]
        } else {
            let menu = CreatePopupMenu();
            if menu == 0 {
                popup(h, "Çıktı listesi açılamadı. Yollar işlem günlüğünde.");
                return;
            }
            for (i, item) in items.iter().enumerate() {
                let name = item.display().to_string().replace('&', "&&");
                AppendMenuW(menu, 0, i + 1, wide(&name).as_ptr());
            }
            let mut r = Rect::default();
            GetWindowRect(GetDlgItem(h, REVEAL), &mut r);
            let choice = TrackPopupMenu(menu, 0x012a, r.r, r.t, 0, h, null());
            DestroyMenu(menu);
            if choice == 0 || choice as usize > items.len() {
                return;
            }
            &items[choice as usize - 1]
        };
        if !(match output.kind {
            ArtifactKind::Files => path.is_file(),
            ArtifactKind::ApplicationDirectory => path.is_dir(),
        }) {
            popup(
                h,
                &format!("Çıktı taşınmış veya silinmiş:\n{}", path.display()),
            );
            return;
        }
        let mut item = 0;
        let parse = SHParseDisplayName(
            wide(&path.to_string_lossy()).as_ptr(),
            0,
            &mut item,
            0,
            null_mut(),
        );
        let opened = parse >= 0 && item != 0 && SHOpenFolderAndSelectItems(item, 0, null(), 0) >= 0;
        if item != 0 {
            CoTaskMemFree(item);
        }
        if !opened {
            popup(
                h,
                &format!("Dosya Gezgini açılamadı. Çıktı yolu:\n{}", path.display()),
            );
        }
    }

    unsafe fn folder(h: H) {
        let mut buf = [0u16; 260];
        let mut display = [0u16; 260];
        let title = wide("Proje kök klasörünü seçin");
        let mut info = Browse {
            owner: h,
            root: 0,
            display: display.as_mut_ptr(),
            title: title.as_ptr(),
            flags: 0x51,
            callback: 0,
            data: 0,
            image: 0,
        };
        let pid = SHBrowseForFolderW(&mut info);
        if pid != 0 {
            let ok = SHGetPathFromIDListW(pid, buf.as_mut_ptr());
            CoTaskMemFree(pid);
            if ok != 0 {
                display_path(
                    h,
                    &String::from_utf16_lossy(
                        &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
                    ),
                )
            } else {
                popup(h, "Klasör okunamadı. Yolu doğrudan metin alanına girin.")
            }
        }
    }
    unsafe fn archive(h: H) {
        let mut buf = vec![0u16; 32768];
        let filter = wide(concat!(
            "Proje dosyaları ve ZIP\0*.zip;tezgah.json;Cargo.toml;pyproject.toml;",
            "package.json;settings.gradle;settings.gradle.kts;gradlew;gradlew.bat;CMakeLists.txt\0",
            "ZIP dosyaları (*.zip)\0*.zip\0"
        ));
        let title = wide("Proje dosyası veya ZIP seçin");
        let mut of: Open = zeroed();
        of.size = std::mem::size_of::<Open>() as u32;
        of.owner = h;
        of.file = buf.as_mut_ptr();
        of.max = buf.len() as u32;
        of.filter = filter.as_ptr();
        of.title = title.as_ptr();
        of.index = 1;
        of.flags = 0x0008180c;
        if GetOpenFileNameW(&mut of) != 0 {
            display_path(
                h,
                &String::from_utf16_lossy(
                    &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
                ),
            )
        }
    }
    unsafe fn begin(h: H, job: Job) {
        if busy() {
            return;
        }
        let raw = get(GetDlgItem(h, PATH));
        let selected = if job == Job::Doctor {
            PathBuf::new()
        } else {
            match source(&raw) {
                Ok(path) => {
                    if path != Path::new(&raw) {
                        set(GetDlgItem(h, PATH), &path.to_string_lossy());
                    }
                    path
                }
                Err(error) => {
                    popup(h, &error);
                    SetFocus(GetDlgItem(h, PATH));
                    return;
                }
            }
        };
        let profile = selected_index(h, PROFILE);
        let jobs = selected_index(h, JOBS);
        let (mode, profile_key) = chosen(h);
        if job != Job::Doctor && !mode.supported(profile_key) {
            popup(
                h,
                "Bu profil hızlı denemeyi desteklemiyor. Standart derlemeyi seçin.",
            );
            SetFocus(GetDlgItem(h, MODE));
            return;
        }
        let trusted = if job == Job::Build {
            let Some((_, label)) = PROFILES.get(profile) else {
                popup(h, "Önce hedef profilini seçin.");
                return;
            };
            let Some(workers) = WORKERS.get(jobs) else {
                popup(h, "Önce paralel iş sayısını seçin.");
                return;
            };
            let build_label = mode.label();
            let note = if mode == Mode::Quick {
                " (dağıtım için değil)"
            } else {
                ""
            };
            let q = format!("Proje betikleri Windows hesabınızla kod çalıştırabilir ve internetten bağımlılık indirebilir.\n\nKaynak: {}\nProfil: {label}\nDerleme türü: {build_label}{note}\nParalel iş: {workers}\n\nBu kaynağa güveniyor ve derlemeyi başlatmak istiyor musunuz?",selected.display());
            if MessageBoxW(
                h,
                wide(&q).as_ptr(),
                wide("Tezgâh  •  Derlemeyi onayla").as_ptr(),
                0x134,
            ) != 6
            {
                return;
            }
            true
        } else {
            false
        };
        let cancel = if job == Job::Build {
            match CancelFile::reserve() {
                Ok(cancel) => Some(cancel),
                Err(e) => {
                    popup(h, &format!("Durdurma denetimi kurulamadı: {e}. Windows geçici klasörünün erişimini denetleyin."));
                    return;
                }
            }
        } else {
            None
        };
        let args = match arguments(
            job,
            &selected,
            profile,
            jobs,
            mode,
            trusted,
            cancel.as_ref(),
        ) {
            Ok(v) => v,
            Err(e) => {
                popup(h, &e);
                return;
            }
        };
        let exe = match std::env::current_exe() {
            Ok(v) => v.with_file_name("tezgah.exe"),
            Err(_) => {
                popup(h, "Kurulum klasörü bulunamadı.");
                return;
            }
        };
        if !exe.is_file() {
            popup(h,"tezgah.exe bulunamadı. Masaüstü uygulamasıyla komut satırı aracı aynı klasörde olmalı.");
            return;
        }
        let (tx, rx) = mpsc::sync_channel(128);
        let name = match (job, mode) {
            (Job::Build, Mode::Quick) => "Deneme derleniyor",
            (Job::Build, _) => "Derleniyor",
            (Job::Plan, Mode::Quick) => "Deneme planı hazırlanıyor",
            (Job::Plan, _) => "Proje inceleniyor",
            (Job::Doctor, _) => "Araçlar denetleniyor",
        };
        if SetTimer(h, 1, 80, 0) == 0 {
            popup(h, "İşlem zamanlayıcısı başlatılamadı.");
            return;
        }
        BUSY.with(|v| v.set(true));
        TASK.with(|v| {
            *v.borrow_mut() = Some(Running {
                channel: rx,
                start: Instant::now(),
                job,
                mode,
                label: name,
                seconds: 0,
                cancel,
            })
        });
        SetFocus(GetDlgItem(h, LOG));
        clear_outputs(h);
        for id in BUTTONS {
            EnableWindow(GetDlgItem(h, id), 0);
        }
        status(h, name.to_owned(), false);
        set(GetDlgItem(h, LOG), &format!("{name}…\r\n"));
        let _ = thread::Builder::new()
            .name("tezgah-cikti".into())
            .spawn(move || {
                let result = execute(exe, args, tx.clone());
                let _ = tx.send(Event::Done(result));
            });
    }
    unsafe fn stop(h: H) {
        // The pending state is only set when the signal file is written.
        // Leave it set until the child confirms its actual terminal status.
        let outcome = TASK.with(|t| {
            let mut t = t.borrow_mut();
            let cancel = t.as_mut()?.cancel.as_mut()?;
            if cancel.pending() {
                return None;
            }
            Some(cancel.request())
        });
        match outcome {
            Some(Ok(())) => {
                if GetFocus() == GetDlgItem(h, STOP) {
                    SetFocus(GetDlgItem(h, LOG));
                }
                update_actions(h);
                log(
                    h,
                    "\r\nDurdurma isteği gönderildi; çalışan adımın sonlanması bekleniyor.\r\n",
                );
                status(h, "Durduruluyor…".into(), false);
            }
            Some(Err(e)) => popup(
                h,
                &format!("Durdurma isteği yazılamadı: {e}. İşlem hâlâ sürüyor."),
            ),
            None => {}
        }
    }
    unsafe fn tick(h: H) {
        let mut chunk = String::new();
        let mut done = None;
        let mut elapsed = None;
        TASK.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(job) = slot.as_mut() {
                let seconds = job.start.elapsed().as_secs();
                if seconds != job.seconds {
                    job.seconds = seconds;
                    elapsed = Some(format!(
                        "{}   /   {:02}:{:02}",
                        if job.pending() {
                            "Durduruluyor"
                        } else {
                            job.label
                        },
                        seconds / 60,
                        seconds % 60
                    ));
                }
                for _ in 0..80 {
                    let result = match job.channel.try_recv() {
                        Err(TryRecvError::Empty) => break,
                        Ok(Event::Output(line)) => {
                            chunk.push_str(&line);
                            chunk.push_str("\r\n");
                            if chunk.len() > 49152 {
                                break;
                            }
                            continue;
                        }
                        Ok(Event::Done(v)) => v,
                        Err(TryRecvError::Disconnected) => {
                            Err("Çalışan süreçten sonuç alınamadı.".into())
                        }
                    };
                    done = Some((
                        result,
                        job.start.elapsed().as_secs_f32(),
                        job.job,
                        job.mode,
                        job.pending(),
                    ));
                    break;
                }
            }
        });
        if !chunk.is_empty() {
            log(h, &chunk)
        }
        if let Some(msg) = elapsed {
            status(h, msg, false)
        }
        if let Some((res, sec, job, mode, pending)) = done {
            KillTimer(h, 1);
            TASK.with(|v| *v.borrow_mut() = None);
            BUSY.with(|v| v.set(false));
            for id in BUTTONS {
                EnableWindow(GetDlgItem(h, id), 1);
            }
            let (name, bad, focus) = match res {
                Ok(Completion::Finished(Some(out))) => {
                    if pending {
                        log(h, "\r\nDerleme durdurma isteğinden önce tamamlandı.\r\n");
                    }
                    let kind = if out.kind == ArtifactKind::ApplicationDirectory {
                        "Uygulama klasörü"
                    } else {
                        "Çıktı"
                    };
                    for item in &out.paths {
                        log(h, &format!("{kind}: {}\r\n", item.display()));
                    }
                    let quick = out.mode == Mode::Quick;
                    let title = if quick {
                        let note = if out.kind == ArtifactKind::ApplicationDirectory {
                            "Deneme klasörünü bütün olarak tutun. Tek EXE üretilmedi. Dağıtım için Standartı seçin."
                        } else {
                            "Bu çıktı deneme içindir, dağıtım için Standart derlemeyi seçin."
                        };
                        log(h, &format!("\r\nHIZLI DENEME  |  {note}\r\n"));
                        "Hızlı deneme hazır"
                    } else {
                        "Derleme tamamlandı"
                    };
                    OUTPUTS.with(|slot| *slot.borrow_mut() = Some(out));
                    (title, false, REVEAL)
                }
                Ok(Completion::Finished(None)) => match job {
                    Job::Plan if mode == Mode::Quick => ("Deneme planı hazır", false, BUILD),
                    Job::Plan => ("Plan hazır", false, BUILD),
                    Job::Doctor => ("Denetim tamamlandı", false, DOCTOR),
                    Job::Build => ("Çıktı doğrulanmadı", true, PLAN),
                },
                Ok(Completion::Canceled) => {
                    clear_outputs(h);
                    log(h, "\r\nBu çalıştırma için yeni çıktı yayımlanmadı.\r\n");
                    ("Derleme durduruldu", false, BUILD)
                }
                Err(e) => {
                    log(h, &format!("\r\n{e}\r\n"));
                    (
                        "İşlem başarısız",
                        true,
                        if job == Job::Doctor { DOCTOR } else { PLAN },
                    )
                }
            };
            update_actions(h);
            status(h, format!("{name}   /   {sec:.2} sn"), bad);
            SetFocus(GetDlgItem(h, focus));
        }
    }
    unsafe fn box_fill(dc: H, r: Rect, c: u32) {
        let b = CreateSolidBrush(c);
        FillRect(dc, &r, b);
        DeleteObject(b);
    }
    unsafe fn border(dc: H, r: Rect, c: u32) {
        let b = CreateSolidBrush(c);
        FrameRect(dc, &r, b);
        DeleteObject(b);
    }
    unsafe fn text(dc: H, k: usize, c: u32, mut r: Rect, t: &str, align: u32) {
        let old = SelectObject(dc, font(k));
        SetBkMode(dc, 1);
        SetTextColor(dc, c);
        DrawTextW(
            dc,
            wide(t).as_ptr(),
            -1,
            &mut r,
            align | 0x24 | 0x800 | 0x8000,
        );
        SelectObject(dc, old);
    }
    unsafe fn draw_button(it: &Item) {
        let w = it.r.r - it.r.l;
        let h = it.r.b - it.r.t;
        let pressed = it.state & 1 != 0;
        let off = it.state & 4 != 0;
        let prime = it.id == BUILD as u32;
        let color = if off {
            0xeaecec
        } else if prime {
            if pressed {
                0x463b03
            } else {
                TEAL
            }
        } else if pressed {
            0xe1e7e3
        } else {
            WHITE
        };
        box_fill(it.dc, it.r, color);
        if !prime || off {
            border(it.dc, it.r, HAIR);
        }
        let mut label = get(it.control);
        label.retain(|x| x != '&');
        text(
            it.dc,
            1,
            if off {
                MUTED
            } else if prime {
                WHITE
            } else {
                INK
            },
            rect(dp(3), if pressed { dp(1) } else { 0 }, w - dp(6), h),
            &label,
            1,
        );
        if it.state & 0x10 != 0 && it.state & 0x200 == 0 {
            DrawFocusRect(it.dc, &rect(dp(3), dp(3), w - dp(6), h - dp(6)));
        }
    }
    unsafe fn layout(h: H) {
        let mut rc = Rect::default();
        GetClientRect(h, &mut rc);
        let w = rc.r;
        let b = rc.b;
        let place = |id: i32, x: i32, y: i32, width: i32, height: i32| {
            MoveWindow(GetDlgItem(h, id), x, dp(y), width.max(1), height.max(1), 1);
        };
        place(DOCTOR, w - dp(164), 24, dp(136), dp(34));
        place(SOURCE_LABEL, dp(49), 87, w - dp(98), dp(34));
        place(PATH, dp(57), 137, w - dp(432), dp(25));
        place(PASTE, w - dp(352), 132, dp(86), dp(35));
        place(DIR, w - dp(259), 132, dp(95), dp(35));
        place(ARCHIVE, w - dp(157), 132, dp(109), dp(35));
        let profile_width = (w - dp(439)).clamp(dp(184), dp(334));
        let modes_x = dp(203) + profile_width;
        place(PROFILE_LABEL, dp(29), 190, profile_width, dp(22));
        place(PROFILE, dp(29), 218, profile_width, dp(245));
        place(JOBS_LABEL, dp(45) + profile_width, 190, dp(142), dp(22));
        place(JOBS, dp(45) + profile_width, 218, dp(142), dp(145));
        place(MODE_LABEL, modes_x, 190, dp(174), dp(22));
        place(MODE, modes_x, 218, dp(174), dp(125));
        place(MODE_HINT, dp(29), 255, w - dp(335), dp(42));
        place(PLAN, w - dp(286), 257, dp(109), dp(39));
        place(BUILD, w - dp(165), 257, dp(137), dp(39));
        place(LOG_LABEL, dp(28), 305, dp(160), dp(30));
        place(STATUS_LABEL, dp(190), 305, w - dp(218), dp(30));
        place(LOG, dp(43), 350, w - dp(86), b - dp(418));
        let footer = (b * 96 / SCALE.with(|x| x.get())) - 46;
        place(STOP, w - dp(294), footer, dp(94), dp(36));
        place(REVEAL, w - dp(190), footer, dp(162), dp(36));
        InvalidateRect(h, null(), 0);
    }
    unsafe fn paint(h: H) {
        let mut p: Paint = zeroed();
        let dc = BeginPaint(h, &mut p);
        let mut rc = Rect::default();
        GetClientRect(h, &mut rc);
        let w = rc.r;
        let b = rc.b;
        box_fill(dc, rc, PAPER);
        for i in 0..3 {
            box_fill(
                dc,
                rect(dp(28 + 9 * i), dp(28 + 5 * i), dp(7), dp(26 - 5 * i)),
                if i == 2 { COPPER } else { TEAL },
            );
        }
        text(
            dc,
            2,
            INK,
            rect(dp(63), dp(17), dp(134), dp(44)),
            "Tezgâh",
            0,
        );
        box_fill(dc, rect(dp(185), dp(30), 1, dp(22)), HAIR);
        text(
            dc,
            0,
            MUTED,
            rect(dp(201), dp(25), w - dp(383), dp(31)),
            "Derleme ve paketleme",
            0,
        );
        let drop = rect(dp(28), dp(79), w - dp(56), dp(107));
        box_fill(dc, drop, WHITE);
        border(dc, drop, HAIR);
        box_fill(dc, rect(dp(28), dp(79), dp(4), dp(107)), TEAL);
        border(dc, rect(dp(48), dp(132), w - dp(415), dp(35)), HAIR);
        box_fill(
            dc,
            rect(dp(28), dp(338), w - dp(56), (b - dp(394)).max(1)),
            DARK,
        );
        text(
            dc,
            0,
            MUTED,
            rect(dp(29), b - dp(46), w - dp(331), dp(36)),
            "Ctrl+P   Plan   ·   F5   Derle   ·   F8   Durdur",
            0,
        );
        EndPaint(h, &p);
    }
    unsafe extern "system" fn wnd(h: H, m: u32, w: usize, l: H) -> H {
        match m {
            1 => {
                label(
                    h,
                    SOURCE_LABEL,
                    "Ka&ynak   /   Klasör, proje dosyası veya ZIP sürükleyin",
                    0,
                    1,
                );
                let e = control(h, "EDIT", PATH, "", 0x80, 0);
                SendMessageW(e, 0xc5, 32767, 0);
                SendMessageW(e, 0x1501, 0, wide("Klasör veya arşiv yolu").as_ptr() as H);
                control(h, "BUTTON", PASTE, "Yapış&tır", 0xb, 1);
                control(h, "BUTTON", DIR, "&Klasör seç", 0xb, 1);
                control(h, "BUTTON", ARCHIVE, "Dosya / &ZIP", 0xb, 1);
                label(h, PROFILE_LABEL, "HEDEF P&ROFİLİ", 0, 4);
                let combo = control(h, "COMBOBOX", PROFILE, "", 0x203, 0);
                for (_, p) in PROFILES {
                    SendMessageW(combo, 0x143, 0, wide(p).as_ptr() as H);
                }
                SendMessageW(combo, 0x151, usize::MAX, dp(26) as H);
                SendMessageW(combo, 0x14e, 0, 0);
                SendMessageW(combo, 0x160, dp(240) as usize, 0);
                label(h, JOBS_LABEL, "PARALEL İ&Ş", 0, 4);
                let jobs = control(h, "COMBOBOX", JOBS, "", 0x203, 0);
                for value in WORKERS {
                    SendMessageW(jobs, 0x143, 0, wide(value).as_ptr() as H);
                }
                SendMessageW(jobs, 0x151, usize::MAX, dp(26) as H);
                SendMessageW(jobs, 0x14e, 0, 0);
                label(h, MODE_LABEL, "DERLEME T&ÜRÜ", 0, 4);
                let mode = control(h, "COMBOBOX", MODE, "", 0x203, 0);
                for value in MODES {
                    SendMessageW(mode, 0x143, 0, wide(value.label()).as_ptr() as H);
                }
                SendMessageW(mode, 0x151, usize::MAX, dp(26) as H);
                SendMessageW(mode, 0x14e, 0, 0);
                label(h, MODE_HINT, "", 0x4000, 4);
                control(h, "BUTTON", PLAN, "&Planı gör", 0xb, 1);
                control(h, "BUTTON", BUILD, "&Derle", 0xb, 1);
                control(h, "BUTTON", DOCTOR, "&Araçları denetle", 0xb, 1);
                label(h, STATUS_LABEL, "Hazır", 2 | 0x80, 1);
                label(h, LOG_LABEL, "İŞLEM &GÜNLÜĞÜ", 0, 4);
                let out = control(h, "EDIT", LOG,
                    "Dosya Gezgini’nden kopyalayıp Ctrl+V ile yapıştırın veya buraya sürükleyin.\r\n\r\nPlanı gör   Proje kodunu çalıştırmadan komutları inceler.\r\nDerle       Onayınızdan sonra projeyi çalıştırıp paketler.\r\nDurdur      Yalnızca bu penceredeki derlemeyi durdurur.\r\nParalel iş  Cargo, CMake ve Gradle için işçi sayısını belirler.\r\n\r\nYalnızca güvendiğiniz kaynakları derleyin.",
                    0x00200844, 3);
                control(h, "BUTTON", STOP, "D&urdur", 0xb, 1);
                control(h, "BUTTON", REVEAL, "Çıktıyı göster", 0xb, 1);
                SendMessageW(out, 0xc5, 400000, 0);
                if (PATH..=MODE_HINT).any(|id| GetDlgItem(h, id) == 0) {
                    return -1;
                }
                update_actions(h);
                DragAcceptFiles(h, 1);
                layout(h);
                0
            }
            5 => {
                if w != 1 {
                    layout(h)
                }
                0
            }
            0x24 => {
                // MINMAXINFO's fourth POINT
                let a = l as *mut i32;
                *a.add(6) = dp(676);
                *a.add(7) = dp(542);
                0
            }
            0x14 => 1,
            0xf => {
                paint(h);
                0
            }
            0x2b => {
                if l != 0 {
                    draw_button(&*(l as *const Item));
                    1
                } else {
                    0
                }
            }
            0x133 | 0x138 => {
                let (idx, bg, ink) = if l == GetDlgItem(h, LOG) {
                    (2, DARK, INVERSE)
                } else if l == GetDlgItem(h, STATUS_LABEL) {
                    let col = if FAILURE.with(|x| x.get()) {
                        0x2f349c
                    } else if busy() {
                        0x225ca3
                    } else {
                        TEAL
                    };
                    (0, PAPER, col)
                } else if l == GetDlgItem(h, LOG_LABEL)
                    || l == GetDlgItem(h, PROFILE_LABEL)
                    || l == GetDlgItem(h, JOBS_LABEL)
                    || l == GetDlgItem(h, MODE_LABEL)
                    || l == GetDlgItem(h, MODE_HINT)
                {
                    (0, PAPER, MUTED)
                } else {
                    (1, WHITE, INK)
                };
                SetBkColor(w as H, bg);
                SetTextColor(w as H, ink);
                BRUSH.with(|b| b.get()[idx])
            }
            0x233 => {
                on_drop(h, w as H);
                0
            }
            0x111 => {
                let id = (w & 0xffff) as i32;
                if w >> 16 == 0 && id == STOP {
                    stop(h);
                } else if w >> 16 == 0 && !busy() {
                    match id {
                        DIR => folder(h),
                        PASTE => paste(h),
                        REVEAL => reveal(h),
                        ARCHIVE => archive(h),
                        DOCTOR => begin(h, Job::Doctor),
                        PLAN => begin(h, Job::Plan),
                        BUILD => begin(h, Job::Build),
                        _ => (),
                    }
                } else if !busy()
                    && (id == PATH && (w >> 16) == 0x300
                        || matches!(id, PROFILE | JOBS | MODE) && (w >> 16) == 1)
                {
                    clear_outputs(h);
                    set(
                        GetDlgItem(h, LOG),
                        "Planı görmek için Ctrl+P, derlemeyi başlatmak için F5.\r\nHızlı deneme: Rust/CMake debug, Python uygulama klasörü, Android debug APK.\r\nYalnızca güvendiğiniz kaynakları onaylayın.",
                    );
                    status(h, "Hazır".into(), false);
                }
                0
            }
            0x113 => {
                if w == 1 {
                    tick(h)
                }
                0
            }
            0x10 if busy() => {
                let can_stop = TASK.with(|t| {
                    t.borrow()
                        .as_ref()
                        .is_some_and(|j| j.cancel.is_some() && !j.pending())
                });
                popup(
                    h,
                    if can_stop {
                        "Derleme sürüyor. Çıkmadan önce Durdur’a basın veya bitmesini bekleyin."
                    } else {
                        "İşlem sürüyor. Çıkmadan önce bitmesini bekleyin."
                    },
                );
                0
            }
            2 => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
    unsafe fn shortcut(h: H, msg: &Msg) -> bool {
        if msg.m != 0x100 || GetKeyState(0x12) < 0 {
            return false;
        }
        let focus = GetFocus();
        let ctrl = GetKeyState(0x11) < 0;
        let shift = GetKeyState(0x10) < 0;
        let path = GetDlgItem(h, PATH);
        let combo = GetDlgItem(h, PROFILE);
        let jobs = GetDlgItem(h, JOBS);
        let mode = GetDlgItem(h, MODE);
        if ctrl && msg.w == 0x41 && (focus == path || focus == GetDlgItem(h, LOG)) {
            SendMessageW(focus, 0xb1, 0, -1);
            return true;
        }
        if busy() {
            let cancel_click =
                (msg.w == 0x77 && !ctrl) || (msg.w == 0x0d && focus == GetDlgItem(h, STOP));
            if cancel_click && (msg.l & (1 << 30)) == 0 {
                stop(h);
                return true;
            }
            return false;
        }
        if (msg.l & (1 << 30)) != 0
            || SendMessageW(combo, 0x157, 0, 0) != 0
            || SendMessageW(jobs, 0x157, 0, 0) != 0
            || SendMessageW(mode, 0x157, 0, 0) != 0
        {
            return false;
        }
        match (ctrl, msg.w) {
            (true, 0x4c) => {
                SetFocus(path);
                SendMessageW(path, 0xb1, 0, -1);
            }
            (true, 0x56) => paste(h),
            (true, 0x4f) if shift => archive(h),
            (true, 0x4f) => folder(h),
            (true, 0x50) => begin(h, Job::Plan),
            (true, 0x45) => reveal(h),
            (false, 0x74) => begin(h, Job::Build),
            (false, 0x0d) if focus == path || focus == combo || focus == jobs || focus == mode => {
                begin(h, Job::Plan)
            }
            (false, 0x0d) => {
                if [PASTE, DIR, ARCHIVE, PLAN, BUILD, DOCTOR, REVEAL]
                    .iter()
                    .any(|id| GetDlgItem(h, *id) == focus)
                {
                    SendMessageW(focus, 0xf5, 0, 0);
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }
    pub unsafe fn run() {
        SetProcessDPIAware();
        let ole = OleInitialize(0) >= 0;
        let dc = GetDC(0);
        if dc != 0 {
            let dpi = GetDeviceCaps(dc, 90);
            if dpi >= 72 {
                SCALE.with(|x| x.set(dpi))
            }
            ReleaseDC(0, dc);
        }
        let mk = |family: &str, height: i32, weight: i32| {
            CreateFontW(
                -dp(height),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide(family).as_ptr(),
            )
        };
        FONTS.with(|f| {
            f.set([
                mk("Segoe UI", 16, 400),
                mk("Segoe UI", 16, 600),
                mk("Segoe UI", 30, 700),
                mk("Consolas", 16, 400),
                mk("Segoe UI", 13, 600),
            ])
        });
        BRUSH.with(|b| {
            b.set([
                CreateSolidBrush(PAPER),
                CreateSolidBrush(WHITE),
                CreateSolidBrush(DARK),
            ])
        });
        let instance = GetModuleHandleW(null());
        let name = wide("TezgahNative01");
        let mut app_icon = LoadIconW(instance, 1usize as P);
        if app_icon == 0 {
            app_icon = LoadIconW(0, 32512usize as P)
        }
        let class = Wc {
            style: 3,
            proc: wnd,
            ce: 0,
            we: 0,
            instance,
            icon: app_icon,
            cursor: LoadCursorW(0, 32512usize as P),
            background: BRUSH.with(|b| b.get()[0]),
            menu: null(),
            name: name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            popup(0, "Pencere sınıfı kaydedilemedi.");
            return;
        }
        let style = 0x02cf0000;
        let mut bounds = rect(0, 0, dp(868), dp(645));
        AdjustWindowRect(&mut bounds, style, 0);
        let mut work = Rect::default();
        if SystemParametersInfoW(48, 0, &mut work, 0) == 0 {
            work = rect(0, 0, dp(1100), dp(760));
        }
        let ww = (bounds.r - bounds.l).min(work.r - work.l);
        let hh = (bounds.b - bounds.t).min(work.b - work.t);
        let h = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("Tezgâh  |  Derleme ve paketleme").as_ptr(),
            style,
            work.l + (work.r - work.l - ww) / 2,
            work.t + (work.b - work.t - hh) / 2,
            ww,
            hh,
            0,
            0,
            instance,
            null_mut(),
        );
        if h == 0 {
            popup(0, "Masaüstü penceresi oluşturulamadı.");
            return;
        }
        ShowWindow(h, 5);
        UpdateWindow(h);
        SetFocus(GetDlgItem(h, PATH));
        let mut msg: Msg = zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            if !shortcut(h, &msg) && IsDialogMessageW(h, &mut msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for f in FONTS.with(|v| v.get()) {
            DeleteObject(f);
        }
        for b in BRUSH.with(|v| v.get()) {
            DeleteObject(b);
        }
        if ole {
            OleUninitialize();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::runner::*;
    use std::{path::Path, sync::mpsc::sync_channel};
    #[test]
    fn trust_only_for_confirmed_build() {
        let dir = Path::new("D:\\Mavi Proje\\Ödev & iş.zip");
        assert!(arguments(Job::Build, dir, 0, 0, Mode::Standard, false, None).is_err());
        assert!(arguments(Job::Plan, dir, 100, 0, Mode::Standard, false, None).is_err());
        for p in 0..PROFILES.len() {
            let a = arguments(Job::Build, dir, p, 0, Mode::Standard, true, None).unwrap();
            assert_eq!(a[2], dir.as_os_str());
            assert_eq!(a[4], PROFILES[p].0);
            assert_eq!(&a[6..], ["--mode", "standard", "--json"]);
            assert_eq!(a[5], "--trusted");
            assert!(
                !arguments(Job::Plan, dir, p, 0, Mode::Standard, false, None)
                    .unwrap()
                    .iter()
                    .any(|s| s == "--trusted")
            );
        }
        assert_eq!(
            arguments(
                Job::Doctor,
                Path::new(""),
                0,
                0,
                Mode::Standard,
                false,
                None
            )
            .unwrap()
            .len(),
            2
        );
    }
    #[test]
    fn build_modes_remain_explicit_and_unsupported_profiles_never_silently_fall_back() {
        let project = Path::new(r"C:\Benim Projem");
        assert_eq!(MODES[0], Mode::Standard);
        assert_eq!(MODES[1].label(), "Hızlı deneme");
        for (profile, (key, _)) in PROFILES.iter().enumerate() {
            for mode in MODES {
                for job in [Job::Plan, Job::Build] {
                    let result = arguments(job, project, profile, 0, mode, true, None);
                    if mode == Mode::Quick && matches!(*key, "node" | "custom") {
                        assert!(result.is_err());
                    } else {
                        let args = result.unwrap();
                        let i = args.iter().position(|x| x == "--mode").unwrap();
                        assert_eq!(args[i + 1], mode.cli());
                    }
                }
            }
        }
        assert_eq!(
            arguments(Job::Doctor, project, 0, 0, Mode::Quick, false, None).unwrap(),
            ["doctor", "--json"]
        );
    }

    #[test]
    fn parallelism_is_explicit_and_never_added_to_doctor() {
        let dir = Path::new("D:\\Proje");
        for job in [Job::Plan, Job::Build] {
            assert!(!arguments(job, dir, 0, 0, Mode::Standard, true, None)
                .unwrap()
                .iter()
                .any(|arg| arg == "--jobs"));
            assert!(arguments(job, dir, 0, WORKERS.len(), Mode::Standard, true, None).is_err());
            for workers in [1, 2] {
                let a = arguments(job, dir, 0, workers, Mode::Standard, true, None).unwrap();
                let i = a.iter().position(|arg| arg == "--jobs").unwrap();
                assert_eq!(a[i + 1].to_str().unwrap(), workers.to_string());
            }
        }
        let args = arguments(Job::Doctor, dir, 0, 2, Mode::Standard, true, None).unwrap();
        assert_eq!(args, ["doctor", "--json"]);
    }
    #[test]
    fn quoted_manifest_selects_its_project_and_never_executes_a_file() {
        let dir = std::env::temp_dir().join(format!("Tezgâh UI & proje {}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(source(&dir.to_string_lossy()).unwrap(), dir);
        for name in [
            "Cargo.toml",
            "CMakeLists.txt",
            "package.json",
            "tezgah.json",
            "settings.gradle.kts",
            "pyproject.toml",
            "gradlew.bat",
            "Ödev.ZIP",
            "program.exe",
            "unrelated.py",
        ] {
            let file = dir.join(name);
            std::fs::write(&file, b"").unwrap();
            let raw = format!("  \"{}\"\r\n", file.display());
            let parsed = source(&raw);
            match name {
                "Ödev.ZIP" => assert_eq!(parsed.unwrap(), file),
                "program.exe" | "unrelated.py" => assert!(parsed.is_err()),
                _ => assert_eq!(parsed.unwrap(), dir),
            }
            std::fs::remove_file(file).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn malformed_or_nonlocal_inputs_are_rejected_before_use() {
        for src in [
            "",
            "\"\"",
            "\"truncated",
            "abc.zip",
            "a\nb",
            r"\\server\share\project",
            r"\\?\C:\test.zip",
            "C:\\p\u{202e}x.zip",
        ] {
            assert!(source(src).is_err());
        }
        assert!(PROFILES.iter().any(|(key, _)| *key == "cmake"));
    }

    #[test]
    fn missing_cli_reports_failure() {
        let (tx, _rx) = sync_channel(4);
        assert!(execute(
            "definitely-not-an-installed-program-314159".into(),
            vec![],
            tx
        )
        .is_err());
    }
    #[cfg(unix)]
    #[test]
    fn literal_argument_and_exit_code() {
        let (tx, rx) = sync_channel(8);
        let marker = "A & $HOME | weird Turkish üĞ.zip";
        execute(
            "/usr/bin/printf".into(),
            vec!["%s".into(), marker.into()],
            tx.clone(),
        )
        .unwrap();
        match rx.recv().unwrap() {
            Event::Output(s) => assert_eq!(s, marker),
            _ => panic!(),
        }
        let result = execute("/usr/bin/false".into(), vec![], tx);
        assert!(matches!(Event::Done(result), Event::Done(Err(_))));
    }
}
