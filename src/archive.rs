use crate::{engine::CancelToken, native_path, BuildResult, Reporter};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;
static SEQ: AtomicU64 = AtomicU64::new(0);

fn err(context: &str, e: impl std::fmt::Display) -> String {
    format!("{context}: {e}")
}

fn root() -> PathBuf {
    if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir)
            .join("Tezgah")
            .join("AktarilanProjeler")
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
            .unwrap_or_else(env::temp_dir)
            .join("tezgah")
            .join("imports")
    }
}

pub(crate) fn checked_name(raw: &str) -> Result<(PathBuf, String), String> {
    if raw.starts_with('/') || raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err("ZIP içinde güvenli olmayan bir dosya yolu var.".to_string());
    }
    let clean = raw.strip_suffix('/').unwrap_or(raw);
    let mut path = PathBuf::new();
    let mut keys = Vec::new();
    for x in clean.split('/') {
        let stem = x.split('.').next().unwrap_or_default().to_ascii_uppercase();
        let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && (stem.len() == 4)
                && stem.as_bytes()[3].is_ascii_digit());
        if x.is_empty()
            || x == "."
            || x == ".."
            || x.starts_with(' ')
            || x.ends_with([' ', '.'])
            || reserved
            || x.chars().any(|c| {
                c.is_control()
                    || matches!(
                        c,
                        '<' | '>'
                            | '"'
                            | '|'
                            | '?'
                            | '*'
                            | '\u{2079}'
                            | '\u{00b9}'
                            | '\u{00b2}'
                            | '\u{00b3}'
                    )
            })
            || x.encode_utf16().count() > 160
        {
            return Err(format!("ZIP içinde geçersiz dosya adı: {clean}"));
        }
        path.push(x);
        keys.push(x.to_lowercase());
    }
    if keys.len() > 28 || clean.encode_utf16().count() > 235 {
        return Err("ZIP içindeki yol çok uzun.".into());
    }
    Ok((path, keys.join("/")))
}

fn project_subdir(mut p: PathBuf, ignore_generated: bool) -> PathBuf {
    const MARKERS: &[&str] = &[
        "tezgah.json",
        "Cargo.toml",
        "go.mod",
        "Cargo.lock",
        "package.json",
        "CMakeLists.txt",
        "pyproject.toml",
        "main.py",
        "app.py",
        "gradlew",
        "gradlew.bat",
        "settings.gradle",
        "settings.gradle.kts",
    ];
    for _ in 0..4 {
        if MARKERS.iter().any(|n| p.join(n).is_file()) {
            return p;
        }
        let Ok(iter) = fs::read_dir(&p) else { return p };
        let mut dir = None;
        for e in iter.flatten() {
            let name = e.file_name();
            if name == "__MACOSX" || name == ".DS_Store" || (ignore_generated && name == ".tezgah")
            {
                continue;
            }
            if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) || dir.is_some() {
                return p;
            }
            dir = Some(e.path());
        }
        match dir {
            Some(d) => p = d,
            None => return p,
        }
    }
    p
}

type Fingerprint = [u8; 32];
// Directories, including implicit parents, map to None. This map is derived
// from the ZIP itself on every run; a writable, adjacent manifest is not proof.
type Sources = HashMap<PathBuf, Option<Fingerprint>>;
const MAX_NODES: usize = 65_536;
const BAD_SOURCE: &str = "ZIP çalışma alanındaki kaynaklar değişmiş. Yerel kopyayı klasör olarak seçin veya ZIP’i --reuse-zip olmadan yeniden açın.";
const BAD_CACHE: &str =
    "ZIP önbelleğinde geçersiz dosya veya bağlantı var. --reuse-zip olmadan yeniden deneyin.";

