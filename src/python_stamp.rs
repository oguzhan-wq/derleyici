//! PyInstaller checks some cached imports by mtime. Files restored from a backup
//! can be older *and* different. Before a folder build, compare project sources
//! by path/content and bind the receipt to the interpreter/package probe.
//! This is a freshness check for trusted projects, not a sandbox or signature.
use crate::{
    archive::{plain, work_digest},
    engine::CancelToken,
    profile::Mode,
    BuildResult, Reporter,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MARKER: &str = ".tezgah-source-v1";
const MAX_ENTRIES: usize = 100_000;
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const TOO_LARGE: &str =
    "Python kaynak tarama sınırı aşıldı. Ana dizin yerine proje klasörünü seçin.";
const BAD_CACHE: &str = "Python ara dosya dizini veya dosya türü geçersiz.";

fn problem(err: std::io::Error) -> String {
    format!("Python kaynak veya ara dosya denetimi başarısız: {err}")
}

fn inspect(path: &Path) -> BuildResult<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(m) if plain(&m) => Ok(Some(m)),
        Ok(_) => Err(format!(
            "Python kaynaklarında veya ara dosyalarda bağlantı/özel dosya kullanılamaz: {}",
            path.display()
        )
        .into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(problem(e).into()),
    }
}

pub(crate) fn excluded(name: &str) -> bool {
    matches!(
        name,
        ".tezgah"
            | ".git"
            | ".svn"
            | ".hg"
            | "__pycache__"
            | ".venv"
            | "venv"
            | ".tox"
            | ".nox"
            | "node_modules"
            | ".mypy_cache"
            | ".pytest_cache"
            | ".ruff_cache"
    )
}

pub(crate) fn check_entry(root: &Path, src: &Path) -> crate::AppResult<()> {
    let rel = src
        .strip_prefix(root)
        .map_err(|_| "Python giriş dosyası proje dışında.")?;
    if rel
        .components()
        .any(|c| excluded(&c.as_os_str().to_string_lossy().to_ascii_lowercase()))
    {
        return Err("Python girişi araç, önbellek veya ortam dizininde olamaz.".into());
    }
    Ok(())
}

fn source_file(name: &str) -> bool {
    matches!(
        name,
        "tezgah.json"
            | "pyproject.toml"
            | "setup.cfg"
            | "pipfile"
            | "pipfile.lock"
            | "poetry.lock"
            | "pdm.lock"
            | "uv.lock"
            | "pylock.toml"
            | ".python-version"
    ) || ((name.starts_with("requirements") || name.starts_with("constraints"))
        && (name.ends_with(".txt") || name.ends_with(".in")))
        || matches!(
            name.rsplit_once('.').map(|(_, ext)| ext),
            Some("py" | "pyw" | "pyi" | "pyx" | "pxd" | "pyd" | "pyc" | "so" | "pyz" | "spec")
        )
}

// Ignore generated trees. Sort paths independently of enumeration order.
fn files(base: &Path, cancel: &CancelToken) -> BuildResult<Vec<PathBuf>> {
    let mut stack = vec![base.to_owned()];
    let mut out = Vec::new();
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        cancel.checkpoint()?;
        if dir.strip_prefix(base).unwrap().components().count() > 64 {
            return Err(TOO_LARGE.into());
        }
        if !inspect(&dir)?.is_some_and(|m| m.is_dir()) {
            return Err(BAD_CACHE.into());
        }
        for item in fs::read_dir(&dir).map_err(problem)? {
            seen += 1;
            if seen > MAX_ENTRIES {
                return Err(TOO_LARGE.into());
            }
            if seen % 128 == 0 {
                cancel.checkpoint()?;
            }
            let item = item.map_err(problem)?;
            let name = item.file_name().to_string_lossy().to_ascii_lowercase();
            if excluded(&name) {
                continue;
            }
            let path = item.path();
            if inspect(&path)?
                .ok_or("Python dosyası tarama sırasında kaldırıldı.")?
                .is_dir()
            {
                stack.push(path);
            } else if source_file(&name) {
                out.push(path);
            }
        }
    }
    out.sort_unstable();
    Ok(out)
}

