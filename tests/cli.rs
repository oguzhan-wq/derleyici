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
            .env("CARGO_TARGET_DIR", self.0.join("target"))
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

// Only the output directory allocated by this invocation may be discarded.
// A failed tool may already have written a linkable executable or sidecars.
fn prior_output(p: &Project, dir: &str) -> PathBuf {
    let base = p.0.join(".tezgah").join(dir);
    fs::create_dir_all(base.join("previous")).unwrap();
    fs::write(base.join("previous/keep"), b"old artifact").unwrap();
    base
}

fn only_prior(base: &std::path::Path) {
    let dirs: Vec<_> = fs::read_dir(base)
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    assert_eq!(dirs, [base.join("previous")]);
    assert_eq!(
        fs::read(base.join("previous/keep")).unwrap(),
        b"old artifact"
    );
}

#[test]
fn failed_tool_does_not_publish_partial_output_or_empty_slots() {
    for (profile, mode, file, source) in [
        ("node", "standard", "index.js", "function ()"),
        ("python", "standard", "main.py", "if True print('bad')"),
        ("python", "quick", "main.py", "if True print('bad')"),
        ("go", "standard", "main.go", "package main\nfunc main( {}"),
    ] {
        let p = Project::new();
        p.file(file, source);
        if profile == "go" {
            p.file("go.mod", "module example.invalid/broken\n\ngo 1.18\n");
        }
        let base = prior_output(
            &p,
            if mode == "quick" {
                "dist-quick"
            } else {
                "dist"
            },
        );
        p.run(
            "build",
            &["--trusted", "--profile", profile, "--mode", mode],
            false,
        );
        only_prior(&base);
        assert_eq!(fs::read_to_string(p.0.join(file)).unwrap(), source);
    }
}

#[test]
fn canceled_or_replaced_output_does_not_consume_older_publications() {
    if !Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return;
    }
    for replace in [false, true] {
        let p = Project::new();
        p.file("index.js", "console.log(1)");
        let base = prior_output(&p, "dist");
        // An isolated local esbuild stand-in writes a partial bundle. A second
        // scenario simulates the folder being moved while the tool is active.
        fs::create_dir_all(p.0.join("node_modules/esbuild/bin")).unwrap();
        p.file(
            "node_modules/esbuild/bin/esbuild",
            r#"#!/usr/bin/env node
const fs = require('fs'), path = require('path');
const out = process.argv.find(a => a.startsWith('--outfile=')).slice(10);
fs.writeFileSync(out, 'incomplete');
fs.writeFileSync('started', out);
if (fs.existsSync('rename')) {
    const dir = path.dirname(out);
    fs.renameSync(dir, 'moved');
    fs.mkdirSync(dir);
    fs.writeFileSync(path.join(dir, 'unrelated'), 'not ours');
    process.exit(7);
}
fs.writeFileSync('cancel', '');
setTimeout(() => process.exit(8), 5000);
"#,
        );
        if replace {
            p.file("rename", "1");
        }
        let proc = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["build", "--trusted", "--json", "--project"])
            .arg(&p.0)
            .arg("--cancel-file")
            .arg(p.0.join("cancel"))
            .output()
            .unwrap();
        let stdout = String::from_utf8(proc.stdout).unwrap();
        let rows: Vec<Value> = stdout
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            proc.status.code(),
            Some(if replace { 1 } else { 130 }),
            "{stdout}"
        );
        assert!(rows.iter().all(|v| v["kind"] != "result"));
        let out = PathBuf::from(fs::read_to_string(p.0.join("started")).expect(&stdout));
        if replace {
            assert_eq!(rows.last().unwrap()["kind"], "error");
            assert_eq!(
                fs::read(out.with_file_name("unrelated")).unwrap(),
                b"not ours"
            );
            assert_eq!(
                fs::read(p.0.join("moved/bundle.cjs")).unwrap(),
                b"incomplete"
            );
        } else {
            assert_eq!(rows.last().unwrap()["kind"], "canceled");
            only_prior(&base);
        }
        assert_eq!(
            fs::read(base.join("previous/keep")).unwrap(),
            b"old artifact"
        );
    }
}

