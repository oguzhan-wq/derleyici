// Process-level tests use trusted, locally created fixtures only.
use serde_json::{json, Value};
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static INDEX: AtomicU64 = AtomicU64::new(0);
struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        let dir = env::temp_dir().join(format!(
            "Tezgah örnek {}-{}",
            std::process::id(),
            INDEX.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, val: &str) {
        fs::write(self.0.join(name), val).unwrap()
    }
    fn config(&self, val: Value) {
        self.file("tezgah.json", &val.to_string());
    }
    fn run(&self, action: &str, flags: &[&str], success: bool) -> Vec<Value> {
        let result = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args([action, "--json", "--project"])
            .arg(&self.0)
            .args(flags)
            .output()
            .unwrap();
        let s = String::from_utf8(result.stdout).unwrap();
        assert_eq!(result.status.success(), success, "{s}");
        let events = s
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect::<Vec<_>>();
        if !success {
            assert_eq!(events.last().unwrap()["kind"], "error");
            assert!(events.iter().all(|v| v["kind"] != "result"))
        }
        events
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn plan_does_not_execute_or_create_dist() {
    let p = Project::new();
    p.file("main.py", "raise RuntimeError");
    p.run("plan", &[], true);
    p.run("build", &[], false);
    assert!(!p.0.join(".tezgah").exists());
}
#[test]
fn ambiguous_project_must_choose() {
    let p = Project::new();
    p.file("Cargo.toml", "");
    p.file("main.py", "");
    p.run("plan", &[], false);
    p.run("plan", &["--profile", "rust"], true);
}
#[test]
fn deny_output_traversal() {
    let p = Project::new();
    for file in [
        "../my-app",
        "a/../../hello",
        r"..\result",
        "dir:stream",
        "/a.txt",
    ] {
        p.config(json!({"command":"example","outputs":[file]}));
        p.run("plan", &[], false);
    }
}
#[test]
fn stale_or_missing_output_cannot_succeed() {
    let p = Project::new();
    p.config(
        json!({"command":env!("CARGO_BIN_EXE_tezgah"),"args":["--version"],"outputs":["a.txt"]}),
    );
    p.run("build", &["--trusted"], false);
    p.file("a.txt", "old");
    p.run("build", &["--trusted"], false);
}
#[test]
fn reject_unsafe_android_module() {
    let p = Project::new();
    p.file("gradlew", "");
    p.file("gradlew.bat", "");
    p.config(json!({"module":"x&bad"}));
    p.run("plan", &[], false);
}
#[test]
fn reject_unbundled_node_dependencies() {
    let p = Project::new();
    p.file("package.json", r#"{"dependencies":{"a":"1"}}"#);
    p.file("index.js", "");
    p.run("plan", &[], false);
    p.config(json!({"entry":"index.js"}));
    p.run("plan", &[], true);
}
#[cfg(unix)]
#[test]
fn literal_custom_arg_and_no_shell() {
    let p = Project::new();
    p.file("a;echo hello", "test");
    p.config(json!({"command":"cp","args":["a;echo hello","new.txt"],"outputs":["new.txt"]}));
    let e = p.run("build", &["--trusted"], true);
    assert_eq!(e.last().unwrap()["kind"], "result");
    assert_eq!(fs::read_to_string(p.0.join("new.txt")).unwrap(), "test");
}
#[cfg(unix)]
#[test]
fn invalid_exe_is_not_advertised() {
    let p = Project::new();
    p.file("not-app", "MZ");
    p.config(json!({"command":"cp","args":["not-app","new.exe"],"outputs":["new.exe"]}));
    p.run("build", &["--trusted"], false);
}
#[test]
fn busy_cache_is_not_reused() {
    let p = Project::new();
    p.file("main.py", "print('hello')");
    fs::create_dir(p.0.join(".tezgah")).unwrap();
    let f = fs::File::create(p.0.join(".tezgah/build.lock")).unwrap();
    f.try_lock().unwrap();
    let e = p.run("build", &["--trusted"], false);
    assert!(e.last().unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("başka bir derleme"));
    assert!(!p.0.join(".tezgah/dist").exists());
}
#[cfg(unix)]
#[test]
fn python_syntax_before_pyinstaller() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let p = Project::new();
    p.file("main.py", "if True print('bad')\n");
    let events = p.run("build", &["--trusted"], false);
    assert!(events
        .iter()
        .any(|v| v["kind"] == "log" && v["message"].as_str().unwrap().contains("SyntaxError")));
    assert!(!p.0.join(".tezgah/py-work").exists());
}
