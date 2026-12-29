"""Paired, serial single-file packaging trial. Install ci/python_fixture/requirements.txt.

Only the two project profiles differ. There are no timing pass/fail thresholds.
The CLI is measured as a whole, not just the selected packager phase. EXE on
Windows, native ELF on Linux: cross-platform times must not be pooled.
"""
import argparse
from importlib.metadata import version
import json
import os
from pathlib import Path
import platform
import re
import shutil
from statistics import median
import subprocess
import tempfile
import zlib

from PyInstaller.archive.readers import CArchiveReader

from benchmark_python_windows import FIXTURE, NAME, PY, SOURCES, exercise, from_tezgah, measure
from check_builds import EXE, require, sha256


ROUTES = ("default", "fast")
PHASES = ("cold", "repeat", "edit")
LEVEL = "PYINSTALLER_ZLIB_COMPRESSION_LEVEL"


def check_compression(binary, level):
    """Check the actual compressed entry of the EXE/ELF, not only a CLI flag.

    CArchiveReader internals are used here only with the pinned test wheel.
    The embedded main.py is a PyInstaller script entry, not an external file.
    """
    archive = CArchiveReader(str(binary))
    offset, length, _, compressed, kind = archive.toc["main"]
    require(compressed and kind == "s", "Expected a compressed main script")
    plain = archive.extract("main")
    with binary.open("rb") as source:
        source.seek(archive._start_offset + offset)
        actual = source.read(length)
    require(zlib.compress(plain, 1) != zlib.compress(plain, 9), "Ambiguous test fixture")
    require(actual == zlib.compress(plain, level), f"Expected zlib level {level} in main")


def stages(stdout):
    """Intervals between PyInstaller INFO markers; small overhead is included."""
    marks = {}
    for line in stdout.splitlines():
        event = json.loads(line)
        if event["kind"] != "log":
            continue
        marker = re.search(r"(\d+) INFO: checking (Analysis|PYZ|PKG|EXE)\s*$", event["message"])
        if marker:
            marks[marker[2]] = int(marker[1])
    expected = ["Analysis", "PYZ", "PKG", "EXE"]
    require(list(marks) == expected and list(marks.values()) == sorted(marks.values()),
            "Cannot verify PyInstaller packaging stages")
    return dict(analysis_ms=marks["PYZ"] - marks["Analysis"],
                pyz_ms=marks["PKG"] - marks["PYZ"], pkg_ms=marks["EXE"] - marks["PKG"])


def paired(cli, root, number):
    rows, projects, previous = [], {}, {}
    order = ROUTES if number % 2 else ROUTES[::-1]
    # Odd rounds use the persisted project setting. Even rounds use exactly
    # the CLI switch sent by the desktop UI, with the project left untouched.
    profile_round = bool(number % 2)
    for route in order:
        project = projects[route] = root / route / NAME
        project.mkdir(parents=True)
        for name in SOURCES:
            shutil.copyfile(FIXTURE / name, project / name)
        profile = {"profile": "python", "name": NAME}
        if route == "fast" and profile_round:
            profile["python_compression"] = "fast"
        (project / "tezgah.json").write_text(json.dumps(profile), encoding="utf-8")

    for phase in PHASES:
        days = 14 if phase == "edit" else 7
        if phase == "edit":
            for project in projects.values():
                helper = project / "stok.py"
                data = helper.read_bytes()
                require(data.count(b"DAYS = 7") == 1, "Fixture changed")
                helper.write_bytes(data.replace(b"DAYS = 7", b"DAYS = 14"))
        digests = [{f: sha256(p / f) for f in SOURCES} for p in projects.values()]
        require(digests[0] == digests[1], "Different Python sources")
        for route in order:
            project = projects[route]
            profile_sha = sha256(project / "tezgah.json")
            env = {k: v for k, v in os.environ.items()
                   if k.upper() not in ("PYTHONHOME", "PYTHONPATH", LEVEL)}
            env.update(PATH=str(PY.parent) + os.pathsep + env["PATH"], PYTHONUTF8="1",
                       PYTHONNOUSERSITE="1", PYTHONHASHSEED="0", PYI_LOG_LEVEL="INFO",
                       PYINSTALLER_CONFIG_DIR=str(project.parent / "pyi-cache"))
            cmd = [cli, "build", "--project", project, "--profile", "python", "--mode",
                   "standard", "--trusted", "--json"]
            chosen_by = "ambient"
            if route == "fast":
                chosen_by = "profile" if profile_round else "cli"
                if not profile_round:
                    cmd.extend(["--python-compression", "fast"])
            stdout, stats = measure(cmd, project, env, direct=False)
            binary = from_tezgah(stdout, project)
            require(binary.parent.parent == project / ".tezgah/dist" and binary.name == NAME + EXE
                    and binary.is_file() and binary not in previous, "Invalid or reused output")
            require(sha256(project / "tezgah.json") == profile_sha
                    and all(sha256(project / name) == digest for name, digest in digests[0].items()),
                    "Project inputs mutated")
            check_compression(binary, 1 if route == "fast" else 9)
            elapsed, total = exercise(binary, days, env)
            require(all(sha256(p) == digest for p, digest in previous.items()), "Prior output changed")
            previous[binary] = sha256(binary)
            row = dict(round=number, route=route, phase=phase, selected_via=chosen_by,
                       sha256=previous[binary],
                       bytes=binary.stat().st_size, execution_ms=elapsed, order_total=total,
                       source_sha256=digests[0], **stages(stdout), **stats)
            print(json.dumps(row), flush=True)
            rows.append(row)
    return rows


