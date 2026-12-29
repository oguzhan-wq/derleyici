//! Bounded explicit local queue. Safe plan is the default. A trusted run calls
//! the same project engine one-at-a-time, with one cancellation token.
use crate::{
    archive::{checked_name, plain},
    engine::CancelToken,
    native_path,
    profile::Mode,
    AppResult, BuildResult, BuildStop, Reporter,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::{Instant, SystemTime},
};

const MAX_PROJECTS: usize = 12;
const MAX_QUEUE_BYTES: u64 = 64 * 1024;
const QUEUE_ERROR: &str =
    "Kuyruk dosyası bağlantı olmayan, en fazla 64 KiB bir JSON dosyası olmalı.";
const PATH_ERROR: &str = "Kuyruk yolu, JSON dosyasına göre yazılmış bir proje klasörü veya .zip olmalı; dış yollar ve bağlantılar kullanılamaz.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Queue {
    projects: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    path: String,
    profile: Option<String>,
    mode: Option<String>,
    jobs: Option<usize>,
}

struct Project {
    label: String,
    relative: PathBuf,
    resolved: PathBuf,
    identity: Identity,
    profile: String,
    mode: Mode,
    jobs: Option<usize>,
}

#[derive(Eq, PartialEq)]
pub(crate) struct Identity {
    created: Option<SystemTime>,
    #[cfg(unix)]
    unix: (u64, u64),
    #[cfg(windows)]
    windows: (u64, [u8; 16]),
    regular_file: bool,
}
impl Identity {
    #[cfg(not(windows))]
    fn of(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            created: meta.created().ok(),
            #[cfg(unix)]
            unix: (meta.dev(), meta.ino()),
            regular_file: meta.is_file(),
        }
    }

    #[cfg(windows)]
    fn of_handle(file: &File, meta: &fs::Metadata) -> AppResult<Self> {
        if !plain(meta) {
            return Err(PATH_ERROR.into());
        }
        Ok(Self {
            created: meta.created().ok(),
            windows: win_id::query(file)?,
            regular_file: meta.is_file(),
        })
    }
}

#[cfg(windows)]
mod win_id {
    use crate::AppResult;
    use std::{
        ffi::c_void,
        fs::{File, OpenOptions},
        io,
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, RawHandle},
        },
        path::Path,
    };

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ID_INFO_CLASS: i32 = 18;

    #[repr(C)]
    struct FileIdInfo {
        volume_serial: u64,
        identifier: [u8; 16],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
    }

    pub fn open(path: &Path, content: bool) -> AppResult<File> {
        OpenOptions::new()
            .access_mode(if content {
                GENERIC_READ
            } else {
                FILE_READ_ATTRIBUTES
            })
            .share_mode(FILE_SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("Windows kuyruk yolu güvenli biçimde açılamadı: {e}"))
    }

    pub fn query(file: &File) -> AppResult<(u64, [u8; 16])> {
        let mut info = FileIdInfo {
            volume_serial: 0,
            identifier: [0; 16],
        };
        // SAFETY: live borrowed handle, Win32 FILE_ID_INFO layout and size.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FILE_ID_INFO_CLASS,
                (&mut info as *mut FileIdInfo).cast(),
                std::mem::size_of::<FileIdInfo>() as u32,
            )
        };
        if ok == 0 {
            return Err(format!(
                "Windows dosya kimliği doğrulanamadı. Yerel NTFS/ReFS dizini seçin: {}",
                io::Error::last_os_error(),
            ));
        }
        if info.volume_serial == 0 || info.identifier == [0; 16] {
            return Err(
                "Windows geçerli disk/dosya kimliği vermedi. Yerel NTFS/ReFS dizini seçin.".into(),
            );
        }
        Ok((info.volume_serial, info.identifier))
    }
}

