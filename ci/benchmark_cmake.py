"""Measure a generated multi-TU CMake workload, not startup or a sleep loop.

Example: python ci/benchmark_cmake.py --cli target/release/tezgah --units 64
Pass --baseline-cli to repeat the same workload with a previous Tezgâh build on
the same host. --ccache separately measures building twice from an empty build
directory, with/without populated local ccache entries. These figures are not
general performance guarantees.
"""
import argparse
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tempfile
from time import perf_counter

from check_builds import EXE, REPO, require, run_cli, sha256


def source(unit, adjustment=0):
    return f"""#include <algorithm>
#include <array>
#include <charconv>
#include <cstdint>
#include <numeric>
#include <string_view>
#include <system_error>

// Evaluate a terrain tile. Each tile has distinct penalties and samples.
std::uint64_t unit_{unit:03}(const std::string_view edge) {{
    const unsigned tile = {unit};
    unsigned boundary = 0;
    auto limit = std::from_chars(edge.data(), edge.data() + edge.size(), boundary);
    if (limit.ec != std::errc{{}} || limit.ptr != edge.data() + edge.size()) return 0;
    std::array<unsigned, 97> samples{{}};
    for (unsigned i = 0; i < samples.size(); ++i)
        samples[i] = (i * (tile + 3) + tile * tile + boundary) % 257;
    std::sort(samples.begin(), samples.end());
    const unsigned clip = std::max(samples[samples.size() / 2], tile);
    return std::accumulate(samples.cbegin(), samples.cend(), std::uint64_t{{{adjustment}}},
        [clip](auto result, auto sample) {{ return result + std::min(sample, clip); }});
}}
"""


def make_project(directory, units):
    directory.mkdir()
    half = units // 2
    for i in range(units):
        (directory / f"unit_{i:03}.cpp").write_text(source(i), encoding="utf-8")
    (directory / "main.cpp").write_text(
        "#include <cstdint>\n#include <iostream>\n#include <string_view>\n"
        + "".join(f"std::uint64_t unit_{i:03}(std::string_view);\n" for i in range(units))
        + "int main() {\n    const std::string_view edge = \"13\";\n    std::uint64_t total = 0;\n"
        + "".join(f"    total += unit_{i:03}(edge);\n" for i in range(units))
        + '    std::cout << "Cost " << total << "\\n";\n}\n',
        encoding="utf-8",
    )
    files = [f"unit_{i:03}.cpp" for i in range(units)]
    (directory / "CMakeLists.txt").write_text(
        "cmake_minimum_required(VERSION 3.15)\nproject(terrain_cost LANGUAGES CXX)\n"
        "set(CMAKE_CXX_STANDARD 17)\nset(CMAKE_CXX_STANDARD_REQUIRED ON)\n"
        f"add_library(zone_a STATIC {' '.join(files[:half])})\n"
        f"add_library(zone_b STATIC {' '.join(files[half:])})\n"
        "add_executable(terrain_cost main.cpp)\n"
        "target_link_libraries(terrain_cost PRIVATE zone_a zone_b)\n",
        encoding="utf-8",
    )


