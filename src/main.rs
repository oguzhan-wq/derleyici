mod android_tools;
mod archive;
mod artifact_check;
mod batch;
mod cache_status;
mod engine;
mod golang;
mod profile;
mod provision_python;
mod python_resources;
mod python_stamp;
mod tool_readiness;

use profile::{Mode, Target};
use serde_json::{json, Value};
use std::{
    env,
    path::{Path, PathBuf},
    time::Instant,
};

type AppResult<T> = Result<T, String>;

// Keep a deliberate cancellation separate from ordinary tool or I/O failures.
enum BuildStop {
    Error(String),
    Canceled,
}
impl From<String> for BuildStop {
    fn from(message: String) -> Self {
        Self::Error(message)
    }
}
impl From<&str> for BuildStop {
    fn from(message: &str) -> Self {
        Self::Error(message.to_owned())
    }
}
type BuildResult<T> = Result<T, BuildStop>;

#[derive(Clone, Copy)]
struct Reporter {
    json: bool,
    batch_index: Option<usize>,
}
impl Reporter {
    fn new(json: bool) -> Self {
        Self {
            json,
            batch_index: None,
        }
    }
    fn with_batch_index(self, index: usize) -> Self {
        Self {
            batch_index: Some(index),
            ..self
        }
    }
    fn emit(self, event: Value) {
        if let Some(index) = self.batch_index {
            println!(
                "{}",
                json!({"kind":"batch_project_event","index":index,"event":event})
            );
        } else {
            println!("{event}");
        }
    }
    fn text(self, message: &str) {
        if let Some(index) = self.batch_index {
            for line in message.split('\n') {
                let line: String = line
                    .chars()
                    .map(|c| {
                        if c.is_control() && c != '\t' {
                            '�'
                        } else {
                            c
                        }
                    })
                    .collect();
                println!("[{index}] {line}");
            }
        } else {
            println!("{message}");
        }
    }
    fn say(self, kind: &str, message: impl AsRef<str>) {
        let message = message.as_ref();
        if self.json {
            self.emit(json!({"kind":kind,"message":message}));
        } else {
            self.text(message);
        }
    }
    fn timing(self, stage: &str, message: &str, elapsed_ms: u128) {
        if self.json {
            self.emit(
                json!({"kind":"timing","stage":stage,"message":message,"elapsed_ms":elapsed_ms}),
            );
        } else {
            self.text(&format!("{message} • {:.2} sn", elapsed_ms as f64 / 1000.));
        }
    }

    fn finish(self, outputs: &[PathBuf], plan: &profile::Plan, elapsed_ms: u128) {
        let artifact_type = if matches!(
            &plan.target,
            Target::Python {
                app_dir: Some(_),
                ..
            }
        ) {
            "application-directory"
        } else {
            "files"
        };
        let message = format!(
            "{} tamamlandı • {:.2} sn",
            plan.mode.label(),
            elapsed_ms as f64 / 1000.
        );
        if self.json {
            self.emit(json!({"kind":"result","message":message,"outputs":outputs,"mode":plan.mode.id(),"artifact_type":artifact_type,"elapsed_ms":elapsed_ms}));
        } else {
            for file in outputs {
                let kind = if artifact_type == "application-directory" {
                    "UYGULAMA KLASÖRÜ"
                } else {
                    "ÇIKTI"
                };
                self.text(&format!("{kind}: {}", file.display()));
            }
            self.text(&message);
        }
    }
}

// Win32 tools such as cmd.exe do not uniformly accept verbatim local paths.
fn native_path(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        if rest.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(rest);
        }
    }
    p
}
fn tool(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(format!("{name}{}", env::consts::EXE_SUFFIX)))
        .find(|p| {
            p.is_file()
                && !p
                    .to_string_lossy()
                    .to_lowercase()
                    .contains("\\microsoft\\windowsapps\\python")
        })
}
fn doctor(r: Reporter) {
    r.say(
        "tool",
        "PATH üzerindeki araçlar (sürüm ve eklenti denetimi derlemede yapılır):",
    );
    for name in [
        "cargo", "go", "python", "python3", "py", "node", "java", "cmake", "cl", "clang++", "g++",
        "ninja", "ccache",
    ] {
        r.say(
            "tool",
            format!(
                "{}: {}",
                name,
                tool(name)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "bulunamadı".to_owned())
            ),
        );
    }
    r.say(
        "tool",
        "Go: 1.18+ • Python: PyInstaller • Node: 25.5+ • Android: JDK + SDK + proje Gradle Wrapper • C/C++: CMake 3.15+ ve uygun derleyici (Visual Studio PATH dışında olabilir)",
    );
}

