//! Process-level tests for Tezgâh's serial batch. The backend is this
//! test binary itself, so neither Python nor a platform shell is required.

use serde_json::{json, Value};
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

const TEST_ROOT: &str = "TEZGAH_BATCH_CONTRACT_ROOT";
const WORKER: &str = "trusted_fixture_worker";
const LIMIT: Duration = Duration::from_secs(12);
const OLD: &[u8] = b"This is a previously delivered file.\n";

// Also serves as the custom tool in the isolated batch fixtures below.
// With no explicitly opted-in parent and fixture marker, it does nothing.
#[test]
fn trusted_fixture_worker() {
    let Some(root) = env::var_os(TEST_ROOT) else {
        return;
    };
    let here = env::current_dir().unwrap().canonicalize().unwrap();
    assert!(here.starts_with(Path::new(&root)) && here != Path::new(&root));
    let action = fs::read_to_string(here.join("fixture-action.txt")).unwrap();
    fs::write(here.join("started.txt"), action.as_bytes()).unwrap();
    match action.as_str() {
        "done" => {}
        "fail" => panic!("Intentional benign fixture failure"),
        "wait" => {
            let deadline = Instant::now() + LIMIT;
            while !here.join("finish.txt").is_file() {
                assert!(Instant::now() < deadline, "fixture timed out");
                thread::sleep(Duration::from_millis(20));
            }
        }
        _ => panic!("unknown fixture action"),
    }
    fs::write(here.join("teslim.txt"), b"New result of this batch item.\n").unwrap();
}

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let root = env::temp_dir().join(format!(
            "Tezgah kuyruk denemesi {}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        Self(root.canonicalize().unwrap())
    }

    fn worker(&self, name: &str, action: &str) -> PathBuf {
        let project = self.0.join(name);
        fs::create_dir(&project).unwrap();
        fs::write(project.join("fixture-action.txt"), action).unwrap();
        fs::write(project.join("onceki.txt"), OLD).unwrap();
        let config = json!({
            "profile":"custom",
            "command":env::current_exe().unwrap(),
            "args":["--exact", WORKER, "--nocapture"],
            "outputs":["teslim.txt"]
        });
        fs::write(project.join("tezgah.json"), config.to_string()).unwrap();
        project
    }

    fn manifest(&self, projects: Value) -> PathBuf {
        let file = self.0.join("derleme listesi.json");
        fs::write(&file, json!({"projects": projects}).to_string()).unwrap();
        file
    }

    fn active_command(&self, command: &mut Command, cwd: &Path) -> ChildGuard {
        let mut child = command
            .current_dir(cwd)
            .env(TEST_ROOT, &self.0)
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .env("LOCALAPPDATA", self.0.join("cache"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = read_all(child.stdout.take().unwrap());
        let stderr = read_all(child.stderr.take().unwrap());
        ChildGuard {
            child: Some(child),
            stdout: Some(stdout),
            stderr: Some(stderr),
        }
    }

    fn batch(&self, list: &Path, args: &[&str], cancel: Option<&Path>) -> ChildGuard {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tezgah"));
        cmd.args(["batch", "--file"])
            .arg(list)
            .arg("--json")
            .args(args);
        if let Some(signal) = cancel {
            cmd.arg("--cancel-file").arg(signal);
        }
        self.active_command(&mut cmd, &self.0)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read_all(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).unwrap();
        bytes
    })
}

struct ChildGuard {
    child: Option<Child>,
    stdout: Option<thread::JoinHandle<Vec<u8>>>,
    stderr: Option<thread::JoinHandle<Vec<u8>>>,
}
impl ChildGuard {
    fn finish(mut self) -> Output {
        let deadline = Instant::now() + LIMIT;
        let child = self.child.as_mut().unwrap();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "batch subprocess timed out");
            thread::sleep(Duration::from_millis(20));
        };
        self.child.take();
        Output {
            status,
            stdout: self.stdout.take().unwrap().join().unwrap(),
            stderr: self.stderr.take().unwrap().join().unwrap(),
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn await_file(path: &Path) {
    let deadline = Instant::now() + LIMIT;
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn assert_old(project: &Path) {
    assert_eq!(fs::read(project.join("onceki.txt")).unwrap(), OLD);
}

fn assert_never_started(project: &Path) {
    assert!(!project.join("started.txt").exists());
    assert!(!project.join("teslim.txt").exists());
    assert!(!project.join(".tezgah").exists());
    assert_old(project);
}

fn evidence(output: Output, code: i32) -> Vec<Value> {
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    let events: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
        .collect();
    assert!(!events.is_empty(), "{stdout}");
    events
}

fn job(path: &str) -> Value {
    json!({"path":path, "profile":"custom", "mode":"standard", "jobs":1})
}

fn summary(events: &[Value], expected: Value) {
    let results = events
        .iter()
        .filter(|e| e["kind"] == "batch_result")
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 1, "{events:?}");
    let stats = results[0];
    for (field, value) in expected.as_object().unwrap() {
        assert_eq!(&stats[field], value, "{field} in {stats:?}");
    }
    assert!(stats["elapsed_ms"].as_u64().is_some());
}

fn sequence(events: &[Value]) -> Vec<(u64, &str)> {
    events
        .iter()
        .filter(|e| e["kind"] == "batch_item")
        .map(|e| (e["index"].as_u64().unwrap(), e["status"].as_str().unwrap()))
        .collect()
}

fn result_items(events: &[Value]) -> Vec<(u64, PathBuf)> {
    let mut outputs = Vec::new();
    for event in events {
        assert_ne!(
            event["kind"], "result",
            "child result must retain its job index"
        );
        if event["kind"] == "batch_project_event" && event["event"]["kind"] == "result" {
            let files = event["event"]["outputs"].as_array().unwrap();
            assert_eq!(files.len(), 1);
            outputs.push((
                event["index"].as_u64().unwrap(),
                PathBuf::from(files[0].as_str().unwrap()),
            ));
        }
    }
    outputs
}

#[test]
fn plan_only_reads_and_build_needs_affirmative_trust() {
    let world = Sandbox::new();
    let one = world.worker("Türkçe dosya", "done");
    let two = world.worker("İkinci", "fail");
    let list = world.manifest(json!([job("Türkçe dosya"), job("İkinci")]));
    for flags in [&["--plan"][..], &[]] {
        let events = evidence(world.batch(&list, flags, None).finish(), 0);
        summary(
            &events,
            json!({
                "action":"plan","status":"ok","total":2,"planned":2,
                "built":0,"failed":0,"canceled":0,"skipped":0
            }),
        );
        assert_eq!(
            sequence(&events),
            [
                (1, "started"),
                (1, "planned"),
                (2, "started"),
                (2, "planned")
            ]
        );
        assert!(result_items(&events).is_empty());
        assert_never_started(&one);
        assert_never_started(&two);
    }
    evidence(
        world.batch(&list, &["--plan", "--trusted"], None).finish(),
        1,
    );
    assert_never_started(&one);
    assert_never_started(&two);
}

#[test]
fn duplicate_normalized_paths_and_escaped_projects_are_rejected_before_build() {
    let world = Sandbox::new();
    let one = world.worker("Kaynak", "done");
    let two = world.worker("Diğer", "done");
    for jobs in [
        json!([job("Kaynak"), job("./Kaynak")]),
        json!([job("Kaynak"), job("Diğer"), job("Diğer/.")]),
        json!([job("Kaynak"), job("../Dışarı")]),
    ] {
        let list = world.manifest(jobs);
        evidence(world.batch(&list, &["--trusted"], None).finish(), 1);
        assert_never_started(&one);
        assert_never_started(&two);
    }
}

#[test]
fn stop_and_continue_preserve_current_results_and_other_projects() {
    for keep_going in [false, true] {
        let world = Sandbox::new();
        let first = world.worker("Bir", "done");
        let failed = world.worker("İki", "fail");
        let later = world.worker("Üç", "done");
        fs::write(failed.join("teslim.txt"), OLD).unwrap();
        let list = world.manifest(json!([job("Bir"), job("İki"), job("Üç")]));
        let mut args = vec!["--trusted"];
        if keep_going {
            args.push("--continue-on-error");
        }
        let events = evidence(world.batch(&list, &args, None).finish(), 1);
        assert!(first.join("teslim.txt").is_file());
        assert!(failed.join("started.txt").is_file());
        assert_eq!(fs::read(failed.join("teslim.txt")).unwrap(), OLD);
        if keep_going {
            assert!(later.join("teslim.txt").is_file());
        } else {
            assert_never_started(&later);
        }
        for project in [&first, &failed, &later] {
            assert_old(project);
        }
        summary(
            &events,
            json!({
                "action":"build","status":"failed","total":3,"planned":0,
                "built":if keep_going {2} else {1},"failed":1,"canceled":0,
                "skipped":if keep_going {0} else {1}
            }),
        );
        let mut expected = vec![(1, "started"), (1, "built"), (2, "started"), (2, "failed")];
        if keep_going {
            expected.extend([(3, "started"), (3, "built")]);
        }
        assert_eq!(sequence(&events), expected);
        let outputs = result_items(&events);
        assert_eq!(outputs.len(), if keep_going { 2 } else { 1 });
        assert_eq!(outputs[0].0, 1);
        assert!(outputs[0].1.ends_with("Bir/teslim.txt"));
        if keep_going {
            assert_eq!(outputs[1].0, 3);
            assert!(outputs[1].1.ends_with("Üç/teslim.txt"));
        }
    }
}

#[test]
fn cancel_stops_active_item_and_skips_rest_without_affecting_independent_job() {
    let world = Sandbox::new();
    let first = world.worker("Bir", "done");
    let active = world.worker("İki", "wait");
    let queued = world.worker("Üç", "done");
    let unrelated = world.worker("Başka işlem", "wait");
    fs::write(active.join("teslim.txt"), OLD).unwrap();
    let list = world.manifest(json!([job("Bir"), job("İki"), job("Üç")]));
    let signal = world.0.join("yalnız-kuyruk-iptal");
    let mut command = Command::new(env::current_exe().unwrap());
    command.args(["--exact", WORKER, "--nocapture"]);
    let other = world.active_command(&mut command, &unrelated);
    let batch = world.batch(&list, &["--trusted", "--continue-on-error"], Some(&signal));
    await_file(&unrelated.join("started.txt"));
    await_file(&active.join("started.txt"));
    assert!(first.join("teslim.txt").exists());
    assert_never_started(&queued);
    let previous = fs::read(first.join("teslim.txt")).unwrap();
    fs::File::create_new(&signal).unwrap();
    let events = evidence(batch.finish(), 130);
    assert_eq!(fs::read(active.join("teslim.txt")).unwrap(), OLD);
    assert_eq!(fs::read(first.join("teslim.txt")).unwrap(), previous);
    assert_never_started(&queued);
    summary(
        &events,
        json!({
            "action":"build","status":"canceled","total":3,"planned":0,
            "built":1,"failed":0,"canceled":1,"skipped":1
        }),
    );
    assert_eq!(
        sequence(&events),
        [
            (1, "started"),
            (1, "built"),
            (2, "started"),
            (2, "canceled")
        ]
    );
    let outputs = result_items(&events);
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].0, 1);
    assert!(outputs[0].1.ends_with("Bir/teslim.txt"));
    // The unrelated process was neither canceled nor signaled by the batch.
    fs::File::create_new(unrelated.join("finish.txt")).unwrap();
    assert!(other.finish().status.success());
    assert!(unrelated.join("teslim.txt").exists());
    for project in [&first, &active, &queued, &unrelated] {
        assert_old(project);
    }
}

