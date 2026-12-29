//! A single main package, built by the locally installed Go toolchain.
//! Never run go list (or any project code) to form the preview.
use crate::{
    archive::{plain, stream},
    engine::CancelToken,
    profile::{contained, identifier, relative},
    AppResult, BuildResult,
};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
};

const INPUTS: [(&str, u64); 2] = [("go.mod", 4 * 1024 * 1024), ("go.sum", 64 * 1024 * 1024)];
const BAD_DIR: &str =
    "Go için entry, proje içindeki tek bir main paket klasörü olmalı (ör. cmd/arac).";
const BAD_CACHE: &str = "Go çıktı dizini doğrudan projeye ait olmalı, bağlantı kullanılamaz.";

fn host() -> AppResult<(&'static str, &'static str)> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os @ ("linux" | "windows") => os,
        _ => return Err("Go hedefi Windows, Linux veya macOS olmalı.".into()),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "x86" => "386",
        "aarch64" => "arm64",
        a @ ("arm" | "riscv64") => a,
        _ => return Err("Go için bu işlemci mimarisi desteklenmiyor.".into()),
    };
    Ok((os, arch))
}

// Preserve GOENV and its private-module/proxy policy. Removing GOOS/GOARCH
// or assigning GOFLAGS="" is insufficient: go env -w settings can resurface.
pub fn configure(command: &mut Command, workers: &str) -> AppResult<()> {
    let (os, arch) = host()?;
    command
        .env("GO111MODULE", "on")
        .env("GOWORK", "off")
        .env("GOFLAGS", "-trimpath")
        .env("GOTOOLCHAIN", "local")
        .env("GOMAXPROCS", workers)
        .env("GOOS", os)
        .env("GOARCH", arch);
    Ok(())
}

fn input(root: &Path, name: &str, limit: u64) -> AppResult<Option<fs::File>> {
    let file = root.join(name);
    match file.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound && name == "go.sum" => return Ok(None),
        Err(e) => return Err(format!("Go modül dosyası açılamadı ({name}): {e}")),
        Ok(m) if !m.is_file() || !plain(&m) || m.len() > limit => {
            return Err(format!(
                "Geçersiz {name}: düz dosya gerekli, sınır {} MiB.",
                limit / (1024 * 1024)
            ))
        }
        Ok(_) => {}
    }
    fs::File::open(file)
        .map(Some)
        .map_err(|e| format!("{name} okunamadı: {e}"))
}

// Prefixing the validated directory with ./ avoids options, import paths,
// module versions and the Go pseudo-packages 'all', 'std' and 'cmd'.
pub fn package(root: &Path, entry: Option<&str>) -> AppResult<String> {
    for (name, limit) in INPUTS {
        input(root, name, limit)?;
    }
    let request = entry.unwrap_or(".").replace('\\', "/");
    let mut path = root.to_owned();
    let mut arg = String::from(".");
    for part in relative(&request)?.components() {
        if part == Component::CurDir {
            continue;
        }
        let name = part.as_os_str().to_str().ok_or(BAD_DIR)?;
        if identifier(name).is_err() || name.contains("...") {
            return Err(BAD_DIR.into());
        }
        path.push(name);
        let meta = path.symlink_metadata().map_err(|_| BAD_DIR)?;
        if !meta.is_dir() || !plain(&meta) {
            return Err(BAD_DIR.into());
        }
        if path.join("go.mod").exists() {
            return Err(
                "Go entry başka bir modüle geçiyor. İlgili go.mod klasörünü doğrudan seçin.".into(),
            );
        }
        arg.push('/');
        arg.push_str(name);
    }
    contained(root, &path)?;
    for item in fs::read_dir(path).map_err(|e| format!("{BAD_DIR} {e}"))? {
        let item = item.map_err(|e| format!("{BAD_DIR} {e}"))?;
        let name = item.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(['.', '_'])
            && name.ends_with(".go")
            && !name.ends_with("_test.go")
            && item.file_type().is_ok_and(|t| t.is_file())
        {
            return Ok(arg);
        }
    }
    Err(format!(
        "{BAD_DIR} Seçilen klasörde derlenebilir .go dosyası bulunamadı."
    ))
}

