//! Opt-in Python preparation. Planning reads a bounded set of declarations;
//! running tools belongs only to the trusted build, under the project lock.
//! A private venv keeps package installation out of both the selected Python
//! and the source tree. Neither the venv nor PyInstaller is a sandbox.
use crate::{
    archive::plain,
    engine::{provision_step, CancelToken},
    native_path,
    profile::Step,
    AppResult, BuildResult, BuildStop, Reporter,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const INSTALLER: &str = "PyInstaller>=6,<7";
const MAX_INPUT: u64 = 64 * 1024;
const MAX_ARGS: usize = 12 * 1024;
const INVALID: &str = "requirements.txt: UTF-8, en fazla 64 KiB ve 128 paket kullanın.";
const CACHE: &str = "Tezgâh Python ortamı doğrudan, yerel bir klasör olmalı.";
const PYTHON: &str = "Python 3 bulunamadı. Python 3.9+ ve venv desteği gerekli; bilgisayardaki Python kurulumu değiştirilmedi.";
const CHANGED: &str =
    "requirements.txt hazırlık sırasında değişti. Paketleri inceleyip yeniden deneyin.";

// Ask the actual interpreter (including py.exe -3), not the installer's file
// name. A launcher can resolve to a different runtime after an upgrade.
const IDENTIFY: &str = r#"import sys, os, hashlib
if sys.version_info[:2] < (3, 9):
    raise SystemExit("ERROR: Python 3.9+ gerekli; 3.12 önerilir.")
with open(sys.argv[1],"rb") as src:
    compile(src.read(),sys.argv[1],"exec")
p=os.path.realpath(getattr(sys, '_base_executable', None) or sys.executable)
m=os.stat(p)
key=(p,sys.version,sys.platform,sys.maxsize,sys.base_prefix,m.st_size,m.st_mtime_ns)
with open("runtime","xb") as f:
    f.write(hashlib.sha256(repr(key).encode("utf-8","surrogatepass")).hexdigest().encode())
"#;

// pip check covers transitive dependencies; this also checks the requested
// top-level versions, proper virtual environment and PyInstaller's import.
const CHECK: &str = r#"import os, sys, site, importlib.metadata as md
from pip._vendor.packaging.requirements import Requirement
base=os.path.normcase(os.path.realpath(sys.argv[1]))
def real(path):
    return os.path.normcase(os.path.realpath(path))
if real(sys.prefix)!=base or real(sys.base_prefix)==base or site.ENABLE_USER_SITE:
    raise SystemExit("ERROR: Python ortamı yalıtılmış değil.")
for spec in sys.argv[4:]:
    req=Requirement(spec)
    dist=md.distribution(req.name)
    if not real(dist.locate_file('')).startswith(base+os.sep) or not req.specifier.contains(dist.version, prereleases=True):
        raise SystemExit("ERROR: Paket doğrulanamadı: "+req.name)
import PyInstaller
if not real(PyInstaller.__file__).startswith(base+os.sep):
    raise SystemExit("ERROR: PyInstaller proje ortamının dışında.")
print("PyInstaller "+PyInstaller.__version__)
"#;

// Only a hint: do not execute source, import discovered names or use names
// to select distributions (e.g. "PIL" is not the package name "Pillow").
const CHECK_IMPORTS: &str = r#"import ast, os, sys
from importlib.machinery import BuiltinImporter, FrozenImporter, PathFinder
try:
    entry,project=sys.argv[2:4]
    with open(entry, "rb") as src:
        nodes=ast.parse(src.read(),entry).body
    names=set()
    for i,node in enumerate(nodes):
        if i==0 and isinstance(node,ast.Expr) and isinstance(node.value,ast.Constant):
            continue
        if isinstance(node,ast.Import):
            names.update(a.name.split(".")[0] for a in node.names)
        elif isinstance(node,ast.ImportFrom):
            if not node.level and node.module:
                names.add(node.module.split(".")[0])
        else:
            break
    search=[os.path.dirname(entry),project,*sys.path]
    missing=[n for n in sorted(names) if n not in sys.modules and not (
        BuiltinImporter.find_spec(n) or FrozenImporter.find_spec(n) or PathFinder.find_spec(n,search))]
    if missing:
        print("UYARI: Girişteki şu modüller bulunamadı: "+", ".join(missing[:16])+
              ". Uygulama açılmayabilir. Yerel dosyaları ve requirements.txt içindeki paket adlarını kontrol edin. Modül adına göre indirme yapılmadı.")
except Exception:
    print("UYARI: Giriş dosyasındaki modüller önceden denetlenemedi.")
"#;

pub(crate) struct Setup {
    entry: String,
    program: PathBuf,
    launcher: bool,
    packages: Vec<String>,
}

fn plain_meta(path: &Path) -> AppResult<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(m) if plain(&m) => Ok(Some(m)),
        Ok(_) => Err(format!(
            "Bağlantı veya özel dosya kabul edilmiyor: {}",
            path.display()
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} denetlenemedi: {e}", path.display())),
    }
}

