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

#[test]
fn cmake_plan_works_offline_with_ambiguous_projects_and_requires_trust() {
    let p = Project::new();
    p.file(
        "CMakeLists.txt",
        "message(FATAL_ERROR \"should not be invoked\")",
    );
    let plan = p.run("plan", &[], true);
    assert!(plan
        .iter()
        .any(|v| v["message"].as_str().unwrap().contains("C/C++ / CMake")));
    p.run("build", &[], false);
    p.file("package.json", "{}");
    p.run("plan", &[], false);
    p.run("plan", &["--profile", "cmake"], true);
    for target in ["-j", "../bin", "x;bad", "build dir", "NUL", "--help"] {
        p.config(json!({"profile":"cmake","bin":target}));
        p.run("plan", &[], false);
    }
    assert!(!p.0.join(".tezgah").exists());
}

#[test]
fn custom_fresh_file_cannot_hide_command_failure() {
    let p = Project::new();
    p.config(
        json!({"command":env!("CARGO_BIN_EXE_tezgah"),"args":["invalid"],"outputs":["out.txt"]}),
    );
    p.file("out.txt", "older build");
    p.run("build", &["--trusted"], false);
}

#[cfg(target_os = "linux")]
#[test]
fn cmake_real_target_incremental_and_stale_rejection() {
    if ["cmake", "c++", "make"]
        .iter()
        .any(|c| Command::new(c).arg("--version").output().is_err())
    {
        eprintln!("CMake toolchain not installed; skipping C++ fixture");
        return;
    }
    let p = Project::new();
    let cmake = "cmake_minimum_required(VERSION 3.15)\nproject(Test LANGUAGES CXX)\nadd_executable(uygulama main.cpp)\nset_target_properties(uygulama PROPERTIES OUTPUT_NAME son RUNTIME_OUTPUT_DIRECTORY \"${CMAKE_BINARY_DIR}/programlar\")\n";
    p.file("CMakeLists.txt", cmake);
    p.file(
        "main.cpp",
        "#include <cstdio>\nint main(){ std::puts(\"ilk\"); }\n",
    );
    p.file("unrelated.exe", "stale");
    let first = p.run("build", &["--trusted"], true);
    let outputs = first.last().unwrap()["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 1);
    let out = PathBuf::from(outputs[0].as_str().unwrap());
    assert!(out.ends_with("programlar/son"));
    assert_eq!(Command::new(&out).output().unwrap().stdout, b"ilk\n");
    let second = p.run("build", &["--trusted"], true);
    assert!(second
        .iter()
        .any(|e| e["message"].as_str().unwrap().contains("SHA-256")));
    // A nonzero build exit must take precedence over any successful previous artifact.
    p.file("main.cpp", "int main( { #error\n");
    let error = p.run("build", &["--trusted"], false);
    assert!(error.last().unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("derlenemedi"));
    p.file(
        "main.cpp",
        "#include <cstdio>\nint main(){ std::puts(\"yeni\"); }\n",
    );
    p.run("build", &["--trusted"], true);
    assert_eq!(Command::new(&out).output().unwrap().stdout, b"yeni\n");
    // Build only the selected target. The other target deliberately cannot compile.
    p.file(
        "CMakeLists.txt",
        &format!("{cmake}add_executable(diger bozuk.cpp)\n"),
    );
    p.file("bozuk.cpp", "#error testing\n");
    let ambiguous = p.run("build", &["--trusted"], false);
    assert!(ambiguous.last().unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("diger"));
    p.config(json!({"profile":"cmake","bin":"yok"}));
    p.run("build", &["--trusted"], false);
    p.config(json!({"profile":"cmake","bin":"uygulama"}));
    p.run("build", &["--trusted"], true);
    // Keep a valid ELF header and a newer mtime so the native build tool may skip relinking.
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(&out)
        .unwrap()
        .write_all(b"stale")
        .unwrap();
    let stale = p.run("build", &["--trusted"], false);
    assert!(stale.last().unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("doğrulama kaydı"));
}

#[test]
fn jobs_bounds_and_native_driver_arguments() {
    let p = Project::new();
    p.file("Cargo.toml", "");
    p.file("CMakeLists.txt", "");
    p.file("gradlew", "");
    p.file("gradlew.bat", "");
    for invalid in ["0", "65", "-1", "two", "4.5", "9999999999999999999999999"] {
        p.run("plan", &["--profile", "rust", "--jobs", invalid], false);
    }
    p.run("plan", &["--profile", "rust", "--jobs"], false);
    for n in ["1", "2", "64"] {
        for (profile, expected) in [
            ("cmake", format!(r#""--parallel", "{n}""#)),
            ("rust", format!(r#""--jobs", "{n}""#)),
            ("android", format!(r#""--max-workers={n}""#)),
        ] {
            let plan = p.run("plan", &["--profile", profile, "--jobs", n], true);
            assert!(
                plan.iter()
                    .any(|e| e["message"].as_str().unwrap().contains(&expected)),
                "{plan:?}"
            );
            assert!(plan
                .iter()
                .any(|e| e["message"] == format!("Eşzamanlı iş sınırı: {n}")));
        }
    }
    assert!(!p.0.join(".tezgah").exists());
}
