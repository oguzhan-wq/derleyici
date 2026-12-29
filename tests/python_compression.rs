// Exercise the public plan; no compiler, Python or network is required.
use serde_json::{json, Value};
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!(
            "tz-compression-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("main.py"), "raise SystemExit('not a build')").unwrap();
        Self(dir)
    }
    fn plan(&self, config: Value, flags: &[&str], success: bool) -> String {
        fs::write(self.0.join("tezgah.json"), config.to_string()).unwrap();
        let run = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["plan", "--json", "--project"])
            .arg(&self.0)
            .args(flags)
            .output()
            .unwrap();
        let text = String::from_utf8(run.stdout).unwrap();
        assert_eq!(run.status.success(), success, "{text}");
        assert!(!self.0.join(".tezgah").exists());
        assert!(
            !text.contains("TEZGAH_ENV") && !text.contains("PYINSTALLER_ZLIB_COMPRESSION_LEVEL")
        );
        assert!(!text.contains("--fast-compression"), "{text}");
        for line in text.lines() {
            let event: Value = serde_json::from_str(line).unwrap();
            assert!(matches!(event["kind"].as_str(), Some("plan" | "error")));
        }
        text
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn preserves_format_and_only_announces_an_explicit_choice() {
    let project = Project::new();
    for (mode, flag) in [("standard", "--onefile"), ("quick", "--onedir")] {
        let normal = project.plan(json!({"profile":"python"}), &["--mode", mode], true);
        assert!(normal.contains(flag));
        assert!(!normal.contains("hızlı sıkıştırma"));
        let fast = project.plan(
            json!({"python_compression":"fast"}),
            &["--mode", mode],
            true,
        );
        assert!(fast.contains(flag));
        if mode == "standard" {
            assert!(fast.contains("hızlı sıkıştırma (dosya büyüyebilir)"));
        } else {
            assert!(!fast.contains("hızlı sıkıştırma"));
            assert!(fast.contains("yalnızca Standart modda"));
        }
    }
}

#[test]
fn cli_overrides_profile_for_one_plan_only() {
    let p = Project::new();
    let fast = json!({"profile":"python", "python_compression":"fast"});
    let normal = json!({"profile":"python", "python_compression":"standard"});
    for cfg in [&fast, &normal, &json!({})] {
        let selected = p.plan(cfg.clone(), &["--python-compression", "fast"], true);
        assert!(selected.contains("hızlı sıkıştırma (dosya büyüyebilir)"));
        let disabled = p.plan(cfg.clone(), &["--python-compression", "standard"], true);
        assert!(disabled.contains("standart sıkıştırma"));
        assert!(!disabled.contains("hızlı sıkıştırma"));
        let after = p.plan(cfg.clone(), &[], true);
        assert_eq!(after.contains("hızlı sıkıştırma"), cfg == &fast);
    }
}

#[test]
fn cli_rejects_ambiguous_values_and_other_targets() {
    let p = Project::new();
    for flags in [
        &["--python-compression"][..],
        &["--python-compression", "quick"],
        &[
            "--python-compression",
            "fast",
            "--python-compression",
            "standard",
        ],
        &["--python-compression", "fast", "--mode", "quick"],
        &["--mode", "quick", "--python-compression", "standard"],
        &["--profile", "rust", "--python-compression", "fast"],
    ] {
        let error = p.plan(json!({}), flags, false);
        assert!(error.contains("--python-compression"), "{error}");
    }
}

#[test]
fn rejects_unknown_values_null_and_non_python_profiles() {
    let project = Project::new();
    for invalid in [
        json!(null),
        json!(false),
        json!(1),
        json!("FAST"),
        json!(""),
        json!("--onefile"),
        json!([]),
    ] {
        let text = project.plan(
            json!({"profile":"python","python_compression":invalid}),
            &[],
            false,
        );
        assert!(text.contains("python_compression"), "{text}");
    }
    let foreign = project.plan(
        json!({"profile":"python","python_compression":"fast"}),
        &["--profile", "node"],
        false,
    );
    assert!(foreign.contains("yalnızca Python profilinde"), "{foreign}");
}