fn valid_name(s: &str) -> bool {
    let b = s.as_bytes();
    b.first().is_some_and(u8::is_ascii_alphanumeric)
        && b.last().is_some_and(u8::is_ascii_alphanumeric)
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
}

// Deliberately a subset, not pip's requirements-file language. Never pass
// the original path, comments, env substitutions or configuration to pip.
fn requirement(s: &str) -> Option<(String, String)> {
    let name_end = s
        .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '.' | '_'))
        .unwrap_or(s.len());
    let (name, rest) = s.split_at(name_end);
    let key = name
        .split(['-', '.', '_'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if !valid_name(name)
        || matches!(key.as_str(), "pip" | "ensurepip" | "venv")
        || s.len() > 256
        || s.to_ascii_lowercase().ends_with(".whl")
    {
        return None;
    }
    let (extra, rest) = if let Some(tail) = rest.strip_prefix('[') {
        let (extras, rest) = tail.split_once(']')?;
        if !extras.split(',').all(valid_name) {
            return None;
        }
        (format!("[{extras}]"), rest)
    } else {
        (String::new(), rest)
    };
    let mut specs = Vec::new();
    if !rest.trim().is_empty() {
        for part in rest.split(',').map(str::trim) {
            let op = ["==", "!=", "~=", ">=", "<=", ">", "<"]
                .into_iter()
                .find(|op| part.starts_with(op))?;
            let value = part[op.len()..].trim();
            let version = if matches!(op, "==" | "!=") {
                value.strip_suffix(".*").unwrap_or(value)
            } else {
                value
            };
            if !valid_name(version)
                || !version.as_bytes()[0].is_ascii_digit()
                || version.contains("..")
            {
                return None;
            }
            specs.push(format!("{op}{value}"));
        }
    }
    let mut spec = format!("{name}{extra}");
    if key == "pyinstaller" {
        specs.insert(0, ">=6,<7".into());
    }
    spec.push_str(&specs.join(","));
    Some((key, spec))
}

fn parse(input: &str) -> AppResult<Vec<String>> {
    let mut packages = BTreeMap::new();
    for (i, line) in input.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let decl = match line.split_once('#') {
            Some((s, _)) if s.ends_with([' ', '\t']) => s.trim_end(),
            _ => line,
        };
        let (key,spec)=requirement(decl).ok_or_else(||format!("requirements.txt satır {}: yalnızca paket adı, ekler ve sürüm koşulları destekleniyor. Bağlantılar, seçenekler, yerel dosyalar ve koşullu satırlar kabul edilmez.",i+1))?;
        if packages.insert(key, spec).is_some() {
            return Err(format!(
                "requirements.txt satır {}: aynı paket birden çok kez yazılmış.",
                i + 1
            ));
        }
        if packages.len() > 128 {
            return Err(INVALID.into());
        }
    }
    packages
        .entry("pyinstaller".into())
        .or_insert_with(|| INSTALLER.to_owned());
    if packages.values().map(|s| s.len() + 3).sum::<usize>() > MAX_ARGS {
        return Err("requirements.txt komut satırı sınırını (12 KiB) aşıyor.".into());
    }
    Ok(packages.into_values().collect())
}

