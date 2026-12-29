use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_VISITS: u64 = 60_000;
const MAX_TIME: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum Kind {
    Work,
    CompilerCache,
    PriorWork,
    Outputs,
    Other,
}
impl Kind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Work => "çalışma",
            Self::CompilerCache => "derleyici önbelleği",
            Self::PriorWork => "eski çalışma",
            Self::Outputs => "yayımlanan çıktı",
            Self::Other => "diğer",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) bytes: u64,
    pub(crate) files: u64,
    pub(crate) skipped: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Inventory {
    pub(crate) entries: Vec<Entry>,
    pub(crate) partial: bool,
}

fn classify(name: &str) -> Kind {
    match name {
        "dist" | "dist-quick" => Kind::Outputs,
        "ccache" => Kind::CompilerCache,
        "cmake"
        | "cmake-quick"
        | "cmake-ccache"
        | "cmake-ccache-quick"
        | "cmake-debug"
        | "cmake-ccache-debug"
        | "cmake-ninja"
        | "cmake-ninja-debug"
        | "cmake-ninja-ccache"
        | "cmake-ninja-ccache-debug"
        | "cargo-batch"
        | "cargo-quick"
        | "py-work"
        | "py-work-quick"
        | "spec"
        | "spec-quick" => Kind::Work,
        n if n.starts_with("eski-python-") || n.starts_with("eski-") => Kind::PriorWork,
        _ => Kind::Other,
    }
}

fn linked(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

pub(crate) fn inspect(project: &Path) -> Result<Inventory, String> {
    if !project.is_dir() {
        return Err("Önbellek durumu için açılmış bir proje klasörü seçin.".into());
    }
    let project = project
        .canonicalize()
        .map_err(|e| format!("Proje klasörü açılamadı: {e}"))?;
    let root = project.join(".tezgah");
    let mut report = Inventory::default();
    let md = match fs::symlink_metadata(&root) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(report),
        Err(e) => return Err(format!("Derleme çalışma alanı okunamadı: {e}")),
    };
    if linked(&md) || !md.is_dir() {
        return Err("Derleme alanı klasör değil ya da başka bir konuma bağlantı veriyor.".into());
    }
    let begin = Instant::now();
    let mut remaining = MAX_VISITS;
    let roots = fs::read_dir(&root).map_err(|e| format!("Derleme çalışma alanı okunamadı: {e}"))?;
    let mut queue = Vec::new();
    for next in roots {
        if begin.elapsed() > MAX_TIME || remaining == 0 {
            report.partial = true;
            break;
        }
        remaining -= 1;
        match next {
            Ok(e) => queue.push(e.path()),
            Err(_) => report.partial = true,
        }
    }
    queue.sort();
    for first in queue {
        let name = first
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut entry = Entry {
            kind: classify(&name),
            name,
            bytes: 0,
            files: 0,
            skipped: 0,
        };
        walk(
            &root,
            &first,
            begin,
            &mut remaining,
            &mut entry,
            &mut report.partial,
        );
        report.entries.push(entry);
        if begin.elapsed() > MAX_TIME || remaining == 0 {
            report.partial = true;
            break;
        }
    }
    report
        .entries
        .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    Ok(report)
}