def summarize(info, rows):
    medians = []
    summary = ["### Python • tek dosya • sıkıştırma karşılaştırması", "",
               f"{info['os']} • {info['cli']} • Python {info['python']} • "
               f"PyInstaller {info['pyinstaller']} • {info['rounds']} tur, medyanlar.", "",
               "| Durum | Ayar | Duvar sn | CPU ≈ sn | Analiz sn | PYZ sn | PKG sn | Tepe RSS ≈ MiB | Dosya MiB |",
               "|---|---|---:|---:|---:|---:|---:|---:|---:|"]
    for phase in PHASES:
        for route in ROUTES:
            subset = [r for r in rows if r["phase"] == phase and r["route"] == route]
            fields = ("wall_ms", "cpu_ms", "peak_rss_bytes", "analysis_ms", "pyz_ms", "pkg_ms",
                      "execution_ms", "bytes")
            m = {key: median(row[key] for row in subset) for key in fields}
            medians.append(dict(phase=phase, route=route, **m))
            summary.append(f"| {phase} | {route} | {m['wall_ms']/1000:.3f} | {m['cpu_ms']/1000:.3f} | "
                           f"{m['analysis_ms']/1000:.3f} | {m['pyz_ms']/1000:.3f} | {m['pkg_ms']/1000:.3f} | "
                           f"{m['peak_rss_bytes']/2**20:.1f} | {m['bytes']/2**20:.2f} |")
    summary.extend(["", "Ayrı boş dizinler, dönüşümlü sıra. İlk derleme, aynı kaynak, yardımcı modül "
                    "değişikliği. Her tek dosya ayrı klasörde çalıştı; 2.048 satır, PNG pikselleri "
                    "ve ana betiğin sıkıştırması doğrulandı. Sipariş toplamı 15.655 → 62.360.",
                    "", "Süreler tüm CLI çalışmasıdır; kurulum ve paket testi hariç. Analiz, PYZ ve PKG "
                    "değerleri PyInstaller günlük işaretleri arası yaklaşık sürelerdir. Süreç ağacı "
                    "örneklenir: kısa süreçler kaçabilir, paylaşılan bellek iki kez sayılabilir. "
                    "Sistem önbelleği sıfırlanmaz. Sonuç yalnızca bu iş yükü ve makine içindir.", ""])
    return medians, "\n".join(summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--rounds", type=int, choices=(1, 2, 3, 4), default=2)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    require(not args.report.exists(), "Use a fresh report path")
    cli = args.cli.resolve(strict=True)
    info = dict(os=platform.platform(), python=platform.python_version(), rounds=args.rounds,
                pyinstaller=version("pyinstaller"), cli_sha256=sha256(cli),
                cli=subprocess.check_output([cli, "--version"], timeout=10).decode().strip(),
                commit=os.getenv("GITHUB_SHA"))
    rows = []
    for i in range(1, args.rounds + 1):
        with tempfile.TemporaryDirectory(prefix="tz-z-", dir=os.getenv("RUNNER_TEMP")) as work:
            rows.extend(paired(cli, Path(work).resolve(), i))
    medians, summary = summarize(info, rows)
    with args.report.open("x", encoding="utf-8") as output:
        json.dump(dict(info=info, rows=rows, medians=medians, summary=summary),
                  output, ensure_ascii=False, indent=2)
    print(summary)
    if path := os.getenv("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as out:
            out.write(summary)


if __name__ == "__main__":
    main()