fn checked_identity(path: &Path, meta: &fs::Metadata) -> AppResult<Identity> {
    #[cfg(windows)]
    {
        let handle = win_id::open(path, false)?;
        let opened = handle.metadata().map_err(|_| PATH_ERROR)?;
        if opened.is_file() != meta.is_file() || opened.created().ok() != meta.created().ok() {
            return Err(PATH_ERROR.into());
        }
        Identity::of_handle(&handle, &opened)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(Identity::of(meta))
    }
}

// Reuse the same OS identity for per-run output ownership. A filesystem
// without a stable directory ID may still build, but must skip recursive cleanup.
pub(crate) fn directory_identity(path: &Path) -> Option<Identity> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_dir() || !plain(&meta) || native_path(path.canonicalize().ok()?) != path {
        return None;
    }
    #[cfg(not(any(windows, unix)))]
    meta.created().ok()?;
    checked_identity(path, &meta).ok()
}

fn native_local(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(
            path.components().next(),
            Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ) && path.is_absolute()
    }
    #[cfg(not(windows))]
    {
        path.is_absolute()
    }
}

fn relative_name(text: &str) -> AppResult<PathBuf> {
    if text == "." {
        return Ok(PathBuf::new());
    }
    let stripped = text.strip_prefix("./").unwrap_or(text);
    let (relative, key) = checked_name(stripped).map_err(|_| PATH_ERROR)?;
    if stripped.ends_with('/') || key.split('/').any(|p| p == ".tezgah") {
        return Err(PATH_ERROR.into());
    }
    Ok(relative)
}

fn resolve(base: &Path, relative: &Path) -> AppResult<(PathBuf, Identity)> {
    if !base
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && plain(&m))
        || native_path(base.canonicalize().map_err(|_| PATH_ERROR)?) != base
    {
        return Err(PATH_ERROR.into());
    }
    let mut candidate = base.to_owned();
    let mut components = relative.components().peekable();
    while let Some(c) = components.next() {
        candidate.push(c);
        let metadata = candidate.symlink_metadata().map_err(|_| PATH_ERROR)?;
        if !plain(&metadata) || (components.peek().is_some() && !metadata.is_dir()) {
            return Err(PATH_ERROR.into());
        }
    }
    let real = native_path(candidate.canonicalize().map_err(|_| PATH_ERROR)?);
    if !native_local(&real)
        || !real.starts_with(base)
        || !plain(&real.symlink_metadata().map_err(|_| PATH_ERROR)?)
    {
        return Err(PATH_ERROR.into());
    }
    let metadata = real.symlink_metadata().map_err(|_| PATH_ERROR)?;
    if !metadata.is_dir()
        && !(metadata.is_file()
            && real
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("zip")))
    {
        return Err(PATH_ERROR.into());
    }
    let identity = checked_identity(&real, &metadata)?;
    Ok((real, identity))
}

