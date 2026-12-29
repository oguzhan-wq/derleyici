"""Compare single-file PyInstaller directly vs Tezgâh Standard on the same host.

Use a fresh Python 3.12 venv with ci/python_fixture/requirements.txt installed:
    python ci/benchmark_python_windows.py --cli target/release/tezgah.exe
The Windows workflow is canonical. On Linux this exercises the same harness on
native ELF binaries; its numbers must not be reported as Windows EXE timings.
Only our own two source files are copied, built, and executed in temporary dirs.
"""
import argparse
from collections import Counter
from importlib.metadata import version
import json
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import sys
import tempfile
from time import perf_counter, time_ns

from openpyxl import load_workbook
from PIL import Image
import psutil

from check_builds import EXE, REPO, require, sha256

FIXTURE = REPO / "ci/python_fixture"
SOURCES = ("main.py", "stok.py")
NAME = "Siparis"
CASES = {"cold": "Temiz", "warm": "Değişiklik yok", "edit": "Yardımcı modül değişti"}
ROUTES = ("direct", "tezgah")
POLL_SECONDS = 0.025
# Use the same venv path/name Tezgâh will select from PATH; do not resolve the
# python3 symlink to a system executable, which would lose the virtualenv.
PY = Path(sys.executable).parent / ("python.exe" if os.name == "nt" else "python3")


def measure(command, project, env, *, direct):
    """Sample user + kernel time for every observed PID, never children_* twice."""
    flags = 0
    if direct and os.name == "nt":  # Same child priority/console as src/engine.rs
        flags = subprocess.BELOW_NORMAL_PRIORITY_CLASS | subprocess.CREATE_NO_WINDOW
    cpu = Counter()
    peak = samples = skipped = 0
    # Files keep a chatty tool from filling a pipe and blocking our sampler.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = perf_counter()
        with subprocess.Popen(command, cwd=project, env=env, stdin=subprocess.DEVNULL,
                              stdout=out, stderr=err, creationflags=flags) as proc:
            root = psutil.Process(proc.pid)
            while proc.poll() is None:
                if perf_counter() - start > 300:
                    for child in reversed(root.children(recursive=True)):
                        try:
                            child.kill()
                        except psutil.NoSuchProcess:
                            pass
                    proc.kill()
                    raise TimeoutError("Paketleme 300 saniyeyi geçti.")
                try:
                    tree = [root, *root.children(recursive=True)]
                except psutil.NoSuchProcess:
                    break
                rss = 0
                for process in tree:
                    try:
                        with process.oneshot():
                            identity = (process.pid, process.create_time())
                            times = process.cpu_times()
                            cpu[identity] = max(cpu[identity], times.user + times.system)
                            rss += process.memory_info().rss
                    except (psutil.NoSuchProcess, psutil.AccessDenied):
                        skipped += 1
                peak = max(peak, rss)
                samples += 1
                try:
                    proc.wait(timeout=POLL_SECONDS)
                except subprocess.TimeoutExpired:
                    pass
            code = proc.wait(timeout=10)
            wall = perf_counter() - start
        out.seek(0)
        stdout = out.read()
        if code:
            err.seek(0)
            raise RuntimeError(f"Paketleme başarısız ({code}):\n"
                               + (stdout[-3000:] + err.read()[-3000:]).decode(errors="replace"))
    require(peak and sum(cpu.values()) and (direct or len(cpu) > 1),
            "İşlem ağacı ölçülemedi; eksik sonuç yayımlanmayacak.")
    return stdout, {
        "wall_ms": round(wall * 1000, 1), "cpu_ms": round(sum(cpu.values()) * 1000, 1),
        "peak_rss_bytes": peak, "samples": samples, "observed_processes": len(cpu),
        "skipped_process_reads": skipped,
    }


def arguments(project, dist):
    return ["-m", "PyInstaller", "--onefile", "--noconfirm", "--noupx", "--distpath",
            str(dist), "--workpath", ".tezgah/py-work", "--specpath", ".tezgah/spec",
            "--name", NAME, str(project / "main.py")]


def from_tezgah(stdout, project):
    events = [json.loads(line) for line in stdout.splitlines()]
    require(sum(e["kind"] == "result" for e in events) == 1 and events[-1]["kind"] == "result",
            "Tek bir Tezgâh sonucu bekleniyordu.")
    result = events[-1]
    require(result["mode"] == "standard" and result["artifact_type"] == "files"
            and len(result["outputs"]) == 1, "Standart tek dosya çıktısı bekleniyordu.")
    output = Path(result["outputs"][0]).resolve(strict=True)
    # Compare actual CLI plan (including the interpreter path) against the
    # direct flags. A future change of format/flags must not silently bias us.
    calls = [e["message"].strip() for e in events if e["kind"] == "plan"
             and ' ["-m", "PyInstaller",' in e["message"]]
    require(len(calls) == 1, "PyInstaller komut satırı doğrulanamadı.")
    interpreter, _, args = calls[0].partition(' ["-m",')
    require(Path(interpreter) == PY and json.loads('["-m",' + args) == arguments(project, output.parent),
            f"İki yol aynı Python/parametreleri kullanmıyor: {calls!r}")
    return output


