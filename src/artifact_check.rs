use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const MAX_FILE: u64 = 4 * 1024 * 1024 * 1024;

fn pe(file: &mut File, len: u64) -> Result<String, String> {
    let invalid =
        || "EXE başlığı geçerli değil veya dosya bir Windows uygulaması değil.".to_owned();
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos).map_err(|_| invalid())?;
    if &dos[..2] != b"MZ" {
        return Err(invalid());
    }
    let off = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64;
    if off < 64 || off.saturating_add(94) > len {
        return Err(invalid());
    }
    file.seek(SeekFrom::Start(off)).map_err(|_| invalid())?;
    let mut hdr = [0u8; 94];
    file.read_exact(&mut hdr).map_err(|_| invalid())?;
    let u16le = |i: usize| u16::from_le_bytes([hdr[i], hdr[i + 1]]);
    let flags = u16le(22);
    if &hdr[..4] != b"PE\0\0"
        || u16le(6) == 0
        || u16le(20) < 70
        || flags & 2 == 0
        || flags & 0x2000 != 0
        || !matches!(u16le(24), 0x10b | 0x20b)
    {
        return Err(invalid());
    }
    let arch = match u16le(4) {
        0x014c => "x86",
        0x8664 => "x64",
        0xaa64 => "ARM64",
        _ => "diğer",
    };
    let ty = match u16le(92) {
        2 => "GUI",
        3 => "konsol",
        _ => return Err(invalid()),
    };
    Ok(format!("Windows EXE • {arch} • {ty}"))
}

fn apk(file: &mut File) -> Result<String, String> {
    let invalid = || "APK yapısı okunamadı veya AndroidManifest.xml eksik.".to_owned();
    let mut z = zip::ZipArchive::new(file).map_err(|_| invalid())?;
    if z.len() > 120_000 {
        return Err("APK girdi sınırı aşıldı.".into());
    }
    let manifest = z.by_name("AndroidManifest.xml").map_err(|_| invalid())?;
    if manifest.is_dir() || manifest.size() == 0 || manifest.size() > 32 * 1024 * 1024 {
        return Err(invalid());
    }
    Ok("Android APK • arşiv ve manifest mevcut".into())
}

pub(crate) fn cli(args: &[String], machine: bool) -> Result<(), String> {
    let mut path = None;
    let mut expected = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" if path.is_none() => {
                i += 1;
                path = Some(Path::new(args.get(i).ok_or("Dosya yolu eksik.")?));
            }
            "--sha256" if expected.is_none() => {
                i += 1;
                let v = args.get(i).ok_or("SHA-256 değeri eksik.")?;
                if v.len() != 64 || !v.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                    return Err("SHA-256 64 adet onaltılık basamak olmalı.".into());
                }
                expected = Some(v.as_str());
            }
            "--json" => {}
            x => return Err(format!("Doğrulamada bilinmeyen seçenek: {x}")),
        }
        i += 1;
    }
    let p = path.ok_or("--file ile yerel .exe veya .apk dosyasını seçin.")?;
    let metadata = p.metadata().map_err(|e| format!("Dosya açılamadı: {e}"))?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_FILE {
        return Err("Normal, dolu ve en fazla 4 GiB bir dosya seçin.".into());
    }
    let mut file = File::open(p).map_err(|e| format!("Dosya açılamadı: {e}"))?;
    let before = file.metadata().map_err(|e| e.to_string())?;
    if before.len() != metadata.len() || !before.is_file() {
        return Err("Dosya okunurken değişti.".into());
    }
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = match ext.as_str() {
        "exe" => pe(&mut file, before.len())?,
        "apk" => apk(&mut file)?,
        _ => return Err("Doğrulama .exe veya .apk dosyaları içindir.".into()),
    };
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buffer = [0u8; 256 * 1024];
    let mut count = 0u64;
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("Dosya okunamadı: {e}"))?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > before.len() {
            return Err("Dosya okunurken değişti.".into());
        }
        h.update(&buffer[..n]);
    }
    let after = file.metadata().map_err(|e| e.to_string())?;
    if count != before.len()
        || after.len() != before.len()
        || after.modified().ok() != before.modified().ok()
    {
        return Err("Dosya okunurken değişti. Sabit bir dosyayla tekrar deneyin.".into());
    }
    let hash = format!("{:x}", h.finalize());
    if expected.is_some_and(|s| !s.eq_ignore_ascii_case(&hash)) {
        return Err(format!("SHA-256 uyuşmadı. Okunan dosyanın özeti: {hash}"));
    }
    let message=format!("{kind}\n{count} bayt • SHA-256 {hash}\nDosya çalıştırılmadı; dijital imza ve kurulum uygunluğu kontrol edilmedi.");
    if machine {
        println!(
            "{}",
            json!({"kind":"tool","report":"artifact-check","message":message,"format":ext,
             "bytes":count,"sha256":hash,"expected_matched":expected.map(|_|true),"signature_checked":false})
        );
    } else {
        println!("{message}");
    }
    Ok(())
}