pub(crate) fn stream(
    input: impl Read,
    mut output: impl Write,
    limit: u64,
    hash: bool,
    cancel: &CancelToken,
) -> BuildResult<(u64, Fingerprint)> {
    let mut source = input.take(limit + 1);
    let mut hasher = Sha256::new();
    let mut copied = 0;
    let mut chunk = [0u8; 64 * 1024];
    // Check each file and each MiB in a large stream rather than issuing
    // tens of thousands of metadata queries on a desktop with a slow disk.
    let mut next_check = 0;
    loop {
        if copied >= next_check {
            cancel.checkpoint()?;
            next_check = copied + 1024 * 1024;
        }
        let n = source
            .read(&mut chunk)
            .map_err(|e| err("Dosya okunamadı", e))?;
        if n == 0 {
            break;
        }
        copied += n as u64;
        if copied > limit {
            return Err("Dosya, izin verilen boyut sınırını aşıyor.".into());
        }
        if hash {
            hasher.update(&chunk[..n]);
        }
        output
            .write_all(&chunk[..n])
            .map_err(|e| err("Dosya yazılamadı", e))?;
    }
    output.flush().map_err(|e| err("Dosya tamamlanamadı", e))?;
    Ok((copied, hasher.finalize().into()))
}

fn open_archive(src: &Path) -> BuildResult<fs::File> {
    let input = fs::File::open(src).map_err(|e| err("ZIP açılamadı", e))?;
    let meta = input
        .metadata()
        .map_err(|e| err("ZIP boyutu okunamadı", e))?;
    if !meta.is_file() || meta.len() > MAX_ARCHIVE {
        return Err("ZIP geçersiz veya 512 MiB sınırını aşıyor.".into());
    }
    Ok(input)
}

fn fingerprint(file: &mut fs::File, cancel: &CancelToken) -> BuildResult<Fingerprint> {
    let (_, hash) = stream(&mut *file, std::io::sink(), MAX_ARCHIVE, true, cancel)?;
    file.rewind().map_err(|e| err("ZIP başına dönülemedi", e))?;
    Ok(hash)
}

// Restrict the reusable path to regular single-disk ZIP32 archives. Bound
// central-directory metadata before asking zip to allocate it. The library
// indexes entries by name; compare counts to catch exact duplicate names too.
fn ordinary_index(file: &mut fs::File) -> BuildResult<usize> {
    const INVALID: &str = "--reuse-zip için tek parçalı, geçerli bir ZIP32 arşivi gerekli.";
    let len = file.seek(SeekFrom::End(0)).map_err(|e| err(INVALID, e))?;
    let start = len.saturating_sub(22 + u16::MAX as u64);
    file.seek(SeekFrom::Start(start))
        .map_err(|e| err(INVALID, e))?;
    let mut tail = vec![0u8; (len - start) as usize];
    file.read_exact(&mut tail).map_err(|e| err(INVALID, e))?;
    let i = tail
        .windows(4)
        .rposition(|s| s == b"PK\x05\x06")
        .ok_or(INVALID)?;
    let end = &tail[i..];
    if end.len() < 22 {
        return Err(INVALID.into());
    }
    let word = |at: usize| u16::from_le_bytes([end[at], end[at + 1]]) as usize;
    let size = u32::from_le_bytes(end[12..16].try_into().unwrap()) as u64;
    let offset = u32::from_le_bytes(end[16..20].try_into().unwrap()) as u64;
    if word(4) != 0
        || word(6) != 0
        || word(8) != word(10)
        || word(20) + 22 != end.len()
        || offset + size != start + i as u64
    {
        return Err(INVALID.into());
    }
    if !(1..=MAX_ENTRIES).contains(&word(10)) || size > 32 * 1024 * 1024 {
        return Err("ZIP dizini boş veya 20.000 kayıt / 32 MiB sınırını aşıyor.".into());
    }
    Ok(word(10))
}