fn walk(
    root: &Path,
    first: &Path,
    begin: Instant,
    remaining: &mut u64,
    entry: &mut Entry,
    partial: &mut bool,
) {
    // Open only one directory iterator at a time; stack size counts against the overall visit budget.
    let mut pending = vec![PathBuf::from(first)];
    while let Some(path) = pending.pop() {
        if *remaining == 0 || begin.elapsed() > MAX_TIME {
            *partial = true;
            return;
        }
        *remaining -= 1;
        let Ok(md) = fs::symlink_metadata(&path) else {
            *partial = true;
            entry.skipped += 1;
            continue;
        };
        if linked(&md) {
            entry.skipped += 1;
        } else if md.is_file() {
            entry.bytes = entry.bytes.saturating_add(md.len());
            entry.files += 1;
        } else if md.is_dir() {
            if !path.canonicalize().is_ok_and(|p| p.starts_with(root)) {
                entry.skipped += 1;
                *partial = true;
                continue;
            }
            match fs::read_dir(&path) {
                Ok(items) => {
                    for item in items {
                        if pending.len() as u64 >= *remaining || begin.elapsed() > MAX_TIME {
                            *partial = true;
                            break;
                        }
                        match item {
                            Ok(item) => pending.push(item.path()),
                            Err(_) => {
                                entry.skipped += 1;
                                *partial = true;
                            }
                        }
                    }
                }
                Err(_) => {
                    entry.skipped += 1;
                    *partial = true;
                }
            }
        } else {
            entry.skipped += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let name = format!(
                "tezgah-cache-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn missing_cache_does_not_create_anything() {
        let p = Scratch::new();
        assert!(inspect(&p.0).unwrap().entries.is_empty());
        assert_eq!(fs::read_dir(&p.0).unwrap().count(), 0);
    }
    #[test]
    fn inventory_preserves_files_and_distinction() {
        let p = Scratch::new();
        for (folder, file, contents) in [
            ("dist", "out.exe", b"xyz".as_slice()),
            ("py-work", "work", b"aaaab"),
            ("eski-python-backup", "old", b"ab"),
        ] {
            let dest = p.0.join(".tezgah").join(folder);
            fs::create_dir_all(&dest).unwrap();
            fs::write(dest.join(file), contents).unwrap();
        }
        let r = inspect(&p.0).unwrap();
        assert!(!r.partial);
        assert_eq!(
            r.entries
                .iter()
                .map(|e| (e.kind, e.bytes, e.files))
                .collect::<Vec<_>>(),
            vec![
                (Kind::Work, 5, 1),
                (Kind::Outputs, 3, 1),
                (Kind::PriorWork, 2, 1)
            ]
        );
        assert_eq!(fs::read(p.0.join(".tezgah/dist/out.exe")).unwrap(), b"xyz");
    }
    #[cfg(unix)]
    #[test]
    fn ignores_linked_directories_without_reading_their_contents() {
        let p = Scratch::new();
        let external = Scratch::new();
        fs::write(external.0.join("private"), b"not part of this report").unwrap();
        let root = p.0.join(".tezgah");
        fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(&external.0, root.join("ccache")).unwrap();
        let r = inspect(&p.0).unwrap();
        assert_eq!(
            (r.entries[0].files, r.entries[0].bytes, r.entries[0].skipped),
            (0, 0, 1)
        );
    }
}

/// Read only local Tezgâh metadata. Nothing is built, imported or removed.
pub(crate) fn cli(args: &[String], machine: bool) -> Result<(), String> {
    let mut project = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--project" if project.is_none() => {
                i += 1;
                project = Some(Path::new(args.get(i).ok_or("Proje yolu eksik.")?));
            }
            "--json" => {}
            other => return Err(format!("Önbellek durumu bu seçeneği kullanmıyor: {other}")),
        }
        i += 1;
    }
    let report = inspect(project.ok_or("--project ile açılmış proje klasörünü seçin.")?)?;
    let mut total = 0u64;
    for row in &report.entries {
        total = total.saturating_add(row.bytes);
        let message = format!(
            "{} • {} • {:.2} MiB • {} dosya",
            row.name,
            row.kind.label(),
            row.bytes as f64 / (1024. * 1024.),
            row.files,
        );
        if machine {
            println!(
                "{}",
                serde_json::json!({
                    "kind":"tool","report":"cache-entry","message":message,
                    "name":row.name,"category":row.kind.label(),"bytes":row.bytes,
                    "files":row.files,"skipped_links":row.skipped
                })
            );
        } else {
            println!("{message}");
        }
    }
    let msg = if report.partial {
        format!(
            "Kısmi ölçüm: {:.2} MiB. Süre, öğe sınırı veya erişim nedeniyle kalanlar okunmadı.",
            total as f64 / (1024. * 1024.)
        )
    } else {
        format!(
            "Toplam: {:.2} MiB. Yalnız proje içindeki .tezgah alanı okundu.",
            total as f64 / (1024. * 1024.)
        )
    };
    if machine {
        println!(
            "{}",
            serde_json::json!({"kind":"tool","report":"cache-summary",
            "message":msg,"bytes":total,"partial":report.partial,"files_modified":false})
        );
    } else {
        println!("{msg}");
    }
    Ok(())
}
