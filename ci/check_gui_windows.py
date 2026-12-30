"""Assert installed Win32 controls and actual, non-executing CLI plan actions."""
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

            profile, fast, hint = [get_item(hwnd, i) for i in (104, 125, 120)]
            assert all((profile, fast, hint)), "Missing Python compression controls"
            assert not visible(fast) and not enabled(fast)

            def select(control, control_id, index):
                send(control, 0x014E, index)  # CB_SETCURSEL
                send(hwnd, 0x0111, (1 << 16) | control_id, control)  # CBN_SELCHANGE

            def set_source(path):
                value = c.create_unicode_buffer(path)
                send(paths, 0x000C, 0, c.addressof(value))

            def python_plan(expect_fast, expect_quick=False):
                def condition():
                    current = text(log)
                    if ("Plan hazır" in current and "PyInstaller" in current and enabled(plan)):
                        assert ("hızlı sıkıştırma (dosya büyüyebilir)" in current) == expect_fast, current
                        assert ('"--onedir"' in current) == expect_quick, current
                        assert ('"--onefile"' in current) != expect_quick, current
                        return True
                    return False

                after(lambda: send(hwnd, 0x0111, 105, plan), condition, 15)
                assert not (project / ".tezgah").exists()
                assert not (project / "should-not-run").exists()

            project = p / "Python Örnek"
            project.mkdir()
            (project / "main.py").write_text(
                "from pathlib import Path\nPath('should-not-run').touch()\n", encoding="utf-8")
            select(profile, 104, 2)  # Python / PyInstaller
            select(mode, 119, 0)  # Standard
            set_source(f'"{project}"')
            assert visible(fast) and enabled(fast) and not visible(hint)
            assert send(fast, 0x00F0) == 0  # BM_GETCHECK
            send(fast, 0x00F1, 1)  # BM_SETCHECK
            send(hwnd, 0x0111, 125, fast)
            python_plan(expect_fast=True)
            assert text(paths) == str(project) and send(fast, 0x00F0) == 1

            select(mode, 119, 1)  # Quick application directory
            assert not visible(fast) and not enabled(fast) and visible(hint)
            assert send(fast, 0x00F0) == 0
            python_plan(expect_fast=False, expect_quick=True)
            select(mode, 119, 0)
            assert visible(fast) and enabled(fast) and send(fast, 0x00F0) == 0
            python_plan(expect_fast=False)

            # Not selecting the checkbox does not override the project's preference.
            config = project / "tezgah.json"
            before = b'{"profile":"python","python_compression":"fast"}'
            config.write_bytes(before)
            python_plan(expect_fast=True)
            assert config.read_bytes() == before and send(fast, 0x00F0) == 0
            print("Windows Win32 controls: default, opt-in and inherited Python compression plans verified.")

            prepare = get_item(hwnd, 126)
            assert prepare and visible(prepare) and enabled(prepare)
            assert send(prepare, 0x00F0) == 0
            (project / "requirements.txt").write_text("colorama==0.4.6\n", encoding="utf-8")
            send(prepare, 0x00F1, 1)
            send(hwnd, 0x0111, 126, prepare)
            after(lambda: send(hwnd, 0x0111, 105, plan),
                  lambda: ("Plan hazır" in text(log) and "colorama==0.4.6" in text(log)
                           and "kurulumu yapılmayacak" in text(log) and enabled(plan)), 20)
            assert not (project / ".tezgah").exists() and not (project / "should-not-run").exists()
            assert send(prepare, 0x00F0) == 1
            select(profile, 104, 0)
            assert send(prepare, 0x00F0) == 0
            print("Windows Win32 controls: preparation is opt-in, plan-only, and reset on profile change.")
        finally:
            if hwnd:
                post(hwnd, 0x0010, 0, 0)  # WM_CLOSE
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.terminate()
                child.wait(timeout=5)


if __name__ == "__main__":
    main()