#[test]
fn failed_quick_apk_copy_is_rolled_back_without_touching_gradle_outputs() {
    use std::io::Write;
    let p = Project::new();
    p.file("gradlew", "echo '> Task :app:packageDebug UP-TO-DATE'\n");
    p.file(
        "gradlew.bat",
        "@echo ^> Task :app:packageDebug UP-TO-DATE\r\n",
    );
    let base = prior_output(&p, "dist-quick");
    let source = p.0.join("app/build/outputs/apk/debug");
    fs::create_dir_all(&source).unwrap();
    let artifact = source.join("app.apk");
    let mut apk = zip::ZipWriter::new(fs::File::create(&artifact).unwrap());
    apk.start_file(
        "AndroidManifest.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    apk.write_all(b"test fixture").unwrap();
    apk.finish().unwrap();
    let old = fs::read(&artifact).unwrap();
    let metadata = source.join("output-metadata.json");
    let element = json!({"outputFile":"app.apk"});
    fs::write(&metadata, json!({"elements":[element,element]}).to_string()).unwrap();
    let flags = ["--trusted", "--mode", "quick"];
    let failed = p.run("build", &flags, false);
    assert!(
        failed.last().unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("APK kopyası"),
        "{failed:?}"
    );
    only_prior(&base);
    assert_eq!(fs::read(&artifact).unwrap(), old);
    fs::write(&metadata, json!({"elements":[element]}).to_string()).unwrap();
    let ok = p.run("build", &flags, true);
    let fresh = PathBuf::from(ok.last().unwrap()["outputs"][0].as_str().unwrap());
    assert_ne!(fresh, artifact);
    assert_eq!(fs::read(fresh).unwrap(), old);
    assert_eq!(
        fs::read(base.join("previous/keep")).unwrap(),
        b"old artifact"
    );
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

// Test harness subprocesses use the actual CLI, shell-free on Windows too.
#[test]
fn cancel_fixture_parent() {
    if !std::path::Path::new("cancel-test-fixture").is_file() {
        return;
    }
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", "cancel_fixture_descendant"])
        .spawn()
        .unwrap();
    let _ = child.wait();
}

#[test]
fn cancel_fixture_descendant() {
    if !std::path::Path::new("cancel-test-fixture").is_file() {
        return;
    }
    fs::write("descendant-started", b"ready").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    fs::write("descendant-finished", b"not killed").unwrap();
}

#[cfg(any(unix, windows))]
#[test]
fn canceled_build_kills_descendants_without_result_or_unrelated_kills() {
    use std::{
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };
    let p = Project::new();
    let unrelated = Project::new();
    let token_root = Project::new();
    let token = token_root.0.join("iptal");
    p.file("cancel-test-fixture", "allow");
    unrelated.file("cancel-test-fixture", "allow");
    p.file("retained-output.txt", "earlier build");
    p.config(json!({
         "command":env::current_exe().unwrap(),
         "args":["--exact","cancel_fixture_parent"],
         "outputs":["retained-output.txt"]
    }));
    let other = Command::new(env::current_exe().unwrap())
        .current_dir(&unrelated.0)
        .args(["--exact", "cancel_fixture_descendant"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut cli = Command::new(env!("CARGO_BIN_EXE_tezgah"))
        .args(["build", "--trusted", "--json", "--project"])
        .arg(&p.0)
        .arg("--cancel-file")
        .arg(&token)
        .env("RUST_TEST_THREADS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !p.0.join("descendant-started").is_file() {
        if cli.try_wait().unwrap().is_some() {
            let o = cli.wait_with_output().unwrap();
            panic!(
                "build stopped before descendant spawned: {}",
                String::from_utf8_lossy(&o.stdout)
            );
        }
        if start.elapsed() > Duration::from_secs(6) {
            fs::File::create_new(&token).unwrap();
            let _ = cli.wait();
            panic!("timed out waiting for the descendant")
        }
        thread::sleep(Duration::from_millis(20));
    }
    let signal = Instant::now();
    fs::File::create_new(&token).unwrap();
    let o = cli.wait_with_output().unwrap();
    let stdout = String::from_utf8(o.stdout).unwrap();
    assert_eq!(o.status.code(), Some(130), "{stdout}");
    assert!(signal.elapsed() < Duration::from_secs(2), "{stdout}");
    let e = stdout
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(e.last().unwrap()["kind"], "canceled", "{stdout}");
    assert!(
        e.iter()
            .any(|v| v["kind"] == "timing" && v["elapsed_ms"].is_u64()),
        "{stdout}"
    );
    assert!(
        !e.iter()
            .any(|v| v["kind"] == "result" || v["kind"] == "error"),
        "{stdout}"
    );
    assert_eq!(
        fs::read_to_string(p.0.join("retained-output.txt")).unwrap(),
        "earlier build"
    );

    // The unrelated process must finish; the grandchild owned by Tezgah must not.
    assert!(other.wait_with_output().unwrap().status.success());
    thread::sleep(Duration::from_millis(180));
    assert!(unrelated.0.join("descendant-finished").is_file());
    assert!(!p.0.join("descendant-finished").exists());
    // An early click is equivalent to cancellation before the first subprocess is created.
    fs::remove_file(p.0.join("descendant-started")).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_tezgah"))
        .args(["build", "--trusted", "--json", "--project"])
        .arg(&p.0)
        .arg("--cancel-file")
        .arg(&token)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(130));
    assert!(!p.0.join("descendant-started").exists());
}

#[test]
fn reports_timed_failures_and_rejects_invalid_indicator() {
    let p = Project::new();
    p.config(
        json!({"command":env!("CARGO_BIN_EXE_tezgah"),"args":["invalid"],"outputs":["not-there"]}),
    );
    p.file("invalid-marker", "not a token");
    let marker = p.0.join("invalid-marker");
    let missing = p.0.join("missing").join("iptal");
    for path in [marker, missing] {
        let events = p.run(
            "build",
            &["--trusted", "--cancel-file", path.to_str().unwrap()],
            false,
        );
        assert!(!events.iter().any(|v| v["kind"] == "timing"));
    }
    let events = p.run("build", &["--trusted"], false);
    assert!(events
        .iter()
        .any(|v| v["kind"] == "timing" && v["elapsed_ms"].is_u64()));
}

#[test]
fn compiler_cache_is_explicit_and_cmake_only() {
    let p = Project::new();
    p.file("main.py", "print('hi')");
    p.run("plan", &["--compiler-cache", "ccache"], false);
    p.run("plan", &["--compiler-cache", "sccache"], false);
    p.run("plan", &["--compiler-cache"], false);
    assert!(!p.0.join(".tezgah").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn cmake_ccache_reuses_local_objects_without_external_settings() {
    if ["cmake", "c++", "make", "ccache"]
        .iter()
        .any(|c| Command::new(c).arg("--version").output().is_err())
    {
        eprintln!("CMake/ccache not installed; skipping compiler-cache fixture");
        return;
    }
    let p = Project::new();
    p.file("CMakeLists.txt", "cmake_minimum_required(VERSION 3.15)\nproject(CacheTest LANGUAGES CXX)\nadd_executable(merhaba main.cpp)\n");
    p.file("main.cpp", "int main(){return 0;}\n");
    let external = Project::new();
    external.file("ccache.conf", "disable = true\n");

    let run = || {
        let result = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["build", "--trusted", "--json", "--project"])
            .arg(&p.0)
            .args(["--compiler-cache", "ccache", "--jobs", "1"])
            .env("CMAKE_GENERATOR", "Unix Makefiles")
            .env("CCACHE_CONFIGPATH", external.0.join("ccache.conf"))
            .env("CCACHE_DIR", external.0.join("other-cache"))
            .env("CCACHE_DISABLE", "1")
            .env(
                "CCACHE_REMOTE_STORAGE",
                format!("file://{}", external.0.join("other-remote").display()),
            )
            .output()
            .unwrap();
        let s = String::from_utf8(result.stdout).unwrap();
        assert!(result.status.success(), "{s}");
        let v = serde_json::from_str::<Value>(s.lines().last().unwrap()).unwrap();
        assert_eq!(v["kind"], "result");
        assert!(v["outputs"][0]
            .as_str()
            .unwrap()
            .ends_with(".tezgah/cmake-ccache/merhaba"));
        v["outputs"][0].as_str().unwrap().to_owned()
    };
    let out = run();
    // Force C++ compilation independently of the cache. Do not reuse CMake outputs.
    assert!(Command::new("cmake")
        .args(["--build", ".tezgah/cmake-ccache", "--target", "clean"])
        .current_dir(&p.0)
        .status()
        .unwrap()
        .success());
    assert!(!std::path::Path::new(&out).exists());
    assert_eq!(run(), out);
    assert!(Command::new(out).status().unwrap().success());
    let mut stats_command = Command::new("ccache");
    for (key, _) in env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("CCACHE_")
        {
            stats_command.env_remove(key);
        }
    }
    let stats = stats_command
        .arg("--print-stats")
        .env("CCACHE_DIR", p.0.join(".tezgah/ccache"))
        .env(
            "CCACHE_CONFIGPATH",
            p.0.join(".tezgah/ccache/tezgah-local.conf"),
        )
        .output()
        .unwrap();
    let log = String::from_utf8(stats.stdout).unwrap();
    assert!(stats.status.success(), "{log}");
    assert!(
        log.lines().any(|row| {
            let mut columns = row.split_whitespace();
            matches!(
                columns.next(),
                Some("direct_cache_hit" | "preprocessed_cache_hit")
            ) && columns
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|n| n > 0)
        }),
        "{log}"
    );
    assert!(!external.0.join("other-cache").exists());
    assert!(!external.0.join("other-remote").exists());
}

#[test]
fn modes_are_explicit_and_standard_driver_args_are_unchanged() {
    let p = Project::new();
    p.file("Cargo.toml", "");
    p.file("CMakeLists.txt", "");
    p.file("gradlew", "");
    p.file("gradlew.bat", "");
    p.file("main.py", "");
    p.file("index.js", "");
    for profile in ["rust", "cmake", "android", "python", "node"] {
        let normal = p.run("plan", &["--profile", profile, "--jobs", "1"], true);
        let standard = p.run(
            "plan",
            &["--profile", profile, "--mode", "standard", "--jobs", "1"],
            true,
        );
        // Run IDs differ for the per-run Python/Node directories; compare feature args
        // or entire invocations where the driver uses fixed build paths.
        let args = |values: &[Value]| {
            values
                .iter()
                .filter_map(|v| v["message"].as_str())
                .filter(|s| s.starts_with("  "))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let a = args(&normal);
        let b = args(&standard);
        if matches!(profile, "python" | "node") {
            let key = if profile == "python" {
                "--onefile"
            } else {
                "--build-sea"
            };
            assert!(a.contains(key) && b.contains(key), "{a}\n{b}");
        } else {
            assert_eq!(a, b);
        }
    }
    for (profile, expected, unexpected) in [
        (
            "rust",
            r#""--profile", "dev", "--target-dir", ".tezgah/cargo-quick""#,
            "--release",
        ),
        (
            "cmake",
            r#""--config", "Debug""#,
            "-DCMAKE_BUILD_TYPE=Release",
        ),
        ("python", "--onedir", "--onefile"),
        ("android", ":app:assembleDebug", ":app:assembleRelease"),
    ] {
        let plan = p.run("plan", &["--profile", profile, "--mode", "quick"], true);
        assert!(
            plan.iter()
                .any(|v| v["message"].as_str().unwrap().contains(expected)),
            "{plan:?}"
        );
        assert!(!plan
            .iter()
            .any(|v| v["message"].as_str().unwrap().contains(unexpected)));
    }
    for profile in ["node", "custom"] {
        let error = p.run("plan", &["--profile", profile, "--mode", "quick"], false);
        assert!(error.last().unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("desteklenmiyor"));
    }
    for mode in ["release", "preview", ""] {
        let mut flags = vec!["--profile", "cmake", "--mode"];
        if !mode.is_empty() {
            flags.push(mode);
        }
        p.run("plan", &flags, false);
    }
    p.config(json!({"variant":"release"}));
    p.run(
        "plan",
        &["--profile", "android", "--mode", "standard"],
        true,
    );
    let error = p.run("plan", &["--profile", "android", "--mode", "quick"], false);
    assert!(error.last().unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("variant release"));
    assert!(!p.0.join(".tezgah").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn quick_native_artifacts_remain_independent_and_match_actual_mode() {
    fn output(e: &[Value], expected: &str) -> PathBuf {
        let result = e.last().unwrap();
        assert_eq!(result["mode"], expected);
        assert_eq!(result["artifact_type"], "files");
        result["outputs"][0].as_str().unwrap().into()
    }

    if Command::new("cargo").arg("--version").output().is_ok() {
        let p = Project::new();
        p.file("Cargo.toml","[package]\nname='mode-test'\nversion='0.1.0'\n[[bin]]\nname='mode-test'\npath='main.rs'\n");
        p.file(
            "main.rs",
            "fn main(){println!(\"{}\", if cfg!(debug_assertions) {\"dev\"} else {\"release\"});}",
        );
        let quick = output(
            &p.run("build", &["--trusted", "--mode", "quick"], true),
            "quick",
        );
        let release = output(
            &p.run("build", &["--trusted", "--mode", "standard"], true),
            "standard",
        );
        assert!(quick.ends_with(".tezgah/cargo-quick/debug/mode-test"));
        assert!(release.ends_with("release/mode-test"));
        assert_ne!(quick, release);
        assert_eq!(Command::new(&quick).output().unwrap().stdout, b"dev\n");
        assert_eq!(
            Command::new(&release).output().unwrap().stdout,
            b"release\n"
        );
        assert_eq!(
            output(
                &p.run("build", &["--trusted", "--mode", "quick"], true),
                "quick"
            ),
            quick
        );
        assert_eq!(
            Command::new(&release).output().unwrap().stdout,
            b"release\n"
        );
    }

    if ["cmake", "c++", "make"]
        .iter()
        .any(|c| Command::new(c).arg("--version").output().is_err())
    {
        eprintln!("CMake toolchain not installed; skipping debug/release C++ fixture");
        return;
    }
    let p = Project::new();
    let c="cmake_minimum_required(VERSION 3.15)\nproject(Modes LANGUAGES CXX)\nadd_executable(mode-test main.cpp)\n";
    p.file("CMakeLists.txt", c);
    p.file("main.cpp",
        "#include <cstdio>\nint main(){\n#ifdef NDEBUG\nstd::puts(\"release\");\n#else\nstd::puts(\"debug\");\n#endif\n}");
    let quick = output(
        &p.run("build", &["--trusted", "--mode", "quick"], true),
        "quick",
    );
    let release = output(&p.run("build", &["--trusted"], true), "standard");
    assert!(quick.starts_with(p.0.join(".tezgah/cmake-debug")));
    assert!(release.starts_with(p.0.join(".tezgah/cmake")));
    assert_eq!(Command::new(&quick).output().unwrap().stdout, b"debug\n");
    assert_eq!(
        Command::new(&release).output().unwrap().stdout,
        b"release\n"
    );
    assert!(p
        .run("build", &["--trusted", "--mode", "quick"], true)
        .iter()
        .any(|v| v["message"].as_str().unwrap().contains("SHA-256")));
    assert_eq!(
        Command::new(&release).output().unwrap().stdout,
        b"release\n"
    );
    p.file("CMakeLists.txt",&format!("{c}set_target_properties(mode-test PROPERTIES RUNTIME_OUTPUT_DIRECTORY \"${{CMAKE_SOURCE_DIR}}/ortak\")\n"));
    let err = p.run("build", &["--trusted", "--mode", "quick"], false);
    assert!(err.last().unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("ayrı derleme dizini"));
    assert!(!p.0.join("ortak").join("mode-test").exists());
}

mod zip_import {
    use super::*;
    use std::io::Write;
    use std::path::Path;
    use zip::write::SimpleFileOptions;

    // Every test owns a separate local cache. No user or machine settings are
    // changed and no installed application's real cache is touched.
    pub(super) fn archive(p: &Project, files: &[(&str, &str)]) -> PathBuf {
        let path = p.0.join("Şehir kalıbı.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for &(name, value) in files {
            zip.start_file(name, options).unwrap();
            zip.write_all(value.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    pub(super) fn invoke(path: &Path, action: &str, flags: &[&str], ok: bool) -> Vec<Value> {
        invoke_with_path(path, action, flags, ok, None)
    }
    fn invoke_with_path(
        path: &Path,
        action: &str,
        flags: &[&str],
        ok: bool,
        external: Option<&Path>,
    ) -> Vec<Value> {
        let base = path.parent().unwrap().join("Yerel");
        let mut cli = Command::new(env!("CARGO_BIN_EXE_tezgah"));
        cli.env_remove("PYTHONPATH");
        if let Some(dir) = external {
            cli.env("PYTHONPATH", dir);
        }
        let result = cli
            .args([action, "--json", "--project"])
            .arg(path)
            .env("XDG_CACHE_HOME", &base)
            .env("LOCALAPPDATA", &base)
            .args(flags)
            .output()
            .unwrap();
        let stdout = String::from_utf8(result.stdout).unwrap();
        assert_eq!(
            result.status.success(),
            ok,
            "{stdout}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let events = stdout
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect::<Vec<_>>();
        if !ok {
            assert!(events.iter().all(|e| e["kind"] != "result"));
            assert_eq!(events.last().unwrap()["kind"], "error");
        }
        events
    }
    fn root(events: &[Value]) -> PathBuf {
        events
            .iter()
            .find_map(|event| {
                event["message"]
                    .as_str()?
                    .strip_prefix("Kaynak: ")
                    .map(PathBuf::from)
            })
            .unwrap()
    }
    fn plan(path: &Path) -> PathBuf {
        root(&invoke(path, "plan", &["--reuse-zip"], true))
    }
    fn message(events: &[Value], needle: &str) -> bool {
        events
            .iter()
            .any(|e| e["message"].as_str().unwrap_or_default().contains(needle))
    }
    #[test]
    fn zip_reuse_is_explicit_and_never_grants_execution() {
        let p = Project::new();
        let file = archive(&p, &[("main.py", "raise RuntimeError()")]);
        let err = invoke(&file, "build", &["--reuse-zip"], false);
        assert!(message(&err, "Güven onayı"));
        assert!(!p.0.join("Yerel").exists());
        let one = root(&invoke(&file, "plan", &[], true));
        let two = root(&invoke(&file, "plan", &[], true));
        let persistent = plan(&file);
        assert_ne!(one, two);
        assert_ne!(persistent, two);
        assert!(!persistent.join(".tezgah").exists());
        assert_eq!(persistent, plan(&file));
        p.file("main.py", "pass");
        p.run("plan", &["--reuse-zip"], false);
        let other = archive(&p, &[("Cargo.toml", "")]);
        assert!(message(
            &invoke(&other, "plan", &["--reuse-zip"], false),
            "yalnızca Python"
        ));
    }

    #[test]
    fn byte_identity_not_name_mtime_or_size_selects_the_workspace() {
        let p = Project::new();
        let file = archive(
            &p,
            &[
                ("Dizin/örnek/main.py", "print('A')"),
                ("Dizin/örnek/veri.txt", "a"),
            ],
        );
        let original = fs::read(&file).unwrap();
        let mtime = file.metadata().unwrap().modified().unwrap();
        let first = plan(&file);
        assert_eq!(first.file_name().unwrap(), "örnek");
        let clone = p.0.join("Kopya.ZIP");
        fs::copy(&file, &clone).unwrap();
        assert_eq!(first, plan(&clone));
        assert_eq!(original, fs::read(&file).unwrap());
        let file = archive(
            &p,
            &[
                ("Dizin/örnek/main.py", "print('B')"),
                ("Dizin/örnek/veri.txt", "a"),
            ],
        );
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert_eq!(original.len(), fs::metadata(&file).unwrap().len() as usize);
        let second = plan(&file);
        assert_ne!(first, second);
        assert_eq!(
            fs::read_to_string(second.join("main.py")).unwrap(),
            "print('B')"
        );
        assert_eq!(
            fs::read_to_string(first.join("main.py")).unwrap(),
            "print('A')"
        );
    }

    #[test]
    fn edited_added_and_deleted_files_are_not_silently_built_or_overwritten() {
        let p = Project::new();
        let file = archive(
            &p,
            &[
                ("Kaynak/main.py", "print('A')"),
                ("Kaynak/alt/veri.txt", "A"),
            ],
        );
        let base = plan(&file);
        let path = base.join("main.py");
        let time = path.metadata().unwrap().modified().unwrap();
        fs::write(&path, "print('B')").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let err = invoke(&file, "build", &["--trusted", "--reuse-zip"], false);
        assert!(message(&err, "kaynaklar değişmiş"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "print('B')");
        assert!(!base.join(".tezgah").exists());
        fs::write(&path, "print('A')").unwrap();
        fs::write(base.join("tezgah.json"), "{}").unwrap();
        invoke(&file, "plan", &["--reuse-zip"], false);
        fs::remove_file(base.join("tezgah.json")).unwrap();
        fs::remove_file(base.join("alt/veri.txt")).unwrap();
        invoke(&file, "plan", &["--reuse-zip"], false);
        let fresh = root(&invoke(&file, "plan", &[], true));
        assert_ne!(fresh, base);
        assert_eq!(fs::read_to_string(fresh.join("alt/veri.txt")).unwrap(), "A");
    }

    #[test]
    fn interrupted_import_and_bundled_caches_are_rejected() {
        let p = Project::new();
        for bad in [
            "../kaç.py",
            "a/.TEZGAH/in.py",
            "a/__pycache__/tiny",
            "a/.venv/x",
            "imp.pyc",
            "MAIN.PY",
        ] {
            let file = archive(&p, &[("main.py", "pass"), (bad, "pass")]);
            invoke(&file, "plan", &["--reuse-zip"], false);
        }
        let file = archive(&p, &[("main.py", "print('A')")]);
        let mut bytes = fs::read(&file).unwrap();
        let at = bytes.windows(5).position(|b| b == b"print").unwrap();
        bytes[at] = b'x'; // corrupt stored data without updating the CRC
        fs::write(&file, &bytes).unwrap();
        invoke(&file, "plan", &["--reuse-zip"], false);
        let cache =
            p.0.join("Yerel")
                .join(if cfg!(windows) { "Tezgah" } else { "tezgah" })
                .join("zip-v1");
        assert!(fs::read_dir(cache)
            .unwrap()
            .all(|f| f.unwrap().file_type().unwrap().is_file()));
        assert!(!p.0.join("kaç.py").exists());
    }

    #[test]
    fn shared_archive_index_limits_and_duplicate_entries() {
        let p = Project::new();
        let file = archive(&p, &[("main.py", "pass"), ("more.py", "pass")]);
        let original = fs::read(&file).unwrap();
        let mut bytes = original.clone();
        // Test normal ZIP32 bounds without expanding a large input.
        let end = bytes.len() - 22;
        for pos in [8, 10] {
            bytes[end + pos..end + pos + 2].copy_from_slice(&20_001_u16.to_le_bytes());
        }
        fs::write(&file, &bytes).unwrap();
        assert!(message(
            &invoke(&file, "plan", &["--reuse-zip"], false),
            "20.000"
        ));
        let mut bytes = original.clone();
        let central = bytes.windows(4).position(|s| s == b"PK\x01\x02").unwrap();
        bytes[central + 24..central + 28]
            .copy_from_slice(&(128_u32 * 1024 * 1024 + 1).to_le_bytes());
        fs::write(&file, &bytes).unwrap();
        assert!(message(
            &invoke(&file, "plan", &["--reuse-zip"], false),
            "boyut"
        ));
        let mut bytes = original;
        while let Some(at) = bytes.windows(7).position(|s| s == b"more.py") {
            bytes[at..at + 7].copy_from_slice(b"main.py");
        }
        fs::write(&file, bytes).unwrap();
        invoke(&file, "plan", &["--reuse-zip"], false);
    }

    #[test]
    fn archive_pre_cancel_and_malformed_inputs_leave_no_work() {
        let p = Project::new();
        let file = archive(&p, &[("main.py", "pass")]);
        let flag = p.0.join("cancel");
        fs::write(&flag, "").unwrap();
        let base = p.0.join("Yerel");
        let output = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["build", "--trusted", "--reuse-zip", "--json", "--project"])
            .arg(&file)
            .arg("--cancel-file")
            .arg(flag)
            .env("XDG_CACHE_HOME", &base)
            .env("LOCALAPPDATA", &base)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(130));
        assert!(!base.exists());
        let row: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(row["kind"], "canceled");
        for bad in [b"".as_slice(), b"PK\x05\x06", b"not a zip file"] {
            fs::write(&file, bad).unwrap();
            invoke(&file, "plan", &["--reuse-zip"], false);
        }
    }

    #[test]
    fn shared_lock_is_exclusive_and_released_by_os() {
        let p = Project::new();
        let file = archive(&p, &[("main.py", "pass")]);
        let base = plan(&file);
        let lock_path = base.parent().unwrap().with_extension("lock");
        let f = fs::File::options()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();
        f.try_lock().unwrap();
        let err = invoke(&file, "plan", &["--reuse-zip"], false);
        assert!(message(&err, "başka bir işlemde"));
        drop(f);
        assert_eq!(plan(&file), base);
    }

    #[cfg(unix)]
    #[test]
    fn shared_import_rejects_replaced_directories_and_linked_files() {
        use std::os::unix::fs::symlink;
        let p = Project::new();
        let file = archive(&p, &[("main.py", "pass"), ("alt/x.py", "pass")]);
        let base = plan(&file);
        fs::rename(base.join("alt"), p.0.join("alt")).unwrap();
        symlink(p.0.join("alt"), base.join("alt")).unwrap();
        invoke(&file, "plan", &["--reuse-zip"], false);
        fs::remove_file(base.join("alt")).unwrap();
        fs::rename(p.0.join("alt"), base.join("alt")).unwrap();
        fs::hard_link(base.join("main.py"), p.0.join("other")).unwrap();
        invoke(&file, "plan", &["--reuse-zip"], false);
        fs::remove_file(p.0.join("other")).unwrap();
        symlink(&p.0, base.join(".tezgah")).unwrap();
        invoke(&file, "build", &["--reuse-zip", "--trusted"], false);
        assert!(!p.0.join("build.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn redirected_generated_paths_must_fail_before_any_output_creation() {
        use std::os::unix::fs::symlink;
        let p = Project::new();
        let file = archive(&p, &[("main.py", "pass"), ("veri/id.txt", "a")]);
        let base = plan(&file);
        fs::create_dir(base.join(".tezgah")).unwrap();
        symlink(base.join("veri"), base.join(".tezgah/dist")).unwrap();
        let err = invoke(&file, "build", &["--reuse-zip", "--trusted"], false);
        assert!(message(&err, "bağlantı"));
        assert_eq!(fs::read_dir(base.join("veri")).unwrap().count(), 1);
        assert!(!base.join(".tezgah/build.lock").exists());
    }

    #[test]
    #[ignore = "needs Python 3 + PyInstaller 6; run in the packaging CI job"]
    fn python_zip_real_packages() {
        let p = Project::new();
        let make = |message| {
            archive(
                &p,
                &[
                    ("Kod/tezgah.json", r#"{"name":"Kutu"}"#),
                    ("Kod/main.py", "import yardimci\nprint(yardimci.mesaj)\n"),
                    ("Kod/yardimci.py", message),
                ],
            )
        };
        let file = make("mesaj='A'\n");
        let run = |mode: &str, expected: &str, external: Option<&Path>| {
            let zip_before = fs::read(&file).unwrap();
            let rows = invoke_with_path(
                &file,
                "build",
                &["--trusted", "--reuse-zip", "--mode", mode],
                true,
                external,
            );
            assert_eq!(fs::read(&file).unwrap(), zip_before);
            assert!(rows.iter().any(|e| e["stage"] == "Python paketleme"));
            let result = rows.last().unwrap();
            assert_eq!(result["kind"], "result");
            let mut binary = PathBuf::from(result["outputs"][0].as_str().unwrap());
            if mode == "quick" {
                binary.push(format!("Kutu{}", env::consts::EXE_SUFFIX));
            }
            let output = Command::new(&binary)
                .current_dir(&p.0)
                .env_remove("PYTHONPATH")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
            println!(
                "ZIP {mode} {expected}: {} ms, work verified={}",
                result["elapsed_ms"],
                message(&rows, "ara dosyalar doğrulandı")
            );
            (root(&rows), binary, rows)
        };
        let (first, exe_a, _) = run("standard", "A", None);
        let original = fs::read(&exe_a).unwrap();
        let (again, exe_b, warm) = run("standard", "A", None);
        assert_eq!(first, again);
        assert_ne!(exe_a, exe_b);
        assert!(message(&warm, "ara dosyalar doğrulandı"));
        let toc = first.join(".tezgah/py-work/Kutu/Analysis-00.toc");
        assert!(toc.is_file());
        fs::write(&toc, "corrupt").unwrap();
        let (_, _, recovered) = run("standard", "A", None);
        assert!(message(&recovered, "Eski ara dosyalar ayrıldı"));
        let (quick, _, _) = run("quick", "A", None);
        assert_eq!(quick, first);
        assert!(first.join(".tezgah/py-work-quick").is_dir());
        make("mesaj='B'\n");
        let (next, _, _) = run("standard", "B", None);
        assert_ne!(next, first);
        assert_eq!(original, fs::read(exe_a).unwrap());

        // An external helper may retain its path, size and mtime while its
        // contents change. The same ZIP must no longer trust that work tree.
        let external = p.0.join("Dış kaynak");
        fs::create_dir(&external).unwrap();
        let helper = external.join("tezgah_harici.py");
        fs::write(&helper, "mesaj=10\n").unwrap();
        let stamp = helper.metadata().unwrap().modified().unwrap();
        make("from tezgah_harici import mesaj\n");
        let (outside, _, cold) = run("standard", "10", Some(&external));
        assert!(message(&cold, "Ara dosyalar yeniden kullanılmayacak"));
        fs::write(&helper, "mesaj=20\n").unwrap();
        fs::File::options()
            .write(true)
            .open(&helper)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let (repeat, _, edited) = run("standard", "20", Some(&external));
        assert_eq!(outside, repeat);
        assert!(!message(&edited, "ara dosyalar doğrulandı"));
        assert!(message(&edited, "Ara dosyalar yeniden kullanılmayacak"));
        assert!(!repeat
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("standard")
            .exists());
    }
}

mod go_projects {
    use super::*;
    const MODULE: &str = "module example.com/tezgah/kutu\n\ngo 1.18\n";
    const MAIN: &str = "package main\nimport \"fmt\"\nfunc main(){fmt.Println(sonuc)}\n";

    #[test]
    fn go_plan_is_passive_standard_and_single_package() {
        let p = Project::new();
        p.file("go.mod", MODULE);
        p.file("main.go", MAIN);
        let plan = p.run("plan", &["--jobs", "3"], true);
        let messages = plan
            .iter()
            .filter_map(|v| v["message"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Go / go build",
            r#""-p", "3""#,
            "-buildmode=exe",
            "-trimpath",
            "-modfile",
            "-buildvcs=false",
        ] {
            assert!(messages.contains(expected), "{messages}");
        }
        p.run("build", &[], false);
        p.run("plan", &["--mode", "quick"], false);
        p.run("plan", &["--compiler-cache", "ccache"], false);
        assert!(!p.0.join(".tezgah").exists());
        assert!(!p.0.join("go.sum").exists());
        p.file("package.json", "{}");
        p.run("plan", &[], false);
        p.run("plan", &["--profile", "go"], true);
    }

    #[test]
    fn go_entry_is_a_contained_package_not_a_file_flag_or_pattern() {
        let p = Project::new();
        p.file("go.mod", MODULE);
        fs::create_dir_all(p.0.join("cmd/arac")).unwrap();
        p.file("cmd/arac/main.go", MAIN);
        p.file("only_test.go", "package main");
        p.run("plan", &[], false);
        for entry in [
            "",
            "..",
            "../cmd",
            "-x",
            "cmd/...",
            ".tezgah",
            "cmd/arac/main.go",
            "cmd\\..\\cmd",
            "cmd/missing",
            "./...",
            "/tmp",
        ] {
            p.config(json!({"entry":entry}));
            p.run("plan", &[], false);
        }
        p.config(json!({"entry":r"cmd\arac"}));
        let plan = p.run("plan", &[], true);
        assert!(plan.iter().any(|e| e["message"]
            .as_str()
            .is_some_and(|s| s.contains("./cmd/arac"))));
        p.file("cmd/arac/go.mod", MODULE);
        p.run("plan", &[], false);
    }

    #[cfg(unix)]
    #[test]
    fn go_rejects_linked_manifests_and_redirected_output_root() {
        use std::os::unix::fs::symlink;
        let p = Project::new();
        let other = Project::new();
        other.file("go.mod", MODULE);
        p.file("main.go", MAIN);
        symlink(other.0.join("go.mod"), p.0.join("go.mod")).unwrap();
        p.run("plan", &[], false);
        fs::remove_file(p.0.join("go.mod")).unwrap();
        p.file("go.mod", MODULE);
        symlink(&other.0, p.0.join(".tezgah")).unwrap();
        p.run("build", &["--trusted"], false);
        assert!(!other.0.join("build.lock").exists());
        assert!(!other.0.join("dist").exists());
    }

    #[test]
    fn go_real_packages() {
        let installed = Command::new("go")
            .arg("version")
            .env("GOTOOLCHAIN", "local")
            .env("GOWORK", "off")
            .output()
            .is_ok_and(|v| v.status.success() && v.stdout.starts_with(b"go version go"));
        if !installed {
            assert!(
                env::var_os("TEZGAH_REQUIRE_GO").is_none(),
                "Go toolchain missing"
            );
            eprintln!("Go 1.18+ not installed; skipping real Go fixture");
            return;
        }
        let p = Project::new();
        p.file("go.mod", MODULE);
        p.file("go.sum", "");
        p.file(
            "go.work",
            "This unrelated workspace is intentionally invalid.",
        );
        p.file("main.go", MAIN);
        p.file("sonuc.go", "package main\nconst sonuc=10\n");
        let mtime = p.0.join("sonuc.go").metadata().unwrap().modified().unwrap();
        let run = |expected: &str| {
            let call = Command::new(env!("CARGO_BIN_EXE_tezgah"))
                .args(["build", "--trusted", "--json", "--jobs", "2", "--project"])
                .arg(&p.0)
                .env("GOPROXY", "off")
                .env("GOOS", "plan9")
                .env("GO111MODULE", "off")
                .env("GOFLAGS", "-o=wrong")
                .env("GOWORK", p.0.join("go.work"))
                .output()
                .unwrap();
            let stdout = String::from_utf8(call.stdout).unwrap();
            assert!(call.status.success(), "{stdout}");
            let rows = stdout
                .lines()
                .map(|s| serde_json::from_str::<Value>(s).unwrap())
                .collect::<Vec<_>>();
            assert!(rows.iter().any(|e| e["stage"] == "Go derleme"));
            let result = rows.last().unwrap();
            assert_eq!(result["kind"], "result");
            assert_eq!(result["mode"], "standard");
            let binary = PathBuf::from(result["outputs"][0].as_str().unwrap());
            assert_eq!(
                fs::read_dir(binary.parent().unwrap()).unwrap().count(),
                1,
                "manifest copy leaked"
            );
            let output = Command::new(&binary).current_dir(&p.0).output().unwrap();
            assert!(output.status.success());
            assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
            assert!(!p.0.join("wrong").exists());
            assert!(!p.0.join("go.work.sum").exists());
            println!("Go {expected}: {} ms", result["elapsed_ms"]);
            binary
        };
        let first = run("10");
        let original = fs::read(&first).unwrap();
        let second = run("10");
        assert_ne!(first, second);
        p.file("sonuc.go", "package main\nconst sonuc=20\n");
        fs::File::options()
            .write(true)
            .open(p.0.join("sonuc.go"))
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let edited = run("20");
        assert_ne!(fs::read(edited).unwrap(), original);
        assert_eq!(fs::read_to_string(p.0.join("go.mod")).unwrap(), MODULE);
        assert!(fs::read(p.0.join("go.sum")).unwrap().is_empty());
        p.file("main.go", "package bad");
        p.file("sonuc.go", "package bad");
        p.run("build", &["--trusted"], false);
        p.file("main.go", "package main\nfunc main(\n");
        p.run("build", &["--trusted"], false);
        assert_eq!(fs::read(first).unwrap(), original);

        // Local replacement paths still resolve relative to the real go.mod.
        fs::create_dir_all(p.0.join("cmd/arac")).unwrap();
        fs::create_dir(p.0.join("lib")).unwrap();
        p.file("lib/go.mod", "module example.com/lib\n\ngo 1.18\n");
        p.file("lib/lib.go", "package lib\nconst Answer=30\n");
        p.file("cmd/arac/main.go","package main\nimport(\"fmt\";\"example.com/lib\")\nfunc main(){fmt.Println(lib.Answer)}\n");
        p.config(json!({"entry":"cmd/arac","name":"Hesap"}));
        let local =
            format!("{MODULE}\nrequire example.com/lib v0.0.0\nreplace example.com/lib => ./lib\n");
        p.file("go.mod", &local);
        fs::remove_file(p.0.join("go.sum")).unwrap();
        let sub = run("30");
        assert_eq!(sub.file_stem().unwrap(), "Hesap");
        assert_eq!(fs::read_to_string(p.0.join("go.mod")).unwrap(), local);
        assert!(!p.0.join("go.sum").exists());

        let zip = zip_import::archive(
            &p,
            &[
                ("Paket/go.mod", MODULE),
                ("Paket/main.go", MAIN),
                ("Paket/sonuc.go", "package main\nconst sonuc=40\n"),
            ],
        );
        let data = fs::read(&zip).unwrap();
        let rows = zip_import::invoke(&zip, "build", &["--trusted", "--jobs", "2"], true);
        let path = rows.last().unwrap()["outputs"][0].as_str().unwrap();
        let result = Command::new(path).current_dir(&p.0).output().unwrap();
        assert!(result.status.success());
        assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), "40");
        assert_eq!(fs::read(&zip).unwrap(), data);
    }
}