def expected_value(units):
    score = 0
    for tile in range(units):
        samples = sorted((i * (tile + 3) + tile * tile + 13) % 257 for i in range(97))
        clip = max(samples[len(samples) // 2], tile)
        score += sum(min(sample, clip) for sample in samples)
    return score


def object_state(directory, build="cmake"):
    # MSVC uses unit_000.obj; Ninja/Makefiles normally use unit_000.cpp.o.
    # Only our fixture's C++ objects count, not compiler-probe files or archives.
    expression = re.compile(r"^(main|unit_\d{3})(?:\.cpp)?\.(?:o|obj)$")
    rows = {}
    for item in (directory / ".tezgah" / build).rglob("*"):
        if match := expression.fullmatch(item.name):
            name = match[1]
            require(name not in rows, f"Belirsiz nesne dosyası: {item}")
            stat = item.stat()
            rows[name] = (stat.st_mtime_ns, sha256(item))
    return rows


def scenario(cli, directory, units, extra=()):
    make_project(directory, units)
    expected = expected_value(units)
    edit = units // 2  # first tile of zone_b; zone_a should not recompile
    run_cli(cli, directory, "plan", extra=extra)
    previous = {}
    rows = []
    for label, expected_count, value in (
        ("Temiz", units + 1, expected),
        ("Değişiklik yok", 0, expected),
        ("Bir .cpp değişti", 1, expected + 137),
    ):
        if expected_count == 1:
            (directory / f"unit_{edit:03}.cpp").write_text(source(edit, adjustment=137), encoding="utf-8")
        started = perf_counter()
        timings = {}
        binary, tool_ms = run_cli(cli, directory, "build", trusted=True, extra=extra, timings=timings)
        wall_ms = round((perf_counter() - started) * 1000)
        actual = subprocess.check_output([binary], cwd=binary.parent, text=True, timeout=45).strip()
        require(actual == f"Cost {value}", f"{label}: çıktı yanlış veya eski: {actual!r}")
        current = object_state(directory)
        require(len(current) == units + 1, "Beklenen C++ nesne dosyalarının tamamı bulunamadı.")
        changed = [name for name, state in current.items() if state != previous.get(name)]
        require(len(changed) == expected_count, f"{label}: değişen birimler {changed!r}")
        if expected_count == 1:
            require(changed == [f"unit_{edit:03}"], "Yanlış birim yeniden derlendi.")
        previous = current
        digest = sha256(binary)
        rows.append((label, tool_ms, wall_ms, len(changed), value, timings, digest))
    require(rows[0][-1] != rows[-1][-1], "Kaynak değişikliği çıktı SHA-256 değerine yansımadı.")
    cache = (directory / ".tezgah/cmake/CMakeCache.txt").read_text(encoding="utf-8", errors="replace")
    generator = re.search(r"^CMAKE_GENERATOR:INTERNAL=(.+)$", cache, re.MULTILINE)
    compiler = re.search(r"^CMAKE_CXX_COMPILER:[^=]+=(.+)$", cache, re.MULTILINE)
    return generator[1] if generator else "?", Path(compiler[1]).name if compiler else "?", rows


def cache_scenario(cli, root, units, extra):
    """Build tree empty twice; only ccache objects survive the second run."""
    ccache = shutil.which("ccache")
    require(ccache, "--ccache kullanmak için ccache PATH üzerinde kurulu olmalı.")
    project = root / "terrain-cache"
    make_project(project, units)
    expected = f"Cost {expected_value(units)}"
    cache = project / ".tezgah/ccache"
    environment = {k: v for k, v in os.environ.items() if not k.startswith("CCACHE_")}
    environment.update({"CCACHE_DIR": str(cache), "CCACHE_REMOTE_STORAGE": "",
                        "CCACHE_CONFIGPATH": str(cache / "tezgah-local.conf")})

    def stats():
        if not cache.exists():
            return 0, 0
        values = {}
        text = subprocess.check_output([ccache, "--print-stats"], env=environment, text=True, timeout=30)
        for line in text.splitlines():
            key, value = line.split("\t", 1)
            values[key] = int(value)
        return values["cache_miss"], values["direct_cache_hit"] + values["preprocessed_cache_hit"]

    before = stats()
    rows = []
    for label in ("Boş nesne dizini / boş ccache", "Boş nesne dizini / dolu ccache"):
        binary, elapsed = run_cli(cli, project, "build", trusted=True,
                                  extra=[*extra, "--compiler-cache", "ccache"])
        actual = subprocess.check_output([binary], cwd=binary.parent, text=True, timeout=15).strip()
        require(actual == expected and len(object_state(project, "cmake-ccache")) == units + 1,
                f"ccache: eksik ya da eski çıktı: {actual!r}")
        after = stats()
        misses, hits = (now - old for now, old in zip(after, before))
        rows.append((label, elapsed, misses, hits, sha256(binary)))
        before = after
        if len(rows) == 1:
            require(misses >= units + 1, f"Boş ccache beklenen derlemeleri kaydetmedi: {misses}")
            (project / ".tezgah/cmake-ccache").rename(project / ".tezgah/cmake-ccache-cold")
    require(rows[1][3] >= units + 1, "Temiz ikinci derlemede ccache isabetleri yetersiz.")
    lines = ["### Tezgâh • yerel ccache ölçümü", "",
             "Her iki senaryoda da proje derleme dizini baştan oluşturuldu; ikinci turda "
             "yalnızca yerel derleyici önbelleği kaldı. Uygulama iki turda da çalıştırıldı.", "",
             "| Senaryo | CLI (ms) | Cache miss | Cache hit | SHA-256 |",
             "|---|---:|---:|---:|---|"]
    for label, elapsed, misses, hits, digest in rows:
        lines.append(f"| {label} | {elapsed} | {misses} | {hits} | `{digest}` |")
    return "\n".join(lines) + "\n"


def report(results, units, cache_report=""):
    lines = ["### Tezgâh • çok birimli CMake ölçümü", "",
             f"`{platform.system()} {platform.machine()}`, mantıksal işlemci: `{os.cpu_count()}`, "
             f"iki statik kütüphane ve bir uygulama; toplam **{units + 1} C++ birimi**.",
             "Temiz aşama boş derleme dizini kullanır; işletim sistemi diski önbelleği sıfırlanmaz. "
             "Süreler tek çalıştırmanın ölçümüdür, hız garantisi değildir. "
             "Nesne sayımına yalnızca örneğin .o/.obj dosyaları girer. Çıktı ayrıca çalıştırılır.", ""]
    for label, generator, compiler, rows in results:
        lines.extend([f"**{label}** · `{generator}` · `{compiler}`", "",
                      "| Senaryo | CLI (ms) | Duvar saati (ms) | CMake kur/derle (ms) | Derlenen C++ birimi | Çıktı | SHA-256 |",
                      "|---|---:|---:|---:|---:|---:|---|"])
        for case, tool_ms, wall_ms, changed, value, timings, digest in rows:
            configure = timings.get("CMake yapılandırma", "—")
            build = timings.get("CMake derleme", "—")
            lines.append(f"| {case} | {tool_ms} | {wall_ms} | {configure} / {build} | {changed} | {value} | `{digest}` |")
        lines.append("")
    summary = "\n".join(lines) + "\n" + cache_report
    print(summary)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as out:
            out.write(summary)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=REPO / "target/release" / ("tezgah" + EXE))
    parser.add_argument("--baseline-cli", type=Path)
    parser.add_argument("--ccache", action="store_true",
                        help="ayrıca boş/dolu yerel derleyici önbelleğini doğrula")
    parser.add_argument("--jobs", type=int, choices=range(1, 65), metavar="1..64",
                        help="yeni CLI için açık işçi sınırı (önceki CLI değişmez)")
    parser.add_argument("--units", type=int, default=32, choices=range(4, 129),
                        metavar="4..128")
    args = parser.parse_args()
    extra = ("--jobs", str(args.jobs)) if args.jobs else ()
    label = f"Yeni (--jobs {args.jobs})" if args.jobs else "Yeni (varsayılan)"
    executables = [(label, args.cli.resolve(strict=True), extra)]
    if args.baseline_cli:
        executables.insert(0, ("Önceki (varsayılan)", args.baseline_cli.resolve(strict=True), ()))
    with tempfile.TemporaryDirectory(prefix="tz-cmake-", dir=os.environ.get("RUNNER_TEMP")) as root:
        results = []
        for index, (label, cli, variant_args) in enumerate(executables):
            generator, compiler, rows = scenario(cli, Path(root) / f"terrain-{index}", args.units, variant_args)
            version = subprocess.check_output([cli, "--version"], timeout=15).decode().strip()
            results.append((label + " " + version, generator, compiler, rows))
        cache_report = cache_scenario(args.cli.resolve(strict=True), Path(root), args.units, extra) if args.ccache else ""
        report(results, args.units, cache_report)
