//! Integration test with actual PyInstaller. The ordinary suite also covers the
//! folder receipt in src/python_stamp.rs, without requiring external tools.
use serde_json::Value;
use std::{env, fs, path::PathBuf, process::Command};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires Python 3 with PyInstaller 6 on PATH"]
fn python_folder_same_timestamp_real_packages() {
    let dir = Temp(env::temp_dir().join(format!("tz-py-folder-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let root = dir.0.join("Fiyat");
    fs::create_dir(&root).unwrap();
    let helper = root.join("fiyat.py");
    fs::write(
        root.join("main.py"),
        "from fiyat import tutar\nprint(tutar)\n",
    )
    .unwrap();
    fs::write(&helper, "tutar=10\n").unwrap();
    let modified = helper.metadata().unwrap().modified().unwrap();

    let build = |mode: &str, expected: &str, log: &str| {
        let raw = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["build", "--trusted", "--json", "--mode", mode, "--project"])
            .arg(&root)
            .env_remove("PYTHONPATH")
            .output()
            .unwrap();
        let text = String::from_utf8(raw.stdout).unwrap();
        assert!(raw.status.success() && text.contains(log), "{text}");
        assert!(!text.contains("TEZGAH_ENV:"), "internal probe leaked");
        let result: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(result["kind"], "result");
        let mut exe = PathBuf::from(result["outputs"][0].as_str().unwrap());
        if mode == "quick" {
            exe.push(format!("Fiyat{}", env::consts::EXE_SUFFIX));
        }
        let run = Command::new(&exe)
            .current_dir(&dir.0)
            .env_remove("PYTHONPATH")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), expected);
        println!(
            "{mode}: {expected} ({:?} ms)",
            result["elapsed_ms"].as_u64().unwrap()
        );
        exe
    };
    let first = build("standard", "10", "Python ortamı");
    let original = fs::read(&first).unwrap();
    let warm = build("standard", "10", "ara dosyalar yeniden kullanılabilir");
    assert_ne!(first, warm);
    let quick = build("quick", "10", "Python ortamı");
    fs::write(&helper, "tutar=20\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&helper)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(helper.metadata().unwrap().modified().unwrap(), modified);
    let edited = build("standard", "20", "Eski ara dosyalar ayrıldı");
    assert_ne!(first, edited);
    assert_ne!(original, fs::read(edited).unwrap());
    assert_ne!(quick, build("quick", "20", "Eski ara dosyalar ayrıldı"));
    assert_eq!(original, fs::read(first).unwrap());
    assert!(warm.exists() && quick.exists());
}

#[test]
#[ignore = "requires Python 3 with PyInstaller 6 on PATH"]
fn python_external_same_timestamp_real_packages() {
    let temp = Temp(env::temp_dir().join(format!("tz-py-external-{}", std::process::id())));
    fs::create_dir(&temp.0).unwrap();
    let root = temp.0.join("Siparis");
    let external = temp.0.join("ortak");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&external).unwrap();
    fs::write(
        root.join("main.py"),
        "import harici_tutar\nprint(harici_tutar.tutar)\n",
    )
    .unwrap();
    let helper = external.join("harici_tutar.py");
    fs::write(&helper, "tutar=10\n").unwrap();
    let mtime = helper.metadata().unwrap().modified().unwrap();
    let run = |expected: &str| {
        let raw = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args([
                "build",
                "--trusted",
                "--json",
                "--mode",
                "quick",
                "--project",
            ])
            .arg(&root)
            .env("PYTHONPATH", &external)
            .output()
            .unwrap();
        let text = String::from_utf8(raw.stdout).unwrap();
        assert!(
            raw.status.success() && text.contains("Ara dosyalar yeniden kullanılmayacak"),
            "{text}"
        );
        assert!(!text.contains("TEZGAH_DYNAMIC_IMPORTS") && !text.contains("TEZGAH_ENV:"));
        assert!(!text.contains("ara dosyalar yeniden kullanılabilir"));
        let result: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(result["kind"], "result");
        let dir = PathBuf::from(result["outputs"][0].as_str().unwrap());
        let exe = dir.join(format!("Siparis{}", env::consts::EXE_SUFFIX));
        let out = Command::new(exe)
            .env_remove("PYTHONPATH")
            .current_dir(&temp.0)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), expected);
        println!("external: {expected} ({} ms)", result["elapsed_ms"]);
    };
    run("10");
    fs::write(&helper, "tutar=20\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&helper)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    run("20");
}