pub(crate) fn fingerprint(
    root: &Path,
    environment: &str,
    cancel: &CancelToken,
) -> BuildResult<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(b"tezgah-python-folder-v1\0");
    hash.update(env!("CARGO_PKG_VERSION"));
    hash.update(environment.as_bytes());
    let mut remaining = MAX_BYTES;
    let mut buffer = [0u8; 64 * 1024];
    for path in files(root, cancel)? {
        cancel.checkpoint()?;
        let name = path
            .strip_prefix(root)
            .unwrap()
            .as_os_str()
            .as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        let len = inspect(&path)?
            .filter(|m| m.is_file())
            .ok_or(BAD_CACHE)?
            .len();
        remaining = remaining.checked_sub(len).ok_or(TOO_LARGE)?;
        hash.update(len.to_le_bytes());
        let mut file = fs::File::open(path).map_err(problem)?.take(len + 1);
        loop {
            cancel.checkpoint()?;
            let n = file.read(&mut buffer).map_err(problem)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        if file.limit() != 1 {
            return Err("Python kaynak dosyası tarama sırasında değişti.".into());
        }
    }
    Ok(hash.finalize().into())
}

pub struct Stamp {
    source: [u8; 32],
    work: PathBuf,
    spec: PathBuf,
    marker: PathBuf,
    allow_reuse: bool,
}

impl Stamp {
    fn receipt(
        &self,
        base: &Path,
        environment: &str,
        cancel: &CancelToken,
    ) -> BuildResult<[u8; 64]> {
        // Both relative names are generated from checked UTF-8 identifiers.
        let dirs =
            [&self.work, &self.spec].map(|p| p.strip_prefix(base).unwrap().to_str().unwrap());
        let mut receipt = [0; 64];
        receipt[..32].copy_from_slice(&self.source);
        receipt[32..].copy_from_slice(&work_digest(base, dirs, environment, cancel)?);
        Ok(receipt)
    }

