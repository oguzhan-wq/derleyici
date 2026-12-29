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
