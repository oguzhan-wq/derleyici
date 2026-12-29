"""Windows feasibility only: compare inherited zlib levels 1 and 3 on the shipped CLI."""

import argparse
from importlib.metadata import version
import json
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import tempfile
import zlib

from PyInstaller.archive.readers import CArchiveReader

from benchmark_python_compression import LEVEL, stages
from benchmark_python_windows import FIXTURE, NAME, PY, SOURCES, exercise, from_tezgah, measure
from check_builds import require, sha256


def verify_levels(path, level):
    """Verify both archives with a sample where levels 1 and 3 really differ."""
    outer = CArchiveReader(str(path))
    inner = outer.open_embedded_archive(next(n for n in outer.toc if n.endswith(".pyz")))
    with path.open("rb") as file:
        unique = []
        for sample in ("base_library.zip", "_hashlib.pyd", "main"):
            if sample not in outer.toc:
                continue
            offset, size, _, compressed, _ = outer.toc[sample]
            plain = outer.extract(sample)
            if not compressed or zlib.compress(plain, 1) == zlib.compress(plain, 3):
                continue
            file.seek(outer._start_offset + offset)
            require(file.read(size) == zlib.compress(plain, level), "Incorrect CArchive level")
            unique.append(sample)
            break
        require(unique, "No distinguishable CArchive entry")
        for sample in ("openpyxl.reader.excel", "openpyxl.cell.cell", "PIL.Image", "stok"):
            if sample not in inner.toc:
                continue
            _, offset, size = inner.toc[sample]
            plain = inner.extract(sample, raw=True)
            if plain is None or zlib.compress(plain, 1) == zlib.compress(plain, 3):
                continue
            file.seek(inner._start_offset + offset)
            require(file.read(size) == zlib.compress(plain, level), "Incorrect PYZ level")
            return unique[0], sample
    raise RuntimeError("No distinguishable PYZ entry")


def compare(cli, root, round_number):
    rows, previous = [], {}
    route = (1, 3) if round_number == 1 else (3, 1)
    projects = {level: root / str(level) / NAME for level in route}
    for project in projects.values():
        project.mkdir(parents=True)
        for name in SOURCES:
            shutil.copyfile(FIXTURE / name, project / name)
    for days in (7, 14):
        if days == 14:
            for project in projects.values():
                helper = project / "stok.py"
                data = helper.read_bytes()
                require(data.count(b"DAYS = 7") == 1, "Fixture marker changed")
                helper.write_bytes(data.replace(b"DAYS = 7", b"DAYS = 14"))
        originals = {p / f: sha256(p / f) for p in projects.values() for f in SOURCES}
        require(all(originals[projects[1] / f] == originals[projects[3] / f] for f in SOURCES),
                "The two level trials need identical inputs")
        for level in route:
            project = projects[level]
            env = {k: v for k, v in os.environ.items()
                   if k.upper() not in ("PYTHONPATH", "PYTHONHOME", LEVEL)}
            env.update(PATH=str(PY.parent) + os.pathsep + env["PATH"], PYTHONUTF8="1",
                       PYTHONNOUSERSITE="1", PYTHONHASHSEED="0", PYI_LOG_LEVEL="INFO",
                       PYINSTALLER_CONFIG_DIR=str(project.parent / "pyi-cache"))
            env[LEVEL] = str(level)
            # The released fast preset still explicitly sets level 1. This experiment
            # compares only PyInstaller's inherited setting, without either preset.
            command = [cli, "build", "--project", project, "--profile", "python", "--mode",
                       "standard", "--trusted", "--json"]
            stdout, stats = measure(command, project, env, direct=False)
            exe = from_tezgah(stdout, project)
            require(exe.parent.parent == project / ".tezgah/dist" and exe not in previous,
                    "Output path must be new and in that level's directory")
            samples = verify_levels(exe, level)
            runtime_ms, total = exercise(exe, days, env)
            previous[exe] = sha256(exe)
            require(all(sha256(p) == digest for p, digest in {**originals, **previous}.items()),
                    "A source or prior output changed")
            row = dict(round=round_number, level=level, phase="edit" if days == 14 else "initial",
                       bytes=exe.stat().st_size, sha256=previous[exe], archive_samples=samples,
                       runtime_ms=runtime_ms, order_total=total, **stats, **stages(stdout))
            print(json.dumps(row), flush=True)
            rows.append(row)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    label = subprocess.check_output([cli, "--version"], timeout=10).decode().strip()
    require(os.name == "nt" and label.endswith(" 0.7.3"), "Expected the 0.7.3 Windows release")
    require(not args.report.exists(), "Use a fresh report")
    rows = []
    for round_number in (1, 2):
        with tempfile.TemporaryDirectory(prefix="tz-bal-", dir=os.getenv("RUNNER_TEMP")) as work:
            rows += compare(cli, Path(work).resolve(), round_number)
    lines = ["### Python tek EXE • zlib 1 ve 3 • fizibilite", "",
             "| Kaynak | zlib | Duvar sn | CPU ≈ sn | PKG sn | EXE MiB |",
             "|---|---|---:|---:|---:|---:|"]
    for phase in ("initial", "edit"):
        for level in (1, 3):
            group = [row for row in rows if row["phase"] == phase and row["level"] == level]
            wall, cpu, pkg, size = (median(row[key] for row in group) for key in
                                    ("wall_ms", "cpu_ms", "pkg_ms", "bytes"))
            lines.append(f"| {phase} | {level} | {wall/1000:.3f} | {cpu/1000:.3f} | "
                         f"{pkg/1000:.3f} | {size/2**20:.3f} |")
    lines += ["", "İki dönüşümlü tur, ayrı önbellekler. Her EXE kaynak dışı klasörde çalıştı; "
              "2.048 satır, PNG pikselleri ve iki arşivdeki gerçek sıkıştırma doğrulandı. "
              "Süre paket testi dışında, CLI baştan sona. Yalnız bu makine ve örnek için.", ""]
    summary = "\n".join(lines)
    info = dict(cli=label, cli_sha256=sha256(cli), platform=platform.platform(),
                run=os.getenv("TEZGAH_MEASURED_RUN"), setup_sha256=os.getenv("TEZGAH_MEASURED_SETUP_SHA256"),
                python=platform.python_version(), zlib=zlib.ZLIB_RUNTIME_VERSION,
                pyinstaller=version("pyinstaller"))
    with args.report.open("x", encoding="utf-8") as file:
        json.dump(dict(info=info, rows=rows, summary=summary), file, ensure_ascii=False, indent=2)
    print(summary)
    if path := os.getenv("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as file:
            file.write(summary)


if __name__ == "__main__":
    main()
