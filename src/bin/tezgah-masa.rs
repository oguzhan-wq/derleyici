#![cfg_attr(windows, windows_subsystem = "windows")]
// Tezgâh's desktop process owns the UI. The sibling CLI is authoritative for
// project validation and build execution. No action is triggered by a drop.
#[cfg(not(windows))]
fn main() {
    eprintln!("Bu masaüstü uygulaması Windows içindir. Komut satırı: tezgah --help");
}
#[cfg(windows)]
fn main() {
    unsafe { gui::run() }
}

#[cfg(any(windows, test))]
mod runner {
    use std::{
        ffi::OsString,
        io::{BufRead, BufReader, Read},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::mpsc::SyncSender,
        thread,
    };

    pub const PROFILES: [&str; 6] = ["auto", "rust", "python", "node", "android", "custom"];
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Job {
        Plan,
        Build,
        Doctor,
    }
    pub enum Event {
        Output(String),
        Done(Result<(), String>),
    }
    pub fn arguments(
        job: Job,
        path: &Path,
        profile: usize,
        trust: bool,
    ) -> Result<Vec<OsString>, String> {
        if job == Job::Doctor {
            return Ok(vec!["doctor".into()]);
        }
        if job == Job::Build && !trust {
            return Err("Derleme için proje onayı gerekli.".into());
        }
        if path.as_os_str().is_empty() {
            return Err("Önce kaynak seçin.".into());
        }
        let p = *PROFILES.get(profile).ok_or("Geçersiz profil.")?;
        let mut a: Vec<OsString> = vec![
            if job == Job::Build { "build" } else { "plan" }.into(),
            "--project".into(),
            path.as_os_str().to_owned(),
            "--profile".into(),
            p.into(),
        ];
        if job == Job::Build {
            a.push("--trusted".into())
        }
        Ok(a)
    }
    fn stream(input: impl Read, tx: SyncSender<Event>) -> std::io::Result<()> {
        let mut reader = BufReader::new(input);
        // Bound each chunk even for a tool writing a very long unbroken line.
        let mut bytes = Vec::with_capacity(1024);
        loop {
            bytes.clear();
            if std::io::Read::by_ref(&mut reader)
                .take(32 * 1024)
                .read_until(b'\n', &mut bytes)?
                == 0
            {
                return Ok(());
            }
            let s = String::from_utf8_lossy(&bytes)
                .trim_end_matches(['\r', '\n'])
                .replace('\0', "�")
                .replace('\r', "\r\n");
            if tx.send(Event::Output(s)).is_err() {
                return Ok(());
            }
        }
    }
    pub fn execute(exe: PathBuf, args: Vec<OsString>, tx: SyncSender<Event>) -> Result<(), String> {
        let mut cmd = Command::new(&exe);
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut c = cmd
            .spawn()
            .map_err(|e| format!("{} başlatılamadı: {e}. Kurulumu denetleyin.", exe.display()))?;
        let stdout = c.stdout.take().ok_or("Standart çıktı yok.")?;
        let stderr = c.stderr.take().ok_or("Hata çıkışı yok.")?;
        let tx2 = tx.clone();
        let bg = thread::spawn(move || stream(stderr, tx2));
        let out = stream(stdout, tx);
        let status = c.wait().map_err(|e| format!("İşlem beklenemedi: {e}"))?;
        let err = bg
            .join()
            .map_err(|_| "Günlük okuma iş parçacığı sonlandı.")?;
        out.and(err).map_err(|e| format!("Günlük okunamadı: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("İşlem başarısız ({status}). Ayrıntılar yukarıda."))
        }
    }
}

#[cfg(windows)]
#[allow(non_snake_case)]
mod gui {
    use super::runner::*;
    use std::{
        cell::{Cell, RefCell},
        ffi::c_void,
        mem::zeroed,
        ptr::{null, null_mut},
        sync::mpsc::{self, Receiver, TryRecvError},
        thread,
        time::Instant,
    };
    type H = isize;
    type P = *const u16;
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Rect {
        l: i32,
        t: i32,
        r: i32,
        b: i32,
    }
    #[repr(C)]
    struct Wc {
        style: u32,
        proc: unsafe extern "system" fn(H, u32, usize, H) -> H,
        ce: i32,
        we: i32,
        instance: H,
        icon: H,
        cursor: H,
        background: H,
        menu: P,
        name: P,
    }
    #[repr(C)]
    struct Msg {
        h: H,
        m: u32,
        w: usize,
        l: H,
        time: u32,
        x: i32,
        y: i32,
        priv_: u32,
    }
    #[repr(C)]
    struct Paint {
        dc: H,
        erase: i32,
        r: Rect,
        restore: i32,
        inc: i32,
        reserved: [u8; 32],
    }
    #[repr(C)]
    struct Item {
        kind: u32,
        id: u32,
        item_id: u32,
        action: u32,
        state: u32,
        control: H,
        dc: H,
        r: Rect,
        data: usize,
    }
    #[repr(C)]
    struct Browse {
        owner: H,
        root: H,
        display: *mut u16,
        title: P,
        flags: u32,
        callback: H,
        data: H,
        image: i32,
    }
    #[repr(C)]
    struct Open {
        size: u32,
        owner: H,
        instance: H,
        filter: P,
        custom: *mut u16,
        custom_max: u32,
        index: u32,
        file: *mut u16,
        max: u32,
        filetitle: *mut u16,
        title_max: u32,
        dir: P,
        title: P,
        flags: u32,
        offset: u16,
        extension: u16,
        defext: P,
        data: H,
        hook: H,
        template: P,
        reserved: H,
        dwreserved: u32,
        flagsex: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(c: *const Wc) -> u16;
        fn CreateWindowExW(
            ex: u32,
            class: P,
            title: P,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: H,
            menu: H,
            instance: H,
            param: *mut c_void,
        ) -> H;
        fn ShowWindow(h: H, s: i32) -> i32;
        fn UpdateWindow(h: H) -> i32;
        fn GetMessageW(m: *mut Msg, h: H, f: u32, t: u32) -> i32;
        fn TranslateMessage(m: *const Msg) -> i32;
        fn DispatchMessageW(m: *const Msg) -> H;
        fn IsDialogMessageW(h: H, m: *mut Msg) -> i32;
        fn DefWindowProcW(h: H, m: u32, w: usize, l: H) -> H;
        fn PostQuitMessage(code: i32);
        fn LoadCursorW(h: H, id: P) -> H;
        fn LoadIconW(h: H, id: P) -> H;
        fn GetDlgItem(h: H, id: i32) -> H;
        fn GetClientRect(h: H, r: *mut Rect) -> i32;
        fn MoveWindow(h: H, x: i32, y: i32, w: i32, b: i32, redraw: i32) -> i32;
        fn SetWindowTextW(h: H, t: P) -> i32;
        fn GetWindowTextLengthW(h: H) -> i32;
        fn GetWindowTextW(h: H, b: *mut u16, n: i32) -> i32;
        fn SetFocus(h: H) -> H;
        fn EnableWindow(h: H, v: i32) -> i32;
        fn SetTimer(h: H, id: usize, t: u32, cb: H) -> usize;
        fn KillTimer(h: H, id: usize) -> i32;
        fn SendMessageW(h: H, msg: u32, w: usize, l: H) -> H;
        fn MessageBoxW(h: H, text: P, caption: P, flags: u32) -> i32;
        fn BeginPaint(h: H, p: *mut Paint) -> H;
        fn EndPaint(h: H, p: *const Paint) -> i32;
        fn DrawTextW(dc: H, text: P, n: i32, r: *mut Rect, style: u32) -> i32;
        fn DrawFocusRect(dc: H, r: *const Rect) -> i32;
        fn FillRect(dc: H, r: *const Rect, b: H) -> i32;
        fn InvalidateRect(h: H, r: *const Rect, erase: i32) -> i32;
        fn FrameRect(dc: H, r: *const Rect, b: H) -> i32;
        fn SetProcessDPIAware() -> i32;
        fn GetDC(h: H) -> H;
        fn ReleaseDC(h: H, d: H) -> i32;
        fn AdjustWindowRect(r: *mut Rect, style: u32, menu: i32) -> i32;
        fn SystemParametersInfoW(action: u32, n: u32, data: *mut Rect, flags: u32) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(c: u32) -> H;
        fn DeleteObject(h: H) -> i32;
        fn SetBkMode(dc: H, m: i32) -> i32;
        fn SetTextColor(dc: H, c: u32) -> u32;
        fn SetBkColor(dc: H, c: u32) -> u32;
        fn SelectObject(dc: H, o: H) -> H;
        fn CreateFontW(
            height: i32,
            width: i32,
            esc: i32,
            ori: i32,
            weight: i32,
            italic: u32,
            under: u32,
            strike: u32,
            charset: u32,
            out: u32,
            clip: u32,
            quality: u32,
            family: u32,
            name: P,
        ) -> H;
        fn GetDeviceCaps(dc: H, i: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(s: P) -> H;
    }
    #[link(name = "shell32")]
    extern "system" {
        fn DragAcceptFiles(h: H, enabled: i32);
        fn DragQueryFileW(h: H, i: u32, p: *mut u16, len: u32) -> u32;
        fn DragFinish(h: H);
        fn SHBrowseForFolderW(info: *mut Browse) -> H;
        fn SHGetPathFromIDListW(item: H, out: *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn OleInitialize(r: H) -> i32;
        fn OleUninitialize();
        fn CoTaskMemFree(p: H);
    }
    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(f: *mut Open) -> i32;
    }

