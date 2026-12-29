"""Isolated Windows QA: exact installed 0.7.3 UI, known fixture, no global input."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile
import zlib

from check_gui_windows import (CALLBACK, bind, enabled, enum, find_window, get_item,
                               post, send, text, visible, window_class, window_pid)
from check_builds import require, sha256
from PyInstaller.archive.readers import CArchiveReader

PATH, PROFILE, BUILD, LOG, REVEAL, STATUS = 101, 104, 106, 108, 110, 114
STOP, MODE, REPORT, REUSE, COPY, FAST = 117, 119, 121, 123, 124, 125
WM_CLOSE, WM_SETTEXT, WM_COMMAND = 0x0010, 0x000C, 0x0111
BM_GETCHECK, BM_SETCHECK = 0x00F0, 0x00F1
IDYES, IDNO = 6, 7
DIALOG_TITLE = "Tezgâh  •  Derlemeyi onayla"
PYI_LEVEL = "PYINSTALLER_ZLIB_COMPRESSION_LEVEL"
RELEASE_SHA = "19f1914cc80aa9b742084dc1092287a15138cf6bf2cf05b187ee260b72aae220"

get_window = bind("GetWindow", w.HWND, w.HWND, w.UINT)
get_parent = bind("GetParent", w.HWND, w.HWND)
children = bind("EnumChildWindows", w.BOOL, w.HWND, CALLBACK, w.LPARAM)


def owner_pid(hwnd):
    pid = w.DWORD()
    window_pid(hwnd, c.byref(pid))
    return pid.value


def class_name(hwnd):
    label = c.create_unicode_buffer(64)
    window_class(hwnd, label, len(label))
    return label.value


def wait_for(child, condition, timeout, label):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        require(child.poll() is None, f"Test GUI process exited: {child.returncode}")
        result = condition()
        if result:
            return result
        time.sleep(.08)
    raise TimeoutError(label)


def owned_dialogs(pid, host):
    matches = []

    @CALLBACK
    def visit(hwnd, _):
        if (owner_pid(hwnd) == pid and get_window(hwnd, 4) == host  # GW_OWNER
                and class_name(hwnd) == "#32770" and visible(hwnd)):
            matches.append(hwnd)
        return True

    enum(visit, 0)
    return matches


def consent_dialog(pid, host, archive):
    dialogs = owned_dialogs(pid, host)
    if not dialogs:
        return None
    require(len(dialogs) == 1, "Unexpected number of modal dialogs in the test application")
    dialog, = dialogs
    require(text(dialog) == DIALOG_TITLE, "Unexpected modal title; left untouched")
    labels = []

    @CALLBACK
    def visit(hwnd, _):
        # Capture HWNDs in the callback; make timed text calls outside it.
        if (owner_pid(hwnd) == pid and class_name(hwnd) == "Static"
                and get_parent(hwnd) == dialog):
            labels.append(hwnd)
        return True

    children(dialog, visit, 0)
    body = "\n".join(text(h) for h in labels)
    for marker in (f"Kaynak: {archive}", "Python  /  PyInstaller", "Derleme türü: Standart",
                   "Python ZIP: Aynı arşivin", "Python tek EXE: Hızlı sıkıştırma seçildi.",
                   "Bu kaynağa güveniyor ve derlemeyi başlatmak istiyor musunuz?"):
        require(marker in body, f"Unexpected trust dialog text ({marker!r}); left untouched")
    return dialog


def answer(child, host, archive, button_id):
    dialog = wait_for(child, lambda: consent_dialog(child.pid, host, archive), 12,
                      "The app did not show the expected trust dialog")
    button = get_item(dialog, button_id)
    require(button and owner_pid(button) == child.pid and get_parent(button) == dialog
            and class_name(button) == "Button" and visible(button) and enabled(button),
            "Unexpected trust dialog button; left untouched")
    require(owner_pid(dialog) == child.pid and get_window(dialog, 4) == host
            and class_name(dialog) == "#32770", "Trust dialog changed")
    # Dispatch BN_CLICKED to this MessageBox only. No SendInput, keyboard focus,
    # global desktop actions, broad button search, or dismissal of other apps.
    require(post(dialog, WM_COMMAND, button_id, button), "Could not answer the test dialog")
    wait_for(child, lambda: not owned_dialogs(child.pid, host), 8,
             "The trust dialog did not close")


def selected(host, controls, archive):
    def choose(key, index):
        send(controls[key], 0x014E, index)  # CB_SETCURSEL
        send(host, WM_COMMAND, (1 << 16) | key, controls[key])  # CBN_SELCHANGE
        require(send(controls[key], 0x0147) == index, "Unexpected combo-box selection")

    choose(PROFILE, 2)
    choose(MODE, 0)
    value = c.create_unicode_buffer(str(archive))
    send(controls[PATH], WM_SETTEXT, 0, c.addressof(value))
    require(text(controls[PATH]) == str(archive), "Fixture ZIP was not selected")
    for key in (REUSE, FAST):
        button = controls[key]
        require(visible(button) and enabled(button) and send(button, BM_GETCHECK) == 0,
                "Expected a visible, unselected opt-in control")
        send(button, BM_SETCHECK, 1)
        send(host, WM_COMMAND, key, button)
        require(send(button, BM_GETCHECK) == 1, "Opt-in control did not retain the selection")


def click_build(child, host, controls):
    button = controls[BUILD]
    require(owner_pid(host) == child.pid and owner_pid(button) == child.pid
            and get_parent(button) == host and enabled(button),
            "Cannot invoke the build button on this test instance")
    require(post(host, WM_COMMAND, BUILD, button), "Could not dispatch the build button")


def build_once(child, host, controls, archive, older):
    click_build(child, host, controls)
    answer(child, host, archive, IDYES)
    started = time.monotonic()

    def done():
        status = text(controls[STATUS])
        if status.startswith(("İşlem başarısız", "Derleme durduruldu", "Çıktı doğrulanmadı")):
            raise RuntimeError(f"GUI build failed: {status}\n{text(controls[LOG])[-4500:]}")
        if not status.startswith("Derleme tamamlandı"):
            return None
        log = text(controls[LOG])
        paths = re.findall(r"^Çıktı: ([^\r\n]+)\r?$", log, flags=re.M)
        if len(paths) == 1 and older is not None and Path(paths[0]) == older:
            return None  # wait for the newly confirmed job, not the old UI
        require(len(paths) == 1 and "Standart tamamlandı" in log, "No verified single-file result")
        require(all((enabled(controls[BUILD]), not enabled(controls[STOP]),
                     enabled(controls[REVEAL]), visible(controls[COPY]), enabled(controls[COPY]),
                     visible(controls[REPORT]), enabled(controls[REPORT]))),
                "Structured result did not enable the actual result controls")
        return Path(paths[0]), log

    path, log = wait_for(child, done, 150, "The installed GUI did not reach a new build result")
    require("hızlı sıkıştırma (dosya büyüyebilir)" in log and '"--onefile"' in log,
            "The real GUI process did not choose the fast single-EXE profile")
    return path, log, round((time.monotonic() - started) * 1000)


def run_binary(path, root, env, expected):
    with tempfile.TemporaryDirectory(prefix="outside-", dir=root) as folder:
        plain = Path(folder)
        require(not list(plain.iterdir()), "Verification directory was not empty")
        isolated = Path(shutil.copy2(path, plain / path.name))
        require(list(plain.iterdir()) == [isolated], "Unexpected supporting files in the test directory")
        runtime_env = dict(env, PATH=os.path.join(env["SYSTEMROOT"], "System32"))
        result = subprocess.run([isolated], cwd=plain, env=runtime_env, capture_output=True, timeout=40)
        require(result.returncode == 0 and result.stdout.strip() == expected,
                f"Copied EXE without Python or sidecars did not work (exit {result.returncode}).")


def check_compression(path):
    # The pinned fixture's compressed main has measurably different bytes at
    # zlib level 1 vs 9. Verify bytes, not a checkbox or a printed plan.
    archive = CArchiveReader(str(path))
    offset, length, _, compressed, kind = archive.toc["main"]
    require(compressed and kind == "s", "Expected a compressed main script")
    raw = archive.extract("main")
    fast = zlib.compress(raw, 1)
    require(fast != zlib.compress(raw, 9), "Compression fixture is not distinguishing levels")
    with path.open("rb") as source:
        source.seek(archive._start_offset + offset)
        require(source.read(length) == fast, "Standalone EXE does not actually use fast compression")


def check_inputs(binary, ctx, old):
    workspace, source, input_hash, source_bytes, cli, env, root, expected = ctx
    resolved = binary.resolve(strict=True)
    require(resolved.name == "Kutu.exe" and resolved.is_file()
            and resolved.parent.parent == workspace / ".tezgah" / "dist"
            and resolved not in old, "Unexpected or recycled GUI output")
    digest = sha256(resolved)
    verification = subprocess.run([cli, "verify", "--file", resolved, "--sha256", digest, "--json"],
                                  env=env, cwd=root, capture_output=True, timeout=15)
    require(verification.returncode == 0, "Installed verifier rejected the GUI-built EXE")
    check = json.loads(verification.stdout)
    require(check.get("report") == "artifact-check" and check.get("expected_matched") is True,
            "Installed verifier did not confirm the structural check and matching digest")
    check_compression(resolved)
    run_binary(resolved, root, env, expected)
    require(sha256(source) == input_hash and (workspace / "main.py").read_bytes() == source_bytes,
            "Original ZIP or extracted source changed")
    require(all(p.is_file() and sha256(p) == h and p.stat().st_mtime_ns == stamp
                for p, (h, stamp) in old.items()), "A previous GUI output changed")
    old[resolved] = digest, resolved.stat().st_mtime_ns
    return resolved, digest, resolved.stat().st_size


def close_instance(child, host, controls, source):
    if child.poll() is not None:
        return
    if host and owner_pid(host) == child.pid:
        try:
            if consent_dialog(child.pid, host, source):
                answer(child, host, source, IDNO)
            if controls and enabled(controls[STOP]):
                require(post(host, WM_COMMAND, STOP, controls[STOP]), "Could not cancel test build")
                wait_for(child, lambda: enabled(controls[BUILD]), 8, "Test build didn't stop")
            if not owned_dialogs(child.pid, host):
                post(host, WM_CLOSE, 0, 0)
        except (OSError, RuntimeError, TimeoutError):
            pass
    try:
        child.wait(timeout=5)
    except subprocess.TimeoutExpired:
        # A test failure may leave its own window open. Never find or kill
        # by executable name: this Popen handle belongs to our test instance.
        child.terminate()
        child.wait(timeout=10)


def exercise(gui, root):
    cli = gui.with_name("tezgah.exe")
    token = secrets.token_hex(7)
    values = [(31 * n) % 569 for n in range(4096)]
    expected = f"TEZGAH_UI_{token}:{sum(values)}".encode("ascii")
    main = f"print('TEZGAH_UI_{token}:' + str(sum({values!r})))\n".encode("ascii")
    source = root / "Ödev.zip"
    # Neither the fixture nor the surrounding environment enables reuse/fast:
    # the two explicit GUI selections are the only enabling input.
    with zipfile.ZipFile(source, "x", compression=zipfile.ZIP_DEFLATED) as target:
        target.writestr("Kutu/main.py", main)
    input_hash = sha256(source)
    local, temp = root / "local", root / "run-tmp"
    local.mkdir()
    temp.mkdir()
    workspace = local / "Tezgah" / "zip-v1" / input_hash / "Uygulama" / "Kutu"
    env = {k: v for k, v in os.environ.items()
           if k.upper() not in {"PYTHONHOME", "PYTHONPATH", PYI_LEVEL}}
    env.update(LOCALAPPDATA=str(local), TEMP=str(temp), TMP=str(temp), PYTHONNOUSERSITE="1",
               PYTHONUTF8="1", PYTHONHASHSEED="0", PYI_LOG_LEVEL="INFO",
               PYINSTALLER_CONFIG_DIR=str(root / "pyi"), **{PYI_LEVEL: "9"})
    env["PATH"] = str(Path(sys.executable).parent) + os.pathsep + env["PATH"]
    expect = (workspace, source, input_hash, main, cli, env, root, expected)
    child = subprocess.Popen([gui], cwd=root, env=env)
    host = controls = None
    try:
        host = wait_for(child, lambda: find_window(child.pid), 15, "Installed Win32 GUI did not open")
        controls = {key: get_item(host, key) for key in (
            PATH, PROFILE, BUILD, LOG, REVEAL, STATUS, STOP, MODE, REPORT, REUSE, COPY, FAST)}
        require(all(h and owner_pid(h) == child.pid and get_parent(h) == host
                    for h in controls.values()), "Missing expected controls on the test process")
        require(not enabled(controls[REVEAL]), "An output was already active")
        selected(host, controls, source)

        click_build(child, host, controls)
        answer(child, host, source, IDNO)
        require(not (local / "Tezgah").exists() and not enabled(controls[REVEAL]),
                "Declining the trust prompt was not side-effect-free")
        rows, old = [], {}
        prior_path = None
        for expected_reuse in (False, True):
            binary, log, wall_ms = build_once(child, host, controls, source, prior_path)
            hit = ("ZIP içeriği doğrulandı; mevcut çalışma alanı kullanılacak" in log
                   and "Python ortamı ve ara dosyalar doğrulandı. Paketleyici tekrar çalışacak." in log)
            if expected_reuse:
                require(hit, "Repeat did not reuse and verify both workspace and backend state")
            else:
                require(not hit and "ZIP için yeni doğrulanmış çalışma alanı oluşturuldu" in log,
                        "The isolated cold workspace was not freshly created")
            prior_path, digest, size = check_inputs(binary, expect, old)
            receipt = workspace.parent.parent / "standard"
            require(receipt.is_file() and receipt.stat().st_size == 32, "Missing Python reuse receipt")
            rows.append({"zip_and_work_reused": hit, "output_sha256": digest,
                         "output_bytes": size, "after_dialog_ui_ms": wall_ms,
                         "verified_stdout": expected.decode("ascii"), "zlib_level": 1})
            print(f"{'Repeat' if hit else 'Cold'} GUI build succeeded and ran standalone: {size} bytes", flush=True)
        require(len(list((workspace / ".tezgah" / "dist").glob("*/Kutu.exe"))) == 2,
                "The GUI did not publish exactly two retained outputs")
        # Execute the old build independently after the second publication too.
        run_binary(next(iter(old)), root, env, expected)
        return {"release": "0.7.3", "release_run": 52573828049, "installer_sha256": RELEASE_SHA,
                "installed_gui_sha256": sha256(gui), "installed_cli_sha256": sha256(cli),
                "declined_prompt_without_writes": True, "same_zip_unchanged": True,
                "previous_output_retained_and_reexecuted": True, "rows": rows}
    except BaseException:
        if controls and child.poll() is None and not owned_dialogs(child.pid, host):
            try:
                print("Final GUI status:", text(controls[STATUS]), file=sys.stderr)
                print(text(controls[LOG])[-4500:], file=sys.stderr)
            except OSError:
                pass
        raise
    finally:
        close_instance(child, host, controls, source)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gui", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    require(os.name == "nt" and os.getenv("GITHUB_ACTIONS") == "true"
            and os.getenv("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.getenv("GITHUB_REPOSITORY") == "oguzhan-wq/derleyici",
            "Use only the disposable Windows runner for this release repository")
    gui = args.gui.resolve(strict=True)
    runner = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
    require(gui.is_relative_to(runner) and gui.name == "tezgah-masa.exe"
            and gui.parent.name.startswith("Tezgah 073 UI ")
            and gui.with_name("tezgah.exe").is_file(), "Not the isolated installed GUI")
    with tempfile.TemporaryDirectory(prefix="tzi-", dir=runner) as tmp:
        data = exercise(gui, Path(tmp).resolve())
    with args.report.open("x", encoding="utf-8") as report:
        json.dump(data, report, ensure_ascii=False, indent=2)
