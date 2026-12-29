//! Explicit PyInstaller resources: no wildcard collection or path redirects.
//! Builds are trusted-code execution, not a sandbox. Snapshot first so a
//! concurrent ordinary edit cannot change what PyInstaller is collecting.
#[cfg(test)]
pub(crate) mod asset_trial;

use crate::{
    archive::{checked_name, plain, stream},
    engine::CancelToken,
    native_path, AppResult, BuildResult,
};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 64;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_TOTAL: u64 = 128 * 1024 * 1024;
const LIMIT: &str = "python_data: en fazla 64 dosya, dosya başına 64 MiB ve toplam 128 MiB.";
const BAD_PATH: &str = "python_data: doğrudan, proje içi bir dosya gerekli; klasör, özel dosya veya bağlantı kullanmayın.";
const CHANGED: &str = "python_data: kaynak dosya paketleme sırasında değişti. Tekrar derleyin.";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataSpec {
    source: String,
    dest: String,
}

struct Asset {
    source: PathBuf,
    relative: PathBuf,
    staged: PathBuf,
    bundled: PathBuf,
    dest: String,
}

pub struct Set {
    pub source_specs: Vec<DataSpec>,
    pub imports: Vec<String>,
    assets: Vec<Asset>,
    stage: PathBuf,
}

pub struct Snapshot<'a> {
    set: &'a Set,
    expected: Vec<(u64, [u8; 32])>,
}

fn bad(e: io::Error) -> String {
    format!("python_data: kaynak veya kopya açılamadı: {e}")
}

fn path(text: &str, destination: bool) -> AppResult<(PathBuf, String)> {
    if text == "." && destination {
        return Ok((PathBuf::new(), String::new()));
    }
    if text.ends_with('/')
        || text.contains(['[', ']', ';'])
        || text.split('/').any(|p| {
            let lower = p.to_lowercase();
            p.starts_with('.')
                || crate::python_stamp::excluded(&lower)
                || (destination && lower == "_internal")
        })
    {
        return Err(
            "python_data: yalnızca normal, bağıl yollar kullanın; gizli ve araç dizinleri yasak."
                .into(),
        );
    }
    checked_name(text).map_err(|_| {
        "python_data: yollar proje/paket içine göre yazılmalı; ayırıcı olarak / kullanın.".into()
    })
}

fn direct_file(root: &Path, relative: &Path) -> AppResult<(PathBuf, fs::Metadata)> {
    let mut current = root.to_owned();
    let mut parts = relative.components().peekable();
    while let Some(c) = parts.next() {
        current.push(c);
        let m = current.symlink_metadata().map_err(bad)?;
        if !plain(&m) || (parts.peek().is_some() && !m.is_dir()) {
            return Err(BAD_PATH.into());
        }
        if parts.peek().is_none() {
            if !m.is_file() || native_path(current.canonicalize().map_err(bad)?) != current {
                return Err(BAD_PATH.into());
            }
            return Ok((current, m));
        }
    }
    Err(BAD_PATH.into())
}

fn argument_path(path: &Path) -> AppResult<&str> {
    let absolute = path
        .to_str()
        .ok_or("python_data: UTF-8 uyumlu proje yolu gerekli.")?;
    let remainder = if cfg!(windows) && absolute.as_bytes().get(1) == Some(&b':') {
        &absolute[2..]
    } else {
        absolute
    };
    if !path.is_absolute()
        || remainder.contains([':', ';', '*', '?', '[', ']'])
        || remainder.chars().any(char::is_control)
        || !cfg!(windows) && remainder.contains('\\')
    {
        return Err(
            "python_data: proje üst yolu, PyInstaller için uygun olmayan yol karakteri içeriyor."
                .into(),
        );
    }
    Ok(absolute)
}