    const PATH: i32 = 101;
    const DIR: i32 = 102;
    const ARCHIVE: i32 = 103;
    const PROFILE: i32 = 104;
    const PLAN: i32 = 105;
    const BUILD: i32 = 106;
    const DOCTOR: i32 = 107;
    const LOG: i32 = 108;
    const INK: u32 = 0x292821;
    const MUTED: u32 = 0x696960;
    const TEAL: u32 = 0x655007;
    const PAPER: u32 = 0xf6f7f8;
    const WHITE: u32 = 0xffffff;
    const HAIR: u32 = 0xd5d8d8;
    const COPPER: u32 = 0x286ecb;
    const INVERSE: u32 = 0xeef6ee;
    const DARK: u32 = 0x282620;
    const BUTTONS: [i32; 7] = [PATH, DIR, ARCHIVE, PROFILE, PLAN, BUILD, DOCTOR];
    struct Running {
        channel: Receiver<Event>,
        start: Instant,
        job: Job,
        label: &'static str,
        seconds: u64,
    }
    thread_local! {
    static SCALE:Cell<i32>=const{Cell::new(96)};
    static FONTS:Cell<[H;5]>=const{Cell::new([0;5])};
    static BRUSH:Cell<[H;3]>=const{Cell::new([0;3])};
    static TASK:RefCell<Option<Running>>=const{RefCell::new(None)};
    static BUSY:Cell<bool>=const{Cell::new(false)};
    static STATUS:RefCell<String>=RefCell::new("Hazır".to_string());
    static FAILURE:Cell<bool>=const{Cell::new(false)};
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn dp(n: i32) -> i32 {
        (n * SCALE.with(|x| x.get()) + 48) / 96
    }
    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            l: x,
            t: y,
            r: x + w,
            b: y + h,
        }
    }
    fn busy() -> bool {
        BUSY.with(|b| b.get())
    }
    fn font(k: usize) -> H {
        FONTS.with(|f| f.get()[k])
    }
    unsafe fn set(h: H, t: &str) {
        SetWindowTextW(h, wide(t).as_ptr());
    }
    unsafe fn get(h: H) -> String {
        let mut out = vec![0u16; (GetWindowTextLengthW(h).max(0) + 1) as usize];
        let n = GetWindowTextW(h, out.as_mut_ptr(), out.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&out[..n])
    }
    unsafe fn control(h: H, cls: &str, id: i32, text: &str, style: u32, k: usize) -> H {
        let child = CreateWindowExW(
            0,
            wide(cls).as_ptr(),
            wide(text).as_ptr(),
            0x50010000 | style,
            0,
            0,
            10,
            10,
            h,
            id as H,
            GetModuleHandleW(null()),
            null_mut(),
        );
        if child != 0 {
            SendMessageW(child, 0x30, font(k) as usize, 1);
        }
        child
    }
    unsafe fn popup(h: H, msg: &str) {
        MessageBoxW(h, wide(msg).as_ptr(), wide("Tezgâh").as_ptr(), 0x30);
    }
    unsafe fn status(h: H, msg: String, bad: bool) {
        STATUS.with(|s| *s.borrow_mut() = msg);
        FAILURE.with(|x| x.set(bad));
        let mut r = Rect::default();
        GetClientRect(h, &mut r);
        r.t = dp(240);
        r.b = dp(292);
        InvalidateRect(h, &r, 0);
    }
    unsafe fn log(h: H, msg: &str) {
        let e = GetDlgItem(h, LOG);
        let mut n = GetWindowTextLengthW(e);
        if n > 140000 {
            SendMessageW(e, 0xb1, 0, 65000);
            SendMessageW(e, 0xc2, 0, wide("").as_ptr() as H);
            n = GetWindowTextLengthW(e);
        }
        SendMessageW(e, 0xb1, n as usize, n as H);
        SendMessageW(e, 0xc2, 0, wide(msg).as_ptr() as H);
        SendMessageW(e, 0xb7, 0, 0);
    }
    unsafe fn display_path(h: H, value: &str) {
        if busy() {
            return;
        }
        let e = GetDlgItem(h, PATH);
        set(e, value);
        SendMessageW(e, 0xb1, value.encode_utf16().count(), -1);
        status(h, "Kaynak seçildi".into(), false);
        SetFocus(GetDlgItem(h, PLAN));
    }
    unsafe fn on_drop(h: H, drop: H) {
        let count = DragQueryFileW(drop, 0xffffffff, null_mut(), 0);
        let path = if count == 1 {
            let sz = DragQueryFileW(drop, 0, null_mut(), 0);
            let mut b = vec![0u16; sz as usize + 1];
            let n = DragQueryFileW(drop, 0, b.as_mut_ptr(), sz + 1);
            String::from_utf16_lossy(&b[..n as usize])
        } else {
            String::new()
        };
        DragFinish(drop);
        if busy() {
            popup(h, "İşlem bitene kadar kaynak değiştirilemez.");
            return;
        }
        if path.is_empty() {
            popup(h, "Tek bir proje klasörü veya ZIP dosyası bırakın.");
            return;
        }
        display_path(h, &path);
    }
    unsafe fn folder(h: H) {
        let mut buf = [0u16; 260];
        let mut display = [0u16; 260];
        let title = wide("Proje kök klasörünü seçin");
        let mut info = Browse {
            owner: h,
            root: 0,
            display: display.as_mut_ptr(),
            title: title.as_ptr(),
            flags: 0x51,
            callback: 0,
            data: 0,
            image: 0,
        };
        let pid = SHBrowseForFolderW(&mut info);
        if pid != 0 {
            let ok = SHGetPathFromIDListW(pid, buf.as_mut_ptr());
            CoTaskMemFree(pid);
            if ok != 0 {
                display_path(
                    h,
                    &String::from_utf16_lossy(
                        &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
                    ),
                )
            } else {
                popup(h, "Klasör okunamadı. Yolu doğrudan metin alanına girin.")
            }
        }
    }
    unsafe fn archive(h: H) {
        let mut buf = vec![0u16; 32768];
        let filter = wide("ZIP dosyaları (*.zip)\0*.zip\0");
        let title = wide("Kaynak arşivi seçin");
        let mut of: Open = zeroed();
        of.size = std::mem::size_of::<Open>() as u32;
        of.owner = h;
        of.file = buf.as_mut_ptr();
        of.max = buf.len() as u32;
        of.filter = filter.as_ptr();
        of.title = title.as_ptr();
        of.index = 1;
        of.flags = 0x0008180c;
        if GetOpenFileNameW(&mut of) != 0 {
            display_path(
                h,
                &String::from_utf16_lossy(
                    &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
                ),
            )
        }
    }
    unsafe fn begin(h: H, job: Job) {
        if busy() {
            return;
        }
        let raw = get(GetDlgItem(h, PATH));
        let selected = raw.trim().trim_matches('"');
        if job != Job::Doctor && selected.is_empty() {
            popup(h, "Önce bir klasör veya ZIP seçin.");
            SetFocus(GetDlgItem(h, PATH));
            return;
        }
        let profile = SendMessageW(GetDlgItem(h, PROFILE), 0x147, 0, 0) as usize;
        let trusted = if job == Job::Build {
            let q=format!("Proje betikleri Windows hesabınızla kod çalıştırabilir ve internetten bağımlılık indirebilir.\n\nKaynak: {selected}\n\nKaynağa güveniyor ve derlemeyi başlatmak istiyor musunuz?");
            if MessageBoxW(
                h,
                wide(&q).as_ptr(),
                wide("Tezgâh  •  Derlemeyi onayla").as_ptr(),
                0x134,
            ) != 6
            {
                return;
            }
            true
        } else {
            false
        };
        let args = match arguments(job, std::path::Path::new(selected), profile, trusted) {
            Ok(v) => v,
            Err(e) => {
                popup(h, &e);
                return;
            }
        };
        let exe = match std::env::current_exe() {
            Ok(v) => v.with_file_name("tezgah.exe"),
            Err(_) => {
                popup(h, "Kurulum klasörü bulunamadı.");
                return;
            }
        };
        if !exe.is_file() {
            popup(h,"tezgah.exe bulunamadı. Masaüstü uygulamasıyla komut satırı aracı aynı klasörde olmalı.");
            return;
        }
        let (tx, rx) = mpsc::sync_channel(128);
        let name = match job {
            Job::Build => "Derleniyor",
            Job::Plan => "Proje inceleniyor",
            Job::Doctor => "Araçlar denetleniyor",
        };
        if SetTimer(h, 1, 80, 0) == 0 {
            popup(h, "İşlem zamanlayıcısı başlatılamadı.");
            return;
        }
        BUSY.with(|v| v.set(true));
        TASK.with(|v| {
            *v.borrow_mut() = Some(Running {
                channel: rx,
                start: Instant::now(),
                job,
                label: name,
                seconds: 0,
            })
        });
        for id in BUTTONS {
            EnableWindow(GetDlgItem(h, id), 0);
        }
        status(h, name.to_owned(), false);
        set(GetDlgItem(h, LOG), &format!("{name}…\r\n"));
        let _ = thread::Builder::new()
            .name("tezgah-cikti".into())
            .spawn(move || {
                let result = execute(exe, args, tx.clone());
                let _ = tx.send(Event::Done(result));
            });
    }
    unsafe fn tick(h: H) {
        let mut chunk = String::new();
        let mut done = None;
        let mut elapsed = None;
        TASK.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(job) = slot.as_mut() {
                let seconds = job.start.elapsed().as_secs();
                if seconds != job.seconds {
                    job.seconds = seconds;
                    elapsed = Some(format!(
                        "{}   /   {:02}:{:02}",
                        job.label,
                        seconds / 60,
                        seconds % 60
                    ));
                }
                for _ in 0..80 {
                    let result = match job.channel.try_recv() {
                        Err(TryRecvError::Empty) => break,
                        Ok(Event::Output(line)) => {
                            chunk.push_str(&line);
                            chunk.push_str("\r\n");
                            if chunk.len() > 49152 {
                                break;
                            }
                            continue;
                        }
                        Ok(Event::Done(v)) => v,
                        Err(TryRecvError::Disconnected) => {
                            Err("Çalışan süreçten sonuç alınamadı.".into())
                        }
                    };
                    done = Some((result, job.start.elapsed().as_secs_f32(), job.job));
                    break;
                }
            }
        });
        if !chunk.is_empty() {
            log(h, &chunk)
        }
        if let Some(msg) = elapsed {
            status(h, msg, false)
        }
        if let Some((res, sec, job)) = done {
            KillTimer(h, 1);
            TASK.with(|v| *v.borrow_mut() = None);
            BUSY.with(|v| v.set(false));
            for id in BUTTONS {
                EnableWindow(GetDlgItem(h, id), 1);
            }
            let bad = res.is_err();
            let name = match res {
                Ok(()) => match job {
                    Job::Build => "Derleme tamamlandı",
                    Job::Plan => "Plan hazır",
                    Job::Doctor => "Denetim tamamlandı",
                },
                Err(e) => {
                    log(h, &format!("\r\n{e}\r\n"));
                    "İşlem başarısız"
                }
            };
            status(h, format!("{name}   /   {sec:.2} sn"), bad);
            SetFocus(GetDlgItem(h, PLAN));
        }
    }
    unsafe fn box_fill(dc: H, r: Rect, c: u32) {
        let b = CreateSolidBrush(c);
        FillRect(dc, &r, b);
        DeleteObject(b);
    }
    unsafe fn border(dc: H, r: Rect, c: u32) {
        let b = CreateSolidBrush(c);
        FrameRect(dc, &r, b);
        DeleteObject(b);
    }
    unsafe fn text(dc: H, k: usize, c: u32, mut r: Rect, t: &str, align: u32) {
        let old = SelectObject(dc, font(k));
        SetBkMode(dc, 1);
        SetTextColor(dc, c);
        DrawTextW(
            dc,
            wide(t).as_ptr(),
            -1,
            &mut r,
            align | 0x24 | 0x800 | 0x8000,
        );
        SelectObject(dc, old);
    }
    unsafe fn draw_button(it: &Item) {
        let w = it.r.r - it.r.l;
        let h = it.r.b - it.r.t;
        let pressed = it.state & 1 != 0;
        let off = it.state & 4 != 0;
        let prime = it.id == BUILD as u32;
        let color = if off {
            0xeaecec
        } else if prime {
            if pressed {
                0x463b03
            } else {
                TEAL
            }
        } else if pressed {
            0xe1e7e3
        } else {
            WHITE
        };
        box_fill(it.dc, it.r, color);
        if !prime || off {
            border(it.dc, it.r, HAIR);
        }
        let mut label = get(it.control);
        label.retain(|x| x != '&');
        text(
            it.dc,
            1,
            if off {
                MUTED
            } else if prime {
                WHITE
            } else {
                INK
            },
            rect(dp(3), if pressed { dp(1) } else { 0 }, w - dp(6), h),
            &label,
            1,
        );
        if it.state & 0x10 != 0 && it.state & 0x200 == 0 {
            DrawFocusRect(it.dc, &rect(dp(3), dp(3), w - dp(6), h - dp(6)));
        }
    }
    unsafe fn layout(h: H) {
        let mut rc = Rect::default();
        GetClientRect(h, &mut rc);
        let w = rc.r;
        let b = rc.b;
        let place = |id: i32, x: i32, y: i32, width: i32, height: i32| {
            MoveWindow(GetDlgItem(h, id), x, dp(y), width.max(1), height.max(1), 1);
        };
        place(DOCTOR, w - dp(164), 24, dp(136), dp(34));
        place(PATH, dp(57), 137, w - dp(333), dp(25));
        place(DIR, w - dp(260), 132, dp(98), dp(35));
        place(ARCHIVE, w - dp(155), 132, dp(107), dp(35));
        place(PROFILE, dp(29), 216, (w - dp(337)).min(dp(334)), dp(245));
        place(PLAN, w - dp(283), 211, dp(107), dp(39));
        place(BUILD, w - dp(165), 211, dp(137), dp(39));
        place(LOG, dp(43), 304, w - dp(86), b - dp(364));
        InvalidateRect(h, null(), 0);
    }
    unsafe fn paint(h: H) {
        let mut p: Paint = zeroed();
        let dc = BeginPaint(h, &mut p);
        let mut rc = Rect::default();
        GetClientRect(h, &mut rc);
        let w = rc.r;
        let b = rc.b;
        box_fill(dc, rc, PAPER);
        for i in 0..3 {
            box_fill(
                dc,
                rect(dp(28 + 9 * i), dp(28 + 5 * i), dp(7), dp(26 - 5 * i)),
                if i == 2 { COPPER } else { TEAL },
            );
        }
        text(
            dc,
            2,
            INK,
            rect(dp(63), dp(17), dp(134), dp(44)),
            "Tezgâh",
            0,
        );
        box_fill(dc, rect(dp(185), dp(30), 1, dp(22)), HAIR);
        text(
            dc,
            0,
            MUTED,
            rect(dp(201), dp(25), w - dp(383), dp(31)),
            "Derleme ve paketleme",
            0,
        );
        let drop = rect(dp(28), dp(79), w - dp(56), dp(107));
        box_fill(dc, drop, WHITE);
        border(dc, drop, HAIR);
        box_fill(dc, rect(dp(28), dp(79), dp(4), dp(107)), TEAL);
        text(
            dc,
            1,
            INK,
            rect(dp(50), dp(87), w - dp(99), dp(34)),
            "Proje klasörünü veya ZIP dosyasını buraya sürükleyin",
            0,
        );
        border(dc, rect(dp(48), dp(132), w - dp(320), dp(35)), HAIR);
        text(
            dc,
            4,
            MUTED,
            rect(dp(29), dp(189), dp(320), dp(23)),
            "HEDEF PROFİLİ",
            0,
        );
        text(
            dc,
            4,
            MUTED,
            rect(dp(28), dp(259), dp(175), dp(30)),
            "İŞLEM GÜNLÜĞÜ",
            0,
        );
        let col = if FAILURE.with(|x| x.get()) {
            0x2f349c
        } else if busy() {
            0x225ca3
        } else {
            TEAL
        };
        STATUS.with(|s| {
            text(
                dc,
                1,
                col,
                rect(dp(190), dp(259), w - dp(218), dp(30)),
                s.borrow().as_str(),
                2,
            )
        });
        box_fill(
            dc,
            rect(dp(28), dp(292), w - dp(56), (b - dp(340)).max(1)),
            DARK,
        );
        text(
            dc,
            0,
            MUTED,
            rect(dp(29), b - dp(45), w - dp(58), dp(37)),
            "Derleme proje kodunu çalıştırabilir. Yalnızca güvendiğiniz kaynakları onaylayın.",
            0,
        );
        EndPaint(h, &p);
    }
    unsafe extern "system" fn wnd(h: H, m: u32, w: usize, l: H) -> H {
        match m {
            1 => {
                let e = control(h, "EDIT", PATH, "", 0x80, 0);
                SendMessageW(e, 0xc5, 32767, 0);
                SendMessageW(e, 0x1501, 0, wide("Klasör veya arşiv yolu").as_ptr() as H);
                control(h, "BUTTON", DIR, "&Klasör seç", 0xb, 1);
                control(h, "BUTTON", ARCHIVE, "&ZIP seç", 0xb, 1);
                let combo = control(h, "COMBOBOX", PROFILE, "", 0x203, 0);
                for p in [
                    "Otomatik algıla",
                    "Rust  /  Cargo",
                    "Python  /  PyInstaller",
                    "Node.js  /  SEA",
                    "Android  /  APK",
                    "Özel  /  tezgah.json",
                ] {
                    SendMessageW(combo, 0x143, 0, wide(p).as_ptr() as H);
                }
                SendMessageW(combo, 0x151, usize::MAX, dp(26) as H);
                SendMessageW(combo, 0x14e, 0, 0);
                control(h, "BUTTON", PLAN, "&Planı gör", 0xb, 1);
                control(h, "BUTTON", BUILD, "&Derle", 0xb, 1);
                control(h, "BUTTON", DOCTOR, "&Araçları denetle", 0xb, 1);
                let out=control(h,"EDIT",LOG,"Bir klasör veya ZIP seçin, ardından Derle’ye basın.\r\nÖnce komutları incelemek için Planı gör’ü seçin.",0x00200844,3);
                SendMessageW(out, 0xc5, 400000, 0);
                if BUTTONS.iter().any(|id| GetDlgItem(h, *id) == 0) || out == 0 {
                    return -1;
                }
                DragAcceptFiles(h, 1);
                layout(h);
                0
            }
            5 => {
                if w != 1 {
                    layout(h)
                }
                0
            }
            0x24 => {
                // MINMAXINFO's fourth POINT
                let a = l as *mut i32;
                *a.add(6) = dp(676);
                *a.add(7) = dp(510);
                0
            }
            0x14 => 1,
            0xf => {
                paint(h);
                0
            }
            0x2b => {
                if l != 0 {
                    draw_button(&*(l as *const Item));
                    1
                } else {
                    0
                }
            }
            0x133 | 0x138 => {
                let log = l == GetDlgItem(h, LOG);
                let bg = if log { DARK } else { WHITE };
                SetBkColor(w as H, bg);
                SetTextColor(w as H, if log { INVERSE } else { INK });
                BRUSH.with(|b| b.get()[if log { 2 } else { 1 }])
            }
            0x233 => {
                on_drop(h, w as H);
                0
            }
            0x111 => {
                let id = (w & 0xffff) as i32;
                if w >> 16 == 0 && !busy() {
                    match id {
                        DIR => folder(h),
                        ARCHIVE => archive(h),
                        DOCTOR => begin(h, Job::Doctor),
                        PLAN => begin(h, Job::Plan),
                        BUILD => begin(h, Job::Build),
                        _ => (),
                    }
                } else if !busy()
                    && (id == PATH && (w >> 16) == 0x300 || id == PROFILE && (w >> 16) == 1)
                {
                    set(
                        GetDlgItem(h, LOG),
                        "Seçim değişti. Yeni planı görmek için Planı gör düğmesine basın.",
                    );
                    status(h, "Hazır".into(), false);
                }
                0
            }
            0x113 => {
                if w == 1 {
                    tick(h)
                }
                0
            }
            0x10 if busy() => {
                popup(h, "İşlem sürüyor. Çıkmadan önce bitmesini bekleyin.");
                0
            }
            2 => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
    pub unsafe fn run() {
        SetProcessDPIAware();
        let ole = OleInitialize(0) >= 0;
        let dc = GetDC(0);
        if dc != 0 {
            let dpi = GetDeviceCaps(dc, 90);
            if dpi >= 72 {
                SCALE.with(|x| x.set(dpi))
            }
            ReleaseDC(0, dc);
        }
        let mk = |family: &str, height: i32, weight: i32| {
            CreateFontW(
                -dp(height),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide(family).as_ptr(),
            )
        };
        FONTS.with(|f| {
            f.set([
                mk("Segoe UI", 16, 400),
                mk("Segoe UI", 16, 600),
                mk("Segoe UI", 30, 700),
                mk("Consolas", 16, 400),
                mk("Segoe UI", 13, 600),
            ])
        });
        BRUSH.with(|b| {
            b.set([
                CreateSolidBrush(PAPER),
                CreateSolidBrush(WHITE),
                CreateSolidBrush(DARK),
            ])
        });
        let instance = GetModuleHandleW(null());
        let name = wide("TezgahNative01");
        let mut app_icon = LoadIconW(instance, 1usize as P);
        if app_icon == 0 {
            app_icon = LoadIconW(0, 32512usize as P)
        }
        let class = Wc {
            style: 3,
            proc: wnd,
            ce: 0,
            we: 0,
            instance,
            icon: app_icon,
            cursor: LoadCursorW(0, 32512usize as P),
            background: BRUSH.with(|b| b.get()[0]),
            menu: null(),
            name: name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            popup(0, "Pencere sınıfı kaydedilemedi.");
            return;
        }
        let style = 0x02cf0000;
        let mut bounds = rect(0, 0, dp(868), dp(614));
        AdjustWindowRect(&mut bounds, style, 0);
        let mut work = Rect::default();
        if SystemParametersInfoW(48, 0, &mut work, 0) == 0 {
            work = rect(0, 0, dp(1100), dp(760));
        }
        let ww = (bounds.r - bounds.l).min(work.r - work.l);
        let hh = (bounds.b - bounds.t).min(work.b - work.t);
        let h = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("Tezgâh  |  Derleme ve paketleme").as_ptr(),
            style,
            work.l + (work.r - work.l - ww) / 2,
            work.t + (work.b - work.t - hh) / 2,
            ww,
            hh,
            0,
            0,
            instance,
            null_mut(),
        );
        if h == 0 {
            popup(0, "Masaüstü penceresi oluşturulamadı.");
            return;
        }
        ShowWindow(h, 5);
        UpdateWindow(h);
        SetFocus(GetDlgItem(h, PATH));
        let mut msg: Msg = zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            if IsDialogMessageW(h, &mut msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for f in FONTS.with(|v| v.get()) {
            DeleteObject(f);
        }
        for b in BRUSH.with(|v| v.get()) {
            DeleteObject(b);
        }
        if ole {
            OleUninitialize();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::runner::*;
    use std::{path::Path, sync::mpsc::sync_channel};
    #[test]
    fn trust_only_for_confirmed_build() {
        let dir = Path::new("D:\\Mavi Proje\\Ödev & iş.zip");
        assert!(arguments(Job::Build, dir, 0, false).is_err());
        assert!(arguments(Job::Plan, dir, 100, false).is_err());
        for p in 0..PROFILES.len() {
            let a = arguments(Job::Build, dir, p, true).unwrap();
            assert_eq!(a[2], dir.as_os_str());
            assert_eq!(a[4], PROFILES[p]);
            assert_eq!(a[5], "--trusted");
            assert!(!arguments(Job::Plan, dir, p, false)
                .unwrap()
                .iter()
                .any(|s| s == "--trusted"));
        }
        assert_eq!(
            arguments(Job::Doctor, Path::new(""), 0, false)
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn missing_cli_reports_failure() {
        let (tx, _rx) = sync_channel(4);
        assert!(execute(
            "definitely-not-an-installed-program-314159".into(),
            vec![],
            tx
        )
        .is_err());
    }
    #[cfg(unix)]
    #[test]
    fn literal_argument_and_exit_code() {
        let (tx, rx) = sync_channel(8);
        let marker = "A & $HOME | weird Turkish üĞ.zip";
        execute(
            "/usr/bin/printf".into(),
            vec!["%s".into(), marker.into()],
            tx.clone(),
        )
        .unwrap();
        match rx.recv().unwrap() {
            Event::Output(s) => assert_eq!(s, marker),
            _ => panic!(),
        }
        let result = execute("/usr/bin/false".into(), vec![], tx);
        assert!(matches!(Event::Done(result), Event::Done(Err(_))));
    }
}