fn declared(root: &Path) -> AppResult<Vec<String>> {
    let path = root.join("requirements.txt");
    let Some(meta) = plain_meta(&path)? else {
        return parse("");
    };
    if !meta.is_file() || meta.len() > MAX_INPUT {
        return Err(INVALID.into());
    }
    let mut data = String::new();
    fs::File::open(&path)
        .map_err(|e| format!("requirements.txt okunamadı: {e}"))?
        .take(MAX_INPUT + 1)
        .read_to_string(&mut data)
        .map_err(|_| INVALID)?;
    if data.len() as u64 > MAX_INPUT {
        return Err(INVALID.into());
    }
    parse(&data)
}

pub(crate) fn inspect(root: &Path, steps: &[Step], r: Reporter) -> AppResult<Setup> {
    let step = steps.first().ok_or(PYTHON)?;
    let program = step.program.clone();
    // A ZIP may contain a fake .venv/Scripts/python.exe. Do not use a
    // project-supplied executable as a bootstrapper for downloaded packages.
    if !program.is_absolute() || !program.is_file() {
        return Err(PYTHON.into());
    }
    if program.starts_with(root)
        || native_path(program.canonicalize().map_err(|_| PYTHON)?).starts_with(root)
    {
        return Err("Otomatik kurulum için proje dışındaki Python 3 kullanılmalı. Projedeki .venv ile çalışmak için otomatik hazırlığı kapatın.".into());
    }
    let launcher = step.args.first().is_some_and(|s| s == "-3");
    let packages = declared(root)?;
    r.say("plan",format!("Projeye özel Python ortamı • PyPI’den yalnızca hazır wheel paketleri ve bağımlılıkları: {}",packages.join(" • ")));
    if !root.join("requirements.txt").is_file() {
        r.say("plan","requirements.txt yok: yalnızca PyInstaller hazırlanır. Koddan paket adı tahmin edilmez.");
    }
    Ok(Setup {
        entry: step.args.last().ok_or(PYTHON)?.clone(),
        program,
        launcher,
        packages,
    })
}

// Permit a simple system HTTPS proxy on managed networks, never propagate
// userinfo, bearer tokens in URLs, pip indexes/config or arbitrary variables.
fn safe_proxy(value: &str) -> bool {
    let Some(addr) = value
        .strip_prefix("http://")
        .or_else(|| value.strip_prefix("https://"))
    else {
        return false;
    };
    let addr = addr.strip_suffix('/').unwrap_or(addr);
    let host = if let Some((host, port)) = addr.rsplit_once(':') {
        if port.parse::<u16>().is_err() {
            return false;
        }
        host
    } else {
        addr
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

pub(crate) fn isolate(cmd: &mut Command, cwd: &Path) {
    cmd.env_clear();
    for name in [
        "SystemRoot",
        "WINDIR",
        "SystemDrive",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "LOCALAPPDATA",
        "APPDATA",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_CTYPE",
    ] {
        if let Some(value) = env::var_os(name) {
            cmd.env(name, value);
        }
    }
    #[cfg(windows)]
    if let Some(path) = env::var_os("SystemRoot") {
        cmd.env("PATH", PathBuf::from(path).join("System32"));
    }
    #[cfg(not(windows))]
    cmd.env("PATH", "/usr/bin:/bin");
    if let Ok(value) = env::var("HTTPS_PROXY").or_else(|_| env::var("https_proxy")) {
        if safe_proxy(&value) {
            cmd.env("HTTPS_PROXY", value);
        }
    }
    let null = if cfg!(windows) { "nul" } else { "/dev/null" };
    cmd.env("HOME", cwd)
        .env("USERPROFILE", cwd)
        .env("NETRC", null)
        .env("PIP_CONFIG_FILE", null);
}

fn cache_root() -> AppResult<PathBuf> {
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
    };
    let mut path = base.filter(|p| p.is_absolute()).ok_or(CACHE)?;
    fs::create_dir_all(&path).map_err(|e| format!("Kullanıcı önbelleği açılamadı: {e}"))?;
    path = native_path(path.canonicalize().map_err(|_| CACHE)?);
    for name in if cfg!(windows) {
        ["Tezgah", "Python"]
    } else {
        ["tezgah", "python"]
    } {
        path.push(name);
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{CACHE} {e}")),
        }
        if !plain_meta(&path)?.is_some_and(|m| m.is_dir()) {
            return Err(CACHE.into());
        }
    }
    Ok(path)
}

