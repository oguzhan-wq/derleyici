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

#[test]
#[ignore = "requires Python 3 with PyInstaller 6 on PATH"]
fn python_sourceless_bytecode_same_timestamp_real_packages() {
    let temp = Temp(env::temp_dir().join(format!("tz-py-bytecode-{}", std::process::id())));
    fs::create_dir(&temp.0).unwrap();
    let root = temp.0.join("KodPaket");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.py"),
        "from kutuphane import VALUE\nprint(VALUE)\n",
    )
    .unwrap();
    // The source used to compile the fixture is outside the selected project.
    // ModuleGraph must collect the standalone .pyc, not an adjacent .py file.
    let source = temp.0.join("compiler-only.py");
    let bytecode = root.join("kutuphane.pyc");
    let compile = |value: u8| {
        fs::write(&source, format!("VALUE = {value}\n")).unwrap();
        let python = if cfg!(windows) { "python" } else { "python3" };
        let output = Command::new(python)
            .args([
                "-E",
                "-c",
                "import py_compile as p, sys; p.compile(sys.argv[1], sys.argv[2], \
                dfile='kutuphane.py', doraise=True, \
                invalidation_mode=p.PycInvalidationMode.CHECKED_HASH)",
            ])
            .arg(&source)
            .arg(&bytecode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let verify = |exe: &PathBuf, value: &str| {
        let output = Command::new(exe)
            .current_dir(&temp.0)
            .env_remove("PYTHONPATH")
            .env_remove("PYTHONHOME")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), value);
    };
    let build = |expected: &str, expected_log: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args([
                "build",
                "--trusted",
                "--json",
                "--mode",
                "quick",
                "--project",
            ])
            .arg(&root)
            .env_remove("PYTHONHOME")
            .env_remove("PYTHONPATH")
            .env("PYINSTALLER_CONFIG_DIR", temp.0.join("pyi"))
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{stdout}");
        let result: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
        assert_eq!(result["kind"], "result");
        let exe = PathBuf::from(result["outputs"][0].as_str().unwrap())
            .join(format!("KodPaket{}", env::consts::EXE_SUFFIX));
        verify(&exe, expected);
        assert!(stdout.contains(expected_log), "{stdout}");
        println!("standalone pyc: {expected} ({} ms)", result["elapsed_ms"]);
        exe
    };

    compile(10);
    let original = fs::read(&bytecode).unwrap();
    let metadata = bytecode.metadata().unwrap();
    let modified = metadata.modified().unwrap();
    let previous = build("10", "Python ortamı");
    let warm = build("10", "ara dosyalar yeniden kullanılabilir");
    compile(20);
    fs::File::options()
        .write(true)
        .open(&bytecode)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let new = bytecode.metadata().unwrap();
    assert_eq!(new.len(), metadata.len());
    assert_eq!(new.modified().unwrap(), modified);
    assert_ne!(fs::read(&bytecode).unwrap(), original);
    assert!(!root.join("kutuphane.py").exists());
    let edited = build("20", "Eski ara dosyalar ayrıldı");
    assert_ne!(warm, edited);
    assert_ne!(previous, edited);
    verify(&previous, "10");
}