pub fn check_cache(root: &Path) -> AppResult<()> {
    for name in [".tezgah", ".tezgah/dist"] {
        let path = root.join(name);
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(m) if m.is_dir() && plain(&m) && contained(root, &path)? == path => {}
            _ => return Err(BAD_CACHE.into()),
        }
    }
    Ok(())
}

// Even a read-only Go build can add go.sum entries. Bind Go to disposable
// copies, preserving local replace semantics and the project's original files.
// Guard the input pair against concurrent edits before publishing a result.
pub struct Snapshot {
    root: PathBuf,
    manifest: PathBuf,
    identity: [Option<[u8; 32]>; 2],
    owned: [bool; 2],
}
impl Snapshot {
    pub fn stage(root: &Path, manifest: &Path, cancel: &CancelToken) -> BuildResult<Self> {
        let mut state = Self {
            root: root.to_owned(),
            manifest: manifest.to_owned(),
            identity: [None, None],
            owned: [false; 2],
        };
        for (index, (name, limit)) in INPUTS.into_iter().enumerate() {
            // Create the alternate sum even when the source has none. It is
            // then always ours to clean up; never remove a pre-existing file.
            let dst = state.copy_path(index);
            let copy = fs::File::create_new(dst)
                .map_err(|e| format!("Geçici {name} oluşturulamadı: {e}"))?;
            state.owned[index] = true;
            if let Some(source) = input(root, name, limit)? {
                state.identity[index] = Some(stream(source, copy, limit, true, cancel)?.1);
            }
        }
        Ok(state)
    }
    fn copy_path(&self, index: usize) -> PathBuf {
        self.manifest
            .with_extension(if index == 0 { "mod" } else { "sum" })
    }
    pub fn verify(&self, cancel: &CancelToken) -> BuildResult<()> {
        for (index, (name, limit)) in INPUTS.into_iter().enumerate() {
            let hash = match input(&self.root, name, limit)? {
                Some(source) => Some(stream(source, io::sink(), limit, true, cancel)?.1),
                None => None,
            };
            if hash != self.identity[index] {
                return Err(format!(
                    "{name} derleme sırasında değişti. Yeni sonuç olarak sunulmadı."
                )
                .into());
            }
        }
        Ok(())
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        for index in 0..2 {
            if !self.owned[index] {
                continue;
            }
            let path = self.copy_path(index);
            if contained(&self.root, &path).is_ok_and(|p| p == path) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persisted_module_privacy_survives_native_target_selection() {
        // Read local policy only. No module resolution, network or go env -w.
        if !Command::new("go")
            .arg("version")
            .env("GOTOOLCHAIN", "local")
            .env("GOWORK", "off")
            .output()
            .is_ok_and(|v| v.status.success() && v.stdout.starts_with(b"go version go"))
        {
            assert!(std::env::var_os("TEZGAH_REQUIRE_GO").is_none());
            return;
        }
        let path = std::env::temp_dir().join(format!("tezgah-goenv-{}", std::process::id()));
        let values = [
            ("GOPRIVATE", "private.invalid/*"),
            ("GONOPROXY", "internal.invalid/*"),
            ("GONOSUMDB", "checksum.invalid/*"),
            ("GOPROXY", "off"),
        ];
        let mut cmd = Command::new("go");
        let mut data = String::from("GOOS=plan9\nGOARCH=arm\nGOFLAGS=-o=wrong\n");
        cmd.args(["env", "-json", "GOFLAGS", "GOOS", "GOARCH"]);
        for (name, value) in values {
            cmd.arg(name).env_remove(name);
            data.push_str(&format!("{name}={value}\n"));
        }
        cmd.env("GOENV", &path)
            .env_remove("GOFLAGS")
            .env_remove("GOOS")
            .env_remove("GOARCH");
        configure(&mut cmd, "1").unwrap();
        let mut file = fs::File::create_new(&path).unwrap();
        std::io::Write::write_all(&mut file, data.as_bytes()).unwrap();
        drop(file);
        let output = cmd.output();
        fs::remove_file(path).unwrap();
        let output = output.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        for (name, value) in values {
            assert_eq!(result[name], value);
        }
        let (os, arch) = host().unwrap();
        assert_eq!(result["GOOS"], os);
        assert_eq!(result["GOARCH"], arch);
        assert_eq!(result["GOFLAGS"], "-trimpath");
    }
}
