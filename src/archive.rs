use std::{
    collections::HashSet,
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;
static SEQ: AtomicU64 = AtomicU64::new(0);

fn err(context: &str, e: impl std::fmt::Display) -> String {
    format!("{context}: {e}")
}

fn root() -> PathBuf {
    if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir)
            .join("Tezgah").join("AktarilanProjeler")
    } else {
        env::var_os("XDG_CACHE_HOME").map(PathBuf::from)
            .or_else(||env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
            .unwrap_or_else(env::temp_dir).join("tezgah").join("imports")
    }
}

fn checked_name(raw: &str) -> Result<(PathBuf, String), String> {
    if raw.starts_with('/') || raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err("ZIP içinde güvenli olmayan bir dosya yolu var.".to_string());
    }
    let clean = raw.strip_suffix('/').unwrap_or(raw);
    let mut path = PathBuf::new();
    let mut keys = Vec::new();
    for x in clean.split('/') {
        let stem = x.split('.').next().unwrap_or_default().to_ascii_uppercase();
        let reserved = ["CON","PRN","AUX","NUL","CONIN$","CONOUT$"].contains(&stem.as_str())
          || ((stem.starts_with("COM")||stem.starts_with("LPT")) && (stem.len()==4) && stem.as_bytes()[3].is_ascii_digit());
        if x.is_empty() || x=="." || x==".." || x.starts_with(' ') || x.ends_with([' ','.']) || reserved
          || x.chars().any(|c| c.is_control() || matches!(c,'<'|'>'|'"'|'|'|'?'|'*'|'\u{2079}'|'\u{00b9}'|'\u{00b2}'|'\u{00b3}'))
          || x.encode_utf16().count()>160
        {
            return Err(format!("ZIP içinde geçersiz dosya adı: {clean}"));
        }
        path.push(x);
        keys.push(x.to_lowercase());
    }
    if keys.len()>28 || clean.encode_utf16().count()>235 {
        return Err("ZIP içindeki yol çok uzun.".into());
    }
    Ok((path, keys.join("/")))
}

fn project_subdir(mut p: PathBuf) -> PathBuf {
    const MARKERS: &[&str] = &["tezgah.json","Cargo.toml","Cargo.lock","package.json","CMakeLists.txt",
        "pyproject.toml","main.py","app.py","gradlew","gradlew.bat","settings.gradle","settings.gradle.kts"];
    for _ in 0..4 {
        if MARKERS.iter().any(|n|p.join(n).is_file()) { return p; }
        let Ok(iter)=fs::read_dir(&p) else { return p };
        let mut dir=None;
        for e in iter.flatten() {
            let name=e.file_name();
            if name=="__MACOSX" || name==".DS_Store" { continue; }
            if !e.file_type().map(|t|t.is_dir()).unwrap_or(false) || dir.is_some() { return p; }
            dir=Some(e.path());
        }
        match dir { Some(d)=>p=d,None=>return p }
    }
    p
}

fn extract(src:&Path,dest:&Path)->Result<PathBuf,String> {
    let input=fs::File::open(src).map_err(|e|err("ZIP açılamadı",e))?;
    if input.metadata().map_err(|e|err("ZIP boyutu okunamadı",e))?.len()>MAX_ARCHIVE {
        return Err("ZIP dosyası 512 MiB sınırını aşıyor.".into());
    }
    let mut z=zip::ZipArchive::new(input).map_err(|e|err("ZIP okunamadı",e))?;
    if z.is_empty() || z.len()>MAX_ENTRIES {return Err("ZIP boş veya 20.000 dosya sınırını aşıyor.".into());}
    let mut keys=HashSet::new();
    let mut total=0u64;
    for i in 0..z.len() {
        let mut entry=z.by_index(i).map_err(|e|err("ZIP girdisi okunamadı",e))?;
        if let Some(mode)=entry.unix_mode() {
            if !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000) {
                return Err("ZIP içindeki bağlantı ve özel dosyalar kabul edilmiyor.".into());
            }
        }
        let raw_name=std::str::from_utf8(entry.name_raw()).map_err(|_|"ZIP içindeki dosya adları UTF-8 olmalı.".to_string())?;
        let (name,key)=checked_name(raw_name)?;
        if !keys.insert(key) { return Err("ZIP içinde aynı yolu kullanan birden fazla giriş var.".into()); }
        if entry.size()>MAX_FILE || total.saturating_add(entry.size())>MAX_ARCHIVE {
            return Err("ZIP açıldığında boyut sınırını aşıyor.".into());
        }
        let dst=dest.join(name);
        if entry.is_dir() {
            fs::create_dir_all(&dst).map_err(|e|err("ZIP klasörü oluşturulamadı",e))?;
            continue
        }
        fs::create_dir_all(dst.parent().expect("validated relative path")).map_err(|e|err("ZIP üst klasörü oluşturulamadı",e))?;
        let mut f=fs::OpenOptions::new().write(true).create_new(true).open(&dst)
            .map_err(|e|err("ZIP girdi dosyası oluşturulamadı",e))?;
        let declared=entry.size();
        let n=std::io::copy(&mut (&mut entry).take(declared+1),&mut f).map_err(|e|err("ZIP girdisi bozuk",e))?;
        if n!=declared {return Err("ZIP girdisindeki uzunluk uyuşmuyor.".into());}
        f.flush().map_err(|e|err("ZIP çıktı dosyası tamamlanamadı",e))?;
        total+=n;
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            if entry.unix_mode().unwrap_or(0)&0o100!=0 {
                fs::set_permissions(dst,fs::Permissions::from_mode(0o755)).map_err(|e|err("Çalıştırma izni yazılamadı",e))?;
            }
        }
    }
    Ok(project_subdir(dest.to_owned()))
}

pub fn resolve_project(path:&Path)->Result<PathBuf,String> {
    if path.is_dir() {
      return path.canonicalize().map_err(|e|err("Proje klasörü açılamadı",e));
    }
    if !path.is_file() || !path.extension().and_then(|s|s.to_str()).is_some_and(|s|s.eq_ignore_ascii_case("zip")) {
      return Err("Mevcut bir kaynak klasörü veya .zip dosyası seçin.".into());
    }
    let base=root();
    fs::create_dir_all(&base).map_err(|e|err("Aktarım klasörü oluşturulamadı",e))?;
    let id=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let dest=base.join(format!("{id:x}-{}-{}",std::process::id(),SEQ.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir(&dest).map_err(|e|err("Bu ZIP için çalışma klasörü açılamadı",e))?;
    match extract(path,&dest) {
        Ok(p)=>p.canonicalize().map_err(|e|err("Aktarılan proje açılamadı",e)),
        Err(e)=> {let _=fs::remove_dir_all(&dest);Err(e)}
    }
}
#[cfg(test)]
mod tests {
    use super::checked_name;
    #[test]
    fn archive_strict_paths() {
        for s in ["/foo","../x","x/../../out","D:/a","x\\abc","x//abc","abc/PRN.txt","a/NUL","a/a:ads","a/xyz.","a/...", "./baz"] {
            assert!(checked_name(s).is_err(),"{s}");
        }
        assert_eq!(checked_name("Proje/src/Örnek.py").unwrap().1,"proje/src/örnek.py");
    }
}