struct NewDir(PathBuf, bool);
impl NewDir {
    fn create(path: PathBuf) -> AppResult<Self> {
        fs::create_dir(&path).map_err(|e| format!("Python klasörü oluşturulamadı: {e}"))?;
        Ok(Self(path, false))
    }
}
impl Drop for NewDir {
    fn drop(&mut self) {
        // Never delete a previous venv or a path we didn't create exclusively.
        if !self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn run(
    cwd: &Path,
    program: &Path,
    args: Vec<String>,
    cancel: &CancelToken,
    r: Reporter,
    context: &str,
) -> BuildResult<()> {
    provision_step(
        cwd,
        &Step {
            program: program.to_owned(),
            args,
        },
        cancel,
        r,
    )
    .map_err(|e| match e {
        BuildStop::Canceled => BuildStop::Canceled,
        BuildStop::Error(detail) => BuildStop::Error(format!("{context} {detail}")),
    })
}

fn private_exe(dir: &Path) -> AppResult<Option<PathBuf>> {
    let bin = dir.join(if cfg!(windows) { "Scripts" } else { "bin" });
    let lib = dir.join(if cfg!(windows) { "Lib" } else { "lib" });
    let python = bin.join(if cfg!(windows) {
        "python.exe"
    } else {
        "python"
    });
    for d in [dir, &bin, &lib] {
        if !plain_meta(d)?.is_some_and(|m| m.is_dir()) {
            return Ok(None);
        }
    }
    for f in [&python, &dir.join("pyvenv.cfg")] {
        if !plain_meta(f)?.is_some_and(|m| m.is_file()) {
            return Ok(None);
        }
    }
    Ok(Some(python))
}

fn pip(action: &str) -> Vec<String> {
    [
        "-I",
        "-B",
        "-X",
        "utf8",
        "-m",
        "pip",
        "--isolated",
        "--require-virtualenv",
        "--disable-pip-version-check",
        "--no-input",
        "--no-cache-dir",
        action,
    ]
    .map(str::to_owned)
    .to_vec()
}

impl Setup {
    fn base(&self, args: &[&str]) -> Vec<String> {
        let mut a = Vec::new();
        if self.launcher {
            a.push("-3".into());
        }
        a.extend(["-I", "-S", "-B", "-X", "utf8"].map(str::to_owned));
        a.extend(args.iter().map(|s| (*s).to_owned()));
        a
    }

    fn verify(
        &self,
        cwd: &Path,
        root: &Path,
        venv: &Path,
        python: &Path,
        cancel: &CancelToken,
        r: Reporter,
    ) -> BuildResult<()> {
        let mut verify = [
            "-I",
            "-B",
            "-X",
            "utf8",
            "-c",
            &format!("{CHECK}\n{CHECK_IMPORTS}"),
            venv.to_str().ok_or(CACHE)?,
            &self.entry,
            root.to_str().ok_or(CACHE)?,
        ]
        .map(str::to_owned)
        .to_vec();
        verify.extend(self.packages.iter().cloned());
        run(
            cwd,
            python,
            verify,
            cancel,
            r,
            "Python paketlerinin sürümü veya konumu doğrulanamadı.",
        )?;
        run(
            cwd,
            python,
            pip("check"),
            cancel,
            r,
            "Paket bağımlılıkları tutarsız.",
        )
    }

    fn key(&self, root: &Path, runtime: &str) -> String {
        let mut h = Sha256::new();
        h.update(b"tezgah-venv-v1\0");
        for path in [root, &self.program] {
            h.update(path.as_os_str().as_encoded_bytes());
            h.update([0]);
        }
        h.update(runtime);
        for package in &self.packages {
            h.update([0]);
            h.update(package);
        }
        format!("{:x}", h.finalize())
    }

    pub(crate) fn prepare(
        &self,
        root: &Path,
        steps: &mut [Step],
        cancel: &CancelToken,
        r: Reporter,
    ) -> BuildResult<()> {
        cancel.checkpoint()?;
        if declared(root)? != self.packages {
            return Err(CHANGED.into());
        }
        let base = cache_root()?;
        if base.starts_with(root) || root.starts_with(&base) {
            return Err(CACHE.into());
        }
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp = NewDir::create(base.join(format!("tmp-{}-{id:x}", std::process::id())))?;
        let cwd = &temp.0;
        r.say("log", "Python sürümü ve proje ortamı denetleniyor…");
        run(
            cwd,
            &self.program,
            self.base(&["-c", IDENTIFY, &self.entry]),
            cancel,
            r,
            "Python ön denetimi başarısız. Python kurulumunu ve giriş dosyası sözdizimini kontrol edin.",
        )?;
        let runtime = fs::read_to_string(cwd.join("runtime")).map_err(|_| PYTHON)?;
        if runtime.len() != 64 || !runtime.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PYTHON.into());
        }
        let key = self.key(root, &runtime);
        // A crash can leave a partially created venv. Never trust or remove
        // such a directory. A fresh generation gets its own final path (venvs
        // must not be relocated) and becomes reusable only with a receipt.
        for n in 0..32 {
            cancel.checkpoint()?;
            let dir = base.join(format!("{}-{n}", &key[..32]));
            let marker = dir.join(".ready");
            if let Some(meta) = plain_meta(&dir)? {
                if !meta.is_dir() {
                    return Err(CACHE.into());
                }
                if !plain_meta(&marker)?.is_some_and(|m| m.is_file() && m.len() == 64)
                    || fs::read_to_string(&marker).ok().as_ref() != Some(&key)
                {
                    continue;
                }
                let Some(python) = private_exe(&dir)? else {
                    continue;
                };
                match self.verify(cwd, root, &dir, &python, cancel, r) {
                    Ok(()) => {
                        if declared(root)? != self.packages {
                            return Err(CHANGED.into());
                        }
                        r.say(
                            "log",
                            "Python ortamı doğrulandı; yeniden indirme yapılmadı.",
                        );
                        return self.bind(steps, &python);
                    }
                    Err(BuildStop::Canceled) => return Err(BuildStop::Canceled),
                    Err(BuildStop::Error(_)) => {
                        r.say(
                            "log",
                            "Kayıtlı Python ortamı doğrulanamadı. Yeni ortam hazırlanacak.",
                        );
                        continue;
                    }
                }
            }
            r.say("log", "Projeye özel Python ortamı oluşturuluyor…");
            let mut pending = NewDir::create(dir.clone())?;
            run(cwd,&self.program,self.base(&["-m","venv","--copies",dir.to_str().ok_or(CACHE)?]),cancel,r,
                "Sanal ortam kurulamadı. Python kurulumundaki venv ve ensurepip desteğini kontrol edin.")?;
            let python = private_exe(&dir)?.ok_or(CACHE)?;
            let mut args = pip("install");
            args.extend(
                [
                    "--index-url",
                    "https://pypi.org/simple",
                    "--only-binary=:all:",
                    "--retries",
                    "2",
                    "--timeout",
                    "20",
                    "--progress-bar",
                    "off",
                ]
                .map(str::to_owned),
            );
            args.extend(self.packages.iter().cloned());
            r.say(
                "log",
                "PyInstaller ve belirtilen bağımlılıklar PyPI’den kuruluyor…",
            );
            run(cwd,&python,args,cancel,r,"Paketler kurulamadı. Ağ bağlantısını ve sürümleri kontrol edin. Yalnızca uyumlu PyPI wheel paketleri desteklenir.")?;
            self.verify(cwd, root, &dir, &python, cancel, r)?;
            if declared(root)? != self.packages {
                return Err(CHANGED.into());
            }
            cancel.checkpoint()?;
            fs::File::create_new(&marker)
                .and_then(|mut f| f.write_all(key.as_bytes()))
                .map_err(|e| format!("Python ortamı kaydedilemedi: {e}"))?;
            pending.1 = true;
            r.say("log", "Python ortamı hazır. Paketlemeye geçiliyor.");
            return self.bind(steps, &python);
        }
        Err("Python önbelleğinde çok fazla eksik ortam bulundu.".into())
    }

