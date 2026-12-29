//! Controlled experiment only. No shipping CLI option, disk receipt, shared
//! cache or external TOC. The only caller builds the fixed local test project.
use super::*;
use crate::{batch::directory_identity, BuildStop, Reporter};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    io::{Read, Write},
    process::Command,
    time::{Instant, SystemTime},
};

const TOC: &str = "Analysis-00.toc";
const BASE: &str = "base_library.zip";
const GRAPH: &str = "work/Siparis";
const STAGE: &str = ".tezgah/asset-trial-stage";
const MIB: u64 = 1024 * 1024;
const INVALID: &str = "trial: invalid or changed checkpoint";

struct Part {
    bytes: Vec<u8>,
    mtime: SystemTime,
}
impl Part {
    fn load(root: &Path, path: &Path, max: u64) -> BuildResult<Self> {
        let (file, meta) = direct_file(root, path.strip_prefix(root).map_err(|_| INVALID)?)?;
        if !(1..=max).contains(&meta.len()) {
            return Err(INVALID.into());
        }
        let mut bytes = Vec::new();
        File::open(file)
            .map_err(bad)?
            .take(max + 1)
            .read_to_end(&mut bytes)
            .map_err(bad)?;
        if bytes.len() as u64 != meta.len() {
            return Err(INVALID.into());
        }
        Ok(Self {
            bytes,
            mtime: meta.modified().map_err(bad)?,
        })
    }
    fn restore(&self, root: &Path, path: &Path, max: u64) -> BuildResult<()> {
        let mut file = File::create_new(path).map_err(bad)?;
        file.write_all(&self.bytes).map_err(bad)?;
        file.set_modified(self.mtime).map_err(bad)?;
        drop(file);
        let read = Self::load(root, path, max)?;
        if read.bytes != self.bytes || read.mtime != self.mtime {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

struct Receipt {
    key: [u8; 32],
    toc: Part,
    base: Part,
    sum: [u8; 32],
}
impl Receipt {
    fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"trial-vol-1");
        hash.update(self.key);
        for item in [&self.toc, &self.base] {
            hash.update((item.bytes.len() as u64).to_le_bytes());
            hash.update(&item.bytes);
            hash.update(
                item.mtime
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
                    .to_le_bytes(),
            );
        }
        hash.finalize().into()
    }
    fn valid(&self, key: [u8; 32]) -> bool {
        self.key == key
            && (1..=4 * MIB).contains(&(self.toc.bytes.len() as u64))
            && (1..=8 * MIB).contains(&(self.base.bytes.len() as u64))
            && self.digest() == self.sum
    }
}

struct Session {
    root: PathBuf,
    interpreter: PathBuf,
    tool: String,
    key: [u8; 32],
    last: Option<Receipt>,
    next: Option<Receipt>,
    hit: bool,
    expected_sum: Option<[u8; 32]>,
    cancel: bool,
}
thread_local! {
    static ACTIVE: RefCell<Option<Session>> = const { RefCell::new(None) };
}

fn checker(py: &Path, argv: &[&str]) -> BuildResult<String> {
    let control = Path::new(env!("CARGO_MANIFEST_DIR")).join("ci/verify_asset_trial.py");
    let out = Command::new(py)
        .args(["-I", "-B", "-X", "utf8"])
        .arg(control)
        .args(argv)
        .output()
        .map_err(bad)?;
    if !out.status.success() || out.stdout.len() > 2048 {
        return Err(format!(
            "trial checker failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn verify_runtime(session: &Session, path: &Path) -> BuildResult<()> {
    let count = checker(
        &session.interpreter,
        &["runtime", path.to_str().ok_or(INVALID)?, &session.tool],
    )?;
    if !count.parse::<usize>().is_ok_and(|n| (1..=512).contains(&n)) {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(crate) fn choose(root: &Path, baseline: PathBuf) -> PathBuf {
    if ACTIVE.with_borrow(|state| state.as_ref().is_some_and(|s| s.root == root)) {
        root.join(STAGE)
    } else {
        baseline
    }
}

// Called after a fresh asset snapshot, environment check and source digest,
// always under the existing project lock. Never accept an on-disk receipt.
pub(crate) fn begin(
    root: &Path,
    snapshot: &Snapshot<'_>,
    source: [u8; 32],
    py: &Path,
    dynamic: bool,
    cancel: &CancelToken,
) -> BuildResult<()> {
    ACTIVE.with_borrow_mut(|active| {
        let Some(s) = active.as_mut().filter(|s| s.root == root) else {
            return Ok(());
        };
        let previous = s.last.take();
        s.next = None;
        s.hit = false;
        s.expected_sum = None;
        let stage = root.join(STAGE);
        if snapshot.set.stage != stage
            || directory_identity(&stage).is_none()
            || dynamic
            || snapshot.set.assets.len() != 1
            || !snapshot.set.imports.is_empty()
        {
            return Err(INVALID.into());
        }
        s.interpreter = py.to_owned();
        s.tool = checker(py, &["tool"])?;
        let mut h = Sha256::new();
        h.update(b"trial-only:CPython3.12:PyI6.22.3:onefile:Siparis:fast");
        h.update(source);
        h.update(s.tool.as_bytes());
        h.update(root.as_os_str().as_encoded_bytes());
        for (file, expected) in snapshot.set.assets.iter().zip(&snapshot.expected) {
            let (_, m) = direct_file(root, &file.relative)?;
            let staged = file.staged.strip_prefix(root).map_err(|_| INVALID)?;
            direct_file(root, staged)?;
            let stream_in = File::open(&file.staged).map_err(bad)?;
            if stream(stream_in, io::sink(), expected.0, true, cancel)? != *expected {
                return Err(INVALID.into());
            }
            File::options()
                .write(true)
                .open(&file.staged)
                .map_err(bad)?
                .set_modified(m.modified().map_err(bad)?)
                .map_err(bad)?;
            for path in [&file.relative, &file.bundled, &file.staged] {
                let part = path.as_os_str().as_encoded_bytes();
                h.update((part.len() as u64).to_le_bytes());
                h.update(part);
            }
            h.update(expected.0.to_le_bytes());
            h.update(expected.1);
        }
        s.key = h.finalize().into();
        if let Some(old) = previous.filter(|p| p.valid(s.key)) {
            let graph = stage.join(GRAPH);
            fs::create_dir(stage.join("work")).map_err(bad)?;
            fs::create_dir(&graph).map_err(bad)?;
            old.base.restore(root, &graph.join(BASE), 8 * MIB)?;
            verify_runtime(s, &graph.join(BASE))?;
            old.toc.restore(root, &graph.join(TOC), 4 * MIB)?;
            s.expected_sum = Some(old.sum);
            s.hit = true;
        }
        if s.cancel {
            File::create_new(root.parent().unwrap().join("cancel")).map_err(bad)?;
        }
        cancel.checkpoint()
    })
}

// The temp files are still live here. The normal verifier has already checked
// the CArchive and current asset. Only the *test* can commit this pending pair,
// after source recheck, result publication and independent runtime exercise.
pub(crate) fn capture(
    root: &Path,
    snapshot: &Snapshot<'_>,
    cancel: &CancelToken,
) -> BuildResult<()> {
    ACTIVE.with_borrow_mut(|active| {
        let Some(s) = active.as_mut().filter(|s| s.root == root) else {
            return Ok(());
        };
        cancel.checkpoint()?;
        let graph = snapshot.set.stage.join(GRAPH);
        let mut pair = Receipt {
            key: s.key,
            toc: Part::load(root, &graph.join(TOC), 4 * MIB)?,
            base: Part::load(root, &graph.join(BASE), 8 * MIB)?,
            sum: [0; 32],
        };
        verify_runtime(s, &graph.join(BASE))?;
        pair.sum = pair.digest();
        if s.expected_sum.is_some_and(|expected| pair.sum != expected) {
            return Err(INVALID.into());
        }
        s.next = Some(pair);
        cancel.checkpoint()
    })
}

fn replace(path: &Path, old: &str, new: &str) {
    let metadata = path.metadata().unwrap();
    let mtime = metadata.modified().unwrap();
    let initial = fs::read_to_string(path).unwrap();
    assert_eq!(initial.matches(old).count(), 1);
    fs::write(path, initial.replace(old, new)).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let changed = path.metadata().unwrap();
    assert_eq!(
        (changed.len(), changed.modified().unwrap()),
        (metadata.len(), mtime)
    );
}
fn file_hash(file: &Path) -> String {
    let mut file = File::open(file).unwrap();
    let mut h = Sha256::new();
    io::copy(&mut file, &mut h).unwrap();
    format!("{:x}", h.finalize())
}

struct Scratch(PathBuf, crate::batch::Identity);
impl Drop for Scratch {
    fn drop(&mut self) {
        ACTIVE.set(None);
        if directory_identity(&self.0).as_ref() == Some(&self.1) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

const TAIL: &str = r#"
import os
from pathlib import Path
tag = 11
if str(tag) != os.environ['TZ_TAG']:
    raise RuntimeError('stale source')
asset = Path(__file__).parent / os.environ['TZ_DEST'] / 'etiket.txt'
if asset.read_bytes() != os.environ['TZ_ASSET'].encode():
    raise RuntimeError('stale data')
"#;

#[test]
#[ignore = "requires disposable Python 3.12 venv with ci/python_fixture/requirements.txt"]
fn exact_assets() {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let temp = std::env::temp_dir().join(format!("tz-a-{}-{now}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let temp = native_path(temp.canonicalize().unwrap());
    let _guard = Scratch(temp.clone(), directory_identity(&temp).unwrap());
    let root = temp.join("Siparis");
    fs::create_dir(&root).unwrap();
    let main = root.join("main.py");
    fs::write(
        &main,
        format!(
            "{}{}",
            include_str!("../../ci/python_fixture/main.py"),
            TAIL
        ),
    )
    .unwrap();
    fs::write(
        root.join("stok.py"),
        include_str!("../../ci/python_fixture/stok.py"),
    )
    .unwrap();
    let asset = root.join("etiket.txt");
    fs::write(&asset, "K1").unwrap();
    let cfg = root.join("tezgah.json");
    fs::write(&cfg,r#"{"profile":"python","python_compression":"fast","python_data":[{"source":"etiket.txt","dest":"assets"}]}"#).unwrap();
    // A file placed at the expected graph path cannot opt into restoration.
    // Even a link to our own fixture asset is rejected before reading bytes.
    #[cfg(unix)]
    {
        let link = root.join("graph-link");
        std::os::unix::fs::symlink(&asset, &link).unwrap();
        assert!(Part::load(&root, &link, MIB).is_err());
        fs::remove_file(link).unwrap();
    }
    let mut prior: Vec<(PathBuf, String)> = vec![];
    let mut tag = "11";
    let mut data = "K1";
    let mut dest = "assets";
    let cancel = temp.join("cancel");
    let args = [
        "build",
        "--trusted",
        "--json",
        "--project",
        root.to_str().unwrap(),
        "--cancel-file",
        cancel.to_str().unwrap(),
    ]
    .map(str::to_owned);
    for (phase, hit) in [
        ("stock", false),
        ("stock_repeat", false),
        ("stock_repeat_2", false),
        ("stock_repeat_3", false),
        ("cold", false),
        ("repeat", true),
        ("repeat_2", true),
        ("repeat_3", true),
        ("malformed", false),
        ("cancel", true),
        ("recovery", false),
        ("asset_edit", false),
        ("asset_repeat", true),
        ("dest_edit", false),
        ("app_edit", false),
        ("app_repeat", true),
    ] {
        match phase {
            "cold" => ACTIVE.set(Some(Session {
                root: root.clone(),
                interpreter: PathBuf::new(),
                tool: String::new(),
                key: [0; 32],
                last: None,
                next: None,
                hit: false,
                expected_sum: None,
                cancel: false,
            })),
            "malformed" => ACTIVE.with_borrow_mut(|state| {
                state.as_mut().unwrap().last.as_mut().unwrap().sum[0] ^= 1
            }),
            "cancel" => ACTIVE.with_borrow_mut(|state| state.as_mut().unwrap().cancel = true),
            "asset_edit" => {
                replace(&asset, "K1", "K2");
                data = "K2";
            }
            "dest_edit" => {
                replace(&cfg, "assets", "labels");
                dest = "labels";
            }
            "app_edit" => {
                replace(&main, "tag = 11", "tag = 12");
                tag = "12";
            }
            _ => {}
        }
        let inputs = [&main, &cfg, &asset].map(|p| file_hash(p));
        println!("TRIAL_BEGIN {phase}");
        let start = Instant::now();
        let run = crate::run_with_cancel(Reporter::new(true), &args, None);
        let ms = start.elapsed().as_millis();
        assert!(!root.join(STAGE).exists());
        assert_eq!(inputs, [&main, &cfg, &asset].map(|p| file_hash(p)));
        for (path, hash) in &prior {
            assert_eq!(file_hash(path), *hash)
        }
        let dist = root.join(".tezgah/dist");
        let files: Vec<_> = fs::read_dir(&dist)
            .unwrap()
            .map(|p| {
                p.unwrap()
                    .path()
                    .join(format!("Siparis{}", std::env::consts::EXE_SUFFIX))
            })
            .collect();
        let actual_hit = ACTIVE.with_borrow(|state| state.as_ref().is_some_and(|s| s.hit));
        if phase == "cancel" {
            assert!(actual_hit, "cancellation before restore");
            assert!(matches!(run, Err(BuildStop::Canceled)));
            assert_eq!(files.len(), prior.len());
            ACTIVE.with_borrow_mut(|state| {
                let s = state.as_mut().unwrap();
                assert!(s.last.is_none() && s.next.is_none());
                s.cancel = false;
            });
            fs::remove_file(&cancel).unwrap();
            println!("TRIAL_CANCELED {actual_hit}");
            continue;
        }
        match run {
            Ok(()) => {}
            Err(BuildStop::Error(e)) => panic!("trial {phase}: {e}"),
            _ => panic!("unexpected cancellation"),
        }
        assert_eq!(actual_hit, hit, "trial {phase}");
        assert_eq!(files.len(), prior.len() + 1);
        let file = files
            .iter()
            .find(|f| !prior.iter().any(|(p, _)| p == *f))
            .unwrap();
        let (py, runtime, stored) = ACTIVE.with_borrow(|state| match state {
            Some(s) => {
                let receipt = s.next.as_ref().unwrap();
                assert!(receipt.valid(s.key));
                (
                    s.interpreter.clone(),
                    format!("{:x}", Sha256::digest(&receipt.base.bytes)),
                    receipt.base.bytes.len() + receipt.toc.bytes.len(),
                )
            }
            None => (
                crate::tool(if cfg!(windows) { "python" } else { "python3" }).unwrap(),
                "-".to_owned(),
                0,
            ),
        });
        let verification = checker(
            &py,
            &[
                "exercise",
                file.to_str().unwrap(),
                tag,
                data,
                dest,
                &runtime,
            ],
        )
        .unwrap_or_else(|e| match e {
            BuildStop::Error(s) => panic!("{s}"),
            _ => panic!(),
        });
        let check: serde_json::Value = serde_json::from_str(&verification).unwrap();
        assert_eq!(check["total"], 15655);
        let hash = file_hash(file);
        println!(
            "TRIAL_ROW {}",
            json!({"phase":phase,"hit":actual_hit,"ms":ms,
            "retained_bytes":stored,"old":prior.len(),"sha256":hash,"execution_ms":check["execution_ms"]})
        );
        prior.push((file.clone(), hash));
        ACTIVE.with_borrow_mut(|state| {
            if let Some(s) = state {
                s.last = s.next.take();
            }
        });
    }
}
