mod archive;
mod engine;
mod profile;

use serde_json::json;
use std::{
    env,
    path::{Path, PathBuf},
    time::Instant,
};

type AppResult<T> = Result<T, String>;

#[derive(Clone, Copy)]
struct Reporter {
    json: bool,
}
impl Reporter {
    fn say(self, kind: &str, message: impl AsRef<str>) {
        let message = message.as_ref();
        if self.json {
            println!("{}", json!({"kind":kind,"message":message}));
        } else {
            println!("{}", message);
        }
    }
    fn finish(self, outputs: &[PathBuf], elapsed_ms: u128) {
        let message = format!("Tamamlandı • {:.2} sn", elapsed_ms as f64 / 1000.);
        if self.json {
            println!(
                "{}",
                json!({"kind":"result","message":message,"outputs":outputs,"elapsed_ms":elapsed_ms})
            );
        } else {
            for file in outputs {
                println!("ÇIKTI: {}", file.display());
            }
            println!("{message}");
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
        "cargo", "python", "python3", "py", "node", "java", "cmake", "cl", "clang++", "g++",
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
        "Python: PyInstaller • Node: 25.5+ • Android: JDK + SDK + proje Gradle Wrapper • C/C++: CMake 3.15+ ve uygun derleyici (Visual Studio PATH dışında olabilir)",
    );
}

// Keep headroom for interactive desktop work. Let users opt in to more
// parallelism without changing machine-wide configuration.
fn default_jobs(cores: usize) -> usize {
    (cores / 2).clamp(1, 4)
}

fn run(r: Reporter, args: Vec<String>) -> AppResult<()> {
    let start = Instant::now();
    let action = args.first().map(String::as_str).unwrap_or("--help");
    match action {
        "plan" | "build" => {}
        "doctor" => {
            doctor(r);
            return Ok(());
        }
        "--version" | "-V" => {
            r.say("tool", concat!("Tezgâh ", env!("CARGO_PKG_VERSION")));
            return Ok(());
        }
        "--help" | "-h" => {
            r.say("log","tezgah doctor [--json]\ntezgah plan --project <klasör|zip> [--profile auto|python|rust|node|cmake|android|custom] [--jobs 1..64] [--json]\ntezgah build --project <klasör|zip> --trusted [--profile ...] [--jobs 1..64] [--json]\n--jobs: Cargo, CMake ve Gradle için eşzamanlı iş sayısı. Varsayılan: kullanılabilir işlemcilerin yarısı (1–4).\nYalnızca güvendiğiniz projeleri derleyin. Derleme, kod çalıştırabilir ve araçlar bağımlılık indirebilir.");
            return Ok(());
        }
        _ => return Err("Geçersiz komut. Yardım: tezgah --help".into()),
    }
    let mut path = None;
    let mut profile = "auto";
    let mut trusted = false;
    let mut jobs = default_jobs(std::thread::available_parallelism().map_or(1, usize::from));
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--profile" => profile = it.next().ok_or("Profil eksik.")?,
            "--project" => path = Some(Path::new(it.next().ok_or("Proje yolu eksik.")?)),
            "--trusted" => trusted = true,
            "--jobs" => {
                jobs = it
                    .next()
                    .and_then(|arg| arg.parse::<usize>().ok())
                    .filter(|n| (1..=64).contains(n))
                    .ok_or("--jobs değeri 1 ile 64 arasında bir tam sayı olmalı.")?;
            }
            "--json" => {}
            _ => return Err(format!("Bilinmeyen seçenek: {arg}")),
        }
    }
    if action == "build" && !trusted {
        return Err("Güven onayı eksik. Önce planı inceleyin; yalnızca güvendiğiniz projelerde --trusted kullanın.".into());
    }
    let input = path.ok_or("--project ile kaynak klasörü veya ZIP dosyası seçin.")?;
    if input.is_file() {
        r.say(
            "log",
            "Arşiv denetleniyor ve ayrı bir çalışma alanına açılıyor…",
        );
    }
    let root = native_path(archive::resolve_project(input)?);
    let plan = profile::make(&root, profile, jobs)?;
    r.say("plan", format!("Kaynak: {}", root.display()));
    r.say("plan", format!("Profil: {}", plan.label));
    if matches!(
        plan.target,
        profile::Target::Cargo | profile::Target::CMake { .. } | profile::Target::Android { .. }
    ) {
        r.say("plan", format!("Eşzamanlı iş sınırı: {jobs}"));
    }
    #[cfg(windows)]
    r.say(
        "plan",
        "Derleme işlemi Windows’ta normalin altında öncelikle başlatılır.",
    );
    for step in &plan.steps {
        r.say(
            "plan",
            format!("  {} {:?}", step.program.display(), step.args),
        );
    }
    if let profile::Target::CMake { bin: None, .. } = &plan.target {
        r.say("plan", "CMake File API ile tek uygulama hedefi seçilir. Birden fazla hedef varsa tezgah.json içine bin ekleyin.");
    }
    if action == "build" {
        let outputs = engine::execute(&root, &plan, r)?;
        r.finish(&outputs, start.elapsed().as_millis());
    } else {
        r.say("plan", "Plan hazır. Proje kodu çalıştırılmadı.");
    }
    Ok(())
}
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let r = Reporter {
        json: args.iter().any(|s| s == "--json"),
    };
    if let Err(e) = run(r, args) {
        r.say("error", format!("HATA: {e}"));
        std::process::exit(1);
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