fn import_name(text: &str) -> bool {
    text.len() <= 160
        && text.split('.').all(|component| {
            let mut bytes = component.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

impl Set {
    pub fn new(
        root: &Path,
        run_dir: &Path,
        source_specs: Vec<DataSpec>,
        imports: Vec<String>,
    ) -> AppResult<Self> {
        if source_specs.len() > MAX_FILES {
            return Err(LIMIT.into());
        }
        if imports.len() > 128
            || imports.iter().any(|name| !import_name(name))
            || imports.iter().collect::<BTreeSet<_>>().len() != imports.len()
        {
            return Err("python_hidden_imports: tekrarsız, noktayla ayrılmış ASCII modül adları kullanın (en fazla 128).".into());
        }
        let stage = run_dir.join(".tezgah-python-data");
        #[cfg(test)]
        let stage = asset_trial::choose(root, stage);
        let mut assets = Vec::new();
        let mut destinations = BTreeSet::new();
        let mut remaining = MAX_TOTAL;
        for (i, spec) in source_specs.iter().enumerate() {
            let (relative, _) = path(&spec.source, false)?;
            let (dest, mut key) = path(&spec.dest, true)?;
            let (source, meta) = direct_file(root, &relative)?;
            remaining = remaining
                .checked_sub(meta.len())
                .filter(|_| meta.len() <= MAX_FILE)
                .ok_or(LIMIT)?;
            let filename = source.file_name().expect("checked regular file");
            if !key.is_empty() {
                key.push('/');
            }
            key.push_str(&filename.to_string_lossy().to_lowercase());
            if !destinations.insert(key) {
                return Err("python_data: iki dosya aynı paket yoluna yazılamaz.".into());
            }
            let staged = stage.join(i.to_string()).join(filename);
            argument_path(&staged)?;
            let bundled = dest.join(filename);
            assets.push(Asset {
                source,
                relative,
                staged,
                bundled,
                dest: spec.dest.clone(),
            });
        }
        for destination in &destinations {
            if destination
                .match_indices('/')
                .any(|(index, _)| destinations.contains(&destination[..index]))
            {
                return Err("python_data: paket yolu aynı anda dosya ve klasör olamaz.".into());
            }
        }
        Ok(Self {
            source_specs,
            imports,
            assets,
            stage,
        })
    }

    pub fn has_data(&self) -> bool {
        !self.assets.is_empty()
    }

    pub fn scratch_dirs(&self) -> Option<(PathBuf, PathBuf)> {
        // Never retain/reuse TOCs pointing at this per-run asset snapshot.
        // Keep the work and spec in the same owned slot, removed as a unit.
        self.has_data()
            .then(|| (self.stage.join("work"), self.stage.join("spec")))
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty() && self.imports.is_empty()
    }

    pub fn append_args(&self, args: &mut Vec<String>, main_entry: &str) -> AppResult<()> {
        for asset in &self.assets {
            args.push("--add-data".into());
            args.push(format!("{}:{}", argument_path(&asset.staged)?, asset.dest));
        }
        for name in &self.imports {
            args.extend(["--hidden-import".into(), name.clone()]);
        }
        // Bound the whole Windows command line, conservatively counting
        // possible quoting and the path to the Python interpreter as well.
        if cfg!(windows)
            && !self.is_empty()
            && args
                .iter()
                .map(|a| a.encode_utf16().count() * 2 + 3)
                .sum::<usize>()
                + main_entry.encode_utf16().count() * 2
                + 2048
                > 30_000
        {
            return Err("python_data/python_hidden_imports: komut satırı sınırı aşıldı. Yolları kısaltın veya giriş sayısını azaltın.".into());
        }
        args.push(main_entry.to_owned());
        Ok(())
    }

    pub fn missing_import<'a>(&self, line: &'a str) -> Option<&'a str> {
        let (_, rest) = line.split_once("ERROR: Hidden import '")?;
        let (name, end) = rest.split_once('\'')?;
        (end == " not found" && self.imports.iter().any(|declared| declared == name))
            .then_some(name)
    }

    pub fn stage<'a>(
        &'a self,
        root: &Path,
        cancel: &CancelToken,
    ) -> BuildResult<Option<Snapshot<'a>>> {
        if !self.has_data() {
            return Ok(None);
        }
        let stage_parent = self.stage.parent().expect("generated staging directory");
        if native_path(stage_parent.canonicalize().map_err(bad)?) != stage_parent {
            return Err(BAD_PATH.into());
        }
        fs::create_dir(&self.stage).map_err(bad)?;
        let mut snapshot = Snapshot {
            set: self,
            expected: Vec::with_capacity(self.assets.len()),
        };
        let mut remaining = MAX_TOTAL;
        for asset in &self.assets {
            cancel.checkpoint()?;
            fs::create_dir(asset.staged.parent().expect("generated asset directory"))
                .map_err(bad)?;
            let target = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&asset.staged)
                .map_err(bad)?;
            let record = asset.read(root, target, remaining, cancel)?;
            remaining -= record.0;
            snapshot.expected.push(record);
        }
        Ok(Some(snapshot))
    }
}

