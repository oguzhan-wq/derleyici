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

    // Fit the minimum window into the actual work area, even on 720p
    // displays with Windows text scaling. The taskbar must not hide Stop.
    pub const MIN_WINDOW: (i32, i32) = (676, 542);
    pub fn fit_dpi(dpi: i32, width: i32, height: i32) -> i32 {
        dpi.min(width.saturating_mul(96) / MIN_WINDOW.0)
            .min(height.saturating_mul(96) / MIN_WINDOW.1)
            .clamp(72, 768)
    }
    pub const PROFILES: [(&str, &str); 8] = [
        ("auto", "Otomatik algıla"),
        ("rust", "Rust  /  Cargo"),
        ("python", "Python  /  PyInstaller"),
        ("node", "Node.js  /  SEA"),
        ("android", "Android  /  APK"),
        ("cmake", "C ve C++  /  CMake"),
        ("custom", "Özel  /  tezgah.json"),
        ("go", "Go  /  go build"),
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
        "go.mod",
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
    fn unquote(raw: &str) -> &str {
        let value = raw.trim();
        value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value)
    }
    // EN_CHANGE runs on every keystroke. Don't touch the filesystem just
    // to update a control: source() and the CLI check the real input later.
    pub fn zip_candidate(raw: &str, profile: &str) -> bool {
        let path = Path::new(unquote(raw));
        matches!(profile, "auto" | "python")
            && local_path(path)
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    }
    pub fn source(raw: &str) -> Result<PathBuf, String> {
        let value = unquote(raw);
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
            self == Self::Standard || !matches!(profile, "node" | "custom" | "go")
        }
        pub fn supports_fast_python_compression(self, profile: &str) -> bool {
            self == Self::Standard && profile == "python"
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
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum OutputAction {
        Locate,
        CopyPath,
    }
    impl OutputAction {
        pub fn label(self) -> &'static str {
            match self {
                Self::Locate => "Dosya konumu",
                Self::CopyPath => "Yolu kopyala",
            }
        }
    }
    // Menu labels are only for display. The full, literal path is kept
    // separately and never reconstructed from menu text or the build log.
    pub fn output_choice(index: usize, path: &Path) -> String {
        let text = path.to_string_lossy();
        let label = if text.chars().count() <= 84 {
            text.into_owned()
        } else {
            let left: String = text.chars().take(27).collect();
            let right: String = text
                .chars()
                .rev()
                .take(55)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("{left}…{right}")
        };
        format!("{}. {}", index + 1, label.replace('&', "&&"))
    }

    // A verified result can disappear before the user deliberately copies it.
    // Never use a path from an older result or follow a replacement link.
    pub fn live_output_path(path: &Path, kind: ArtifactKind) -> Result<&str, &'static str> {
        if !local_path(path) {
            return Err("Geçerli yerel çıktı yolu bulunamadı.");
        }
        let meta = path
            .symlink_metadata()
            .map_err(|_| "Çıktı taşınmış veya silinmiş.")?;
        #[cfg(windows)]
        let reparse = {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let reparse = false;
        if reparse
            || meta.file_type().is_symlink()
            || match kind {
                ArtifactKind::Files => !meta.is_file(),
                ArtifactKind::ApplicationDirectory => !meta.is_dir(),
            }
        {
            return Err("Çıktı artık beklenen yerel dosya veya klasör değil.");
        }
        path.to_str().ok_or("Çıktı yolu okunamadı.")
    }
    #[derive(Debug, PartialEq, Eq)]
    pub enum Completion {
        Finished(Option<Artifacts>),
        Canceled,
    }
    pub enum Event {
        Output(String),
        Metrics(Metrics),
        Done(Result<Completion, String>),
    }

    // The only source of exportable diagnostics is the structured protocol.
    // No raw messages, commands, project paths or filenames enter this type.
    #[derive(Default, Debug, Clone, PartialEq, Eq)]
    pub struct Metrics {
        stages: Vec<(&'static str, u64)>,
        omitted: bool,
        engine_ms: Option<u64>,
        code: Option<i32>,
    }

    impl Metrics {
        fn stage(&mut self, raw: Option<&str>, ms: u64) {
            const KNOWN: &[&str] = &[
                "CMake yapılandırma",
                "CMake derleme",
                "Cargo derleme",
                "Go derleme",
                "Python ortamı",
                "Python bağımlılık hazırlığı",
                "Android JDK indirme",
                "Python sözdizimi",
                "Python paketleme",
                "Node sözdizimi",
                "Node paketleme",
                "Node birleştirme",
                "Gradle paketleme",
                "Özel derleme",
            ];
            if self.stages.len() >= 32 {
                self.omitted = true;
                return;
            }
            let label = match raw {
                Some("import") => "Arşiv hazırlığı",
                Some("verify") => "Çıktı doğrulama",
                _ => KNOWN
                    .iter()
                    .copied()
                    .find(|v| Some(*v) == raw)
                    .unwrap_or("Diğer aşama"),
            };
            self.stages.push((label, ms));
        }
    }

    // Matches Windows SYSTEMTIME. Use local wall time only as a label;
    // elapsed durations come from monotonic clocks, not wall-clock subtraction.
    #[repr(C)]
    #[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
    pub struct LocalTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    impl std::fmt::Display for LocalTime {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                f,
                "{:02}.{:02}.{:04} {:02}:{:02}:{:02},{:03}",
                self.day, self.month, self.year, self.hour, self.minute, self.second, self.millis
            )
        }
    }

    #[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Selection {
        pub profile: usize,
        pub workers: usize,
        pub mode: Mode,
        pub reuse_zip: bool,
        pub fast_python_compression: bool,
        // A per-selection opt-in only, never loaded from the project or settings.
        pub prepare_deps: bool,
    }
    impl Selection {
        pub fn new(profile: usize, workers: usize, mode: Mode) -> Self {
            Self {
                profile,
                workers,
                mode,
                reuse_zip: false,
                fast_python_compression: false,
                prepare_deps: false,
            }
        }
        pub fn preparation_note(self) -> &'static str {
            if !self.prepare_deps {
                return "";
            }
            match PROFILES.get(self.profile).map(|p| p.0) {
                Some("auto" | "python" | "android") => concat!(
                    "\n\nEksikleri hazırla: Tezgâh, Python için PyInstaller ve requirements.txt paketlerini PyPI’dan, ",
                    "Android için uygun JDK’yı Microsoft’tan indirip kullanıcıya özel ayrı bir ortama kurabilir. ",
                    "Sistem PATH ayarını değiştirmez. Diğer profillerde yalnızca araçları denetler."
                ),
                _ => "\n\nEksikleri hazırla: Bu profilde Tezgâh yalnızca araçları denetler. Derleme sırasında proje kendi bağımlılıklarını indirebilir.",
            }
        }
    }

    pub struct BuildStats {
        pub selection: Selection,
        pub started: LocalTime,
        pub ended: LocalTime,
        pub elapsed_ms: u128,
        pub metrics: Metrics,
    }

    impl BuildStats {
        fn redacted(&self, result: &Result<Completion, String>) -> String {
            use std::fmt::Write;
            let mut report = format!(
                "Tezgâh {} | Derleme raporu\r\nBaşlangıç (yerel): {}\r\nBitiş (yerel): {}\r\nSeçilen profil: {}\r\nDerleme türü: {}\r\nParalel iş tercihi: {}\r\nPython ZIP çalışma alanı tercihi: {}\r\n",
                env!("CARGO_PKG_VERSION"), self.started, self.ended,
                PROFILES.get(self.selection.profile).map_or("Belirsiz", |p| p.1),
                self.selection.mode.label(), WORKERS.get(self.selection.workers).copied().unwrap_or("Belirsiz"),
                if self.selection.reuse_zip { "Yeniden kullan" } else { "Kapalı" }
            );
            if self.selection.prepare_deps {
                report.push_str("Eksikleri hazırla: Seçildi\r\n");
            }
            if PROFILES
                .get(self.selection.profile)
                .is_some_and(|(profile, _)| {
                    self.selection
                        .mode
                        .supports_fast_python_compression(profile)
                })
            {
                let value = if self.selection.fast_python_compression {
                    "Hızlı (pencere seçimi)"
                } else {
                    "Proje ayarı veya varsayılan"
                };
                let _ = write!(report, "Python tek EXE sıkıştırma tercihi: {value}\r\n");
            }
            match result {
                Ok(Completion::Finished(Some(out))) => {
                    let unit = if out.kind == ArtifactKind::ApplicationDirectory {
                        "uygulama klasörü"
                    } else {
                        "dosya"
                    };
                    let _ = write!(
                        report,
                        "Sonuç: Başarılı | {} {unit} doğrulandı\r\n",
                        out.paths.len()
                    );
                    if let Some(ms) = self.metrics.engine_ms {
                        let _ = write!(report, "Derleme motoru: {ms} ms\r\n");
                    }
                }
                Ok(Completion::Canceled) => {
                    report.push_str("Sonuç: Durduruldu | Yeni çıktı yok\r\n")
                }
                _ => report.push_str("Sonuç: Başarısız | Doğrulanmış yeni çıktı yok\r\n"),
            }
            if let Some(code) = self.metrics.code {
                let _ = write!(report, "Çıkış kodu: {code}\r\n");
            }
            let _ = write!(report, "Pencerede geçen süre: {} ms\r\n", self.elapsed_ms);
            for (name, ms) in &self.metrics.stages {
                let _ = write!(report, "{name}: {ms} ms\r\n");
            }
            if self.metrics.omitted {
                report.push_str("Yalnız ilk 32 aşama gösterildi.\r\n");
            }
            report
        }
    }

    // Only a single in-memory receipt, scoped to the selected source.
    // A previous path may have been overwritten by a later failed build,
    // so that receipt is descriptive only, never a target for Reveal.
    #[derive(Default)]
    pub struct History {
        current: Option<Artifacts>,
        receipt: Option<String>,
        pub report: Option<String>,
    }
    impl History {
        pub fn clear(&mut self, changed_source: bool) {
            self.current = None;
            self.report = None;
            if changed_source {
                self.receipt = None;
            }
        }
        pub fn current(&self) -> Option<&Artifacts> {
            self.current.as_ref()
        }
        pub fn selected_path(
            &self,
            expected: &Artifacts,
            index: usize,
        ) -> Option<(&Path, ArtifactKind)> {
            let current = self
                .current
                .as_ref()
                .filter(|current| *current == expected)?;
            Some((current.paths.get(index)?.as_path(), current.kind))
        }
        pub fn previous(&self) -> Option<&str> {
            if self.current.is_none() && self.report.is_some() {
                self.receipt.as_deref()
            } else {
                None
            }
        }
        pub fn record(&mut self, stats: &BuildStats, result: &Result<Completion, String>) {
            self.clear(false);
            self.report = Some(stats.redacted(result));
            if let Ok(Completion::Finished(Some(out))) = result {
                use std::fmt::Write;
                let unit = if out.kind == ArtifactKind::ApplicationDirectory {
                    "uygulama klasörü"
                } else {
                    "dosya"
                };
                let mut receipt = format!(
                    "ÖNCEKİ BAŞARI  |  Bu çalıştırmanın sonucu değil.\r\n\r\n{} (yerel)\r\n{}  •  {} {unit}\r\n\r\n",
                    stats.ended, out.mode.label(), out.paths.len()
                );
                for path in out.paths.iter().take(5) {
                    let path = path.to_string_lossy();
                    if path.chars().count() <= 230 {
                        let _ = write!(receipt, "{path}\r\n");
                    } else {
                        receipt.push_str("(Çıktı yolu bu kayıt için çok uzun.)\r\n");
                    }
                }
                if out.paths.len() > 5 {
                    receipt.push_str("Yalnız ilk 5 yol gösterildi.\r\n");
                }
                receipt.push_str("\r\nBu yollar değişmiş veya silinmiş olabilir. Güncel bir çıktı için yeniden derleyin.");
                self.receipt = Some(receipt);
                self.current = Some(out.clone());
            }
        }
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
        selection: Selection,
        trust: bool,
        cancel: Option<&CancelFile>,
    ) -> Result<Vec<OsString>, String> {
        let Selection {
            profile,
            workers,
            mode,
            reuse_zip,
            fast_python_compression,
            prepare_deps,
        } = selection;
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
        if reuse_zip {
            if !zip_candidate(&path.to_string_lossy(), p) || !path.is_file() {
                return Err("Çalışma alanı yalnızca Python ZIP dosyaları için korunabilir.".into());
            }
            a.push("--reuse-zip".into());
        }
        if fast_python_compression {
            if !mode.supports_fast_python_compression(p) {
                return Err(
                    "Hızlı sıkıştırma için Python profilini ve Standart modu seçin.".into(),
                );
            }
            a.extend(["--python-compression".into(), "fast".into()]);
        }
        if prepare_deps {
            // Reject stale state independently of the native checkbox. A manifest
            // must already have been resolved to its visible project directory.
            if source(&path.to_string_lossy())? != path {
                return Err("Hazırlık için yerel bir proje klasörü veya ZIP seçin.".into());
            }
            a.push("--prepare-deps".into());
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
        stage: Option<String>,
        mode: Option<Mode>,
        artifact_type: Option<ArtifactKind>,
    }

    #[derive(Default)]
    struct Summary {
        outputs: Option<Artifacts>,
        error: Option<String>,
        canceled: bool,
        metrics: Metrics,
    }

    impl Summary {
        fn record(&mut self, row: Record) -> String {
            if row.kind == "timing" {
                if let Some(ms) = row.elapsed_ms {
                    self.metrics.stage(row.stage.as_deref(), ms);
                }
            }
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
                    self.metrics.engine_ms = row.elapsed_ms;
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
                    } else if m.contains("No module named PyInstaller") {
                        "PyInstaller eksik. «Eksikleri hazırla» seçeneğiyle yeniden derleyin veya seçili Python ortamını denetleyin."
                    } else if m.contains("JAVA_HOME is not set") {
                        "Java bulunamadı. Uyumlu JDK için «Eksikleri hazırla» seçeneğini deneyin. APK için Android SDK da gerekir."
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
        let out = stream(stdout, tx.clone(), true);
        let status = c.wait().map_err(|e| format!("İşlem beklenemedi: {e}"))?;
        let err = bg
            .join()
            .map_err(|_| "Günlük okuma iş parçacığı sonlandı.")?;
        let mut report = out.map_err(|e| format!("Günlük okunamadı: {e}"))?;
        err.map_err(|e| format!("Hata günlüğü okunamadı: {e}"))?;
        if build.is_some() {
            report.metrics.code = status.code();
            let _ = tx.send(Event::Metrics(std::mem::take(&mut report.metrics)));
        }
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
            for message in ["No module named PyInstaller", "ERROR: JAVA_HOME is not set"] {
                let row = json!({"kind":"error","message":message}).to_string();
                let (error, logs) = parse(&row, true);
                assert_eq!(logs, vec![message]);
                assert!(error
                    .finish(false, Some(1), Some(Mode::Quick), 1)
                    .unwrap_err()
                    .contains("Eksikleri hazırla"));
            }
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

        #[cfg(unix)]
        #[test]
        fn cli_exit_code_is_forwarded_even_on_an_early_failure() {
            let (tx, rx) = sync_channel(4);
            let result = execute("/usr/bin/false".into(), vec!["build".into()], tx);
            assert!(result.is_err());
            let Event::Metrics(measured) = rx.recv().unwrap() else {
                panic!("Ölçümler eksik")
            };
            assert_eq!(measured.code, Some(1));
            assert!(measured.engine_ms.is_none() && measured.stages.is_empty());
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

        fn stats(selection: Selection, metrics: Metrics) -> BuildStats {
            let started = LocalTime {
                year: 2026,
                month: 12,
                day: 29,
                hour: 18,
                minute: 1,
                second: 8,
                millis: 7,
                ..LocalTime::default()
            };
            BuildStats {
                selection,
                started,
                ended: LocalTime {
                    millis: 47,
                    ..started
                },
                elapsed_ms: 40,
                metrics,
            }
        }

        #[test]
        fn export_uses_just_allowlisted_fields_not_messages_paths_or_stderr() {
            let (record, paths) = example();
            let timings = [
                json!({"kind":"timing","message":"SecretCommand", "stage":"import","elapsed_ms":2}),
                json!({"kind":"timing","message":"SecretModule", "stage":"Python ortamı","elapsed_ms":10}),
                json!({"kind":"timing","message":"SecretPackage", "stage":"Python bağımlılık hazırlığı","elapsed_ms":42}),
                json!({"kind":"timing","message":"SecretJdk", "stage":"Android JDK indirme","elapsed_ms":84}),
                json!({"kind":"timing","message":"SecretPath", "stage":"Python paketleme","elapsed_ms":14}),
                json!({"kind":"timing","message":"SecretValue", "stage":"SecretStage\r\nPath", "elapsed_ms":1}),
                json!({"kind":"timing","message":"SecretGoInfo", "stage":"Go derleme","elapsed_ms":3}),
                json!({"kind":"timing","message":"SecretName", "stage":"verify","elapsed_ms":1}),
                json!({"kind":"log","message":r#"{"kind":"timing","stage":"verify","elapsed_ms":99999}"#}),
            ];
            let text = timings
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(parse(&text, false).0.metrics, Metrics::default());
            let (mut summary, _) = parse(&format!("{text}\n{record}"), true);
            summary.metrics.code = Some(0);
            let measured = std::mem::take(&mut summary.metrics);
            let mut selection = Selection::new(2, 1, Mode::Standard);
            selection.reuse_zip = true;
            selection.fast_python_compression = true;
            selection.prepare_deps = true;
            let job = stats(selection, measured);
            let result = summary.finish(true, Some(0), Some(Mode::Standard), 0);
            let report = job.redacted(&result);
            for key in [
                "29.12.2026 18:01:08,007",
                "29.12.2026 18:01:08,047",
                "Standart",
                "1 işçi",
                "Python  /  PyInstaller",
                "Yeniden kullan",
                "Eksikleri hazırla: Seçildi",
                "Python tek EXE sıkıştırma tercihi: Hızlı (pencere seçimi)",
                "Başarılı | 2 dosya",
                "Çıkış kodu: 0",
                "Arşiv hazırlığı: 2 ms",
                "Python ortamı: 10 ms",
                "Python bağımlılık hazırlığı: 42 ms",
                "Android JDK indirme: 84 ms",
                "Python paketleme: 14 ms",
                "Go derleme: 3 ms",
                "Diğer aşama: 1 ms",
                "Çıktı doğrulama: 1 ms",
                "Derleme motoru: 28 ms",
                "Pencerede geçen süre: 40 ms",
            ] {
                assert!(report.contains(key), "{key} yok: {report}");
            }
            assert!(!report.contains("Secret") && !report.contains("99999"));
            assert!(!report.replace("\r\n", "").contains(['\r', '\n']));
            for path in paths {
                assert!(!report.contains(path.file_name().unwrap().to_str().unwrap()));
            }
            selection.fast_python_compression = false;
            assert!(stats(selection, Metrics::default())
                .redacted(&result)
                .contains("Python tek EXE sıkıştırma tercihi: Proje ayarı veya varsayılan"));
        }

        #[test]
        fn failed_or_canceled_run_has_a_separate_read_only_prior_record() {
            let (record, paths) = example();
            let mut history = History::default();
            let (summary, _) = parse(&record, true);
            let first = stats(Selection::default(), summary.metrics.clone());
            let ok = summary.finish(true, Some(0), Some(Mode::Standard), 0);
            history.record(&first, &ok);
            assert_eq!(history.current().unwrap().paths, paths);
            assert!(history.previous().is_none());
            history.clear(false);
            assert!(history.current().is_none() && history.report.is_none());
            assert!(history.previous().is_none());

            let mut last = stats(Selection::new(2, 0, Mode::Quick), Metrics::default());
            last.ended.minute = 42;
            last.metrics.code = Some(1);
            last.metrics.engine_ms = Some(99); // result row before a failed exit cannot prove success
            history.record(&last, &Err("Secret error".into()));
            assert!(history.current().is_none());
            let prior = history.previous().unwrap().to_owned();
            for label in [
                "ÖNCEKİ BAŞARI",
                "Bu çalıştırmanın sonucu değil",
                "ödev & not.exe",
                "18:01:08",
                "Standart",
            ] {
                assert!(prior.contains(label));
            }
            let failure = history.report.as_ref().unwrap();
            assert!(
                failure.contains("18:42:08")
                    && failure.contains("Başarısız")
                    && failure.contains("Hızlı deneme")
            );
            for old in ["Secret", "ödev", "İkinci", "Standart", "Derleme motoru:"] {
                assert!(!failure.contains(old));
            }
            last.metrics.code = Some(130);
            history.record(&last, &Ok(Completion::Canceled));
            assert!(history.current().is_none());
            assert_eq!(history.previous(), Some(prior.as_str()));
            assert!(history.report.as_ref().unwrap().contains("Durduruldu"));
            history.clear(true);
            history.record(&last, &Err("Farklı proje".into()));
            assert!(history.previous().is_none() && history.current().is_none());
        }

        #[test]
        fn copy_selector_only_returns_a_current_verified_item_by_index() {
            let (result, paths) = example();
            let mut history = History::default();
            let summary = parse(&result, true).0;
            let stats = stats(Selection::default(), summary.metrics.clone());
            let verified = summary.finish(true, Some(0), Some(Mode::Standard), 0);
            history.record(&stats, &verified);
            let snapshot = history.current().unwrap().clone();
            assert_eq!(
                history.selected_path(&snapshot, 0),
                Some((paths[0].as_path(), ArtifactKind::Files))
            );
            assert_eq!(
                history.selected_path(&snapshot, 1),
                Some((paths[1].as_path(), ArtifactKind::Files))
            );
            assert!(history.selected_path(&snapshot, 2).is_none());
            assert!(output_choice(0, &paths[0]).ends_with("ödev && not.exe"));
            let long = paths[0]
                .parent()
                .unwrap()
                .join(format!("{} & son.exe", "ö".repeat(240)));
            let label = output_choice(10, &long);
            assert!(
                label.starts_with("11. ") && label.contains('…') && label.ends_with("&& son.exe")
            );
            assert!(label.chars().count() < 96);
            assert_eq!(OutputAction::CopyPath.label(), "Yolu kopyala");
            assert_eq!(OutputAction::Locate.label(), "Dosya konumu");
            history.record(&stats, &Err("Yeni çalışma başarısız".into()));
            assert!(history.previous().is_some());
            assert!(history.selected_path(&snapshot, 0).is_none());
            history.clear(true);
            history.record(&stats, &Err("Başka kaynak".into()));
            assert!(history.previous().is_none() && history.selected_path(&snapshot, 1).is_none());
        }

        #[test]
        fn path_payload_is_exact_and_matches_the_current_filesystem_kind() {
            let tmp = CancelFile::reserve().unwrap();
            let path = tmp.dir.join("Öğrenci & Güncel.exe");
            let dir = tmp.dir.join("Öğrenci klasörü");
            fs::write(&path, b"expected").unwrap();
            fs::create_dir(&dir).unwrap();
            assert_eq!(
                live_output_path(&path, ArtifactKind::Files).ok(),
                path.to_str()
            );
            assert_eq!(
                live_output_path(&dir, ArtifactKind::ApplicationDirectory).ok(),
                dir.to_str()
            );
            assert!(live_output_path(&dir, ArtifactKind::Files).is_err());
            assert!(live_output_path(&path, ArtifactKind::ApplicationDirectory).is_err());
            assert!(
                live_output_path(Path::new(r"\\share\paket.exe"), ArtifactKind::Files).is_err()
            );
            #[cfg(unix)]
            {
                let renamed = tmp.dir.join("yer-değiştiren.exe");
                std::os::unix::fs::symlink(&path, &renamed).unwrap();
                assert!(live_output_path(&renamed, ArtifactKind::Files).is_err());
                fs::remove_file(renamed).unwrap();
            }
            fs::remove_file(&path).unwrap();
            assert!(live_output_path(&path, ArtifactKind::Files).is_err());
            fs::remove_dir(dir).unwrap();
        }

        #[test]
        fn stage_export_is_bounded_and_quick_directory_replaces_older_receipt() {
            let mut metrics = Metrics::default();
            for n in 0..40 {
                metrics.stage(Some("Özel derleme"), n);
            }
            let latest = stats(Selection::new(2, 0, Mode::Quick), metrics);
            let mut history = History::default();
            let previous =
                parse(&example().0, true)
                    .0
                    .finish(true, Some(0), Some(Mode::Standard), 0);
            history.record(&stats(Selection::default(), Metrics::default()), &previous);
            let directory = Artifacts {
                mode: Mode::Quick,
                kind: ArtifactKind::ApplicationDirectory,
                paths: vec![std::env::temp_dir().join("DenemeNotları")],
            };
            history.record(&latest, &Ok(Completion::Finished(Some(directory.clone()))));
            assert_eq!(history.current(), Some(&directory));
            let report = history.report.as_ref().unwrap();
            assert_eq!(report.matches("Özel derleme:").count(), 32);
            assert!(report.contains("Yalnız ilk 32") && report.contains("1 uygulama klasörü"));
            assert!(!report.contains("DenemeNotları"));
            history.record(&latest, &Ok(Completion::Canceled));
            let receipt = history.previous().unwrap();
            assert!(receipt.contains("DenemeNotları") && !receipt.contains("ödev"));
        }

        #[test]
        fn reuse_is_explicit_python_zip_only_and_keeps_the_trust_gate() {
            let tmp = CancelFile::reserve().unwrap();
            let dir = tmp.dir.join("klasör.zip");
            fs::create_dir(&dir).unwrap();
            let zip = tmp.dir.join("Ödev & deneme.ZIP");
            fs::write(&zip, b"PK").unwrap();
            let quoted = format!("  \"{}\"  ", zip.display());
            assert!(zip_candidate(&quoted, "auto"));
            assert!(!zip_candidate(&quoted, "rust"));
            assert!(!zip_candidate(r"\\paylasim\veri.zip", "python"));
            assert!(!zip_candidate("goreli.zip", "python"));
            assert!(!zip_candidate(&tmp.dir.to_string_lossy(), "python"));
            for (profile, (key, _)) in PROFILES.iter().enumerate() {
                for mode in MODES {
                    let mut s = Selection::new(profile, 0, mode);
                    if let Ok(args) = arguments(Job::Plan, &zip, s, false, None) {
                        assert!(!args.iter().any(|v| v == "--reuse-zip"));
                    }
                    s.reuse_zip = true;
                    assert!(arguments(Job::Build, &zip, s, false, None).is_err());
                    assert!(arguments(Job::Build, &dir, s, true, None).is_err());
                    assert_eq!(
                        arguments(Job::Doctor, &zip, s, false, None).unwrap(),
                        ["doctor", "--json"]
                    );
                    for job in [Job::Plan, Job::Build] {
                        let args = arguments(job, &zip, s, job == Job::Build, None);
                        if matches!(*key, "auto" | "python") {
                            let args = args.unwrap();
                            assert_eq!(args.iter().filter(|v| *v == "--reuse-zip").count(), 1);
                            assert_eq!(args.iter().any(|v| v == "--trusted"), job == Job::Build);
                        } else {
                            assert!(args.is_err());
                        }
                    }
                }
            }
            fs::remove_file(zip).unwrap();
            fs::remove_dir(dir).unwrap();
        }

        #[test]
        fn preparation_needs_an_explicit_local_selection_and_never_bypasses_consent() {
            let tmp = CancelFile::reserve().unwrap();
            let zip = tmp.dir.join("Ödev & proje.ZIP");
            fs::write(&zip, b"PK").unwrap();
            for (profile, (name, _)) in PROFILES.iter().enumerate() {
                for mode in MODES {
                    let mut s = Selection::new(profile, 1, mode);
                    assert!(!s.prepare_deps && s.preparation_note().is_empty());
                    for job in [Job::Plan, Job::Build] {
                        if let Ok(args) = arguments(job, &zip, s, job == Job::Build, None) {
                            assert!(!args.iter().any(|v| v == "--prepare-deps"));
                        }
                    }
                    s.prepare_deps = true;
                    let note = s.preparation_note();
                    assert!(note.contains("yalnızca araçları denetler"));
                    for term in ["PyPI", "JDK", "PATH"] {
                        assert_eq!(
                            note.contains(term),
                            matches!(*name, "auto" | "python" | "android")
                        );
                    }
                    assert_eq!(
                        arguments(Job::Doctor, &zip, s, false, None).unwrap(),
                        ["doctor", "--json"]
                    );
                    for path in [&zip, &tmp.dir] {
                        assert!(arguments(Job::Build, path, s, false, None).is_err());
                        for job in [Job::Plan, Job::Build] {
                            let args = arguments(job, path, s, job == Job::Build, None);
                            if mode.supported(name) {
                                let args = args.unwrap();
                                assert_eq!(
                                    args.iter().filter(|v| *v == "--prepare-deps").count(),
                                    1
                                );
                                assert_eq!(
                                    args.iter().any(|v| v == "--trusted"),
                                    job == Job::Build
                                );
                            } else {
                                assert!(args.is_err());
                            }
                        }
                    }
                }
            }
            let mut python = Selection::new(2, 1, Mode::Standard);
            python.prepare_deps = true;
            python.reuse_zip = true;
            python.fast_python_compression = true;
            let args = arguments(Job::Build, &zip, python, true, None).unwrap();
            for flag in ["--prepare-deps", "--reuse-zip", "--python-compression"] {
                assert_eq!(args.iter().filter(|v| *v == flag).count(), 1);
            }
            fs::remove_file(&zip).unwrap();
            python.reuse_zip = false;
            for path in [
                zip.as_path(),
                Path::new("goreli.zip"),
                Path::new(r"\\sunucu\proje.zip"),
            ] {
                assert!(arguments(Job::Build, path, python, true, None).is_err());
            }
        }

        #[test]
        fn fast_compression_is_an_optional_override_for_explicit_standard_python() {
            let path = Path::new(r"C:\Benim Projem");
            for (profile, (key, _)) in PROFILES.iter().enumerate() {
                for mode in MODES {
                    let mut selection = Selection::new(profile, 2, mode);
                    for job in [Job::Plan, Job::Build] {
                        if let Ok(args) = arguments(job, path, selection, job == Job::Build, None) {
                            assert!(!args.iter().any(|a| a == "--python-compression"));
                        }
                    }
                    selection.fast_python_compression = true;
                    for job in [Job::Plan, Job::Build] {
                        let args = arguments(job, path, selection, job == Job::Build, None);
                        if *key == "python" && mode == Mode::Standard {
                            let args = args.unwrap();
                            assert_eq!(
                                args.iter().filter(|x| *x == "--python-compression").count(),
                                1
                            );
                            assert!(args
                                .windows(2)
                                .any(|a| a[0] == "--python-compression" && a[1] == "fast"));
                            assert!(args
                                .windows(2)
                                .any(|a| a[0] == "--mode" && a[1] == "standard"));
                            assert_eq!(args.iter().any(|a| a == "--trusted"), job == Job::Build);
                            assert!(arguments(Job::Build, path, selection, false, None).is_err());
                        } else {
                            assert!(args.is_err());
                        }
                    }
                    assert_eq!(
                        arguments(Job::Doctor, path, selection, false, None).unwrap(),
                        ["doctor", "--json"]
                    );
                }
            }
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
                arguments(Job::Build, path, Selection::default(), true, Some(&cancel)).unwrap();
            let i = args.iter().position(|a| a == "--cancel-file").unwrap();
            assert_eq!(args[i + 1], cancel.path.as_os_str());
            assert!(!cancel.path.exists());
            assert!(
                arguments(Job::Build, path, Selection::default(), false, Some(&cancel)).is_err()
            );
            for job in [Job::Plan, Job::Doctor] {
                assert!(
                    !arguments(job, path, Selection::default(), false, Some(&cancel))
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
        fn UnregisterClassW(name: P, instance: H) -> i32;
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
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(kind: u32, handle: H) -> H;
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
        fn GetLocalTime(time: *mut LocalTime);
        fn GlobalAlloc(flags: u32, bytes: usize) -> H;
        fn GlobalFree(handle: H) -> H;
        fn GlobalSize(handle: H) -> usize;
        fn GlobalLock(handle: H) -> *mut u16;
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
    const REPORT: i32 = 121;
    const PREVIOUS: i32 = 122;
    const REUSE: i32 = 123;
    const COPY_PATH: i32 = 124;
    const FAST_PYTHON: i32 = 125;
    const PREPARE: i32 = 126;
    const SOURCE_TIMER: usize = 2;
    const INK: u32 = 0x292821;
    const MUTED: u32 = 0x696960;
    const TEAL: u32 = 0x655007;
    const PAPER: u32 = 0xf6f7f8;
    const WHITE: u32 = 0xffffff;
    const HAIR: u32 = 0xd5d8d8;
    const COPPER: u32 = 0x286ecb;
    const INVERSE: u32 = 0xeef6ee;
    const DARK: u32 = 0x282620;
    const BUTTONS: [i32; 13] = [
        PATH,
        PASTE,
        DIR,
        ARCHIVE,
        PROFILE,
        JOBS,
        MODE,
        PLAN,
        BUILD,
        DOCTOR,
        REUSE,
        FAST_PYTHON,
        PREPARE,
    ];
    struct Running {
        channel: Receiver<Event>,
        start: Instant,
        job: Job,
        started: LocalTime,
        selection: Selection,
        metrics: Metrics,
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
    static SOURCE_READY:Cell<bool>=const{Cell::new(false)};
    static HISTORY:RefCell<History>=RefCell::new(History::default());
    static FAILURE:Cell<bool>=const{Cell::new(false)};
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    unsafe fn local_time() -> LocalTime {
        let mut now = LocalTime::default();
        GetLocalTime(&mut now);
        now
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
        let source = get(GetDlgItem(h, PATH));
        let ready = !busy() && mode.supported(profile) && !source.trim().is_empty();
        let prepare = GetDlgItem(h, PREPARE);
        let offer = !source.trim().is_empty() && SOURCE_READY.with(Cell::get);
        if !offer {
            SendMessageW(prepare, 0xf1, 0, 0); // BM_SETCHECK
        }
        ShowWindow(prepare, if offer { 8 } else { 0 });
        EnableWindow(prepare, (offer && !busy()) as i32);
        let zip = zip_candidate(&source, profile);
        let toggle = GetDlgItem(h, REUSE);
        if !zip {
            SendMessageW(toggle, 0xf1, 0, 0); // BM_SETCHECK
        }
        ShowWindow(toggle, if zip { 8 } else { 0 });
        let offer_fast =
            mode.supports_fast_python_compression(profile) && !source.trim().is_empty();
        let fast = GetDlgItem(h, FAST_PYTHON);
        if !offer_fast {
            SendMessageW(fast, 0xf1, 0, 0); // BM_SETCHECK
        }
        ShowWindow(fast, if offer_fast { 8 } else { 0 });
        EnableWindow(fast, (offer_fast && !busy()) as i32);
        ShowWindow(GetDlgItem(h, MODE_HINT), if offer_fast { 0 } else { 8 });
        for id in [PLAN, BUILD] {
            EnableWindow(GetDlgItem(h, id), ready as i32);
        }
        let reuse = zip && SendMessageW(toggle, 0xf0, 0, 0) == 1;
        let hint = match (mode, profile) {
            (Mode::Standard, _) if reuse => "Aynı ZIP denetlenir. Yalnız Python, tek EXE.",
            (Mode::Quick, _) if reuse => "Yalnız Python. Deneme klasörü, tek EXE değil.",
            (Mode::Standard, "go") => "Go 1.18+ ve go.mod gerekir. Çıktı: EXE.",
            (Mode::Standard, _) => "Normal paketleme. Sonuç, seçili profile göre hazırlanır.",
            (Mode::Quick, "node" | "custom" | "go") => "Hızlı deneme yok. Standart modu seçin.",
            (Mode::Quick, "rust" | "cmake") => "Debug derlemesi. Dağıtım için standart modu seçin.",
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
        let (report, previous) = HISTORY.with(|slot| {
            let history = slot.borrow();
            (history.report.is_some(), history.previous().is_some())
        });
        for (id, visible) in [(REPORT, report), (PREVIOUS, previous)] {
            let button = GetDlgItem(h, id);
            EnableWindow(button, (!busy() && visible) as i32);
            ShowWindow(button, if visible { 8 } else { 0 });
        }
        let (show, label) = HISTORY.with(|slot| match slot.borrow().current() {
            Some(out) if out.paths.len() > 1 => (true, format!("Konumlar ({})…", out.paths.len())),
            Some(out) if out.kind == ArtifactKind::ApplicationDirectory => {
                (true, "Klasörün konumu".into())
            }
            Some(_) => (true, OutputAction::Locate.label().into()),
            None => (false, OutputAction::Locate.label().into()),
        });
        let verified = !busy() && show;
        let copy_path = GetDlgItem(h, COPY_PATH);
        set(
            copy_path,
            if HISTORY.with(|s| s.borrow().current().is_some_and(|o| o.paths.len() > 1)) {
                "Yolu kopya&la…"
            } else {
                "Yolu kopya&la"
            },
        );
        EnableWindow(copy_path, verified as i32);
        ShowWindow(copy_path, if verified { 8 } else { 0 });
        ShowWindow(GetDlgItem(h, STOP), if verified { 0 } else { 8 });
        let button = GetDlgItem(h, REVEAL);
        EnableWindow(button, verified as i32);
        set(button, &label);
        InvalidateRect(h, null(), 0);
    }
    unsafe fn clear_outputs(h: H, changed_source: bool) {
        HISTORY.with(|slot| slot.borrow_mut().clear(changed_source));
        update_actions(h);
    }
    unsafe fn reset_selection(h: H, id: i32) {
        if matches!(id, PATH | PROFILE) {
            SendMessageW(GetDlgItem(h, REUSE), 0xf1, 0, 0);
            SendMessageW(GetDlgItem(h, PREPARE), 0xf1, 0, 0);
        }
        if id == PATH {
            // Drop the previous opt-in synchronously. Only inspect a hand-typed
            // path after a short pause, not on every keystroke.
            let field = GetDlgItem(h, PATH);
            KillTimer(h, SOURCE_TIMER);
            let defer = GetFocus() == field && SetTimer(h, SOURCE_TIMER, 180, 0) != 0;
            SOURCE_READY.with(|v| v.set(!defer && source(&get(field)).is_ok()));
        }
        if matches!(id, PATH | PROFILE | MODE) {
            SendMessageW(GetDlgItem(h, FAST_PYTHON), 0xf1, 0, 0);
        }
        clear_outputs(h, id == PATH);
        let help = if SendMessageW(GetDlgItem(h, PREPARE), 0xf0, 0, 0) == 1 {
            concat!(
                "Eksikleri hazırla açık. Plan indirme yapmaz.\r\n",
                "Onayınızla Python paketleri veya uygun JDK ayrı bir ortama kurulur.\r\n",
                "Diğer profillerde yalnızca araçlar denetlenir.\r\n",
                "Yalnızca güvendiğiniz kaynakları onaylayın."
            )
        } else {
            "Planı görmek için Ctrl+P, derlemeyi başlatmak için F5.\r\nHızlı deneme: Rust/CMake debug, Python uygulama klasörü, Android debug APK.\r\nYalnızca güvendiğiniz kaynakları onaylayın."
        };
        set(GetDlgItem(h, LOG), help);
        status(h, "Hazır".into(), false);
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

    // Only explicit copy actions call this. Reports are pre-redacted;
    // the separate path action copies exactly one verified location.
    // Windows owns the HGLOBAL after a successful transfer.
    unsafe fn put_clipboard(h: H, text: &str) -> Result<(), &'static str> {
        let data = wide(text);
        let buf = GlobalAlloc(0x42, data.len() * 2); // GMEM_MOVEABLE | GMEM_ZEROINIT
        if buf == 0 {
            return Err("Panoya kopyalamak için bellek ayrılamadı.");
        }
        let p = GlobalLock(buf);
        if p.is_null() {
            GlobalFree(buf);
            return Err("Pano verisi hazırlanamadı.");
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        GlobalUnlock(buf);
        if OpenClipboard(h) == 0 {
            GlobalFree(buf);
            return Err("Pano kullanımda. Kısa süre sonra yeniden deneyin.");
        }
        let ok = EmptyClipboard() != 0 && SetClipboardData(13, buf) != 0; // CF_UNICODETEXT
        CloseClipboard();
        if !ok {
            GlobalFree(buf);
            return Err("Pano verisi kopyalanamadı.");
        }
        Ok(())
    }
    unsafe fn copy_report(h: H) {
        let Some(text) = HISTORY.with(|s| s.borrow().report.clone()) else {
            return;
        };
        if let Err(e) = put_clipboard(h, &text) {
            popup(h, e);
        } else {
            log(
                h,
                "\r\nRapor kopyalandı. Yollar, dosya adları ve günlük metni eklenmedi.\r\n",
            );
        }
    }
    unsafe fn show_previous(h: H) {
        let Some(text) = HISTORY.with(|s| s.borrow().previous().map(str::to_owned)) else {
            return;
        };
        MessageBoxW(
            h,
            wide(&text).as_ptr(),
            wide("Tezgâh  |  Önceki doğrulama kaydı").as_ptr(),
            0x40,
        );
    }

    unsafe fn output_action(h: H, action: OutputAction) {
        if busy() {
            return;
        }
        let Some(output) = HISTORY.with(|slot| slot.borrow().current().cloned()) else {
            return;
        };
        let items = &output.paths;
        if items.is_empty() {
            return;
        }
        let index = if items.len() == 1 {
            0
        } else {
            let menu = CreatePopupMenu();
            if menu == 0 {
                popup(h, "Çıktı listesi açılamadı. Yollar işlem günlüğünde.");
                return;
            }
            let created = AppendMenuW(menu, 0x3, 0, wide(action.label()).as_ptr()) != 0
                && AppendMenuW(menu, 0x800, 0, null()) != 0
                && items.iter().enumerate().all(|(i, item)| {
                    AppendMenuW(menu, 0, i + 1, wide(&output_choice(i, item)).as_ptr()) != 0
                });
            if !created {
                DestroyMenu(menu);
                popup(h, "Çıktı listesi açılamadı. Yollar işlem günlüğünde.");
                return;
            }
            let mut r = Rect::default();
            let anchor = if action == OutputAction::CopyPath {
                COPY_PATH
            } else {
                REVEAL
            };
            if GetWindowRect(GetDlgItem(h, anchor), &mut r) == 0 {
                DestroyMenu(menu);
                return;
            }
            let choice = TrackPopupMenu(menu, 0x01aa, r.r, r.t, 0, h, null());
            DestroyMenu(menu);
            if choice == 0 {
                return;
            }
            choice as usize - 1
        };
        // Native menus may pump messages. Recheck the selected run after
        // dismissal; a later failure, source change or build invalidates it.
        if busy() {
            return;
        }
        let Some((path, kind)) = HISTORY.with(|s| {
            s.borrow()
                .selected_path(&output, index)
                .map(|(p, k)| (p.to_owned(), k))
        }) else {
            return;
        };
        let path = match live_output_path(&path, kind) {
            Ok(value) => value,
            Err(e) => {
                popup(h, &format!("{e}\n{}", path.display()));
                return;
            }
        };
        if action == OutputAction::CopyPath {
            if let Err(e) = put_clipboard(h, path) {
                popup(h, e);
            } else {
                log(
                    h,
                    "\r\nTam çıktı yolu panoya kopyalandı. Derlenen dosya çalıştırılmadı.\r\n",
                );
            }
        } else {
            show_location(h, path);
        }
    }

    // Ask Explorer to highlight a filesystem item by PIDL. Never run the
    // file, pass its name as a command, or use a path extracted from a log.
    unsafe fn show_location(h: H, path: &str) {
        let mut item = 0;
        let parse = SHParseDisplayName(wide(path).as_ptr(), 0, &mut item, 0, null_mut());
        let opened = parse >= 0 && item != 0 && SHOpenFolderAndSelectItems(item, 0, null(), 0) >= 0;
        if item != 0 {
            CoTaskMemFree(item);
        }
        if !opened {
            popup(h, &format!("Dosya Gezgini açılamadı. Çıktı yolu:\n{path}"));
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
            "package.json;settings.gradle;settings.gradle.kts;gradlew;gradlew.bat;CMakeLists.txt;go.mod\0",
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
        let (mode, profile_key) = chosen(h);
        let prepare = GetDlgItem(h, PREPARE);
        let prepare_deps = job != Job::Doctor
            && SOURCE_READY.with(Cell::get)
            && SendMessageW(prepare, 0xf0, 0, 0) == 1;
        let reuse = GetDlgItem(h, REUSE);
        let reuse_zip = job != Job::Doctor
            && zip_candidate(&raw, profile_key)
            && SendMessageW(reuse, 0xf0, 0, 0) == 1;
        let fast = GetDlgItem(h, FAST_PYTHON);
        let fast_python_compression = job != Job::Doctor
            && mode.supports_fast_python_compression(profile_key)
            && SendMessageW(fast, 0xf0, 0, 0) == 1; // BM_GETCHECK
        let selected = if job == Job::Doctor {
            PathBuf::new()
        } else {
            match source(&raw) {
                Ok(path) => {
                    if path != Path::new(&raw) {
                        set(GetDlgItem(h, PATH), &path.to_string_lossy());
                        // Normalizing a quoted path or manifest to its project
                        // sends EN_CHANGE but does not change the chosen source.
                        KillTimer(h, SOURCE_TIMER);
                        SOURCE_READY.with(|v| v.set(true));
                        update_actions(h);
                        for (control, checked) in [
                            (fast, fast_python_compression),
                            (reuse, reuse_zip),
                            (prepare, prepare_deps),
                        ] {
                            SendMessageW(control, 0xf1, checked as usize, 0);
                        }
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
        let mut selection = Selection::new(profile, jobs, mode);
        selection.fast_python_compression = fast_python_compression;
        selection.reuse_zip = reuse_zip;
        selection.prepare_deps = prepare_deps;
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
            let reuse = if selection.reuse_zip {
                "\nPython ZIP: Aynı arşivin yerel çalışma alanı denetlenip yeniden kullanılacak. Bu seçenek yalnız Python projeleri içindir."
            } else {
                ""
            };
            let compression = if selection.fast_python_compression {
                "\nPython tek EXE: Hızlı sıkıştırma seçildi. Dosya büyüyebilir."
            } else {
                ""
            };
            let preparation = selection.preparation_note();
            let q = format!("Proje betikleri Windows hesabınızla kod çalıştırabilir ve internetten bağımlılık indirebilir.\n\nKaynak: {}\nProfil: {label}\nDerleme türü: {build_label}{note}\nParalel iş: {workers}{reuse}{compression}{preparation}\n\nBu kaynağa güveniyor ve derlemeyi başlatmak istiyor musunuz?",selected.display());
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
        let args = match arguments(job, &selected, selection, trusted, cancel.as_ref()) {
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
        if SetTimer(h, 1, 32, 0) == 0 {
            popup(h, "İşlem zamanlayıcısı başlatılamadı.");
            return;
        }
        BUSY.with(|v| v.set(true));
        TASK.with(|v| {
            *v.borrow_mut() = Some(Running {
                channel: rx,
                start: Instant::now(),
                job,
                started: local_time(),
                selection,
                metrics: Metrics::default(),
                label: name,
                seconds: 0,
                cancel,
            })
        });
        SetFocus(GetDlgItem(h, LOG));
        clear_outputs(h, false);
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
                // Keep one bounded UI write per tick, even on verbose builds.
                for _ in 0..256 {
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
                        Ok(Event::Metrics(metrics)) => {
                            job.metrics = metrics;
                            continue;
                        }
                        Ok(Event::Done(v)) => v,
                        Err(TryRecvError::Disconnected) => {
                            Err("Çalışan süreçten sonuç alınamadı.".into())
                        }
                    };
                    done = Some((
                        result,
                        job.job,
                        job.pending(),
                        BuildStats {
                            started: job.started,
                            ended: local_time(),
                            elapsed_ms: job.start.elapsed().as_millis(),
                            selection: job.selection,
                            metrics: std::mem::take(&mut job.metrics),
                        },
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
        if let Some((res, job, pending, stats)) = done {
            KillTimer(h, 1);
            TASK.with(|v| *v.borrow_mut() = None);
            BUSY.with(|v| v.set(false));
            let mode = stats.selection.mode;
            let sec = stats.elapsed_ms as f64 / 1000.0;
            if job == Job::Build {
                HISTORY.with(|slot| slot.borrow_mut().record(&stats, &res));
            }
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
                    log(h, "\r\nKonum düğmesi Dosya Gezgini’nde çıktıyı seçer. Yolu kopyala (Ctrl+Shift+E) tam yolu panoya alır.\r\n");
                    let quick = out.mode == Mode::Quick;
                    let title = if quick {
                        let note = if out.kind == ArtifactKind::ApplicationDirectory {
                            "Deneme klasörünü bütün olarak tutun. Tek EXE üretilmedi. Dağıtım için standart modu seçin."
                        } else {
                            "Bu çıktı deneme içindir, dağıtım için Standart derlemeyi seçin."
                        };
                        log(h, &format!("\r\nHIZLI DENEME  |  {note}\r\n"));
                        "Hızlı deneme hazır"
                    } else {
                        "Derleme tamamlandı"
                    };
                    (title, false, REVEAL)
                }
                Ok(Completion::Finished(None)) => match job {
                    Job::Plan if mode == Mode::Quick => ("Deneme planı hazır", false, BUILD),
                    Job::Plan => ("Plan hazır", false, BUILD),
                    Job::Doctor => ("Denetim tamamlandı", false, DOCTOR),
                    Job::Build => ("Çıktı doğrulanmadı", true, PLAN),
                },
                Ok(Completion::Canceled) => {
                    log(h, "\r\nBu çalıştırma için yeni çıktı yayımlanmadı.\r\n");
                    ("Derleme durduruldu", false, BUILD)
                }
                Err(e) => {
                    log(h, &format!("\r\n{e}\r\n"));
                    if job == Job::Build {
                        log(h, "Bu çalıştırma için doğrulanmış yeni çıktı yok.\r\n");
                    }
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
        place(SOURCE_LABEL, dp(49), 87, w - dp(253), dp(34));
        place(PREPARE, w - dp(195), 91, dp(147), dp(26));
        place(PATH, dp(57), 137, w - dp(432), dp(25));
        place(PASTE, w - dp(352), 132, dp(86), dp(35));
        place(DIR, w - dp(259), 132, dp(95), dp(35));
        place(ARCHIVE, w - dp(157), 132, dp(109), dp(35));
        let profile_width = (w - dp(439)).clamp(dp(184), dp(334));
        let modes_x = dp(203) + profile_width;
        place(PROFILE_LABEL, dp(29), 190, profile_width, dp(22));
        place(PROFILE, dp(29), 218, profile_width, dp(260));
        place(JOBS_LABEL, dp(45) + profile_width, 190, dp(142), dp(22));
        place(JOBS, dp(45) + profile_width, 218, dp(142), dp(145));
        place(MODE_LABEL, modes_x, 190, dp(174), dp(22));
        place(MODE, modes_x, 218, dp(174), dp(125));
        place(MODE_HINT, dp(29), 249, w - dp(335), dp(23));
        place(FAST_PYTHON, dp(29), 249, w - dp(335), dp(23));
        place(REUSE, dp(29), 273, w - dp(335), dp(24));
        place(PLAN, w - dp(286), 257, dp(109), dp(39));
        place(BUILD, w - dp(165), 257, dp(137), dp(39));
        place(LOG_LABEL, dp(28), 305, dp(160), dp(30));
        place(STATUS_LABEL, dp(190), 305, w - dp(218), dp(30));
        place(LOG, dp(43), 350, w - dp(86), b - dp(418));
        let footer = (b * 96 / SCALE.with(|x| x.get())) - 46;
        place(REPORT, dp(28), footer, dp(155), dp(36));
        place(PREVIOUS, dp(191), footer, dp(142), dp(36));
        place(STOP, w - dp(294), footer, dp(94), dp(36));
        place(COPY_PATH, w - dp(320), footer, dp(121), dp(36));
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
        if HISTORY.with(|slot| slot.borrow().report.is_none()) {
            text(
                dc,
                0,
                MUTED,
                rect(dp(29), b - dp(46), w - dp(331), dp(36)),
                "Ctrl+P   Plan   ·   F5   Derle   ·   F8   Durdur",
                0,
            );
        }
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
                control(h, "BUTTON", PREPARE, "&Eksikleri hazırla", 0x3, 4);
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
                control(
                    h,
                    "BUTTON",
                    FAST_PYTHON,
                    "Hızlı sıkıştır&ma (EXE büyüyebilir)",
                    0x3,
                    4,
                );
                control(
                    h,
                    "BUTTON",
                    REUSE,
                    "Python ZIP çalışma alanını yeniden kulla&n",
                    0x3,
                    4,
                );
                control(h, "BUTTON", PLAN, "&Planı gör", 0xb, 1);
                control(h, "BUTTON", BUILD, "&Derle", 0xb, 1);
                control(h, "BUTTON", DOCTOR, "&Araçları denetle", 0xb, 1);
                label(h, STATUS_LABEL, "Hazır", 2 | 0x80, 1);
                label(h, LOG_LABEL, "İŞLEM &GÜNLÜĞÜ", 0, 4);
                let out = control(h, "EDIT", LOG,
                    "Dosya Gezgini’nden kopyalayıp Ctrl+V ile yapıştırın veya buraya sürükleyin.\r\n\r\nPlanı gör   Proje kodunu çalıştırmadan komutları inceler.\r\nDerle       Onayınızdan sonra projeyi çalıştırıp paketler.\r\nDurdur      Yalnızca bu penceredeki derlemeyi durdurur.\r\nParalel iş  Cargo, CMake, Gradle ve Go için işçi sayısını belirler.\r\n\r\nYalnızca güvendiğiniz kaynakları derleyin.",
                    0x00200844, 3);
                control(h, "BUTTON", REPORT, "Rap&oru kopyala", 0xb, 1);
                control(h, "BUTTON", PREVIOUS, "&Önceki başarı", 0xb, 1);
                control(h, "BUTTON", STOP, "D&urdur", 0xb, 1);
                control(h, "BUTTON", COPY_PATH, "Yolu kopya&la", 0xb, 1);
                control(h, "BUTTON", REVEAL, "Dosya konumu", 0xb, 1);
                SendMessageW(out, 0xc5, 400000, 0);
                if (PATH..=PREPARE).any(|id| GetDlgItem(h, id) == 0) {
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
                *a.add(6) = dp(MIN_WINDOW.0);
                *a.add(7) = dp(MIN_WINDOW.1);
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
            0x133 | 0x138 | 0x135
                if m != 0x135
                    || [REUSE, FAST_PYTHON, PREPARE]
                        .iter()
                        .any(|&id| l == GetDlgItem(h, id)) =>
            {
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
                } else if [REUSE, FAST_PYTHON]
                    .iter()
                    .any(|&id| l == GetDlgItem(h, id))
                {
                    (0, PAPER, INK)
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
                        REVEAL => output_action(h, OutputAction::Locate),
                        COPY_PATH => output_action(h, OutputAction::CopyPath),
                        REPORT => copy_report(h),
                        PREVIOUS => show_previous(h),
                        REUSE | FAST_PYTHON | PREPARE => reset_selection(h, id),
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
                    reset_selection(h, id);
                }
                0
            }
            0x113 => {
                if w == 1 {
                    tick(h)
                } else if w == SOURCE_TIMER {
                    KillTimer(h, SOURCE_TIMER);
                    SOURCE_READY.with(|v| v.set(source(&get(GetDlgItem(h, PATH))).is_ok()));
                    update_actions(h);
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
            (true, 0x45) if shift => output_action(h, OutputAction::CopyPath),
            (true, 0x45) => output_action(h, OutputAction::Locate),
            (true, 0x43) if shift => copy_report(h),
            (true, 0x48) => show_previous(h),
            (false, 0x74) => begin(h, Job::Build),
            (false, 0x0d) if focus == path || focus == combo || focus == jobs || focus == mode => {
                begin(h, Job::Plan)
            }
            (false, 0x0d) => {
                if [
                    PASTE,
                    DIR,
                    ARCHIVE,
                    PREPARE,
                    FAST_PYTHON,
                    REUSE,
                    PLAN,
                    BUILD,
                    DOCTOR,
                    REVEAL,
                    REPORT,
                    PREVIOUS,
                    COPY_PATH,
                ]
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
    const CLASS: &str = "TezgahNative01";
    unsafe fn create_window() -> Result<H, &'static str> {
        let mut work = Rect::default();
        if SystemParametersInfoW(48, 0, &mut work, 0) == 0 {
            work = rect(0, 0, 1100, 760);
        }
        let dc = GetDC(0);
        if dc != 0 {
            let dpi = GetDeviceCaps(dc, 90);
            if dpi >= 72 {
                SCALE.with(|x| x.set(fit_dpi(dpi, work.r - work.l, work.b - work.t)))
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
        let name = wide(CLASS);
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
            background: 0, // WM_PAINT fills the entire client area.
            menu: null(),
            name: name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            return Err("Pencere sınıfı kaydedilemedi.");
        }
        let style = 0x02cf0000;
        let mut bounds = rect(0, 0, dp(868), dp(645));
        AdjustWindowRect(&mut bounds, style, 0);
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
            return Err("Masaüstü penceresi oluşturulamadı.");
        }
        Ok(h)
    }
    unsafe fn message_loop(h: H) {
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
    }
    unsafe fn release_ui() {
        UnregisterClassW(wide(CLASS).as_ptr(), GetModuleHandleW(null()));
        for f in FONTS.with(|v| v.get()) {
            DeleteObject(f);
        }
        for b in BRUSH.with(|v| v.get()) {
            DeleteObject(b);
        }
    }
    pub unsafe fn run() {
        SetProcessDPIAware();
        let ole = OleInitialize(0) >= 0;
        match create_window() {
            Ok(h) => message_loop(h),
            Err(error) => popup(0, error),
        }
        release_ui();
        if ole {
            OleUninitialize();
        }
    }

    // Exercise the real controls on the Windows runner, without showing the
    // window, starting a project, navigating Explorer or touching the clipboard.
    #[test]
    fn native_result_controls_separate_current_and_previous_builds() {
        #[link(name = "user32")]
        extern "system" {
            fn GetWindowLongW(h: H, index: i32) -> i32;
            fn IsWindowEnabled(h: H) -> i32;
            fn DestroyWindow(h: H) -> i32;
        }
        unsafe {
            let h = create_window().unwrap();
            let child = |id| GetDlgItem(h, id);
            let visible = |id| GetWindowLongW(child(id), -16) & 0x1000_0000 != 0;
            let enabled = |id| IsWindowEnabled(child(id)) != 0;
            let checked = || SendMessageW(child(REUSE), 0xf0, 0, 0) == 1;
            assert!(!enabled(REVEAL) && !visible(REPORT) && !visible(PREVIOUS));
            assert!(!visible(COPY_PATH) && !enabled(COPY_PATH) && visible(STOP));
            assert!(!visible(REUSE) && !checked());
            let prepare = child(PREPARE);
            let wants_prep = || SendMessageW(prepare, 0xf0, 0, 0) == 1;
            let opt_in = || {
                assert!(visible(PREPARE) && enabled(PREPARE) && !wants_prep());
                SendMessageW(prepare, 0xf1, 1, 0);
                SendMessageW(h, 0x111, PREPARE as usize, prepare);
                assert!(wants_prep() && get(child(LOG)).contains("Plan indirme yapmaz"));
                assert!(!busy());
            };
            assert!(!visible(PREPARE) && !enabled(PREPARE) && !wants_prep());
            assert_eq!(get(prepare).replace('&', ""), "Eksikleri hazırla");
            set(child(PATH), r"C:\Ödev\Proje.zip");
            assert!(visible(REUSE) && !checked());
            SendMessageW(child(REUSE), 0xf1, 1, 0);
            SendMessageW(h, 0x111, REUSE as usize, child(REUSE));
            assert!(checked());
            assert!(get(child(MODE_HINT)).contains("Yalnız Python"));
            set(child(PATH), r"C:\Ödev\Yeni.zip");
            assert!(visible(REUSE) && !checked());

            let fast = child(FAST_PYTHON);
            let is_fast_checked = || SendMessageW(fast, 0xf0, 0, 0) == 1;
            let choose = |id, value| {
                SendMessageW(child(id), 0x14e, value, 0); // CB_SETCURSEL
                SendMessageW(h, 0x111, (1 << 16) | id as usize, child(id)); // CBN_SELCHANGE
            };
            assert!(!visible(FAST_PYTHON) && !enabled(FAST_PYTHON) && !is_fast_checked());
            let python = PROFILES
                .iter()
                .position(|(name, _)| *name == "python")
                .unwrap();
            choose(PROFILE, python);
            assert!(visible(FAST_PYTHON) && enabled(FAST_PYTHON) && !is_fast_checked());
            assert!(visible(REUSE) && !visible(MODE_HINT));
            SendMessageW(fast, 0xf1, 1, 0);
            SendMessageW(h, 0x111, FAST_PYTHON as usize, fast);
            assert!(is_fast_checked());
            choose(JOBS, 1);
            assert!(is_fast_checked());
            choose(MODE, 1);
            assert!(!visible(FAST_PYTHON) && !enabled(FAST_PYTHON) && !is_fast_checked());
            assert!(visible(REUSE) && visible(MODE_HINT));
            choose(MODE, 0);
            assert!(visible(FAST_PYTHON) && !is_fast_checked());
            SendMessageW(fast, 0xf1, 1, 0);
            set(child(PATH), r"C:\Ödev\Proje.zip");
            assert!(visible(FAST_PYTHON) && !is_fast_checked());
            SendMessageW(fast, 0xf1, 1, 0);
            choose(PROFILE, 0);
            assert!(!visible(FAST_PYTHON) && !is_fast_checked());
            assert!(visible(REUSE) && visible(MODE_HINT));

            let fixture =
                std::env::temp_dir().join(format!("Tezgah GUI hazırlık {}", std::process::id()));
            std::fs::create_dir(&fixture).unwrap();
            let zip = fixture.join("Ders.ZIP");
            std::fs::write(&zip, b"PK").unwrap();
            let select_source = |s: &str| {
                set(child(PATH), s);
                SendMessageW(h, 0x113, SOURCE_TIMER, 0);
            };
            select_source(&fixture.to_string_lossy());
            opt_in(); // Auto + local folder
            select_source(&zip.to_string_lossy());
            opt_in(); // A new source never inherits consent.
            choose(PROFILE, python);
            opt_in(); // A profile switch resets it too.
            for id in [FAST_PYTHON, REUSE] {
                assert!(visible(id) && enabled(id));
                SendMessageW(child(id), 0xf1, 1, 0);
                SendMessageW(h, 0x111, id as usize, child(id));
            }
            assert!(wants_prep() && is_fast_checked() && checked());
            choose(MODE, 1);
            choose(JOBS, 2);
            assert!(wants_prep() && !is_fast_checked() && checked());
            BUSY.with(|slot| slot.set(true));
            update_actions(h);
            assert!(!enabled(PREPARE) && wants_prep());
            BUSY.with(|slot| slot.set(false));
            update_actions(h);
            assert!(enabled(PREPARE) && wants_prep());
            choose(
                PROFILE,
                PROFILES.iter().position(|p| p.0 == "android").unwrap(),
            );
            opt_in();
            assert!(!visible(REUSE) && !visible(FAST_PYTHON));
            for (index, _) in PROFILES.iter().enumerate() {
                choose(PROFILE, index);
                opt_in();
            }
            choose(PROFILE, 0);
            opt_in();
            set(child(PATH), r"goreli.zip");
            assert!(!visible(PREPARE) && !wants_prep());
            std::fs::remove_file(&zip).unwrap();
            select_source(&zip.to_string_lossy());
            assert!(!visible(PREPARE) && !enabled(PREPARE));
            std::fs::remove_dir(&fixture).unwrap();
            choose(MODE, 0);

            let complete = |result| {
                clear_outputs(h, false);
                let (tx, channel) = mpsc::sync_channel(4);
                tx.send(Event::Metrics(Metrics::default())).unwrap();
                tx.send(Event::Done(result)).unwrap();
                TASK.with(|slot| {
                    *slot.borrow_mut() = Some(Running {
                        channel,
                        start: Instant::now(),
                        job: Job::Build,
                        started: local_time(),
                        selection: Selection::default(),
                        metrics: Metrics::default(),
                        label: "Derleniyor",
                        seconds: 0,
                        cancel: None,
                    })
                });
                BUSY.with(|slot| slot.set(true));
                tick(h);
            };
            complete(Ok(Completion::Finished(Some(Artifacts {
                mode: Mode::Standard,
                kind: ArtifactKind::Files,
                paths: vec![r"C:\Ödev\Sonuc.exe".into()],
            }))));
            assert!(enabled(REVEAL) && visible(REPORT) && enabled(REPORT));
            assert!(visible(COPY_PATH) && enabled(COPY_PATH) && !visible(STOP));
            assert_eq!(get(child(COPY_PATH)).replace('&', ""), "Yolu kopyala");
            assert!(!visible(PREVIOUS));
            complete(Err("Kaynak okunamadı".to_string()));
            assert!(!enabled(REVEAL) && visible(REPORT) && visible(PREVIOUS));
            assert!(!visible(COPY_PATH) && !enabled(COPY_PATH) && visible(STOP));
            assert!(get(child(STATUS_LABEL)).contains("başarısız"));
            HISTORY.with(|slot| {
                let history = slot.borrow();
                assert!(history.previous().unwrap().contains("Sonuc.exe"));
                assert!(!history.report.as_ref().unwrap().contains("Sonuc.exe"));
            });
            complete(Ok(Completion::Canceled));
            assert!(!enabled(REVEAL) && visible(PREVIOUS) && enabled(PREVIOUS));
            let bounds = |id| {
                let mut area = Rect::default();
                assert_ne!(GetWindowRect(child(id), &mut area), 0);
                area
            };
            assert!(bounds(SOURCE_LABEL).r < bounds(PREPARE).l);
            assert!(bounds(PREPARE).b < bounds(ARCHIVE).t);
            assert!(bounds(REPORT).r < bounds(PREVIOUS).l);
            assert!(bounds(PREVIOUS).r < bounds(STOP).l);
            assert!(bounds(REPORT).r < bounds(COPY_PATH).l);
            assert!(bounds(COPY_PATH).r < bounds(REVEAL).l);
            set(child(PATH), r"C:\Farkli");
            assert!(!visible(REUSE) && !visible(REPORT) && !visible(PREVIOUS));
            complete(Err("Başka proje".to_string()));
            assert!(!enabled(REVEAL) && !visible(PREVIOUS));
            assert!(!visible(COPY_PATH) && !enabled(COPY_PATH));
            let go = PROFILES.iter().position(|(name, _)| *name == "go").unwrap();
            SendMessageW(child(PROFILE), 0x14e, go, 0); // CB_SETCURSEL
            SendMessageW(h, 0x111, (1 << 16) | PROFILE as usize, child(PROFILE));
            assert!(enabled(BUILD) && get(child(MODE_HINT)).contains("go.mod"));
            SendMessageW(child(MODE), 0x14e, 1, 0);
            SendMessageW(h, 0x111, (1 << 16) | MODE as usize, child(MODE));
            assert!(!enabled(BUILD) && !enabled(PLAN));
            assert!(get(child(MODE_HINT)).contains("Standart modu seçin"));
            assert_ne!(DestroyWindow(h), 0);
            release_ui();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::runner::*;
    use std::{path::Path, sync::mpsc::sync_channel};
    #[test]
    fn footer_fits_small_high_dpi_work_areas_without_rescaling_large_displays() {
        for (dpi, width, height) in [
            (144, 1366, 708),
            (120, 1280, 664),
            (192, 1024, 550),
            (168, 800, 515),
            (192, 3840, 2070),
        ] {
            let scale = fit_dpi(dpi, width, height);
            assert!((72..=dpi).contains(&scale));
            assert!(MIN_WINDOW.0 * scale / 96 <= width);
            assert!(MIN_WINDOW.1 * scale / 96 <= height);
        }
        assert_eq!(fit_dpi(144, 1920, 1000), 144);
    }
    #[test]
    fn trust_only_for_confirmed_build() {
        let dir = Path::new("D:\\Mavi Proje\\Ödev & iş.zip");
        assert!(arguments(Job::Build, dir, Selection::default(), false, None).is_err());
        assert!(arguments(
            Job::Plan,
            dir,
            Selection::new(100, 0, Mode::Standard),
            false,
            None
        )
        .is_err());
        for p in 0..PROFILES.len() {
            let a = arguments(
                Job::Build,
                dir,
                Selection::new(p, 0, Mode::Standard),
                true,
                None,
            )
            .unwrap();
            assert_eq!(a[2], dir.as_os_str());
            assert_eq!(a[4], PROFILES[p].0);
            assert_eq!(&a[6..], ["--mode", "standard", "--json"]);
            assert_eq!(a[5], "--trusted");
            assert!(!arguments(
                Job::Plan,
                dir,
                Selection::new(p, 0, Mode::Standard),
                false,
                None
            )
            .unwrap()
            .iter()
            .any(|s| s == "--trusted"));
        }
        assert_eq!(
            arguments(
                Job::Doctor,
                Path::new(""),
                Selection::default(),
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
                    let result =
                        arguments(job, project, Selection::new(profile, 0, mode), true, None);
                    if mode == Mode::Quick && matches!(*key, "node" | "custom" | "go") {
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
            arguments(
                Job::Doctor,
                project,
                Selection::new(0, 0, Mode::Quick),
                false,
                None
            )
            .unwrap(),
            ["doctor", "--json"]
        );
    }

    #[test]
    fn parallelism_is_explicit_and_never_added_to_doctor() {
        let dir = Path::new("D:\\Proje");
        for job in [Job::Plan, Job::Build] {
            assert!(!arguments(job, dir, Selection::default(), true, None)
                .unwrap()
                .iter()
                .any(|arg| arg == "--jobs"));
            assert!(arguments(
                job,
                dir,
                Selection::new(0, WORKERS.len(), Mode::Standard),
                true,
                None
            )
            .is_err());
            for workers in [1, 2] {
                let a = arguments(
                    job,
                    dir,
                    Selection::new(0, workers, Mode::Standard),
                    true,
                    None,
                )
                .unwrap();
                let i = a.iter().position(|arg| arg == "--jobs").unwrap();
                assert_eq!(a[i + 1].to_str().unwrap(), workers.to_string());
            }
        }
        let args = arguments(
            Job::Doctor,
            dir,
            Selection::new(0, 2, Mode::Standard),
            true,
            None,
        )
        .unwrap();
        assert_eq!(args, ["doctor", "--json"]);
    }
    #[test]
    fn go_profile_selects_standard_with_explicit_jobs_and_trust_only_for_build() {
        let profile = PROFILES.iter().position(|(name, _)| *name == "go").unwrap();
        let root = Path::new(r"C:\Örnek\Go programı");
        for job in [Job::Build, Job::Plan] {
            let trusted = job == Job::Build;
            let standard = Selection::new(profile, 2, Mode::Standard);
            let args = arguments(job, root, standard, trusted, None).unwrap();
            assert_eq!(args[2], root.as_os_str());
            assert!(args.windows(2).any(|a| a[0] == "--profile" && a[1] == "go"));
            assert!(args.windows(2).any(|a| a[0] == "--jobs" && a[1] == "2"));
            assert!(args
                .windows(2)
                .any(|a| a[0] == "--mode" && a[1] == "standard"));
            assert_eq!(args.iter().any(|a| a == "--trusted"), trusted);
            assert!(arguments(
                job,
                root,
                Selection::new(profile, 2, Mode::Quick),
                trusted,
                None
            )
            .is_err());
        }
    }
    #[test]
    fn quoted_manifest_selects_its_project_and_never_executes_a_file() {
        let dir = std::env::temp_dir().join(format!("Tezgâh UI & proje {}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(source(&dir.to_string_lossy()).unwrap(), dir);
        for name in [
            "Cargo.toml",
            "CMakeLists.txt",
            "go.mod",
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
