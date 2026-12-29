use crate::{native_path, python_resources, tool, AppResult};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Config {
    profile: Option<String>,
    name: Option<String>,
    entry: Option<String>,
    bin: Option<String>,
    module: Option<String>,
    variant: Option<String>,
    command: Option<String>,
    args: Vec<String>,
    outputs: Vec<String>,
    python_data: Vec<python_resources::DataSpec>,
    python_hidden_imports: Vec<String>,
    cmake_generator: Option<String>,
    #[serde(default, deserialize_with = "python_compression")]
    python_compression: Option<Compression>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    Standard,
    Fast,
}

impl Compression {
    pub fn parse(value: &str) -> AppResult<Self> {
        match value {
            "fast" => Ok(Self::Fast),
            "standard" => Ok(Self::Standard),
            _ => Err("standard veya fast seçin.".into()),
        }
    }
}

pub struct PythonOptions {
    pub reuse_zip: bool,
    pub compression: Option<Compression>,
}

// Omission preserves the packager's defaults (including inherited overrides).
// Reject explicit nulls, numbers, wrong spellings and unrecognized strings.
fn python_compression<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Compression>, D::Error> {
    let value = Value::deserialize(d)?;
    Compression::parse(value.as_str().unwrap_or_default())
        .map(Some)
        .map_err(|e| serde::de::Error::custom(format!("python_compression: {e}")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Standard,
    Quick,
}
impl Mode {
    pub fn parse(arg: &str) -> AppResult<Self> {
        match arg {
            "standard" => Ok(Self::Standard),
            "quick" => Ok(Self::Quick),
            _ => Err("--mode için standard veya quick seçin.".into()),
        }
    }
    pub fn id(self) -> &'static str {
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
}

pub enum Target {
    Go {
        out: PathBuf,
        manifest: PathBuf,
        workers: String,
    },
    Cargo {
        quick_dir: Option<PathBuf>,
        batch_dir: Option<PathBuf>,
    },
    CMake {
        bin: Option<String>,
        run_id: String,
        build: &'static str,
        configuration: &'static str,
        ninja: bool,
        ccache: bool,
    },
    Python {
        out: PathBuf,
        app_dir: Option<PathBuf>,
        resources: python_resources::Set,
        compression: Option<Compression>,
        configured_compression: Option<Compression>,
    },
    Sea {
        out: PathBuf,
        main: PathBuf,
        config: PathBuf,
    },
    Android {
        dir: PathBuf,
        task: String,
        quick_publish: Option<PathBuf>,
    },
    Custom(Vec<PathBuf>),
}
#[derive(Clone)]
pub struct Step {
    pub program: PathBuf,
    pub args: Vec<String>,
}
// Probe only during a trusted Python build, in the same interpreter/environment
// PyInstaller will see. Don't report packages, sys.path or environment values.
const PYTHON_PROBE: &str = r#"import hashlib, sys, os, json, site, importlib.metadata as md
h=hashlib.sha256()
def add(x):
    h.update(repr(x).encode('utf-8','surrogatepass'))
    h.update(bytes(1))
add((sys.version,sys.executable,sys.prefix,sys.base_prefix,sys.path))
add([(k,os.getenv(k)) for k in ('PATH','PYTHONHOME','PYTHONPATH','VIRTUAL_ENV','PYTHONOPTIMIZE','PYTHONHASHSEED','SOURCE_DATE_EPOCH','PYINSTALLER_ZLIB_COMPRESSION_LEVEL')])
# A stable package version is not evidence of unchanged editable source.
# Also detect external search roots added to sys.path by .pth files.
def real(p):
    return os.path.normcase(os.path.realpath(p))
prefixes=[real(p) for p in (sys.prefix, sys.exec_prefix, sys.base_prefix,
                            sys.base_exec_prefix, site.getusersitepackages()) if p]
dynamic=bool(os.getenv('PYTHONPATH'))
for path in sys.path:
    if not path or dynamic:
        continue
    p=real(path)
    if not any(p==base or p.startswith(base+os.sep) for base in prefixes):
        dynamic=True
    elif os.path.isdir(p):
        with os.scandir(p) as entries:
            dynamic=any(e.name.lower().endswith('.egg-link') or
                        e.name.lower().startswith('__editable__.') for e in entries)
packages=[]
for d in md.distributions():
    info=d.metadata
    packages.append((info.get('Name') or '',info.get('Version') or '',str(d.locate_file(''))))
    if not dynamic:
        try:
            url=d.read_text('direct_url.json')
            if url and json.loads(url).get('dir_info',{}).get('editable'):
                dynamic=True
        except (TypeError, ValueError, AttributeError, OSError):
            dynamic=True
for pkg in sorted(packages):
    add(pkg)
if sys.argv[1:] == ['--fast-compression']:
    # Check the active writers, not a guessed minimum version. Older versions
    # can accept the environment variable silently but ignore the setting.
    try:
        from PyInstaller.archive.writers import CArchiveWriter, ZlibArchiveWriter
        supported = (CArchiveWriter._COMPRESSION_LEVEL == ZlibArchiveWriter._COMPRESSION_LEVEL == 1)
    except Exception:
        supported = False
    if not supported:
        raise SystemExit("ERROR: python_compression: Python hızlı sıkıştırma doğrulanamadı. PyInstaller 6.22.3 ile deneyin veya ayarı kaldırın.")
    add('fast-compression-v1')
if dynamic:
    print('TEZGAH_DYNAMIC_IMPORTS')
print('TEZGAH_ENV:'+h.hexdigest())"#;
const PYTHON_DATA_VERIFY: &str = include_str!("verify_python_data.py");
impl Step {
    pub fn python_resource_check(&self) -> bool {
        self.args.iter().any(|arg| arg == PYTHON_DATA_VERIFY)
    }
    pub fn resource_check(&self, output: &Path, checks: Vec<String>) -> Self {
        let mut args: Vec<_> = self
            .args
            .iter()
            .take_while(|arg| *arg != "-m")
            .cloned()
            .collect();
        args.extend(["-E", "-B", "-X", "utf8", "-c", PYTHON_DATA_VERIFY].map(str::to_owned));
        args.push(output.to_string_lossy().into_owned());
        args.extend(checks);
        Self {
            program: self.program.clone(),
            args,
        }
    }
    pub fn python_probe(&self) -> bool {
        self.args.iter().any(|s| s == PYTHON_PROBE)
    }
    fn new(program: impl Into<PathBuf>, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|x| x.to_string()).collect(),
        }
    }
}
pub struct Plan {
    pub mode: Mode,
    pub label: &'static str,
    pub steps: Vec<Step>,
    pub target: Target,
}