fn load(path: &Path) -> AppResult<(PathBuf, Vec<Project>)> {
    let original = path.symlink_metadata().map_err(|_| QUEUE_ERROR)?;
    if !original.is_file() || !plain(&original) || original.len() > MAX_QUEUE_BYTES {
        return Err(QUEUE_ERROR.into());
    }
    let requested = path;
    let path = native_path(requested.canonicalize().map_err(|_| QUEUE_ERROR)?);
    if !native_local(&path) {
        return Err("Kuyruk uzak ağ yolunda olamaz. Yerel bir dosya seçin.".into());
    }
    #[cfg(windows)]
    let f = win_id::open(requested, true)?;
    #[cfg(not(windows))]
    let f = File::open(&path).map_err(|_| QUEUE_ERROR)?;
    let actual = f.metadata().map_err(|_| QUEUE_ERROR)?;
    if !actual.is_file() || !plain(&actual) || actual.len() > MAX_QUEUE_BYTES {
        return Err(QUEUE_ERROR.into());
    }
    #[cfg(windows)]
    {
        // The same handle supplies the original identity and the queue bytes.
        // Confirm that the resolved anchor really names that file.
        let canonical_metadata = path.symlink_metadata().map_err(|_| QUEUE_ERROR)?;
        if !canonical_metadata.is_file()
            || !plain(&canonical_metadata)
            || Identity::of_handle(&f, &actual)? != checked_identity(&path, &canonical_metadata)?
        {
            return Err(QUEUE_ERROR.into());
        }
    }
    #[cfg(not(windows))]
    if Identity::of(&actual) != Identity::of(&original) {
        return Err(QUEUE_ERROR.into());
    }
    let mut bytes = Vec::new();
    f.take(MAX_QUEUE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| QUEUE_ERROR)?;
    if bytes.len() as u64 > MAX_QUEUE_BYTES {
        return Err(QUEUE_ERROR.into());
    }
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let q: Queue =
        serde_json::from_slice(body).map_err(|e| format!("Geçersiz kuyruk JSON’u: {e}"))?;
    if q.projects.is_empty() || q.projects.len() > MAX_PROJECTS {
        return Err("Kuyrukta 1–12 proje olmalı.".into());
    }
    let base = path.parent().ok_or(QUEUE_ERROR)?.to_owned();
    let mut seen = BTreeSet::new();
    let mut projects = Vec::with_capacity(q.projects.len());
    for (i, item) in q.projects.into_iter().enumerate() {
        let index = i + 1;
        let checked = || -> AppResult<Project> {
            let profile = item.profile.unwrap_or_else(|| "auto".into());
            if !matches!(
                profile.as_str(),
                "auto" | "python" | "rust" | "go" | "node" | "cmake" | "android" | "custom"
            ) {
                return Err("Bilinmeyen proje profili.".into());
            }
            let mode = Mode::parse(item.mode.as_deref().unwrap_or("standard"))?;
            if item.jobs.is_some_and(|j| !(1..=64).contains(&j)) {
                return Err("jobs değeri 1 ile 64 arasında olmalı.".into());
            }
            let relative = relative_name(&item.path)?;
            let (resolved, identity) = resolve(&base, &relative)?;
            let canonical = resolved.to_str().ok_or("Proje yolunda UTF-8 geçersiz.")?;
            let key = if cfg!(windows) {
                canonical.to_lowercase()
            } else {
                canonical.to_owned()
            };
            if !seen.insert(key)
                || projects
                    .iter()
                    .any(|entry: &Project| entry.identity == identity)
            {
                return Err("Aynı proje birden fazla kez kuyruğa alınamaz.".into());
            }
            Ok(Project {
                label: item.path,
                relative,
                resolved,
                identity,
                profile,
                mode,
                jobs: item.jobs,
            })
        };
        projects.push(checked().map_err(|e| format!("Kuyruk girdisi {index}: {e}"))?);
    }
    Ok((base, projects))
}

#[derive(Default)]
struct Options<'a> {
    file: Option<&'a Path>,
    trust: Option<bool>,
    continue_on_error: bool,
    cancel: Option<&'a Path>,
}

fn options(args: &[String]) -> AppResult<Options<'_>> {
    let mut opts = Options::default();
    let mut it = args.iter();
    let mut json = false;
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--file" if opts.file.is_none() => {
                opts.file = Some(Path::new(
                    it.next()
                        .filter(|s| !s.is_empty())
                        .ok_or("--file için bir JSON yolu verin.")?,
                ));
            }
            "--plan" | "--trusted" if opts.trust.is_none() => opts.trust = Some(arg == "--trusted"),
            "--continue-on-error" if !opts.continue_on_error => opts.continue_on_error = true,
            "--cancel-file" if opts.cancel.is_none() => {
                opts.cancel = Some(Path::new(
                    it.next()
                        .filter(|s| !s.is_empty())
                        .ok_or("İptal işareti yolu eksik.")?,
                ));
            }
            "--json" if !json => json = true,
            _ => {
                return Err(format!(
                    "Bilinmeyen, yinelenen veya çakışan kuyruk seçeneği: {arg}"
                ))
            }
        }
    }
    Ok(opts)
}