impl Asset {
    fn read(
        &self,
        root: &Path,
        destination: impl io::Write,
        remaining: u64,
        cancel: &CancelToken,
    ) -> BuildResult<(u64, [u8; 32])> {
        let (_, before) = direct_file(root, &self.relative)?;
        if before.len() > MAX_FILE.min(remaining) {
            return Err(LIMIT.into());
        }
        let f = File::open(&self.source).map_err(bad)?;
        let m = f.metadata().map_err(bad)?;
        if !m.is_file() || !plain(&m) || m.len() != before.len() {
            return Err(CHANGED.into());
        }
        let result = stream(f, destination, before.len(), true, cancel)?;
        let (_, after) = direct_file(root, &self.relative)?;
        if result.0 != before.len()
            || after.len() != before.len()
            || after.modified().ok() != before.modified().ok()
        {
            return Err(CHANGED.into());
        }
        Ok(result)
    }
}

impl Snapshot<'_> {
    pub fn verify(
        &self,
        root: &Path,
        quick_runtime: Option<&Path>,
        cancel: &CancelToken,
    ) -> BuildResult<()> {
        let mut remaining = MAX_TOTAL;
        for (asset, expected) in self.set.assets.iter().zip(&self.expected) {
            if asset.read(root, io::sink(), remaining, cancel)? != *expected {
                return Err(CHANGED.into());
            }
            remaining -= expected.0;
            if let Some(runtime) = quick_runtime {
                let (output, meta) = direct_file(runtime, &asset.bundled).map_err(|_| {
                    "python_data: hızlı pakette beklenen veri dosyası eksik veya geçersiz."
                })?;
                if meta.len() != expected.0
                    || stream(
                        File::open(output).map_err(bad)?,
                        io::sink(),
                        expected.0,
                        true,
                        cancel,
                    )? != *expected
                {
                    return Err(
                        "python_data: hızlı paketteki veri dosyası beklenen içerikle eşleşmedi."
                            .into(),
                    );
                }
            }
        }
        Ok(())
    }

    pub fn verify_args(&self) -> Vec<String> {
        let mut args = Vec::with_capacity(self.expected.len() * 3);
        for (asset, &(len, sha)) in self.set.assets.iter().zip(&self.expected) {
            args.push(asset.bundled.to_string_lossy().into_owned());
            args.push(len.to_string());
            args.push(sha.iter().map(|b| format!("{b:02x}")).collect());
        }
        args
    }
}
impl Drop for Snapshot<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.set.stage);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static INDEX: AtomicUsize = AtomicUsize::new(0);
            let root = env::temp_dir().join(format!(
                "tezgah resources-{}-{}",
                std::process::id(),
                INDEX.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            let root = native_path(root.canonicalize().unwrap());
            fs::create_dir(root.join("images")).unwrap();
            fs::create_dir(root.join("other")).unwrap();
            fs::create_dir(root.join("dist")).unwrap();
            fs::write(root.join("images/simge.txt"), b"old").unwrap();
            fs::write(root.join("other/SIMGE.txt"), b"alt").unwrap();
            Self(root)
        }

        fn prepare(&self, entries: &[(&str, &str)], imports: &[&str]) -> AppResult<Set> {
            Set::new(
                &self.0,
                &self.0.join("dist"),
                entries
                    .iter()
                    .map(|(source, dest)| DataSpec {
                        source: (*source).to_owned(),
                        dest: (*dest).to_owned(),
                    })
                    .collect(),
                imports.iter().map(|s| (*s).to_owned()).collect(),
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resource_paths_are_single_bounded_regular_files() {
        let test = Fixture::new();
        for source in [
            "images",
            "./images/simge.txt",
            "images/../images/simge.txt",
            "images/*",
            ".venv/file",
            ".env",
            "images/simge.txt/",
            "images//simge.txt",
            "/etc/hosts",
            "NUL",
            "missing.txt",
        ] {
            assert!(test.prepare(&[(source, "asset")], &[]).is_err(), "{source}");
        }
        for dest in [
            "../outside",
            "/",
            ".tezgah",
            "foo/_Internal",
            "res//more",
            "foo:bar",
            "a/CON",
        ] {
            assert!(
                test.prepare(&[("images/simge.txt", dest)], &[]).is_err(),
                "{dest}"
            );
        }
        assert!(test.prepare(&[("images/simge.txt", ".")], &[]).is_ok());
        assert!(test
            .prepare(&[("images/simge.txt", "veri/örnek")], &[])
            .is_ok());
        let big = test.0.join("large.txt");
        fs::File::create(big)
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        assert!(test.prepare(&[("large.txt", ".")], &[]).is_err());
    }

    #[test]
    fn collision_checks_are_case_folded_and_cover_file_directory_conflicts() {
        let test = Fixture::new();
        for inputs in [
            [("images/simge.txt", "ASSET"), ("other/SIMGE.txt", "asset")],
            [
                ("images/simge.txt", "."),
                ("other/SIMGE.txt", "simge.txt/next"),
            ],
        ] {
            assert!(test
                .prepare(&inputs, &[])
                .err()
                .unwrap()
                .contains("paket yolu"));
        }
        assert!(test
            .prepare(
                &[("images/simge.txt", "one"), ("other/SIMGE.txt", "two")],
                &[]
            )
            .is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_direct_and_parent_links_including_local_targets() {
        use std::os::unix::fs::symlink;
        let test = Fixture::new();
        symlink(test.0.join("images"), test.0.join("alias")).unwrap();
        symlink(test.0.join("images/simge.txt"), test.0.join("alias.txt")).unwrap();
        fs::hard_link(test.0.join("other/SIMGE.txt"), test.0.join("hard.txt")).unwrap();
        for source in [
            "alias/simge.txt",
            "alias.txt",
            "hard.txt",
            "other/SIMGE.txt",
        ] {
            assert!(test.prepare(&[(source, ".")], &[]).is_err(), "{source}");
        }
    }

    #[test]
    fn literal_arguments_and_only_matching_hidden_import_errors() {
        let test = Fixture::new();
        for invalid in [
            "", "a..b", ".a", "1a", "a.*", "--foo", "a b", "a/b", "a:'b'",
        ] {
            assert!(test.prepare(&[], &[invalid]).is_err(), "{invalid}");
        }
        assert!(test.prepare(&[], &["m", "m"]).is_err());
        let set = test
            .prepare(&[("images/simge.txt", "örnek veri")], &["_alan.ek2", "ek"])
            .unwrap();
        let mut args = Vec::new();
        set.append_args(&mut args, "app.py").unwrap();
        assert_eq!(args.len(), 7);
        assert_eq!(args[0], "--add-data");
        assert!(args[1].ends_with("simge.txt:örnek veri"));
        assert_eq!(
            &args[2..],
            [
                "--hidden-import",
                "_alan.ek2",
                "--hidden-import",
                "ek",
                "app.py"
            ]
        );
        assert_eq!(
            set.missing_import("49 ERROR: Hidden import '_alan.ek2' not found"),
            Some("_alan.ek2")
        );
        assert_eq!(
            set.missing_import("49 ERROR: Hidden import 'optional' not found"),
            None
        );
        assert_eq!(
            set.missing_import("49 WARNING: Hidden import 'ek' not found"),
            None
        );
    }

    #[test]
    fn staged_copy_and_fast_output_are_checked_against_original_content() {
        let test = Fixture::new();
        let set = test.prepare(&[("images/simge.txt", "paket")], &[]).unwrap();
        let cancel = CancelToken::new(None).unwrap();
        let snapshot = set.stage(&test.0, &cancel).ok().flatten().unwrap();
        assert_eq!(fs::read(&set.assets[0].staged).unwrap(), b"old");
        let runtime = test.0.join("runtime");
        fs::create_dir_all(runtime.join("paket")).unwrap();
        let packed = runtime.join("paket/simge.txt");
        fs::write(&packed, b"alt").unwrap();
        assert!(snapshot.verify(&test.0, Some(&runtime), &cancel).is_err());
        fs::write(&packed, b"old").unwrap();
        assert!(snapshot.verify(&test.0, Some(&runtime), &cancel).is_ok());
        let original = test.0.join("images/simge.txt");
        let modified = original.metadata().unwrap().modified().unwrap();
        fs::write(&original, "new").unwrap();
        fs::File::options()
            .write(true)
            .open(&original)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(snapshot.verify(&test.0, Some(&runtime), &cancel).is_err());
        drop(snapshot);
        assert!(!set.stage.exists());
        assert_eq!(fs::read(original).unwrap(), b"new");
    }
}
