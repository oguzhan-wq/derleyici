use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::PathBuf, process::Command};
use zip::write::SimpleFileOptions;
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn structural_apk_and_hash_check_reads_without_executing_or_writing() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let scratch = Scratch(
        std::env::temp_dir().join(format!("tezgah-artifact-{nonce}-{}", std::process::id())),
    );
    fs::create_dir(&scratch.0).unwrap();
    let path = scratch.0.join("structure.apk");
    let apk = fs::File::create(&path).unwrap();
    let mut archive = zip::ZipWriter::new(apk);
    archive
        .start_file("AndroidManifest.xml", SimpleFileOptions::default())
        .unwrap();
    archive
        .write_all(b"manifest fixture for structural checks only")
        .unwrap();
    archive.finish().unwrap();
    let original = fs::read(&path).unwrap();
    let hash = format!("{:x}", Sha256::digest(&original));
    let invoke = |expected: &str| {
        Command::new(env!("CARGO_BIN_EXE_tezgah"))
            .args(["verify", "--file"])
            .arg(&path)
            .args(["--sha256", expected, "--json"])
            .output()
            .unwrap()
    };
    let result = invoke(&hash);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    let row: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(row["report"], "artifact-check");
    assert_eq!(row["signature_checked"], false);
    assert_eq!(row["expected_matched"], true);
    assert_eq!(row["sha256"], hash);
    let wrong = invoke(&"0".repeat(64));
    assert!(!wrong.status.success());
    assert_eq!(fs::read(&path).unwrap(), original);
}