// Keep headroom for interactive desktop work. Let users opt in to more
// parallelism without changing machine-wide configuration.
fn default_jobs(cores: usize) -> usize {
    (cores / 2).clamp(1, 4)
}

fn run_with_cancel(
    r: Reporter,
    args: &[String],
    batch_cancel: Option<&engine::CancelToken>,
) -> BuildResult<()> {
    let start = Instant::now();
    let action = args.first().map(String::as_str).unwrap_or("--help");
    match action {
        "plan" | "build" => {}
        "batch" if batch_cancel.is_none() => return batch::cli(&args[1..], r),
        "cache" => return cache_status::cli(&args[1..], r.json).map_err(Into::into),
        "verify" => return artifact_check::cli(&args[1..], r.json).map_err(Into::into),
        "doctor" => {
            doctor(r);
            return Ok(());
        }
        "--version" | "-V" => {
            r.say("tool", concat!("Tezgâh ", env!("CARGO_PKG_VERSION")));
            return Ok(());
        }
        "--help" | "-h" => {
            r.say("log","tezgah doctor [--json]\ntezgah batch --file <kuyruk.json> [--plan|--trusted] [--continue-on-error] [--cancel-file <yol>] [--json]\ntezgah cache --project <klasör> [--json]\ntezgah verify --file <exe|apk> [--sha256 <hash>] [--json]\ntezgah plan --project <klasör|zip> [--profile auto|python|rust|go|node|cmake|android|custom] [--mode standard|quick] [--jobs 1..64] [--compiler-cache ccache] [--reuse-zip] [--python-compression standard|fast] [--prepare-deps] [--json]\ntezgah build --project <klasör|zip> --trusted [--profile ...] [--mode standard|quick] [--jobs 1..64] [--compiler-cache ccache] [--reuse-zip] [--python-compression standard|fast] [--prepare-deps] [--cancel-file <yol>] [--json]\n--mode quick: Cargo dev, CMake Debug, PyInstaller 6+ klasör paketi, Android debug APK. Go, Node ve özel komutlarda desteklenmez.\n--prepare-deps: İsteğe bağlı araç denetimi ve hazırlık. Plan yalnızca ön izler. Güvenilen Python/Android derlemesinde kullanıcıya özel bileşenler indirilebilir; diğer profillerde eksik araçlar raporlanır.\n--python-compression fast: Python Standart modunda tek dosya için hızlı sıkıştırma (dosya büyüyebilir). standard: PyInstaller varsayılanını kullan. Belirtmezseniz proje veya mevcut ortam geçerlidir.\n--reuse-zip: Yalnızca Python ZIP’leri. Aynı arşiv tekrar seçildiğinde doğrulanmış kaynakları ve ara dosyaları kullanır; paketleme yine çalışır.\n--compiler-cache ccache: CMake + Ninja/Makefiles için yerel derleyici önbelleği (önceden kurulu ccache gerekli).\n--jobs: Cargo, Go, CMake ve Gradle için eşzamanlı iş sayısı. Varsayılan: kullanılabilir işlemcilerin yarısı (1–4).\nYalnızca güvendiğiniz projeleri derleyin. Derleme, kod çalıştırabilir ve araçlar bağımlılık indirebilir.");
            return Ok(());
        }
        _ => return Err("Geçersiz komut. Yardım: tezgah --help".into()),
    }
    let mut path = None;
    let mut cancel_path = None;
    let mut compiler_cache = false;
    let mut compression = None;
    let mut reuse_zip = false;
    let mut prepare_deps = false;
    let mut profile = "auto";
    let mut mode = Mode::Standard;
    let mut trusted = false;
    let mut jobs = default_jobs(std::thread::available_parallelism().map_or(1, usize::from));
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--profile" => profile = it.next().ok_or("Profil eksik.")?,
            "--project" => path = Some(Path::new(it.next().ok_or("Proje yolu eksik.")?)),
            "--trusted" => trusted = true,
            "--reuse-zip" => reuse_zip = true,
            "--prepare-deps" => {
                if prepare_deps || batch_cancel.is_some() {
                    return Err(
                        "--prepare-deps yalnızca tek proje için ve bir kez verilebilir.".into(),
                    );
                }
                prepare_deps = true;
            }
            "--mode" => mode = Mode::parse(it.next().ok_or("--mode için değer eksik.")?)?,
            "--python-compression" => {
                if compression.is_some() {
                    return Err("--python-compression yalnızca bir kez verilebilir.".into());
                }
                let value = it.next().ok_or("--python-compression için değer eksik.")?;
                compression = Some(
                    profile::Compression::parse(value)
                        .map_err(|e| format!("--python-compression: {e}"))?,
                );
            }
            "--compiler-cache" => {
                if it.next().map(String::as_str) != Some("ccache") {
                    return Err("--compiler-cache için yalnızca ccache destekleniyor.".into());
                }
                compiler_cache = true;
            }
            "--cancel-file" if action == "build" => {
                if cancel_path.is_some() {
                    return Err("Yalnızca bir iptal yolu verin.".into());
                }
                cancel_path = Some(Path::new(it.next().ok_or("İptal yolu eksik.")?));
            }
            "--jobs" => {
                jobs = it
                    .next()
                    .and_then(|arg| arg.parse::<usize>().ok())
                    .filter(|n| (1..=64).contains(n))
                    .ok_or("--jobs değeri 1 ile 64 arasında bir tam sayı olmalı.")?;
            }
            "--json" => {}
            _ => return Err(format!("Bilinmeyen seçenek: {arg}").into()),
        }
    }
    if action == "build" && !trusted {
        return Err("Güven onayı eksik. Önce planı inceleyin; yalnızca güvendiğiniz projelerde --trusted kullanın.".into());
    }
    let single_cancel;
    let cancel = if let Some(shared) = batch_cancel {
        shared
    } else {
        single_cancel = engine::CancelToken::new(cancel_path)?;
        &single_cancel
    };
    cancel.checkpoint()?;
    let input = path.ok_or("--project ile kaynak klasörü veya ZIP dosyası seçin.")?;
    if input.is_file() {
        r.say(
            "log",
            if reuse_zip {
                "ZIP ve çalışma alanı doğrulanıyor…"
            } else {
                "Arşiv denetleniyor ve ayrı bir çalışma alanına açılıyor…"
            },
        );
    }
    let import_started = Instant::now();
    let workspace = if action == "plan" && (batch_cancel.is_some() || prepare_deps) {
        archive::resolve_preview(input, cancel)?
    } else {
        archive::resolve_project(input, reuse_zip, cancel)?
    };
    let root = &workspace.root;
    let status = if workspace.reused {
        "ZIP içeriği doğrulandı; mevcut çalışma alanı kullanılacak"
    } else if reuse_zip {
        "ZIP için yeni doğrulanmış çalışma alanı oluşturuldu"
    } else {
        "Arşiv açıldı ve denetlendi"
    };
    if reuse_zip && action == "plan" && !prepare_deps {
        r.say("log", status);
    }
    if input.is_file() && action == "build" {
        r.timing("import", status, import_started.elapsed().as_millis());
    }
    cancel.checkpoint()?;
    let mut plan = profile::make(
        root,
        profile,
        jobs,
        compiler_cache,
        mode,
        profile::PythonOptions {
            reuse_zip,
            compression,
        },
        batch_cancel.is_some(),
    )?;
    r.say("plan", format!("Kaynak: {}", root.display()));
    r.say("plan", format!("Profil: {}", plan.label));
    r.say("plan", format!("Derleme türü: {}", plan.mode.label()));
    match &plan.target {
        Target::Cargo { batch_dir: Some(_), .. } => r.say("plan", "Cargo kuyruk önbelleği bu projeye özeldir: .tezgah/cargo-batch."),
        Target::Go { .. }=>r.say("plan","Go 1.18+ • tek modül. Yerel araç zinciri, go.work kapalı; go.mod ve go.sum için geçici kopyalar kullanılır."),
        Target::Python { app_dir:Some(_), .. } => r.say("plan","PyInstaller 6+ gerekir. Uygulama klasörün içinden çalışır; yalnızca EXE’yi değil, tüm klasörü taşıyın."),
        Target::Android { quick_publish:Some(_), .. } => r.say("plan","Android hızlı deneme debug APK üretir. Standart da debug ise ek hız kazanımı beklenmez."),
        _=>{}
    }
    let mut python_setup = None;
    let prepare_android = prepare_deps && matches!(plan.target, Target::Android { .. });
    if prepare_deps {
        match &plan.target {
            Target::Python { .. } => {
                python_setup = Some(provision_python::inspect(root, &plan.steps, r)?);
            }
            Target::Android { .. } => {
                for note in android_tools::preview(root)? {
                    r.say("plan", note);
                }
            }
            _ => {
                for note in tool_readiness::preview(root, &plan) {
                    r.say("plan", note);
                }
                if action == "build" {
                    tool_readiness::require_for_build(root, &plan)?;
                }
            }
        }
        if action == "plan" {
            r.say(
                "plan",
                "Ön izleme: indirme, araç çalıştırma veya bağımlılık kurulumu yapılmayacak.",
            );
        }
    }
    if matches!(
        plan.target,
        profile::Target::Cargo { .. }
            | profile::Target::Go { .. }
            | profile::Target::CMake { .. }
            | profile::Target::Android { .. }
    ) {
        r.say("plan", format!("Eşzamanlı iş sınırı: {jobs}"));
    }
    #[cfg(windows)]
    r.say(
        "plan",
        "Derleme işlemi Windows’ta normalin altında öncelikle başlatılır.",
    );
    if compiler_cache {
        r.say(
            "plan",
            "CMake için yerel ccache: .tezgah/ccache. Ağ önbelleği kapalı.",
        );
    }
    if python_setup.is_some() {
        r.say(
            "plan",
            "Aşağıdaki Python adımları hazırlık başarılı olursa Tezgâh’ın ayrı Python ortamında çalışır.",
        );
    }
    for step in &plan.steps {
        if matches!(plan.target, Target::Python { .. }) && step.python_probe() {
            r.say(
                "plan",
                "  Python ortamı ve kurulu paket sürümleri denetlenecek.",
            );
            continue;
        }
        r.say(
            "plan",
            format!("  {} {:?}", step.program.display(), step.args),
        );
    }
    if let profile::Target::CMake { bin: None, .. } = &plan.target {
        r.say("plan", "CMake File API ile tek uygulama hedefi seçilir. Birden fazla hedef varsa tezgah.json içine bin ekleyin.");
    }
    if action == "build" {
        // execute checks cancellation before committing its output. A later
        // signal must not turn an already published build into a cancellation.
        let outputs = engine::execute(
            &workspace,
            &mut plan,
            python_setup,
            prepare_android,
            cancel,
            r,
        )?;
        r.finish(&outputs, &plan, start.elapsed().as_millis());
    } else {
        cancel.checkpoint()?;
        r.say("plan", "Plan hazır. Proje kodu çalıştırılmadı.");
    }
    Ok(())
}
fn main() {
    #[cfg(windows)]
    engine::maybe_run_trampoline();
    let args: Vec<_> = env::args().skip(1).collect();
    let r = Reporter::new(args.iter().any(|s| s == "--json"));
    match run_with_cancel(r, &args, None) {
        Ok(()) => {}
        Err(BuildStop::Canceled) => {
            r.say(
                "canceled",
                "Derleme iptal edildi. Bu işlem için çıktı yayımlanmadı.",
            );
            std::process::exit(130);
        }
        Err(BuildStop::Error(e)) => {
            r.say("error", format!("HATA: {e}"));
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::default_jobs;
    #[test]
    fn parallelism_leaves_headroom_and_limits_defaults() {
        assert_eq!(
            [0, 1, 2, 3, 4, 7, 8, 128].map(default_jobs),
            [1, 1, 1, 1, 2, 3, 4, 4]
        );
    }
}