pub fn relative(s: &str) -> AppResult<PathBuf> {
    let path = PathBuf::from(s);
    if s.is_empty()
        || s.contains(':')
        || s.chars().any(char::is_control)
        || !path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        || s.split(['\\', '/']).any(|p| p == "..")
    {
        return Err(format!(
            "Yol proje klasörüne göre olmalı ve '..' içermemeli: {s}"
        ));
    }
    Ok(path)
}
pub fn contained(root: &Path, p: &Path) -> AppResult<PathBuf> {
    let real = native_path(
        p.canonicalize()
            .map_err(|e| format!("{}: {e}", p.display()))?,
    );
    if !real.starts_with(root) {
        return Err(format!("Proje dışına giden bağlantı: {}", p.display()));
    }
    Ok(real)
}
pub(crate) fn identifier(name: &str) -> AppResult<&str> {
    if name.is_empty()
        || name.starts_with(['-', '.'])
        || name.ends_with('.')
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "Geçersiz ad: {name}. Harf, rakam, nokta, alt çizgi veya tire kullanın."
        ));
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL"].contains(&base.as_str())
        || ((base.starts_with("LPT") || base.starts_with("COM"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit())
    {
        return Err("Windows için ayrılmış bir dosya adı seçtiniz.".into());
    }
    Ok(name)
}
fn read_config<T: serde::de::DeserializeOwned>(root: &Path, name: &str) -> AppResult<T> {
    let path = contained(root, &root.join(name))?;
    if !path.is_file() || fs::metadata(&path).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024 {
        return Err(format!("{name} geçersiz veya çok büyük."));
    }
    let data = fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(data.trim_start_matches('\u{feff}')).map_err(|e| format!("{name}: {e}"))
}
pub fn verify_python_resources(
    root: &Path,
    resources: &python_resources::Set,
    configured_compression: Option<Compression>,
) -> AppResult<()> {
    if configured_compression.is_some()
        || !resources.is_empty()
        || root.join("tezgah.json").exists()
    {
        let current: Config = read_config(root, "tezgah.json")?;
        if configured_compression != current.python_compression {
            return Err("python_compression: ayar değişti. Tekrar derleyin.".into());
        }
        if current.python_data != resources.source_specs
            || current.python_hidden_imports != resources.imports
        {
            return Err("python_data/python_hidden_imports: tezgah.json paketleme sırasında değişti. Tekrar derleyin.".into());
        }
    }
    Ok(())
}
fn select(root: &Path, c: &Config, requested: &str) -> AppResult<String> {
    if requested != "auto" {
        return Ok(requested.to_owned());
    }
    if let Some(ref x) = c.profile {
        if x != "auto" {
            return Ok(x.clone());
        }
    }
    if c.command.is_some() {
        return Ok("custom".into());
    }
    let mut choices = Vec::new();
    for (p, signals) in [
        ("rust", &["Cargo.toml"][..]),
        ("go", &["go.mod"][..]),
        ("cmake", &["CMakeLists.txt"][..]),
        ("python", &["main.py", "app.py", "pyproject.toml"][..]),
        ("node", &["package.json", "index.js", "index.cjs"][..]),
        (
            "android",
            &[
                "gradlew.bat",
                "gradlew",
                "settings.gradle",
                "settings.gradle.kts",
            ][..],
        ),
    ] {
        if signals.iter().any(|n| root.join(n).is_file()) {
            choices.push(p);
        }
    }
    if choices.is_empty() {
        if let Some(s) = &c.entry {
            if s.ends_with(".py") {
                return Ok("python".into());
            }
            if s.ends_with(".js") || s.ends_with(".cjs") {
                return Ok("node".into());
            }
        }
        if single_py(root).is_some() {
            return Ok("python".into());
        }
    }
    match choices.as_slice() {
        [] => Err("Proje türü tanınmadı. Kaynak kökünü seçin veya tezgah.json ekleyin.".into()),
        [p] => Ok(p.to_string()),
        _ => Err(format!(
            "Birden fazla proje bulundu: {}. Tek bir profil seçin.",
            choices.join(", ")
        )),
    }
}
fn single_py(root: &Path) -> Option<String> {
    let mut items = fs::read_dir(root).ok()?.flatten().filter(|x| {
        x.path().extension().and_then(|s| s.to_str()) == Some("py") && x.path().is_file()
    });
    let first = items.next()?.file_name().into_string().ok()?;
    items.next().is_none().then_some(first)
}

fn entry(root: &Path, s: &str) -> AppResult<PathBuf> {
    let p = root.join(relative(s)?);
    if !p.is_file() {
        return Err(format!(
            "Giriş dosyası yok: {s}. tezgah.json içinde entry ayarlayın."
        ));
    }
    contained(root, &p)
}
fn pick_tool(names: &[&str]) -> PathBuf {
    names
        .iter()
        .find_map(|n| tool(n))
        .unwrap_or_else(|| PathBuf::from(names[0]))
}
pub fn make(
    root: &Path,
    requested: &str,
    jobs: usize,
    ccache: bool,
    mode: Mode,
    python: PythonOptions,
    batch: bool,
) -> AppResult<Plan> {
    let quick = mode == Mode::Quick;
    let jobs = jobs.to_string();
    let c: Config = if root.join("tezgah.json").exists() {
        read_config(root, "tezgah.json")?
    } else {
        Config::default()
    };
    let profile = select(root, &c, requested)?;
    if profile != "python" && (!c.python_data.is_empty() || !c.python_hidden_imports.is_empty()) {
        return Err(
            "python_data/python_hidden_imports yalnızca Python profilinde kullanılabilir.".into(),
        );
    }
    if profile != "python" && c.python_compression.is_some() {
        return Err("python_compression yalnızca Python profilinde kullanılabilir.".into());
    }
    if python.compression.is_some() && (profile != "python" || quick) {
        return Err(
            "--python-compression yalnızca Python profilinin Standart modunda kullanılabilir."
                .into(),
        );
    }
    if python.reuse_zip && profile != "python" {
        return Err("--reuse-zip yalnızca Python ZIP dosyaları ile kullanılabilir.".into());
    }
    if c.cmake_generator.is_some() && profile != "cmake" {
        return Err("cmake_generator yalnızca CMake profilinde kullanılabilir.".into());
    }
    if ccache && profile != "cmake" {
        return Err("--compiler-cache ccache yalnızca CMake profilinde destekleniyor.".into());
    }
    if quick && matches!(profile.as_str(), "node" | "custom" | "go") {
        return Err(format!(
            "{profile} profilinde hızlı deneme desteklenmiyor. --mode standard kullanın."
        ));
    }
    let mut steps = vec![];
    let id = format!(
        "{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    );
    let dir = root
        .join(".tezgah")
        .join(if quick { "dist-quick" } else { "dist" })
        .join(&id);
    let output = || -> AppResult<PathBuf> {
        let fallback = root
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| identifier(s).is_ok())
            .unwrap_or("Uygulama");
        Ok(dir.join(format!(
            "{}{}",
            identifier(c.name.as_deref().unwrap_or(fallback))?,
            std::env::consts::EXE_SUFFIX
        )))
    };
    let (label, target) = match profile.as_str() {
        "go" => {
            let package = crate::golang::package(root, c.entry.as_deref())?;
            let out = output()?;
            let manifest = dir.join(".tezgah-go.mod");
            let step = Step::new(
                pick_tool(&["go"]),
                &[
                    "build",
                    "-buildmode=exe",
                    "-buildvcs=false",
                    "-trimpath",
                    "-p",
                    &jobs,
                    "-modfile",
                    &manifest.to_string_lossy(),
                    "-o",
                    &out.to_string_lossy(),
                    &package,
                ],
            );
            steps.push(step);
            (
                "Go / go build",
                Target::Go {
                    out,
                    manifest,
                    workers: jobs,
                },
            )
        }
        "rust" => {
            if !root.join("Cargo.toml").is_file() {
                return Err("Cargo.toml bulunamadı.".into());
            }
            const QUICK_CARGO: &str = ".tezgah/cargo-quick";
            const BATCH_CARGO: &str = ".tezgah/cargo-batch";
            let batch_dir = (batch && !quick).then(|| root.join(BATCH_CARGO));
            let mut s = Step::new(pick_tool(&["cargo"]), &["build"]);
            if quick {
                s.args
                    .extend(["--profile", "dev", "--target-dir", QUICK_CARGO].map(str::to_owned));
            } else {
                s.args.push("--release".into());
                if batch_dir.is_some() {
                    s.args
                        .extend(["--target-dir", BATCH_CARGO].map(str::to_owned));
                }
            }
            s.args.extend(
                ["--jobs", &jobs, "--message-format=json-render-diagnostics"].map(str::to_owned),
            );
            if let Some(name) = &c.bin {
                s.args
                    .extend(["--bin".into(), identifier(name)?.to_owned()]);
            }
            if root.join("Cargo.lock").is_file() {
                s.args.push("--locked".into())
            }
            steps.push(s);
            (
                if quick {
                    "Rust / Cargo • dev"
                } else {
                    "Rust / Cargo • release"
                },
                Target::Cargo {
                    quick_dir: quick.then(|| root.join(QUICK_CARGO)),
                    batch_dir,
                },
            )
        }
        "cmake" => {
            entry(root, "CMakeLists.txt")?;
            if let Some(name) = &c.bin {
                identifier(name)?;
            }
            let cmake = pick_tool(&["cmake"]);
            let ninja = match c.cmake_generator.as_deref() {
                None => None,
                Some("ninja") => {
                    let exe = tool("ninja").ok_or(
                        "Ninja PATH üzerinde bulunamadı. Ninja'yı kurun veya cmake_generator ayarını kaldırın.",
                    )?;
                    let location = exe
                        .to_str()
                        .map(|s| s.replace('\\', "/"))
                        .filter(|s| !s.contains([';', '\n', '\r']))
                        .ok_or("Ninja yolu CMake araç ayarına uygun değil.")?;
                    Some(location)
                }
                Some(_) => return Err("cmake_generator için yalnızca ninja destekleniyor.".into()),
            };
            let build_dir = match (ninja.is_some(), quick, ccache) {
                (false, false, false) => ".tezgah/cmake",
                (false, false, true) => ".tezgah/cmake-ccache",
                (false, true, false) => ".tezgah/cmake-debug",
                (false, true, true) => ".tezgah/cmake-ccache-debug",
                (true, false, false) => ".tezgah/cmake-ninja",
                (true, false, true) => ".tezgah/cmake-ninja-ccache",
                (true, true, false) => ".tezgah/cmake-ninja-debug",
                (true, true, true) => ".tezgah/cmake-ninja-ccache-debug",
            };
            let configuration = if quick { "Debug" } else { "Release" };
            let mut configure = Step::new(
                &cmake,
                &[
                    "-S",
                    ".",
                    "-B",
                    build_dir,
                    &format!("-DCMAKE_BUILD_TYPE={configuration}"),
                ],
            );
            if let Some(location) = ninja {
                configure.args.extend([
                    "-G".to_owned(),
                    "Ninja".to_owned(),
                    format!("-DCMAKE_MAKE_PROGRAM:FILEPATH={location}"),
                ]);
            }
            if ccache {
                let exe=tool("ccache").ok_or("ccache PATH üzerinde bulunamadı. Kurulu ccache kullanın veya bu seçeneği kaldırın.")?;
                let value = exe
                    .to_str()
                    .map(|s| s.replace('\\', "/"))
                    .filter(|s| !s.contains([';', '\n', '\r']))
                    .ok_or("ccache yolu CMake başlatıcı ayarına uygun değil.")?;
                configure
                    .args
                    .push(format!("-DCMAKE_C_COMPILER_LAUNCHER:FILEPATH={value}"));
                configure
                    .args
                    .push(format!("-DCMAKE_CXX_COMPILER_LAUNCHER:FILEPATH={value}"));
            }
            steps.push(configure);
            let mut build = Step::new(
                cmake,
                &[
                    "--build",
                    build_dir,
                    "--config",
                    configuration,
                    "--parallel",
                    &jobs,
                ],
            );
            if let Some(name) = &c.bin {
                build.args.extend(["--target".to_owned(), name.clone()]);
            }
            steps.push(build);
            (
                if quick {
                    "C/C++ / CMake • Debug"
                } else {
                    "C/C++ / CMake • Release"
                },
                Target::CMake {
                    bin: c.bin,
                    run_id: id,
                    build: build_dir,
                    configuration,
                    ninja: c.cmake_generator.is_some(),
                    ccache,
                },
            )
        }
        "python" => {
            let file = c
                .entry
                .clone()
                .or_else(|| {
                    ["main.py", "app.py"]
                        .iter()
                        .find(|n| root.join(n).is_file())
                        .map(|n| n.to_string())
                })
                .or_else(|| single_py(root))
                .ok_or("Python giriş dosyası belirsiz. tezgah.json içinde entry ayarlayın.")?;
            let src = entry(root, &file)?;
            crate::python_stamp::check_entry(root, &src)?;
            if !file.ends_with(".py") {
                return Err("Python için .py dosyası seçin.".into());
            }
            let out = output()?;
            let local = root.join(if cfg!(windows) {
                ".venv/Scripts/python.exe"
            } else {
                ".venv/bin/python"
            });
            let py = if local.is_file() {
                local
            } else if cfg!(windows) {
                pick_tool(&["python", "python3", "py"])
            } else {
                pick_tool(&["python3", "python"])
            };
            let mut s = Step::new(&py, &[]);
            if py.file_stem().and_then(|s| s.to_str()) == Some("py") {
                s.args.push("-3".into())
            }
            // Parse bytes in isolated mode: no entry-module imports, side effects or .pyc files.
            let mut preflight = Step::new(&py, &[]);
            preflight.args.clone_from(&s.args);
            preflight.args.extend([
                "-I", "-S", "-c",
                "import sys, pathlib; p = pathlib.Path(sys.argv[1]); compile(p.read_bytes(), str(p), 'exec')",
                &src.to_string_lossy()
            ].map(str::to_owned));
            steps.push(preflight);
            let mut probe = s.clone();
            probe
                .args
                .extend(["-B", "-c", PYTHON_PROBE].map(str::to_owned));
            let compression = if quick {
                None
            } else {
                python.compression.or(c.python_compression)
            };
            if compression == Some(Compression::Fast) {
                probe.args.push("--fast-compression".into());
            }
            steps.push(probe);
            let name = out.file_name().unwrap().to_string_lossy();
            let name = name
                .strip_suffix(std::env::consts::EXE_SUFFIX)
                .unwrap_or(&name);
            let resources =
                python_resources::Set::new(root, &dir, c.python_data, c.python_hidden_imports)?;
            let (work, spec) = resources.scratch_dirs().unwrap_or_else(|| {
                if quick {
                    (".tezgah/py-work-quick".into(), ".tezgah/spec-quick".into())
                } else {
                    (".tezgah/py-work".into(), ".tezgah/spec".into())
                }
            });
            s.args.extend(
                [
                    "-m",
                    "PyInstaller",
                    if quick { "--onedir" } else { "--onefile" },
                    "--noconfirm",
                    "--noupx",
                    "--distpath",
                    &dir.to_string_lossy(),
                    "--workpath",
                    &work.to_string_lossy(),
                    "--specpath",
                    &spec.to_string_lossy(),
                    "--name",
                    name,
                ]
                .map(str::to_owned),
            );
            let (out, app_dir) = if quick {
                let app_dir = dir.join(name);
                // PyInstaller 6+ bundle convention; require the sidecar runtime during verification.
                s.args
                    .extend(["--contents-directory".to_owned(), "_internal".to_owned()]);
                (
                    app_dir.join(out.file_name().expect("generated name")),
                    Some(app_dir),
                )
            } else {
                (out, None)
            };
            resources.append_args(&mut s.args, &src.to_string_lossy())?;
            steps.push(s);
            (
                match (quick, compression) {
                    (true, _) if c.python_compression.is_some() => "Python / PyInstaller • uygulama klasörü • proje sıkıştırma ayarı yalnızca Standart modda geçerlidir",
                    (true, _) => "Python / PyInstaller • uygulama klasörü",
                    (false, None) => "Python / PyInstaller • tek dosya",
                    (false, Some(Compression::Standard)) => "Python / PyInstaller • tek dosya • standart sıkıştırma",
                    (false, Some(Compression::Fast)) => "Python / PyInstaller • tek dosya • hızlı sıkıştırma (dosya büyüyebilir)",
                },
                Target::Python {
                    out,
                    app_dir,
                    resources,
                    compression,
                    configured_compression: c.python_compression,
                },
            )
        }
        "node" => {
            let pkg: Value = if root.join("package.json").is_file() {
                read_config(root, "package.json")?
            } else {
                Value::Null
            };
            let file = c
                .entry
                .as_deref()
                .or_else(|| pkg["main"].as_str())
                .unwrap_or(if root.join("index.js").is_file() {
                    "index.js"
                } else {
                    "index.cjs"
                });
            let src = entry(root, file)?;
            let out = output()?;
            let node = pick_tool(&["node"]);
            let esbuild = root.join("node_modules/esbuild/bin/esbuild");
            let main = if esbuild.is_file() {
                let bundle = dir.join("bundle.cjs");
                let mut s = Step::new(&node, &[&esbuild.to_string_lossy()]);
                if !cfg!(windows) {
                    // On Unix the esbuild installer may replace the JS launcher with a native binary.
                    use std::io::Read;
                    let mut sig = [0; 2];
                    if fs::File::open(&esbuild)
                        .and_then(|mut f| f.read_exact(&mut sig))
                        .is_ok()
                        && sig != *b"#!"
                    {
                        s = Step::new(esbuild, &[])
                    }
                }
                s.args.extend([
                    src.display().to_string(),
                    "--bundle".into(),
                    "--platform=node".into(),
                    "--format=cjs".into(),
                    format!("--outfile={}", bundle.display()),
                ]);
                steps.push(s);
                bundle
            } else {
                if (pkg["dependencies"]
                    .as_object()
                    .is_some_and(|x| !x.is_empty())
                    && c.entry.is_none())
                    || !(file.ends_with(".cjs") || file.ends_with(".js") && pkg["type"] != "module")
                {
                    return Err("Bu Node projesinde yerel esbuild gerekli. Alternatif: tek dosyalık CommonJS paketini tezgah.json içindeki entry ile seçin.".into());
                }
                src
            };
            steps.push(Step::new(&node, &["--check", &main.to_string_lossy()]));
            let config = dir.join("sea.json");
            steps.push(Step::new(node, &["--build-sea", &config.to_string_lossy()]));
            (
                "Node.js / SEA • Node 25.5+",
                Target::Sea { out, main, config },
            )
        }
        "android" => {
            let module = identifier(c.module.as_deref().unwrap_or("app"))?;
            let variant = c.variant.as_deref().unwrap_or("debug");
            if quick && variant == "release" {
                return Err("Bu projede Android variant release. Hızlı deneme yalnız debug APK üretir; --mode standard kullanın.".into());
            }
            let title = match variant {
                "debug" => "Debug",
                "release" => "Release",
                _ => return Err("Android variant: debug veya release.".into()),
            };
            let wrapper = if cfg!(windows) {
                "gradlew.bat"
            } else {
                "gradlew"
            };
            let file = entry(root, wrapper)?;
            let task = format!(":{module}:assemble{title}");
            let mut s = if cfg!(windows) {
                Step::new(file, &[])
            } else {
                Step::new(pick_tool(&["sh"]), &["./gradlew"])
            };
            s.args.extend([
                task.clone(),
                "--build-cache".into(),
                format!("--max-workers={jobs}"),
                "--console=plain".into(),
            ]);
            steps.push(s);
            let dir = root.join(module).join("build/outputs/apk").join(variant);
            (
                if quick {
                    "Android / Gradle • debug APK"
                } else {
                    "Android / Gradle • APK"
                },
                Target::Android {
                    dir,
                    task,
                    quick_publish: quick.then_some(root.join(".tezgah/dist-quick").join(&id)),
                },
            )
        }
        "custom" => {
            let command = c
                .command
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or("tezgah.json içinde command gerekli.")?;
            let p = Path::new(command);
            let program = if p.is_absolute() {
                p.to_owned()
            } else if p.components().count() > 1 {
                entry(root, command)?
            } else {
                p.to_owned()
            };
            let ext = program
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "bat" | "cmd") {
                return Err(
                    "Özel komut doğrudan çalıştırılabilen bir program olmalı (.bat/.cmd değil)."
                        .into(),
                );
            }
            if c.outputs.is_empty() {
                return Err("tezgah.json içinde en az bir outputs yolu gerekli.".into());
            }
            let outputs = c
                .outputs
                .iter()
                .map(|s| relative(s).map(|f| root.join(f)))
                .collect::<AppResult<Vec<_>>>()?;
            steps.push(Step {
                program,
                args: c.args,
            });
            ("Özel / tezgah.json", Target::Custom(outputs))
        }
        _ => return Err(format!("Bilinmeyen profil: {profile}")),
    };
    Ok(Plan {
        mode,
        label,
        steps,
        target,
    })
}