#[test]
fn cancellation_already_requested_never_starts_a_queued_project() {
    let world = Sandbox::new();
    let first = world.worker("Başlangıç", "done");
    let list = world.manifest(json!([job("Başlangıç")]));
    let signal = world.0.join("istek");
    fs::File::create_new(&signal).unwrap();
    let events = evidence(
        world.batch(&list, &["--trusted"], Some(&signal)).finish(),
        130,
    );
    assert_never_started(&first);
    summary(
        &events,
        json!({
            "action":"build","status":"canceled","total":1,"planned":0,
            "built":0,"failed":0,"canceled":0,"skipped":1
        }),
    );
    assert!(sequence(&events).is_empty() && result_items(&events).is_empty());
}

#[cfg(unix)]
#[test]
fn a_queued_path_changed_to_a_link_does_not_build_the_link_target() {
    use std::os::unix::fs::symlink;
    let world = Sandbox::new();
    let first = world.worker("Bir", "wait");
    let linked = world.worker("İki", "done");
    let unrelated = world.worker("Başka", "done");
    let list = world.manifest(json!([job("Bir"), job("İki")]));
    let signal = world.0.join("iptal");
    let batch = world.batch(&list, &["--trusted"], Some(&signal));
    await_file(&first.join("started.txt"));
    let saved = world.0.join("İki yedek");
    fs::rename(&linked, &saved).unwrap();
    symlink(&unrelated, &linked).unwrap();
    fs::File::create_new(first.join("finish.txt")).unwrap();
    let events = evidence(batch.finish(), 1);
    assert!(first.join("teslim.txt").exists());
    assert_never_started(&saved);
    assert_never_started(&unrelated);
    summary(
        &events,
        json!({"status":"failed","built":1,"failed":1,"skipped":0}),
    );
}

#[test]
fn a_replaced_folder_does_not_inherit_approval_for_the_old_checkout() {
    let world = Sandbox::new();
    let first = world.worker("Bir", "wait");
    let originally_checked = world.worker("İki", "done");
    let list = world.manifest(json!([job("Bir"), job("İki")]));
    let signal = world.0.join("iptal");
    let batch = world.batch(&list, &["--trusted"], Some(&signal));
    await_file(&first.join("started.txt"));
    let saved = world.0.join("İki yedek");
    fs::rename(&originally_checked, &saved).unwrap();
    thread::sleep(Duration::from_millis(100));
    let replacement = world.worker("İki", "done");
    fs::File::create_new(first.join("finish.txt")).unwrap();
    let events = evidence(batch.finish(), 1);
    assert!(first.join("teslim.txt").exists());
    assert_never_started(&saved);
    assert_never_started(&replacement);
    summary(
        &events,
        json!({"status":"failed","built":1,"failed":1,"skipped":0}),
    );
}