    // Called under the project lock, after syntax and interpreter validation.
    pub fn prepare(
        root: &Path,
        mode: Mode,
        output: &Path,
        environment: &str,
        allow_reuse: bool,
        cancel: &CancelToken,
        r: Reporter,
    ) -> BuildResult<Self> {
        let name = output
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(std::env::consts::EXE_SUFFIX))
            .ok_or(BAD_CACHE)?;
        let base = root.join(".tezgah");
        let suffix = if mode == Mode::Quick { "-quick" } else { "" };
        let work_parent = base.join(format!("py-work{suffix}"));
        let spec_parent = base.join(format!("spec{suffix}"));
        let work = work_parent.join(name);
        let spec = spec_parent.join(format!("{name}.spec"));
        for path in [&base, &work_parent, &spec_parent, &work] {
            if inspect(path)?.is_some_and(|m| !m.is_dir()) {
                return Err(BAD_CACHE.into());
            }
        }
        let has_spec = match inspect(&spec)? {
            Some(m) if m.is_file() => true,
            Some(_) => return Err(BAD_CACHE.into()),
            None => false,
        };
        let source = fingerprint(root, environment, cancel)?;
        let marker = work_parent.join(format!("{MARKER}-{name}"));
        let previous = inspect(&marker)?;
        if previous.as_ref().is_some_and(|m| !m.is_file()) {
            return Err(BAD_CACHE.into());
        }
        let has_work = inspect(&work)?.is_some();
        let state = Self {
            source,
            work,
            spec,
            marker,
            allow_reuse,
        };
        let reusable = if allow_reuse
            && has_work
            && has_spec
            && previous.as_ref().is_some_and(|m| m.len() == 64)
        {
            let mut bytes = [0; 64];
            fs::File::open(&state.marker)
                .and_then(|mut f| f.read_exact(&mut bytes))
                .map_err(problem)?;
            // Avoid reading the full work tree on an already-known source miss.
            bytes[..32] == state.source && bytes == state.receipt(&base, environment, cancel)?
        } else {
            false
        };
        if reusable {
            // Consume only our exact receipt. An interrupted build must not
            // leave behind a valid receipt for partially updated work files.
            fs::remove_file(&state.marker).map_err(problem)?;
            r.say("log", "Python kaynakları, ortamı ve ara dosyaları doğrulandı; ara dosyalar yeniden kullanılabilir.");
        } else if has_work || has_spec || previous.is_some() {
            // Never clear a parent, other app names, dist, or the global cache.
            let id = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let old = base.join(format!("eski-python-{id:x}-{}", std::process::id()));
            fs::create_dir(&old).map_err(problem)?;
            if has_work {
                fs::rename(&state.work, old.join("work")).map_err(problem)?;
            }
            if has_spec {
                fs::rename(&state.spec, old.join("paket.spec")).map_err(problem)?;
            }
            if previous.is_some() {
                fs::rename(&state.marker, old.join("kayit")).map_err(problem)?;
            }
            r.say("log", "Python kaynakları, ortamı veya ara dosyaları değişti. Eski ara dosyalar ayrıldı; temiz paketleme yapılacak.");
        }
        Ok(state)
    }

    pub fn finish(&self, root: &Path, environment: &str, cancel: &CancelToken) -> BuildResult<()> {
        if fingerprint(root, environment, cancel)? != self.source {
            return Err("Python kaynakları paketleme sırasında değişti. Tekrar derleyin.".into());
        }
        for path in [
            root.join(".tezgah"),
            self.work.parent().unwrap().to_owned(),
            self.spec.parent().unwrap().to_owned(),
            self.work.clone(),
        ] {
            if !inspect(&path)?.is_some_and(|m| m.is_dir()) {
                return Err(BAD_CACHE.into());
            }
        }
        if !inspect(&self.spec)?.is_some_and(|m| m.is_file()) {
            return Err(BAD_CACHE.into());
        }
        if !self.allow_reuse {
            return Ok(());
        }
        let receipt = self.receipt(&root.join(".tezgah"), environment, cancel)?;
        cancel.checkpoint()?;
        let mut marker = fs::File::create_new(&self.marker).map_err(problem)?;
        marker.write_all(&receipt).map_err(problem)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Folder(PathBuf, CancelToken);
    impl Folder {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "tz-fingerprint-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join(".tezgah")).unwrap();
            fs::write(root.join("main.py"), "import yardimci").unwrap();
            fs::write(root.join("yardimci.py"), "n = 1").unwrap();
            Self(root, CancelToken::new(None).unwrap())
        }
        fn hash(&self) -> [u8; 32] {
            fingerprint(&self.0, "env", &self.1).ok().unwrap()
        }
        fn prepare(&self, env: &str) -> BuildResult<Stamp> {
            let name = format!("app{}", std::env::consts::EXE_SUFFIX);
            Stamp::prepare(
                &self.0,
                Mode::Standard,
                Path::new(&name),
                env,
                true,
                &self.1,
                Reporter::new(false),
            )
        }
        fn publish(&self) -> Stamp {
            let stamp = self.prepare("env").ok().unwrap();
            fs::create_dir_all(&stamp.work).unwrap();
            fs::create_dir_all(stamp.spec.parent().unwrap()).unwrap();
            fs::write(&stamp.spec, "# generated").unwrap();
            fs::write(stamp.work.join("sample.pkg"), "bundle").unwrap();
            stamp.finish(&self.0, "env", &self.1).ok().unwrap();
            stamp
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn names_dependencies_and_content_but_not_generated_files() {
        let folder = Folder::new();
        let original = folder.hash();
        for dir in [".tezgah", ".git", "__pycache__", ".venv"] {
            let p = folder.0.join(dir).join("x.py");
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "ignored").unwrap();
            assert!(check_entry(&folder.0, &p).is_err());
        }
        assert_eq!(folder.hash(), original);
        let old = folder.0.join("yardimci.py");
        let renamed = folder.0.join("helper.py");
        fs::rename(&old, &renamed).unwrap();
        assert_ne!(folder.hash(), original);
        fs::remove_file(renamed).unwrap();
        assert_ne!(folder.hash(), original);
        fs::write(&old, "n = 2").unwrap();
        assert_ne!(folder.hash(), original);
        fs::write(&old, "n = 1").unwrap();
        assert_eq!(folder.hash(), original);
        for file in [
            "src/engine.py",
            "requirements-dev.txt",
            "uv.lock",
            "pyproject.toml",
        ] {
            let path = folder.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "").unwrap();
            assert_ne!(folder.hash(), original);
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn standalone_bytecode_changes_invalidate_but_generated_bytecode_is_ignored() {
        let folder = Folder::new();
        let original = folder.hash();
        let generated = folder.0.join("__pycache__/helper.cpython-312.pyc");
        fs::create_dir(generated.parent().unwrap()).unwrap();
        fs::write(&generated, b"bytecode1").unwrap();
        assert_eq!(folder.hash(), original);
        let standalone = folder.0.join("library.pyc");
        fs::write(&standalone, b"bytecode1").unwrap();
        let with_bytecode = folder.hash();
        assert_ne!(with_bytecode, original);
        fs::write(&standalone, b"bytecode2").unwrap();
        assert_ne!(folder.hash(), with_bytecode);
    }

    #[test]
    fn exact_work_hit_consumes_receipt_and_interruption_forces_fresh_work() {
        let folder = Folder::new();
        let stamp = folder.publish();
        assert!(stamp.marker.exists());
        let _hit = folder.prepare("env").ok().unwrap();
        assert!(stamp.work.is_dir() && !stamp.marker.exists());
        let _after_interruption = folder.prepare("env").ok().unwrap();
        assert!(!stamp.work.exists() && !stamp.spec.exists());
    }

    #[test]
    fn work_or_environment_change_preserves_other_apps_and_outputs() {
        for mutation in ["pkg", "spec", "env", "marker"] {
            let folder = Folder::new();
            let stamp = folder.publish();
            let keep = [
                ".tezgah/py-work/other/keep",
                ".tezgah/spec/other.spec",
                ".tezgah/py-work-quick/app/keep",
                ".tezgah/dist/release/keep",
            ];
            for file in keep {
                let p = folder.0.join(file);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, "original").unwrap();
            }
            let mut environment = "env";
            match mutation {
                "pkg" => fs::write(stamp.work.join("sample.pkg"), "edited").unwrap(),
                "spec" => fs::write(&stamp.spec, "edited").unwrap(),
                "env" => environment = "new",
                _ => fs::write(&stamp.marker, "unexpected").unwrap(),
            }
            let _next = folder.prepare(environment).ok().unwrap();
            assert!(!stamp.work.exists() && !stamp.spec.exists());
            let old = fs::read_dir(folder.0.join(".tezgah"))
                .unwrap()
                .flatten()
                .find(|f| f.file_name().to_string_lossy().starts_with("eski-python-"))
                .unwrap();
            assert!(old.path().join("work/sample.pkg").is_file());
            assert!(old.path().join("paket.spec").is_file());
            for file in keep {
                assert_eq!(fs::read(folder.0.join(file)).unwrap(), b"original");
            }
        }
    }

    #[test]
    fn edits_during_packaging_do_not_get_a_receipt() {
        let folder = Folder::new();
        folder.publish();
        let stamp = folder.prepare("env").ok().unwrap();
        fs::write(folder.0.join("yardimci.py"), "n = 2").unwrap();
        assert!(stamp.finish(&folder.0, "env", &folder.1).is_err());
        assert!(!stamp.marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_never_supply_source_cache_or_receipt() {
        use std::os::unix::fs::symlink;
        let folder = Folder::new();
        let target = folder.0.join("main.py");
        let stamp = folder.publish();
        let alias = folder.0.join("alias.py");
        symlink(&target, &alias).unwrap();
        assert!(folder.prepare("env").is_err());
        fs::remove_file(&alias).unwrap();
        symlink(&target, stamp.work.join("linked.toc")).unwrap();
        assert!(folder.prepare("env").is_err());
        fs::remove_file(stamp.work.join("linked.toc")).unwrap();
        fs::remove_file(&stamp.marker).unwrap();
        symlink(&target, &stamp.marker).unwrap();
        assert!(folder.prepare("env").is_err());
        assert_eq!(fs::read(target).unwrap(), b"import yardimci");
    }
}