// A cache hit reads/validates every archive member, but writes no source files.
// The default import uses the same path and resource limits with no caching.
fn unpack(
    mut input: fs::File,
    dest: Option<&Path>,
    reuse: bool,
    cancel: &CancelToken,
) -> BuildResult<Sources> {
    let count = if reuse {
        Some(ordinary_index(&mut input)?)
    } else {
        None
    };
    let mut z = zip::ZipArchive::new(BufReader::new(input)).map_err(|e| err("ZIP okunamadı", e))?;
    if count.is_some_and(|n| n != z.len()) {
        return Err("ZIP dizininde yinelenen veya eksik dosya var.".into());
    }
    if z.is_empty() || z.len() > MAX_ENTRIES {
        return Err("ZIP boş veya 20.000 dosya sınırını aşıyor.".into());
    }
    let mut keys = HashSet::new();
    let mut sources = Sources::new();
    let mut total = 0u64;
    for i in 0..z.len() {
        cancel.checkpoint()?;
        let mut entry = z.by_index(i).map_err(|e| err("ZIP girdisi okunamadı", e))?;
        if let Some(mode) = entry.unix_mode() {
            if !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000) {
                return Err("ZIP içindeki bağlantı ve özel dosyalar kabul edilmiyor.".into());
            }
        }
        let raw_name = std::str::from_utf8(entry.name_raw())
            .map_err(|_| "ZIP içindeki dosya adları UTF-8 olmalı.".to_string())?;
        let (name, key) = checked_name(raw_name)?;
        if reuse
            && (key
                .split('/')
                .any(|s| matches!(s, ".tezgah" | "__pycache__" | ".venv"))
                || key.ends_with(".pyc")
                || key.ends_with(".pyo"))
        {
            return Err("--reuse-zip için .tezgah, .venv ve Python önbelleği içermeyen bir kaynak ZIP’i seçin.".into());
        }
        if !keys.insert(key) {
            return Err("ZIP içinde aynı yolu kullanan birden fazla giriş var.".into());
        }
        let declared = entry.size();
        if declared > MAX_FILE || total.saturating_add(declared) > MAX_ARCHIVE {
            return Err("ZIP açıldığında boyut sınırını aşıyor.".into());
        }
        let dst = dest.map(|p| p.join(&name));
        if reuse {
            for dir in name
                .ancestors()
                .skip(1)
                .take_while(|s| !s.as_os_str().is_empty())
            {
                if sources.entry(dir.to_owned()).or_default().is_some() {
                    return Err(BAD_SOURCE.into());
                }
            }
            if sources.len() >= MAX_NODES {
                return Err("ZIP çok fazla alt klasör içeriyor.".into());
            }
        }
        if entry.is_dir() {
            if declared != 0 {
                return Err("ZIP klasörü veri içeremez.".into());
            }
            if let Some(dst) = dst {
                fs::create_dir_all(dst).map_err(|e| err("ZIP klasörü oluşturulamadı", e))?;
            }
            if reuse {
                sources.insert(name, None);
            }
            continue;
        }
        let (n, hash) = if let Some(dst) = dst {
            fs::create_dir_all(dst.parent().expect("validated relative path"))
                .map_err(|e| err("ZIP üst klasörü oluşturulamadı", e))?;
            let f = fs::File::create_new(&dst)
                .map_err(|e| err("ZIP girdi dosyası oluşturulamadı", e))?;
            let value = stream(&mut entry, f, declared, reuse, cancel)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if entry.unix_mode().unwrap_or(0) & 0o100 != 0 {
                    fs::set_permissions(dst, fs::Permissions::from_mode(0o755))
                        .map_err(|e| err("Çalıştırma izni yazılamadı", e))?;
                }
            }
            value
        } else {
            stream(&mut entry, std::io::sink(), declared, true, cancel)?
        };
        if n != declared {
            return Err("ZIP girdisindeki uzunluk uyuşmuyor.".into());
        }
        if reuse && sources.insert(name, Some(hash)).is_some() {
            return Err(BAD_SOURCE.into());
        }
        total += n;
    }
    Ok(sources)
}

