//! Batch previews unpack only into owned temporary cache slots.
use serde_json::{json, Value};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
use zip::{write::SimpleFileOptions, ZipWriter};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static INDEX: AtomicUsize = AtomicUsize::new(0);
        let path = env::temp_dir().join(format!(
            "tezgah-preview-{}-{}",
            std::process::id(),
            INDEX.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn source_zip(path: &Path) {
    let file = fs::File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    zip.start_file("Uygulama/main.py", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"raise RuntimeError('must never execute in a plan')\n")
        .unwrap();
    zip.finish().unwrap();
}

fn command(root: &Path, queue: &Path, mode: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tezgah"))
        .args(["batch", "--json", "--file"])
        .arg(queue)
        .args(mode)
        .env("LOCALAPPDATA", root.join("cache"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .output()
        .unwrap()
}

fn read(output: &Output, expected: i32) -> Vec<Value> {
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(expected), "{text}");
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn valid_and_failed_zip_previews_leave_only_previous_imports() {
    let temp = Temp::new();
    let imports = temp.0.join("cache").join(if cfg!(windows) {
        "Tezgah/AktarilanProjeler"
    } else {
        "tezgah/imports"
    });
    let previous = imports.join("previous");
    fs::create_dir_all(&previous).unwrap();
    fs::write(previous.join("keep"), "older publication").unwrap();

    let first = temp.0.join("ardışık örnek.zip");
    let bad = temp.0.join("bozuk.zip");
    let last = temp.0.join("ikinci.zip");
    source_zip(&first);
    fs::write(&bad, b"not a ZIP archive").unwrap();
    source_zip(&last);
    let original = fs::read(&first).unwrap();

    let queue = temp.0.join("kuyruk.json");
    fs::write(
        &queue,
        json!({"projects":[{"path":"ardışık örnek.zip"},{"path":"bozuk.zip"},{"path":"ikinci.zip"}]})
            .to_string(),
    )
    .unwrap();
    let output = command(&temp.0, &queue, &["--continue-on-error"]);
    let evidence = read(&output, 1);
    let statuses: Vec<_> = evidence
        .iter()
        .filter(|e| e["kind"] == "batch_item")
        .map(|e| e["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        ["started", "planned", "started", "failed", "started", "planned"]
    );
    let result = evidence
        .iter()
        .find(|e| e["kind"] == "batch_result")
        .unwrap();
    assert_eq!(result["status"], "failed");
    assert_eq!(result["planned"], 2);
    assert_eq!(result["failed"], 1);
    assert_eq!(result["skipped"], 0);
    assert_eq!(fs::read(&first).unwrap(), original);
    assert_eq!(fs::read_dir(&imports).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(previous.join("keep")).unwrap(),
        "older publication"
    );
}

#[test]
fn queue_validation_is_bounded_and_does_not_open_the_first_project() {
    let temp = Temp::new();
    source_zip(&temp.0.join("first.zip"));
    let queue = temp.0.join("kuyruk.json");
    let payloads = [
        " ".repeat(64 * 1024 + 1),
        json!({"projects": vec![json!({"path":"first.zip"}); 13]}).to_string(),
        json!({"projects":[{"path":"first.zip"},{"path":"first.zip","args":["--trusted"]}]})
            .to_string(),
        json!({"projects":[{"path":"first.zip"},{"path":"missing.zip"}]}).to_string(),
        json!({"projects":[{"path":"first.zip"},{"path":"/root/elsewhere.zip"}]}).to_string(),
    ];
    for payload in payloads {
        fs::write(&queue, payload).unwrap();
        let output = command(&temp.0, &queue, &["--trusted", "--continue-on-error"]);
        let evidence = read(&output, 1);
        assert_eq!(evidence.last().unwrap()["kind"], "error");
        assert!(evidence.iter().all(|e| e["kind"] != "batch_item"));
        assert!(!temp.0.join("cache").exists());
    }
}