def exercise(binary, days, env):
    """Run a standalone copy. Re-read every cell and every heatmap pixel."""
    with tempfile.TemporaryDirectory(dir=binary.parents[4]) as folder:
        here = Path(folder)
        copy = shutil.copy2(binary, here / binary.name)
        start = perf_counter()
        raw = subprocess.check_output([copy], cwd=here, timeout=60, env=env)
        elapsed = round((perf_counter() - start) * 1000, 1)
        total = {7: 15655, 14: 62360}[days]
        require(json.loads(raw) == {"days": days, "total": total}, "Eski veya yanlış stok hesabı.")
        book = load_workbook(here / "siparis.xlsx", read_only=True, data_only=True)
        try:
            rows = list(book["Sipariş"].values)
        finally:
            book.close()
        require(len(rows) == 2049 and rows[0] == ("Depo", "Ürün", "Mevcut", "Hedef", "Sipariş"),
                "Excel satır sayısı veya başlıkları yanlış.")
        pixels = bytearray()
        for index, row in enumerate(rows[1:]):
            depot, item = index // 128 + 1, index % 128 + 1
            stock = (depot * 31 + item * 17) % 150
            target = days * (1 + (depot + item) % 11)
            missing = max(0, target - stock)
            require(row == (depot, item, stock, target, missing), f"Excel satırı yanlış: {index + 2}")
            level = round(255 * missing / target)
            pixels.extend((level, 255 - level, 70))
        with Image.open(here / "stok.png") as actual:
            expected = Image.frombytes("RGB", (128, 16), bytes(pixels)).resize(
                (1024, 128), Image.Resampling.NEAREST)
            require(actual.size == expected.size and actual.mode == "RGB"
                    and actual.tobytes() == expected.tobytes(), "Isı haritası yanlış.")
        return elapsed, total


def build(cli, project, route, days):
    direct = route == "direct"
    env = {k: v for k, v in os.environ.items() if k.upper() not in ("PYTHONHOME", "PYTHONPATH")}
    env.update(PATH=str(PY.parent) + os.pathsep + env["PATH"], PYTHONUTF8="1",
               PYTHONNOUSERSITE="1", PYTHONHASHSEED="0",
               PYINSTALLER_CONFIG_DIR=str(project.parent / "pyi-cache"))
    base = project / ".tezgah/dist"
    if direct:
        dist = base / f"{time_ns()}-{os.getpid()}"
        command = [PY, *arguments(project, dist)]
    else:
        command = [cli, "build", "--project", project, "--profile", "python", "--mode",
                   "standard", "--trusted", "--json"]
    stdout, stats = measure(command, project, env, direct=direct)
    binary = dist / (NAME + EXE) if direct else from_tezgah(stdout, project)
    require(binary.parent.parent == base and binary.name == NAME + EXE and binary.is_file()
            and binary.stat().st_size > 0, "Tek dosya çıktısı yok veya proje dışına yazıldı.")
    run_ms, total = exercise(binary, days, env)
    return binary, dict(stats, exercise_ms=run_ms, order_total=total,
                        sha256=sha256(binary), bytes=binary.stat().st_size)


def paired_round(cli, number, root):
    projects = {}
    previous = {}
    results = []
    order = ROUTES if number % 2 else ROUTES[::-1]
    for route in order:
        project = projects[route] = root / route / NAME
        project.mkdir(parents=True)
        for name in SOURCES:
            shutil.copyfile(FIXTURE / name, project / name)
    for case in CASES:
        if case == "edit":
            for project in projects.values():
                module = project / "stok.py"
                text = module.read_bytes()
                require(text.count(b"DAYS = 7") == 1, "Düzenlenecek satır bulunamadı.")
                # Change size and semantics, even on coarse-timestamp filesystems.
                module.write_bytes(text.replace(b"DAYS = 7", b"DAYS = 14"))
        hashes = [{name: sha256(project / name) for name in SOURCES} for project in projects.values()]
        require(hashes[0] == hashes[1], "Kaynak dosyalar farklı.")
        for route in order:
            binary, metrics = build(cli, projects[route], route, 14 if case == "edit" else 7)
            require(binary not in previous and all(sha256(path) == digest
                                                    for path, digest in previous.items()),
                    "Önceki çıktı değişti veya aynı yol tekrar kullanıldı.")
            previous[binary] = metrics["sha256"]
            row = dict(round=number, route=route, case=case, source_sha256=hashes[0], **metrics)
            print(json.dumps(row), flush=True)
            results.append(row)
    return results


