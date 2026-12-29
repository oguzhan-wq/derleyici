use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("tezgah cache {nonce}-{}", std::process::id()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cache_inventory_is_read_only_and_does_not_create_missing_workspace() {
    let p = Scratch::new();
    let inspect = || {
        let out = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["cache", "--project"])
            .arg(&p.0)
            .arg("--json")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let empty = inspect();
    assert_eq!(empty.last().unwrap()["bytes"], 0);
    assert!(!p.0.join(".tezgah").exists());
    let work = p.0.join(".tezgah");
    fs::create_dir_all(work.join("dist")).unwrap();
    fs::create_dir_all(work.join("py-work")).unwrap();
    let binary = work.join("dist/demo.exe");
    let cached = work.join("py-work/cache");
    fs::write(&binary, b"12345").unwrap();
    fs::write(&cached, b"abcd").unwrap();
    let before = fs::metadata(&cached).unwrap().modified().unwrap();
    let report = inspect();
    let total = report.last().unwrap();
    assert_eq!(total["report"], "cache-summary");
    assert_eq!(total["bytes"], 9);
    assert_eq!(total["partial"], false);
    assert_eq!(total["files_modified"], false);
    assert!(report
        .iter()
        .any(|v| v["name"] == "dist" && v["category"] == "yayımlanan çıktı"));
    assert_eq!(fs::read(binary).unwrap(), b"12345");
    assert_eq!(fs::read(&cached).unwrap(), b"abcd");
    assert_eq!(fs::metadata(cached).unwrap().modified().unwrap(), before);
}
