//! Real Cargo regression: packages with the same binary name must not share
//! target files merely because their parent process inherited CARGO_TARGET_DIR.
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!(
            "tezgah-cargo-queue-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn project(&self, directory: &str, message: &str) -> PathBuf {
        let root = self.0.join(directory);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='ayni-ad'\nversion='0.1.0'\nedition='2021'\n",
        )
        .unwrap();
        fs::write(
            root.join("src/main.rs"),
            format!("fn main() {{ println!({message:?}); }}\n"),
        )
        .unwrap();
        root
    }

    fn list(&self, projects: &[&str]) -> PathBuf {
        let path = self.0.join("queue.json");
        let entries: Vec<_> = projects
            .iter()
            .map(|name| json!({"path":name,"profile":"rust","jobs":1}))
            .collect();
        fs::write(&path, json!({"projects":entries}).to_string()).unwrap();
        path
    }

    fn queue(&self, path: &Path, options: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["batch", "--json", "--file"])
            .arg(path)
            .args(options)
            .env("CARGO_TARGET_DIR", self.0.join("shared-target"))
            .env("CARGO_NET_OFFLINE", "true")
            .output()
            .unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn events(output: Output, code: i32) -> Vec<Value> {
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(code), "{text}");
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn same_cargo_names_with_shared_inherited_target_produce_distinct_programs() {
    if !Command::new("cargo")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return;
    }

    let temp = Temp::new();
    let first = temp.project("birinci", "BIRINCI");
    let second = temp.project("ikinci", "IKINCI");
    let list = temp.list(&["birinci", "ikinci"]);
    let plan = events(temp.queue(&list, &[]), 0);
    assert_eq!(plan.last().unwrap()["planned"], 2);
    assert!(plan.iter().any(|event| {
        event["kind"] == "batch_project_event"
            && event["event"]["message"].as_str().is_some_and(|message| {
                message.contains("--target-dir") && message.contains(".tezgah/cargo-batch")
            })
    }));
    assert!(!first.join(".tezgah").exists() && !second.join(".tezgah").exists());

    let normal = events(
        Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["plan", "--json", "--project"])
            .arg(&first)
            .output()
            .unwrap(),
        0,
    );
    assert!(!normal.iter().any(|ev| ev["message"]
        .as_str()
        .is_some_and(|s| s.contains(".tezgah/cargo-batch"))));

    let built = events(temp.queue(&list, &["--trusted"]), 0);
    let outputs: Vec<_> = built
        .iter()
        .filter(|event| {
            event["kind"] == "batch_project_event" && event["event"]["kind"] == "result"
        })
        .map(|event| PathBuf::from(event["event"]["outputs"][0].as_str().unwrap()))
        .collect();
    assert_eq!(outputs.len(), 2);
    assert_ne!(outputs[0], outputs[1]);
    for (output, project, expected) in [
        (&outputs[0], &first, "BIRINCI"),
        (&outputs[1], &second, "IKINCI"),
    ] {
        assert!(output
            .canonicalize()
            .unwrap()
            .starts_with(project.canonicalize().unwrap().join(".tezgah/cargo-batch")));
        let run = Command::new(output).output().unwrap();
        assert!(run.status.success());
        assert_eq!(std::str::from_utf8(&run.stdout).unwrap().trim(), expected);
    }
    assert!(!temp.0.join("shared-target").exists());
}

#[cfg(unix)]
#[test]
fn redirected_batch_cargo_paths_are_rejected_before_lock_or_target_creation() {
    use std::os::unix::fs::symlink;
    for level in [
        ".tezgah",
        ".tezgah/cargo-batch",
        ".tezgah/cargo-batch/release",
    ] {
        let temp = Temp::new();
        let root = temp.project("project", "SHOULD NOT RUN");
        let external = temp.0.join("separate-dir");
        fs::create_dir(&external).unwrap();
        let link = root.join(level);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&external, &link).unwrap();
        let events = events(temp.queue(&temp.list(&["project"]), &["--trusted"]), 1);
        assert!(events.iter().any(|e| e["status"] == "failed"));
        assert!(!root.join(".tezgah/build.lock").exists());
        assert_eq!(fs::read_dir(external).unwrap().count(), 0);
    }
}
