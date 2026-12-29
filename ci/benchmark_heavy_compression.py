"""Paired benchmark of the delivered Tezgah CLI on the existing scientific ZIP fixture."""

import argparse
from hashlib import sha256 as hash_bytes
from importlib.metadata import version
import json
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import tempfile
from time import perf_counter
import zipfile
import zlib

from PIL import Image
from PyInstaller.archive.readers import CArchiveReader

from benchmark_python_compression import LEVEL, check_compression, stages
from benchmark_python_windows import PY, measure
from check_builds import EXE, REPO, require, sha256

NAME = "EnerjiRaporu"
MODES = ("standard", "fast")
PHASES = ("initial", "unchanged", "changed")


def fixture(path, factor):
    sources = REPO / "ci/heavy_fixture"
    policy = (sources / "policy.py").read_bytes()
    require(policy.strip() == b"FACTOR = 2", "Fixture policy marker changed")
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr(f"{NAME}/tezgah.json", json.dumps({"profile": "python", "name": NAME}))
        archive.writestr(f"{NAME}/main.py", (sources / "main.py").read_bytes())
        archive.writestr(f"{NAME}/policy.py", policy.replace(b"FACTOR = 2", f"FACTOR = {factor}".encode()))


def inspect_pyz(binary, level):
    outer = CArchiveReader(str(binary))
    names = [n for n in outer.toc if n.endswith(".pyz")]
    require(len(names) == 1, f"Expected one PYZ archive: {names}")
    inner = outer.open_embedded_archive(names[0])
    with binary.open("rb") as file:
        for entry in ("policy", "numpy", "pandas", "matplotlib"):
            if entry not in inner.toc:
                continue
            _, offset, size = inner.toc[entry]
            payload = inner.extract(entry, raw=True)
            if payload is not None and zlib.compress(payload, 1) != zlib.compress(payload, 6):
                file.seek(inner._start_offset + offset)
                require(file.read(size) == zlib.compress(payload, level), "Unexpected PYZ compression level")
                return entry
    raise RuntimeError("No distinguishable PYZ entry in the scientific fixture")


def output_shape(stdout, selected):
    events = [json.loads(line) for line in stdout.splitlines()]
    require(sum(m["kind"] == "result" for m in events) == 1, "Expected one result")
    result = events[-1]
    require(result["kind"] == "result" and result["artifact_type"] == "files"
            and result["mode"] == "standard" and len(result["outputs"]) == 1, "Expected a single file")
    path = Path(result["outputs"][0]).resolve(strict=True)
    command = [m["message"].strip() for m in events if m["kind"] == "plan"
               and ' ["-m", "PyInstaller",' in m["message"]]
    require(len(command) == 1, "Unable to verify interpreter and packaging plan")
    executable, _, args = command[0].partition(' ["-m",')
    require(Path(executable) == PY and "--onefile" in json.loads('["-m",' + args),
            "The compared builds must use the same interpreter and format")
    plans = [m["message"] for m in events if m["kind"] == "plan"]
    require(any("hızlı sıkıştırma" in line for line in plans) == (selected == "fast"),
            "Unexpected effective preset")
    return path, result["elapsed_ms"]


def execute(binary, factor, root, env):
    expected = {"rows": 4096, "total": sum(i * 17 % 101 for i in range(4096)) * factor,
                "factor": factor, "bands": 2049}
    with tempfile.TemporaryDirectory(prefix="run-", dir=root) as temp:
        here = Path(temp)
        executable = Path(shutil.copy2(binary, here / binary.name))
        runtime = dict(env, MPLCONFIGDIR=str(here / "mpl"))
        start = perf_counter()
        raw = subprocess.check_output([executable], cwd=here, env=runtime, timeout=90)
        elapsed = round((perf_counter() - start) * 1000, 1)
        got = json.loads(raw)
        require(got == expected, f"Wrong scientific report: {got!r}")
        with Image.open(here / "enerji.png") as image:
            require(image.format == "PNG" and image.size == (800, 400), "Wrong scientific figure")
            image.load()
            pixels = hash_bytes(image.convert("RGBA").tobytes()).hexdigest()
        return got, pixels, elapsed