fn unique() -> String {
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{id:x}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

pub(crate) fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        // std::fs::Metadata::is_symlink alone does not cover NTFS junctions.
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.is_file() && meta.nlink() != 1 {
            return false;
        }
    }
    !meta.is_symlink() && (meta.is_file() || meta.is_dir())
}

fn meta(path: &Path) -> BuildResult<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(m) if plain(&m) => Ok(Some(m)),
        Ok(_) => Err(BAD_CACHE.into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err("ZIP önbelleği denetlenemedi", e).into()),
    }
}

fn directory(path: &Path) -> BuildResult<()> {
    if !meta(path)?.is_some_and(|m| m.is_dir()) {
        return Err(BAD_CACHE.into());
    }
    Ok(())
}

fn check_generated(cache: &Path) -> BuildResult<()> {
    directory(cache)?;
    for item in fs::read_dir(cache).map_err(|e| err(BAD_CACHE, e))? {
        let item = item.map_err(|e| err(BAD_CACHE, e))?;
        let m = meta(&item.path())?.ok_or(BAD_CACHE)?;
        match item.file_name().to_str() {
            Some("py-work" | "spec" | "py-work-quick" | "spec-quick" | "dist" | "dist-quick")
                if m.is_dir() => {}
            Some("build.lock") if m.is_file() => {}
            _ => return Err(BAD_CACHE.into()),
        }
    }
    Ok(())
}

// Never follow a file that wasn't present in the source archive. Only the
// selected project's own .tezgah can appear in addition to the original tree.
fn verify_sources(src: &Path, expected: &Sources, cancel: &CancelToken) -> BuildResult<PathBuf> {
    directory(src)?;
    let mut pending = vec![src.to_owned()];
    let mut count = 0;
    let mut remaining = MAX_ARCHIVE;
    let mut generated = None;
    while let Some(dir) = pending.pop() {
        for item in fs::read_dir(dir).map_err(|e| err(BAD_SOURCE, e))? {
            cancel.checkpoint()?;
            let path = item.map_err(|e| err(BAD_SOURCE, e))?.path();
            let m = meta(&path)?.ok_or(BAD_SOURCE)?;
            if path.file_name().is_some_and(|s| s == ".tezgah") {
                check_generated(&path)?;
                if !m.is_dir() || generated.replace(path).is_some() {
                    return Err(BAD_SOURCE.into());
                }
                continue;
            }
            let key = path.strip_prefix(src).map_err(|_| BAD_SOURCE)?;
            match expected.get(key) {
                Some(None) if m.is_dir() => pending.push(path),
                Some(Some(hash)) if m.is_file() && m.len() <= MAX_FILE.min(remaining) => {
                    let file = fs::File::open(path).map_err(|e| err(BAD_SOURCE, e))?;
                    let (n, digest) = stream(file, std::io::sink(), m.len(), true, cancel)?;
                    if &digest != hash {
                        return Err(BAD_SOURCE.into());
                    }
                    remaining -= n;
                }
                _ => return Err(BAD_SOURCE.into()),
            }
            count += 1;
        }
    }
    let project = project_subdir(src.to_owned(), true);
    if count != expected.len() || generated.is_some_and(|p| p != project.join(".tezgah")) {
        return Err(BAD_SOURCE.into());
    }
    Ok(project)
}

struct Shared {
    _lock: fs::File,
    zip: PathBuf,
    identity: Fingerprint,
    sources: Sources,
    folder: PathBuf,
}

pub struct Workspace {
    pub root: PathBuf,
    shared: Option<Shared>,
    _preview: Option<Stage>,
    pub reused: bool,
}