fn item_event(r: Reporter, project: &Project, index: usize, status: &str, message: &str) {
    if r.json {
        r.emit(json!({
            "kind":"batch_item", "index":index, "path":project.label, "status":status, "message":message,
        }));
    } else {
        r.with_batch_index(index)
            .text(&format!("{}: {message}", project.label));
    }
}

pub fn cli(args: &[String], r: Reporter) -> BuildResult<()> {
    let start = Instant::now();
    let options = options(args)?;
    let (base, projects) = load(
        options
            .file
            .ok_or("--file ile kuyruk JSON dosyasını seçin.")?,
    )?;
    let cancel = CancelToken::new(options.cancel)?;
    let build = options.trust.unwrap_or(false);
    let action = if build { "build" } else { "plan" };
    let (mut planned, mut built, mut failed, mut canceled) = (0, 0, 0, 0);
    let mut terminal = None;
    for (i, project) in projects.iter().enumerate() {
        if let Err(stop) = cancel.checkpoint() {
            terminal = Some(stop);
            break;
        }
        let index = i + 1;
        item_event(
            r,
            project,
            index,
            "started",
            if build {
                "Derleme başladı"
            } else {
                "Plan hazırlanıyor"
            },
        );
        let result = (|| -> BuildResult<()> {
            let (rechecked, identity) = resolve(&base, &project.relative)?;
            if rechecked != project.resolved || identity != project.identity {
                return Err(
                    "Kuyrukta doğrulanan proje yolu bu çalıştırma sırasında değişti.".into(),
                );
            }
            let mut args = vec![
                action.into(),
                "--project".into(),
                rechecked.to_str().ok_or(PATH_ERROR)?.into(),
                "--profile".into(),
                project.profile.clone(),
                "--mode".into(),
                project.mode.id().into(),
            ];
            if let Some(jobs) = project.jobs {
                args.extend(["--jobs".into(), jobs.to_string()]);
            }
            if build {
                args.push("--trusted".into());
            }
            crate::run_with_cancel(r.with_batch_index(index), &args, Some(&cancel))
        })();
        match result {
            Ok(()) if build => {
                built += 1;
                item_event(r, project, index, "built", "Derlendi ve doğrulandı");
            }
            Ok(()) => {
                planned += 1;
                item_event(r, project, index, "planned", "Plan hazır");
            }
            Err(BuildStop::Canceled) => {
                canceled += 1;
                item_event(
                    r,
                    project,
                    index,
                    "canceled",
                    "İptal edildi; yeni sonuç yok",
                );
                terminal = Some(BuildStop::Canceled);
                break;
            }
            Err(BuildStop::Error(error)) => {
                failed += 1;
                item_event(r, project, index, "failed", &error);
                if !options.continue_on_error {
                    terminal = Some(BuildStop::Error(format!(
                        "{index}. proje başarısız: {error}"
                    )));
                    break;
                }
            }
        }
    }
    let status = match terminal.as_ref() {
        Some(BuildStop::Canceled) => "canceled",
        Some(_) => "failed",
        None if failed != 0 => "failed",
        None => "ok",
    };
    let skipped = projects.len() - planned - built - failed - canceled;
    if r.json {
        r.emit(json!({
            "kind":"batch_result", "status":status, "action":action, "total":projects.len(),
            "planned":planned, "built":built, "failed":failed, "canceled":canceled, "skipped":skipped,
            "elapsed_ms":start.elapsed().as_millis(),
        }));
    } else {
        let label = match status {
            "canceled" => "İptal edildi",
            "failed" => "Hata var",
            _ => "Tamamlandı",
        };
        r.text(&format!("Kuyruk • {label}: {planned} plan, {built} derleme, {failed} hata, {canceled} iptal, {skipped} atlandı."));
    }
    if let Some(stop) = terminal {
        return Err(stop);
    }
    if failed != 0 {
        return Err(format!(
            "{failed} kuyruk projesi başarısız. Doğrulanan önceki çıktılar korundu."
        )
        .into());
    }
    Ok(())
}