    fn bind(&self, steps: &mut [Step], python: &Path) -> BuildResult<()> {
        for step in steps {
            if step.program != self.program {
                return Err(PYTHON.into());
            }
            if self.launcher {
                if !step.args.first().is_some_and(|s| s == "-3") {
                    return Err(PYTHON.into());
                }
                step.args.remove(0);
            }
            step.program = python.to_owned();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_packages_pins_ranges_extras_and_bom() {
        let deps=parse("\u{feff}# Test\r\nnumpy == 2.2.6\r\nPyInstaller==6.22.3\nrequests[socks]>=2.0, <3 # not a CLI option\npillow\n").unwrap();
        assert_eq!(
            deps,
            [
                "numpy==2.2.6",
                "pillow",
                "PyInstaller>=6,<7,==6.22.3",
                "requests[socks]>=2.0,<3"
            ]
        );
        assert_eq!(parse("").unwrap(), [INSTALLER]);
    }

    #[test]
    fn rejects_file_directives_and_opaque_specs_without_echoing_input() {
        for bad in [
            "-e .",
            "-r more.txt",
            "--extra-index-url https://example.invalid",
            "foo @ git+https://example.invalid",
            "file:///test",
            "../lib",
            "thing.whl",
            "--trusted-host pip",
            "pkg==1 --hash=sha256:test",
            "foo==1; platform_system=='Windows'",
            "a==1\\\n-r other",
            "name[$TOKEN]",
            "p==$TOKEN",
            "pip==20",
            "pkg<<<3",
            "a==",
            "a===7",
            "foo==1#comment",
            "foo==1, --find-links=here",
            "hı",
            "A-b==1\na_.b==2",
        ] {
            let err = parse(&format!("# private\n{bad}")).unwrap_err();
            assert!(
                err.contains("satır") && !err.contains("TOKEN") && !err.contains("example.invalid"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn guards_size_and_inherited_configuration() {
        let many = (0..129).map(|n| format!("my{n}\n")).collect::<String>();
        assert!(parse(&many).is_err());
        let long = (0..90)
            .map(|n| format!("my{n}{}\n", "x".repeat(150)))
            .collect::<String>();
        assert!(parse(&long).is_err());
        for proxy in [
            "http://id:pass@server",
            "http://name?q=1",
            "https://host/path",
            "file://here",
            "http://:123",
        ] {
            assert!(!safe_proxy(proxy));
        }
        assert!(safe_proxy("http://proxy.internal:3128/"));
        let mut cmd = Command::new("never-executed");
        cmd.env("PIP_INDEX_URL", "sentinel")
            .env("MY_SECRET", "sentinel")
            .env("PYTHONPATH", "sentinel");
        isolate(&mut cmd, Path::new("."));
        assert!(!cmd
            .get_envs()
            .any(|(_, v)| v.is_some_and(|v| v == "sentinel")));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "PIP_CONFIG_FILE" && v.is_some()));
    }

    #[test]
    fn launcher_flag_only_applies_to_bootstrap_not_venv() {
        let setup = Setup {
            entry: "main.py".into(),
            program: "py.exe".into(),
            launcher: true,
            packages: parse("").unwrap(),
        };
        assert_eq!(setup.base(&["-m", "venv"])[0], "-3");
        let mut steps = [Step {
            program: setup.program.clone(),
            args: ["-3", "-m", "PyInstaller"].map(str::to_owned).to_vec(),
        }];
        assert!(setup
            .bind(&mut steps, Path::new("isolated/python.exe"))
            .is_ok());
        assert_eq!(steps[0].program, Path::new("isolated/python.exe"));
        assert_eq!(steps[0].args, ["-m", "PyInstaller"]);
    }

    #[test]
    fn fingerprints_bind_interpreter_project_and_packages() {
        let mut setup = Setup {
            entry: "main.py".into(),
            program: "python3".into(),
            launcher: false,
            packages: parse("abc==1").unwrap(),
        };
        let root = Path::new("project");
        let original = setup.key(root, "runtime1");
        assert_ne!(original, setup.key(root, "runtime2"));
        assert_ne!(original, setup.key(Path::new("other"), "runtime1"));
        setup.packages = parse("abc==2").unwrap();
        assert_ne!(original, setup.key(root, "runtime1"));
    }

    #[test]
    fn ignores_links_and_incomplete_virtualenvs() {
        let p = env::temp_dir().join(format!(
            "tezgah-check-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let temp = NewDir::create(p).unwrap();
        let root = &temp.0;
        assert!(private_exe(root).unwrap().is_none());
        let file = root.join("requirements.txt");
        fs::write(&file, vec![b'x'; MAX_INPUT as usize + 1]).unwrap();
        assert!(declared(root).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink("private", &file).unwrap();
            assert!(declared(root).is_err());
        }
    }
    #[test]
    fn direct_import_hint_respects_local_files_and_does_not_run_source() {
        let Some(python) = ["python3", "python", "py"]
            .iter()
            .find_map(|p| crate::tool(p))
        else {
            return;
        };
        let p = env::temp_dir().join(format!(
            "tezgah-ast-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let tmp = NewDir::create(p).unwrap();
        let entry = tmp.0.join("main.py");
        fs::write(&entry,"import sys, os, local_file, tezgah_missing_4f2472b9\nfrom pathlib import Path\ntry:\n    import tezgah_optional_4f2472b9\nexcept ImportError:\n    pass\n").unwrap();
        fs::write(
            tmp.0.join("local_file.py"),
            "open('should-not-run','w').close()",
        )
        .unwrap();
        let mut cmd = Command::new(&python);
        if python.file_stem().is_some_and(|p| p == "py") {
            cmd.arg("-3");
        }
        let out = cmd
            .current_dir(&tmp.0)
            .args(["-I", "-S", "-X", "utf8", "-c", CHECK_IMPORTS, "_"])
            .arg(&entry)
            .arg(&tmp.0)
            .output()
            .unwrap();
        assert!(out.status.success());
        let log = String::from_utf8(out.stdout).unwrap();
        assert!(
            log.contains("UYARI")
                && log.contains("tezgah_missing_4f2472b9")
                && log.contains("requirements.txt")
        );
        assert!(
            !log.contains("local_file")
                && !log.contains("tezgah_optional")
                && !log.contains("pip install")
        );
        assert!(!tmp.0.join("should-not-run").exists());
    }
}