struct Stage {
    path: PathBuf,
    published: bool,
}
impl Drop for Stage {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn shared_import(path: &Path, cancel: &CancelToken) -> BuildResult<Workspace> {
    let mut input = open_archive(path)?;
    let identity = fingerprint(&mut input, cancel)?;
    let base = root().with_file_name("zip-v1");
    fs::create_dir_all(&base).map_err(|e| err("ZIP önbelleği oluşturulamadı", e))?;
    directory(&base)?;
    let base = native_path(
        base.canonicalize()
            .map_err(|e| err("ZIP klasörü açılamadı", e))?,
    );
    let name = identity
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let lock_path = base.join(format!("{name}.lock"));
    if meta(&lock_path)?.is_some_and(|m| !m.is_file()) {
        return Err(BAD_CACHE.into());
    }
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|e| err("ZIP kilidi açılamadı", e))?;
    lock.try_lock().map_err(|e| match e {
        fs::TryLockError::WouldBlock => "Aynı ZIP başka bir işlemde kullanılıyor.".to_owned(),
        fs::TryLockError::Error(e) => err("ZIP kilitlenemedi", e),
    })?;
    let folder = base.join(name);
    let src = folder.join("Uygulama");
    let reused = meta(&folder)?.is_some();
    let sources = if reused {
        directory(&folder)?;
        unpack(input, None, true, cancel)?
    } else {
        let stage = base.join(unique());
        fs::create_dir(&stage).map_err(|e| err("ZIP geçici dizini oluşturulamadı", e))?;
        let mut stage = Stage {
            path: stage,
            published: false,
        };
        let dest = stage.path.join("Uygulama");
        fs::create_dir(&dest).map_err(|e| err("Kaynak klasörü açılamadı", e))?;
        let sources = unpack(input, Some(&dest), true, cancel)?;
        // Don't publish an incomplete import or a ZIP replaced during extraction.
        if fingerprint(&mut open_archive(path)?, cancel)? != identity {
            return Err(BAD_SOURCE.into());
        }
        fs::rename(&stage.path, &folder).map_err(|e| err("ZIP çalışma alanı yayımlanamadı", e))?;
        stage.published = true;
        sources
    };
    if reused && fingerprint(&mut open_archive(path)?, cancel)? != identity {
        return Err(BAD_SOURCE.into());
    }
    let root = verify_sources(&src, &sources, cancel)?;
    Ok(Workspace {
        root,
        shared: Some(Shared {
            _lock: lock,
            zip: path.to_owned(),
            identity,
            sources,
            folder,
        }),
        _preview: None,
        reused,
    })
}

pub fn resolve_project(path: &Path, reuse: bool, cancel: &CancelToken) -> BuildResult<Workspace> {
    resolve(path, reuse, false, cancel)
}

/// A queued plan needs temporary sources, not a retained ZIP import.
pub fn resolve_preview(path: &Path, cancel: &CancelToken) -> BuildResult<Workspace> {
    resolve(path, false, true, cancel)
}

fn resolve(
    path: &Path,
    reuse: bool,
    preview: bool,
    cancel: &CancelToken,
) -> BuildResult<Workspace> {
    let fresh = |p: PathBuf| -> BuildResult<Workspace> {
        let root = native_path(
            p.canonicalize()
                .map_err(|e| err("Proje klasörü açılamadı", e))?,
        );
        Ok(Workspace {
            root,
            shared: None,
            _preview: None,
            reused: false,
        })
    };
    if path.is_dir() {
        if reuse {
            return Err("--reuse-zip yalnızca Python ZIP dosyaları içindir; klasörlerde bu seçeneği kaldırın.".into());
        }
        return fresh(path.to_owned());
    }
    if !path.is_file()
        || !path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
    {
        return Err("Mevcut bir kaynak klasörü veya .zip dosyası seçin.".into());
    }
    if reuse {
        return shared_import(path, cancel);
    }
    let base = root();
    fs::create_dir_all(&base).map_err(|e| err("Aktarım klasörü oluşturulamadı", e))?;
    let input = open_archive(path)?;
    let dest = base.join(unique());
    fs::create_dir(&dest).map_err(|e| err("Bu ZIP için çalışma klasörü açılamadı", e))?;
    let mut stage = Stage {
        path: dest,
        published: false,
    };
    unpack(input, Some(&stage.path), false, cancel)?;
    let mut workspace = fresh(project_subdir(stage.path.clone(), false))?;
    if preview {
        workspace._preview = Some(stage);
    } else {
        // Normal builds/plans keep their existing visible imported tree.
        stage.published = true;
    }
    Ok(workspace)
}
// Only these two directories per mode feed PyInstaller's incremental state.
// Old publications never become inputs. Re-checking their bytes would be O(all
// previous builds), and an onedir publication may contain valid runtime links.
fn py_dirs(mode: crate::profile::Mode) -> [&'static str; 2] {
    match mode {
        crate::profile::Mode::Standard => ["py-work", "spec"],
        crate::profile::Mode::Quick => ["py-work-quick", "spec-quick"],
    }
}