def summary(info, rows):
    lines = ["### Tezgâh Standart / doğrudan PyInstaller • tek dosya", "",
             f"{info['os']} • {info['cli']} • Python {info['python']} • "
             f"PyInstaller {info['packages']['pyinstaller']} • {info['rounds']} tur, medyanlar.",
             "Her çıktı bağımsız bir dizinde çalıştı; 2.048 Excel satırı ve PNG pikselleri "
             "denetlendi. Sipariş toplamı modül değişince 15.655’ten 62.360’a çıktı.", "",
             "| Durum | Yol | Duvar (ms) | CPU ≈ (ms) | Tepe RSS ≈ (MiB) | Uygulama (ms) |",
             "|---|---|---:|---:|---:|---:|"]
    for case, label in CASES.items():
        for route, title in zip(ROUTES, ("PyInstaller", "Tezgâh")):
            subset = [r for r in rows if r["route"] == route and r["case"] == case]
            def med(key):
                return median(r[key] for r in subset)
            lines.append(f"| {label} | {title} | {med('wall_ms'):.1f} | {med('cpu_ms'):.1f} | "
                         f"{med('peak_rss_bytes') / 2**20:.1f} | {med('exercise_ms'):.1f} |")
    lines.extend(["", "Her tur ayrı, boş proje ve PyInstaller önbelleğiyle başlar. Tekrar ve "
                  "modül düzenlemesi aynı çalışma yollarını kullanır; 0.4 ile Tezgâh değişen "
                  "kaynakta önceki ara dosyaları ayırarak yeniden paketler. Her çıktı farklı "
                  "bir hedefe gider. Sistem önbelleği temizlenmez. Tek turlarda önce doğrudan, "
                  "çiftlerde önce Tezgâh.",
                  "", "Aynı Python, paketler ve tek dosya parametreleri; Windows’ta aynı düşük "
                  "işlem önceliği. Tezgâh’ın sözdizimi, ortam, kaynak ve çıktı denetimleri "
                  "duvar süresine dahildir. Kurulum, ikiliyi çalıştırma ve rapor denetimi hariçtir. "
                  "Uygulama sütunu açılış ve rapor üretimini ayrıca gösterir.",
                  "", f"psutil: ~{POLL_SECONDS * 1000:g} ms arayla süreç ağacı. CPU: süreç başına "
                  "son gözlenen kullanıcı + çekirdek süreleri toplamı; RSS: eşzamanlı toplamın "
                  "örneklenen tepesi, paylaşılan sayfalar tekrar sayılabilir. Kısa süreçler, "
                  "son CPU dilimleri ve anlık tepeler kaçabilir. Ölçüm yükü ve makine farkı "
                  "vardır; bu tek örnek hız garantisi değildir.", ""])
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=REPO / "target/release" / ("tezgah" + EXE))
    parser.add_argument("--rounds", type=int, choices=range(1, 7), default=2)
    parser.add_argument("--report", type=Path, help="yeni JSON dosyası (üzerine yazılmaz)")
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    require(PY.is_file() and PY.samefile(sys.executable), "Aynı sanal ortam Python'u bulunamadı.")
    if args.report:
        require(not args.report.exists(), "Rapor yolu kullanımda. Yeni bir ad seçin.")
    info = {
        "os": platform.platform(), "python": platform.python_version(), "rounds": args.rounds,
        "logical_processors": os.cpu_count(), "sample_interval_ms": 1000 * POLL_SECONDS,
        "commit": os.environ.get("GITHUB_SHA"), "cli_sha256": sha256(cli),
        "cli": subprocess.check_output([cli, "--version"], timeout=10).decode().strip(),
        "packages": {name: version(name) for name in ("pyinstaller", "pyinstaller-hooks-contrib",
                                                       "psutil", "pillow", "openpyxl")},
    }
    results = []
    for number in range(1, args.rounds + 1):
        with tempfile.TemporaryDirectory(prefix="tz-py-", dir=os.getenv("RUNNER_TEMP")) as folder:
            results.extend(paired_round(cli, number, Path(folder).resolve()))
    markdown = summary(info, results)
    if args.report:
        with args.report.open("x", encoding="utf-8") as out:
            json.dump(dict(info=info, results=results, summary=markdown), out, indent=2, ensure_ascii=False)
    print(markdown)
    if os.getenv("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as out:
            out.write(markdown)


if __name__ == "__main__":
    main()
