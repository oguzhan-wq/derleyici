"""Assert installed Win32 controls and that two Plan actions reach the actual CLI."""
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

if os.name != "nt" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
    raise SystemExit("Use only on a disposable hosted Windows runner.")

u = c.WinDLL("user32", use_last_error=True)
ptr = c.c_size_t
s_ptr = c.c_ssize_t
CALLBACK = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)


def bind(name, result, *args):
    f = getattr(u, name)
    f.restype = result
    f.argtypes = args
    return f


enum = bind("EnumWindows", w.BOOL, CALLBACK, w.LPARAM)
window_pid = bind("GetWindowThreadProcessId", w.DWORD, w.HWND, c.POINTER(w.DWORD))
window_class = bind("GetClassNameW", c.c_int, w.HWND, w.LPWSTR, c.c_int)
get_item = bind("GetDlgItem", w.HWND, w.HWND, c.c_int)
visible = bind("IsWindowVisible", w.BOOL, w.HWND)
enabled = bind("IsWindowEnabled", w.BOOL, w.HWND)
message = bind("SendMessageTimeoutW", s_ptr, w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT, c.POINTER(ptr))
post = bind("PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)


def find_window(pid):
    found = []

    @CALLBACK
    def each(hwnd, _):
        receiver = w.DWORD()
        window_pid(hwnd, c.byref(receiver))
        if receiver.value == pid:
            cls = c.create_unicode_buffer(64)
            window_class(hwnd, cls, len(cls))
            if cls.value == "TezgahNative01" and visible(hwnd):
                found.append(hwnd)
        return True

    enum(each, 0)
    return found[0] if len(found) == 1 else None


def send(hwnd, msg, wp=0, lp=0):
    result = ptr()
    if not message(hwnd, msg, wp, lp, 2, 1000, c.byref(result)):
        raise OSError(f"Window message timed out: {msg:#x}")
    return result.value


def text(hwnd):
    length = min(int(send(hwnd, 0x000E)), 16000)
    buffer = c.create_unicode_buffer(length + 1)
    send(hwnd, 0x000D, len(buffer), c.addressof(buffer))
    return buffer.value


def after(action, get_condition, timeout=8):
    action()
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = get_condition()
        if result:
            return result
        time.sleep(.1)
    raise RuntimeError("No expected GUI transition before timeout")


def main():
    executable = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="tezgah-gui-fixture-") as tmp:
        p = Path(tmp)
        (p / "Cargo.toml").write_text('[package]\nname="guiplan"\nversion="0.1.0"\n', encoding="utf-8")
        child = subprocess.Popen([str(executable)])
        hwnd = None
        try:
            hwnd = after(lambda: None, lambda: find_window(child.pid))
            paths, plan, cancel, mode, log = [get_item(hwnd, id) for id in (101, 105, 117, 119, 108)]
            assert all((paths, plan, cancel, mode, log)), "Missing expected native controls"
            assert not enabled(cancel), "Cancel must not be enabled before a build"
            path_text = c.create_unicode_buffer(str(p))
            send(paths, 0x000C, 0, c.addressof(path_text))
            send(mode, 0x014E, 0)  # CB_SETCURSEL: Standard
            after(lambda: send(hwnd, 0x0111, 105, plan), lambda: "--release" in text(log) and "Plan hazır" in text(log) and enabled(plan), 15)
            send(mode, 0x014E, 1)  # CB_SETCURSEL: Quick
            send(hwnd, 0x0111, (1 << 16) | 119, mode)  # CBN_SELCHANGE
            logs = after(lambda: send(hwnd, 0x0111, 105, plan),
                         lambda: (text(log) if "Derleme türü: Hızlı" in text(log) and "Plan hazır" in text(log) and "--release" not in text(log) and enabled(plan) else None), 15)
            assert "cargo" in logs.lower(), logs
            assert not (p / "target").exists(), "Planning must not build project sources"
            assert not enabled(cancel), "Plan must not leave a cancellation job"
            print("Windows Win32 controls: Standard and Quick plan transitions verified.")
        finally:
            if hwnd:
                post(hwnd, 0x0010, 0, 0)  # WM_CLOSE
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.terminate()
                child.wait(timeout=5)




def screenshot():
    import struct
    g=c.WinDLL("gdi32",use_last_error=True)
    def typed(module,name,rest,*args):
        f=getattr(module,name)
        f.restype=rest
        f.argtypes=args
        return f
    dc=w.HDC
    new=typed(g,"CreateCompatibleDC",dc,dc)
    dib=typed(g,"CreateDIBSection",w.HANDLE,dc,c.c_void_p,w.UINT,c.POINTER(c.c_void_p),w.HANDLE,w.DWORD)
    sel=typed(g,"SelectObject",w.HANDLE,dc,w.HANDLE)
    bit=typed(u,"PrintWindow",w.BOOL,w.HWND,dc,w.UINT)
    rect=typed(u,"GetWindowRect",w.BOOL,w.HWND,c.POINTER(w.RECT))
    u.SetProcessDPIAware()
    app=subprocess.Popen([str(Path(sys.argv[1]).resolve(strict=True))])
    hwnd=None
    try:
        hwnd=after(lambda:None,lambda:find_window(app.pid),15)
        assert get_item(hwnd,105)
        time.sleep(.6)
        box=w.RECT()
        assert rect(hwnd,c.byref(box))
        x,y=box.right-box.left,box.bottom-box.top
        assert 500<=x<=2000 and 350<=y<=1500
        head=struct.pack("<IiiHHIIiiII",40,x,y,1,32,0,x*y*4,0,0,0,0)
        canvas=new(None)
        ptr=c.c_void_p()
        bitmap=dib(canvas,c.create_string_buffer(head),0,c.byref(ptr),None,0)
        assert bitmap and ptr.value
        sel(canvas,bitmap)
        assert bit(hwnd,canvas,2) or bit(hwnd,canvas,0)
        pixels=c.string_at(ptr,x*y*4)
        assert len(set(pixels[::4]))>12
        Path(sys.argv[2]).write_bytes(struct.pack("<2sIHHI",b"BM",len(pixels)+54,0,0,54)+head+pixels)
    finally:
        if hwnd: post(hwnd,0x10,0,0)
        try: app.wait(4)
        except subprocess.TimeoutExpired: app.terminate()

screenshot()