pub(crate) fn work_digest(
    cache: &Path,
    dirs: [&str; 2],
    environment: &str,
    cancel: &CancelToken,
) -> BuildResult<[u8; 32]> {
    const BAD_WORK:&str="Python ara dosyaları doğrulanamadı. Bağlantı, dosya türü ve okuma izinlerini kontrol edin.";
    const LIMIT: &str =
        "Python ara dosyaları 2 GiB, 65.536 girdi veya 40 klasör derinliği sınırını aşıyor.";
    let inspect = |p: &Path| meta(p).map_err(|_| BAD_WORK);
    let mut hasher = Sha256::new();
    hasher.update(b"tezgah-python-work-v1\0");
    let location = cache.as_os_str().as_encoded_bytes();
    hasher.update((location.len() as u64).to_le_bytes());
    hasher.update(location);
    hasher.update(env!("CARGO_PKG_VERSION"));
    hasher.update(environment.as_bytes());
    let mut pending = Vec::new();
    for dir in dirs {
        let p = cache.join(dir);
        if inspect(&p)?.is_some() {
            pending.push(p);
        }
    }
    let mut remaining = MAX_ARCHIVE * 4;
    let mut nodes = 0;
    while let Some(path) = pending.pop() {
        cancel.checkpoint()?;
        let m = inspect(&path)?.ok_or(BAD_WORK)?;
        let rel = path.strip_prefix(cache).map_err(|_| BAD_WORK)?;
        if rel.components().count() > 40 {
            return Err(LIMIT.into());
        }
        let name = rel.as_os_str().as_encoded_bytes();
        hasher.update((name.len() as u64).to_le_bytes());
        hasher.update(name);
        if m.is_dir() {
            hasher.update(b"D");
            let start = pending.len();
            for item in fs::read_dir(path).map_err(|e| err(BAD_WORK, e))? {
                nodes += 1;
                if nodes > MAX_NODES {
                    return Err(LIMIT.into());
                }
                pending.push(item.map_err(|e| err(BAD_WORK, e))?.path());
            }
            pending[start..].sort_unstable();
        } else {
            hasher.update(b"F");
            if m.len() > remaining {
                return Err(LIMIT.into());
            }
            let file = fs::File::open(path).map_err(|e| err(BAD_WORK, e))?;
            let (n, digest) = stream(file, std::io::sink(), remaining, true, cancel)?;
            if n != m.len() {
                return Err(BAD_WORK.into());
            }
            remaining -= n;
            hasher.update(digest);
        }
    }
    Ok(hasher.finalize().into())
}

impl Workspace {
    pub fn shared(&self) -> bool {
        self.shared.is_some()
    }