#[cfg(test)]
#[test]
fn python_probe_disables_reuse_for_external_search_roots() {
    // Only a transient, self-authored distribution; the user's environment
    // and site-packages must neither be read for this test nor modified.
    let Some(py) = tool("python").or_else(|| tool("python3")) else {
        return;
    };
    let test = r#"import contextlib, io, os, site, sys, pathlib, tempfile
if sys.version_info < (3,8):
    sys.exit(0)
def dynamic():
    output=io.StringIO()
    with contextlib.redirect_stdout(output):
        exec(sys.argv[1], {})
    lines=output.getvalue().splitlines()
    assert lines[-1].startswith('TEZGAH_ENV:')
    return 'TEZGAH_DYNAMIC_IMPORTS' in lines

with tempfile.TemporaryDirectory() as temp:
    base=pathlib.Path(temp)
    packages=base/'env'
    info=packages/'fixture-1.dist-info'
    info.mkdir(parents=True)
    (info/'METADATA').write_text('Name: fixture\nVersion: 1\n')
    sys.prefix=str(packages)
    sys.path.append(str(packages))
    assert not dynamic(), 'clean environment'
    url=info/'direct_url.json'
    url.write_text('{"dir_info":{"editable":true}}')
    assert dynamic(), 'editable install'
    url.write_text('{"dir_info":{"editable":false}}')
    assert not dynamic(), 'ordinary install'
    link=packages/'fixture.egg-link'
    link.write_text('../fixture')
    assert dynamic(), 'legacy editable install'
    link.unlink()
    os.environ['PYTHONPATH']='.'
    assert dynamic(), 'nonempty PYTHONPATH'
    del os.environ['PYTHONPATH']
    (base/'fixture').mkdir()
    (packages/'example.pth').write_text('../fixture\n')
    site.addsitedir(str(packages))
    assert dynamic(), 'external path from .pth'
"#;
    let result = std::process::Command::new(py)
        .args(["-I", "-S", "-B", "-c", test, PYTHON_PROBE])
        .env_remove("PYTHONPATH")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(test)]