def paired(cli, root, index):
    initial, changed = root / "src.zip", root / "edit.zip"
    fixture(initial, 2)
    fixture(changed, 3)
    origins = {p: sha256(p) for p in (initial, changed)}
    require(origins[initial] != origins[changed], "Edit did not change the archive")
    routes = MODES if index % 2 else MODES[::-1]
    environments, previous, workspaces = {}, {}, {}
    for route in routes:
        home = root / ("s" if route == "standard" else "f")
        home.mkdir()
        env = {k: v for k, v in os.environ.items()
               if k.upper() not in ("PYTHONHOME", "PYTHONPATH", LEVEL, "MPLCONFIGDIR")}
        env.update(PATH=str(PY.parent) + os.pathsep + env["PATH"], PYTHONUTF8="1",
                   PYTHONNOUSERSITE="1", PYTHONHASHSEED="0", PYI_LOG_LEVEL="INFO",
                   PYINSTALLER_CONFIG_DIR=str(home / "p"))
        env["LOCALAPPDATA" if os.name == "nt" else "XDG_CACHE_HOME"] = str(home / "i")
        environments[route] = (home, env)
    rows = []
    for phase, source, factor in zip(PHASES, (initial, initial, changed), (2, 2, 3)):
        reference = None
        for route in routes:
            home, env = environments[route]
            argv = [cli, "build", "--trusted", "--project", source, "--profile", "python",
                    "--mode", "standard", "--json", "--reuse-zip", "--python-compression", route]
            stdout, metrics = measure(argv, home, env, direct=False)
            exe, elapsed = output_shape(stdout, route)
            require(exe.name == NAME + EXE and exe.is_relative_to(home / "i")
                    and exe.parent.parent.parent.name == ".tezgah" and exe not in previous,
                    f"Invalid or recycled EXE path: {exe}")
            work = exe.parents[3]
            if phase == "initial":
                workspaces[route] = work
            else:
                require((workspaces[route] == work) == (phase == "unchanged"),
                        "Unexpected workspace for the initial or changed archive")
            check_compression(exe, 9 if route == "standard" else 1)
            pyz = inspect_pyz(exe, 6 if route == "standard" else 1)
            got, png, runtime_ms = execute(exe, factor, home, env)
            output = (got, png)
            if reference is None:
                reference = output
            require(output == reference, "Numerical report or PNG pixels differ between presets")
            previous[exe] = sha256(exe)
            require(all(sha256(path) == digest for path, digest in {**origins, **previous}.items()),
                    "A source archive or prior EXE changed")
            row = dict(round=index, phase=phase, route=route, bytes=exe.stat().st_size,
                       sha256=previous[exe], zip_sha256=origins[source], output=got, pixel_sha256=png,
                       pyz_sample=pyz, cli_ms=elapsed, execution_ms=runtime_ms, **metrics, **stages(stdout))
            print(json.dumps(row), flush=True)
            rows.append(row)
    return rows


def finish(info, rows):
    metrics = ("bytes", "wall_ms", "cpu_ms", "peak_rss_bytes", "execution_ms", "pkg_ms")
    medians = []
    lines = ["### Tezgâh 0.7.3 • bilimsel ZIP • tek dosya", "",
             f"{info['os']} • {info['rounds']} tur • PyInstaller {info['packages']['pyinstaller']} • "
             "ZIP çalışma alanı yeniden kullanımı iki ayarda da açık.", "",
             "| Kaynak | Sıkıştırma | Duvar sn | CPU ≈ sn | Tepe RSS ≈ MiB | PKG sn | Boyut MiB | Çalıştırma sn |",
             "|---|---|---:|---:|---:|---:|---:|---:|"]
    for phase in PHASES:
        for route in MODES:
            samples = [r for r in rows if r["phase"] == phase and r["route"] == route]
            m = {k: median(r[k] for r in samples) for k in metrics}
            medians.append(dict(phase=phase, route=route, **m))
            lines.append(f"| {phase} | {route} | {m['wall_ms']/1000:.3f} | {m['cpu_ms']/1000:.3f} | "
                         f"{m['peak_rss_bytes']/2**20:.1f} | {m['pkg_ms']/1000:.3f} | "
                         f"{m['bytes']/2**20:.2f} | {m['execution_ms']/1000:.3f} |")
    lines += ["", "Aynı ZIP baytları, ayrı önbellekler, ardışık AB/BA sırası. Her çıktı ayrı klasörde "
              "çalıştı: 4.096 kayıt, FFT sonucu, 800×400 PNG pikselleri ve iki arşiv sıkıştırma düzeyi "
              "denetlendi. Değişen ZIP yeni bir çalışma alanı kullandı.", "",
              "Kurulum duvar süresine dahil değil. Çalıştırma süresi çıkarma, başlangıç, hesap ve PNG "
              "yazmayı birlikte içerir. CPU/RSS örnektir; sistem önbelleği sıfırlanmaz. "
              "Ölçüm bu tek iş yüküne ve bu makineye aittir.", ""]
    return medians, "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--rounds", type=int, choices=[1, 2], default=2)
    args = parser.parse_args()
    require(not args.report.exists(), "Report path must be fresh")
    cli = args.cli.resolve(strict=True)
    name = subprocess.check_output([cli, "--version"], timeout=10).decode().strip()
    require(name.endswith(" 0.7.3"), f"Expected the integrated 0.7.3 CLI, got {name}")
    info = dict(cli=name, cli_sha256=sha256(cli), setup_sha256=os.getenv("TEZGAH_MEASURED_SETUP_SHA256"),
                candidate_run=os.getenv("TEZGAH_MEASURED_RUN"), os=platform.platform(),
                python=platform.python_version(), rounds=args.rounds,
                packages={k: version(k) for k in ("pyinstaller", "numpy", "pandas", "matplotlib", "psutil", "pillow")})
    rows = []
    for index in range(1, args.rounds + 1):
        with tempfile.TemporaryDirectory(prefix="tz-h-", dir=os.getenv("RUNNER_TEMP")) as temp:
            rows += paired(cli, Path(temp).resolve(), index)
    medians, summary = finish(info, rows)
    with args.report.open("x", encoding="utf-8") as target:
        json.dump(dict(info=info, rows=rows, medians=medians, summary=summary), target,
                  ensure_ascii=False, indent=2)
    print(summary)
    if summary_path := os.getenv("GITHUB_STEP_SUMMARY"):
        with open(summary_path, "a", encoding="utf-8") as target:
            target.write(summary)


if __name__ == "__main__":
    main()