    // Called after the project build lock and environment probe, never on plan.
    pub fn prepare_python(
        &self,
        mode: crate::profile::Mode,
        environment: &str,
        allow_reuse: bool,
        cancel: &CancelToken,
        r: Reporter,
    ) -> BuildResult<()> {
        let Some(state) = &self.shared else {
            return Ok(());
        };
        let cache = self.root.join(".tezgah");
        check_generated(&cache)?;
        let dirs = py_dirs(mode);
        let receipt = state.folder.join(mode.id());
        // Dynamic import roots can change without changing ZIP bytes, package
        // versions or mtimes. Retain verified extraction, never their backend state.
        let previous = meta(&receipt)?;
        if previous.as_ref().is_some_and(|m| !m.is_file()) {
            return Err(BAD_CACHE.into());
        }
        if !allow_reuse && previous.is_some() {
            fs::remove_file(&receipt).map_err(|e| err(BAD_CACHE, e))?;
        }
        if !dirs.iter().any(|d| cache.join(d).exists()) {
            return Ok(());
        }
        if allow_reuse && previous.is_some_and(|m| m.len() == 32) {
            let digest = work_digest(&cache, dirs, environment, cancel)?;
            let mut previous = [0u8; 32];
            fs::File::open(&receipt)
                .and_then(|mut f| f.read_exact(&mut previous))
                .map_err(|e| err(BAD_CACHE, e))?;
            if digest == previous {
                // A failed/canceled backend must not leave an old success
                // marker adjacent to partially updated intermediate files.
                fs::remove_file(&receipt).map_err(|e| err(BAD_CACHE, e))?;
                r.say(
                    "log",
                    "Python ortamı ve ara dosyalar doğrulandı. Paketleyici tekrar çalışacak.",
                );
                return Ok(());
            }
        }
        // An interrupted build, changed Python installation or edited .toc
        // must not poison future runs. Quarantine only the active work/spec
        // pair; leave source files and all previous publications untouched.
        let quarantine = state.folder.join(format!("eski-{}", unique()));
        fs::create_dir(&quarantine).map_err(|e| err(BAD_CACHE, e))?;
        for dir in dirs {
            let from = cache.join(dir);
            if meta(&from)?.is_some() {
                fs::rename(from, quarantine.join(dir)).map_err(|e| err(BAD_CACHE, e))?;
            }
        }
        r.say(
            "log",
            "Eski ara dosyalar ayrıldı; temiz paketleme yapılacak.",
        );
        Ok(())
    }

    // Publish a receipt only after output validation, verifying neither the
    // archive nor the expanded source tree changed while the tool was running.
    pub fn finish_python(
        &self,
        mode: crate::profile::Mode,
        environment: &str,
        allow_reuse: bool,
        cancel: &CancelToken,
    ) -> BuildResult<()> {
        let Some(state) = &self.shared else {
            return Ok(());
        };
        directory(&state.folder)?;
        if fingerprint(&mut open_archive(&state.zip)?, cancel)? != state.identity
            || verify_sources(&state.folder.join("Uygulama"), &state.sources, cancel)? != self.root
        {
            return Err(BAD_SOURCE.into());
        }
        if !allow_reuse {
            return Ok(());
        }
        let cache = self.root.join(".tezgah");
        let digest = work_digest(&cache, py_dirs(mode), environment, cancel)?;
        let receipt = state.folder.join(mode.id());
        let tmp = state.folder.join(format!("{}.tmp", unique()));
        let mut file = fs::File::create_new(&tmp).map_err(|e| err(BAD_CACHE, e))?;
        let publish = || -> BuildResult<()> {
            file.write_all(&digest)
                .and_then(|_| file.sync_all())
                .map_err(|e| err(BAD_CACHE, e))?;
            drop(file);
            cancel.checkpoint()?;
            fs::rename(&tmp, receipt).map_err(|e| err(BAD_CACHE, e))?;
            Ok(())
        };
        let result = publish();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::checked_name;
    #[test]
    fn archive_strict_paths() {
        for s in [
            "/foo",
            "../x",
            "x/../../out",
            "D:/a",
            "x\\abc",
            "x//abc",
            "abc/PRN.txt",
            "a/NUL",
            "a/a:ads",
            "a/xyz.",
            "a/...",
            "./baz",
        ] {
            assert!(checked_name(s).is_err(), "{s}");
        }
        assert_eq!(
            checked_name("Proje/src/Örnek.py").unwrap().1,
            "proje/src/örnek.py"
        );
    }
}