#[test]
fn probe_fingerprints_compression_and_detects_unsupported_writers() {
    let Some(py) = tool("python").or_else(|| tool("python3")) else {
        return;
    };
    // Run the real probe with isolated standard-library-only stubs. No wheel
    // installation is needed to reproduce a missing or partially capable writer.
    let test = r#"import contextlib, io, os, sys, types
if sys.version_info < (3,8):
    sys.exit(0)
probe = sys.argv[1]
key = 'PYINSTALLER_ZLIB_COMPRESSION_LEVEL'
def run(fast=False):
    sys.argv = ['-c'] + (['--fast-compression'] if fast else [])
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        exec(probe, {})
    value = out.getvalue().splitlines()[-1]
    assert value.startswith('TEZGAH_ENV:')
    return value
os.environ.pop(key, None)
original = run()
os.environ[key] = '9'
assert run() != original and os.environ[key] == '9'
os.environ[key] = '1'
inherited = run()
assert inherited != original
writers = types.ModuleType('PyInstaller.archive.writers')
sys.modules[writers.__name__] = writers
for pkg, pyz in [(None, None), (9, 6), (1, 6), (9, 1)]:
    writers.CArchiveWriter = types.SimpleNamespace(_COMPRESSION_LEVEL=pkg)
    writers.ZlibArchiveWriter = types.SimpleNamespace(_COMPRESSION_LEVEL=pyz)
    try:
        run(True)
    except SystemExit as err:
        assert 'python_compression' in str(err)
    else:
        raise AssertionError('unsupported compression was silently accepted')
    assert run() == inherited
writers.CArchiveWriter._COMPRESSION_LEVEL = 1
writers.ZlibArchiveWriter._COMPRESSION_LEVEL = 1
active = run(True)
assert active != inherited and active == run(True)
"#;
    let result = std::process::Command::new(py)
        .args(["-I", "-S", "-B", "-c", test, PYTHON_PROBE])
        .env_remove("PYTHONPATH")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
