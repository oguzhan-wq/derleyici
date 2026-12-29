"""Measure a generated multi-TU CMake workload, not startup or a sleep loop.

Example: python ci/benchmark_cmake.py --cli target/release/tezgah --units 64
Pass --baseline-cli to repeat the same workload with a previous Tezgâh build on
the same host. --ccache separately measures building twice from an empty build
directory, with/without populated local ccache entries. --compare-modes builds
identical sources under each profile, then separately times useful work inside
each executable. These figures are not general performance guarantees.
For controlled runs set TEZGAH_EXPECT_CXX to the absolute, unquoted compiler
path (PowerShell: (Get-Command cl.exe).Source). A different generator may use
different flags, SDK or linker even when the compiler is identical.
"""
import argparse
import os
from pathlib import Path
import platform
import re
import shutil
from statistics import median
import subprocess
import tempfile
from time import perf_counter
from typing import NamedTuple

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


def make_project(directory, units, *, timed=False):
    directory.mkdir()
    half = units // 2
    for i in range(units):
        (directory / f"unit_{i:03}.cpp").write_text(source(i), encoding="utf-8")
    declarations = "".join(f"std::uint64_t unit_{i:03}(std::string_view);\n" for i in range(units))
    calls = "".join(f"    total += unit_{i:03}(edge);\n" for i in range(units))
    main = "#include <cstdint>\n#include <iostream>\n#include <string_view>\n"
    if timed:
        main += "#include <charconv>\n#include <chrono>\n#include <string>\n#include <system_error>\n"
        main += declarations
        main += (
            "int main(int argc, char** argv) {\n"
            "    if (argc != 2) return 1;\n"
            "    const std::string_view parameter = argv[1];\n"
            "    unsigned repeats = 0;\n"
            "    const auto parsed = std::from_chars(parameter.data(), parameter.data() + parameter.size(), repeats);\n"
            "    if (parsed.ec != std::errc{} || parsed.ptr != parameter.data() + parameter.size() || repeats < 1 || repeats > 2000) return 2;\n"
            "    std::uint64_t total = 0;\n"
            "    const auto start = std::chrono::steady_clock::now();\n"
            "    for (unsigned i = 0; i < repeats; ++i) {\n"
            "        const std::string edge = std::to_string(13 + i % 9);\n"
            + "".join("    " + call + "\n" for call in calls.splitlines())
            + "    }\n"
            "    const auto elapsed = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - start).count();\n"
            "#ifdef NDEBUG\n"
            '    std::cout << "Release ";\n'
            "#else\n"
            '    std::cout << "Debug ";\n'
            "#endif\n"
            '    std::cout << total << " " << elapsed << "\\n";\n'
            "}\n"
        )
    else:
        main += declarations
        main += "int main() {\n    const std::string_view edge = \"13\";\n    std::uint64_t total = 0;\n"
        main += calls + '    std::cout << "Cost " << total << "\\n";\n}\n'
    (directory / "main.cpp").write_text(main, encoding="utf-8")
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


def expected_value(units, boundary=13):
    score = 0
    for tile in range(units):
        samples = sorted((i * (tile + 3) + tile * tile + boundary) % 257 for i in range(97))
        clip = max(samples[len(samples) // 2], tile)
        score += sum(min(sample, clip) for sample in samples)
    return score


def object_state(directory, units, generator, build="cmake", configuration="Release"):
    # The workload fixes which target owns each generated translation unit.
    # A recursive basename walk also sees compiler helper objects (e.g. a
    # main.obj from a probe). Count only exact target-owned locations.
    tree = directory / ".tezgah" / build
    targets = [("main", "terrain_cost")] + [
        (f"unit_{i:03}", "zone_a" if i < units // 2 else "zone_b")
        for i in range(units)
    ]
    visual_studio = generator.startswith("Visual Studio ")
    ninja = generator in ("Ninja", "Ninja Multi-Config")
    require(visual_studio or ninja or "Makefiles" in generator,
            f"C++ nesne dizilimi doğrulanamayan CMake üreticisi: {generator}")
    rows = {}
    for name, target in targets:
        if visual_studio:
            folder = tree / f"{target}.dir" / configuration
            names = (f"{name}.obj", f"{name}.cpp.obj")
        else:
            folder = tree / "CMakeFiles" / f"{target}.dir"
            if generator == "Ninja Multi-Config":
                folder /= configuration
            names = (f"{name}.cpp.o", f"{name}.cpp.obj")
        candidates = [folder / filename for filename in names if (folder / filename).is_file()]
        require(len(candidates) == 1,
                f"{target}/{name}.cpp için beklenen tek nesne dosyası bulunamadı: "
                f"dizin={folder}, beklenen={names!r}, bulunan={candidates!r}")
        item = candidates[0]
        stat = item.stat()
        rows[name] = (stat.st_mtime_ns, sha256(item))
    return rows


class Toolchain(NamedTuple):
    generator: str
    compiler: Path
    digest: str


def exact_compiler(value):
    path = Path(value)
    require(path.is_absolute(), f"C++ derleyici yolu mutlak değil: {value!r}")
    compiler = path.resolve(strict=True)
    require(compiler.is_file(), f"C++ derleyici ikilisi bulunamadı: {compiler}")
    return compiler


def cmake_toolchain(directory, subdir):
    build = directory / ".tezgah" / subdir
    cache = (build / "CMakeCache.txt").read_text(encoding="utf-8", errors="replace")
    generator = re.search(r"^CMAKE_GENERATOR:INTERNAL=(.+)$", cache, re.MULTILINE)
    entry = re.search(r"^CMAKE_CXX_COMPILER:[^=]+=(.+)$", cache, re.MULTILINE)
    compilers = [entry[1]] if entry else []
    if not compilers:
        # Some Visual Studio generators store compiler discovery only in the
        # generated toolchain file, not as a CMakeCache.txt entry.
        for info in sorted((build / "CMakeFiles").glob("*/CMakeCXXCompiler.cmake")):
            text = info.read_text(encoding="utf-8", errors="replace")
            match = re.search(r'^set\(CMAKE_CXX_COMPILER "([^"]+)"\)', text, re.MULTILINE)
            if match:
                compilers.append(match[1])
    require(generator and compilers, f"CMake üreticisi/derleyicisi okunamadı: {build}")
    paths = {exact_compiler(raw) for raw in compilers}
    require(len(paths) == 1, f"Birden fazla C++ derleyicisi kaydedilmiş: {paths!r}")
    compiler = paths.pop()
    if (wanted := os.environ.get("TEZGAH_EXPECT_CXX")) is not None:
        expected = exact_compiler(wanted)
        require(compiler == expected, f"Farklı C++ derleyicisi kullanıldı: gerçek={compiler}, beklenen={expected}")
    return Toolchain(generator[1], compiler, sha256(compiler))


def scenario(cli, directory, units, extra=()):
    make_project(directory, units)
    expected = expected_value(units)
    edit = units // 2  # first tile of zone_b; zone_a should not recompile
    run_cli(cli, directory, "plan", extra=extra)
    previous = {}
    first_toolchain = None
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
        toolchain = cmake_toolchain(directory, "cmake")
        require(first_toolchain is None or toolchain == first_toolchain,
                "Derleme turunda CMake üreticisi veya C++ derleyicisi değişti.")
        first_toolchain = toolchain
        current = object_state(directory, units, toolchain.generator)
        changed = [name for name, state in current.items() if state != previous.get(name)]
        require(len(changed) == expected_count, f"{label}: değişen birimler {changed!r}")
        if expected_count == 1:
            require(changed == [f"unit_{edit:03}"], "Yanlış birim yeniden derlendi.")
        previous = current
        digest = sha256(binary)
        rows.append((label, tool_ms, wall_ms, len(changed), value, timings, digest))
    require(rows[0][-1] != rows[-1][-1], "Kaynak değişikliği çıktı SHA-256 değerine yansımadı.")
    return first_toolchain, rows


def cache_scenario(cli, root, units, extra, mode="standard"):
    """Build tree empty twice; only ccache objects survive the second run."""
    ccache = shutil.which("ccache")
    require(ccache, "--ccache kullanmak için ccache PATH üzerinde kurulu olmalı.")
    project = root / f"terrain-cache-{mode}"
    make_project(project, units)
    build = "cmake-ccache-debug" if mode == "quick" else "cmake-ccache"
    mode_arg = ("--mode", mode) if mode == "quick" else ()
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
    first_toolchain = None
    for label in ("Boş nesne dizini / boş ccache", "Boş nesne dizini / dolu ccache"):
        binary, elapsed = run_cli(cli, project, "build", trusted=True,
                                  extra=(*extra, "--compiler-cache", "ccache", *mode_arg),
                                  expected_mode=mode if mode == "quick" else None)
        actual = subprocess.check_output([binary], cwd=binary.parent, text=True, timeout=15).strip()
        toolchain = cmake_toolchain(project, build)
        require(first_toolchain is None or toolchain == first_toolchain,
                "ccache turları aynı CMake üreticisi ve derleyici ile çalışmadı.")
        first_toolchain = toolchain
        configuration = "Debug" if mode == "quick" else "Release"
        require(actual == expected and len(object_state(project, units, toolchain.generator, build, configuration)) == units + 1,
                f"ccache: eksik ya da eski çıktı: {actual!r}")
        after = stats()
        misses, hits = (now - old for now, old in zip(after, before))
        rows.append((label, elapsed, misses, hits, sha256(binary)))
        before = after
        if len(rows) == 1:
            require(misses >= units + 1, f"Boş ccache beklenen derlemeleri kaydetmedi: {misses}")
            (project / ".tezgah" / build).rename(project / ".tezgah" / (build + "-cold"))
    require(rows[1][3] >= units + 1, "Temiz ikinci derlemede ccache isabetleri yetersiz.")
    lines = [f"### Tezgâh • yerel ccache ölçümü ({mode})", "",
             "Her iki senaryoda da proje derleme dizini baştan oluşturuldu; ikinci turda "
             "yalnızca yerel derleyici önbelleği kaldı. Uygulama iki turda da çalıştırıldı.", "",
             "| Senaryo | CLI (ms) | Cache miss | Cache hit | SHA-256 |",
             "|---|---:|---:|---:|---|"]
    for label, elapsed, misses, hits, digest in rows:
        lines.append(f"| {label} | {elapsed} | {misses} | {hits} | `{digest}` |")
    return "\n".join(lines) + "\n"


def compare_modes(cli, root, units, extra):
    iterations = 300
    edges = [expected_value(units, boundary) for boundary in range(13, 22)]
    expected = sum(edges[i % len(edges)] for i in range(iterations))
    first_sources = None
    first_toolchain = None
    rows = []
    for mode, flavor, subdir in (
        ("standard", "Release", "cmake"),
        ("quick", "Debug", "cmake-debug"),
    ):
        project = root / f"mode-{mode}"
        make_project(project, units, timed=True)
        sources = {path.name: sha256(path) for path in project.iterdir()}
        require(first_sources is None or sources == first_sources, "Modlar farklı kaynak satırlarını derledi.")
        first_sources = sources
        started = perf_counter()
        binary, build_ms = run_cli(cli, project, "build", trusted=True,
                                   extra=(*extra, "--mode", mode), expected_mode=mode)
        wall_ms = round((perf_counter() - started) * 1000)
        toolchain = cmake_toolchain(project, subdir)
        require(len(object_state(project, units, toolchain.generator, subdir, flavor)) == units + 1,
                f"{mode}: tüm nesneler temiz dizinde üretilmedi.")
        require(first_toolchain is None or toolchain == first_toolchain,
                "Modlar aynı CMake derleyicisi ve üreticisini kullanmadı.")
        first_toolchain = toolchain
        samples = []
        for _ in range(3):
            stdout = subprocess.check_output([binary, str(iterations)], cwd=binary.parent,
                                             text=True, timeout=45).split()
            require(len(stdout) == 3 and stdout[:2] == [flavor, str(expected)],
                    f"{mode}: beklenen yapılandırma veya hesap sonucu yanlış: {stdout!r}")
            samples.append(int(stdout[2]))
        rows.append((mode, flavor, build_ms, wall_ms, median(samples) / 1000,
                     binary.stat().st_size, expected))
    lines = ["", "### Tezgâh • Hızlı / Standart (CMake)", "",
             "Aynı kaynaklar iki ayrı boş proje dizininde, aynı derleyici ve üretici ile derlendi. "
             "Sıra: Standart, sonra Hızlı. Sistem önbelleği temizlenmedi. "
             f"Çalışma süresi, program içinde {iterations} gerçek hesaplamanın üç ölçüm medyanıdır; "
             "başlatma ve derleme bu ölçüme dahil değildir. Her çıktı aynı hesap sonucuyla doğrulanır. "
             "Debug optimizasyonu kapalı olabilir ve dağıtım sürümü değildir.", "",
             f"Üretici: {first_toolchain.generator} · Derleyici: {first_toolchain.compiler} "
             f"· SHA-256: {first_toolchain.digest}", "",
             "| Mod | Yapılandırma | Derleme (ms) | Duvar saati (ms) | Program içi medyan (ms) | Çıktı bayt | Hesap sonucu |",
             "|---|---|---:|---:|---:|---:|---:|"]
    for mode, flavor, build_ms, wall_ms, work_ms, size, result in rows:
        lines.append(f"| {mode} | {flavor} | {build_ms} | {wall_ms} | {work_ms:.3f} | {size} | {result} |")
    return "\n".join(lines) + "\n"


def report(results, units, cache_report=""):
    lines = ["### Tezgâh • çok birimli CMake ölçümü", "",
             f"`{platform.system()} {platform.machine()}`, mantıksal işlemci: `{os.cpu_count()}`, "
             f"iki statik kütüphane ve bir uygulama; toplam **{units + 1} C++ birimi**.",
             "Temiz aşama boş derleme dizini kullanır; işletim sistemi diski önbelleği sıfırlanmaz. "
             "Süreler tek çalıştırmanın ölçümüdür, hız garantisi değildir. "
             "Nesne sayımı yalnızca örneğin hedef dizinlerindeki .o/.obj dosyalarına bakar. "
             "Derleyici yolu ve SHA-256 kaydedilir. Aynı ikili kullanılsa bile üreticilerin "
             "derleme/bağlama seçenekleri ve SDK ayarları farklı olabilir. Çıktı ayrıca çalıştırılır.", ""]
    for label, toolchain, rows in results:
        lines.extend([f"**{label}** · {toolchain.generator}",
                      f"Derleyici: {toolchain.compiler} · SHA-256: {toolchain.digest}", "",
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
    parser.add_argument("--compare-modes", action="store_true",
                        help="ayrıca temiz Standart/Release ve Hızlı/Debug yapılarını karşılaştır")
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
            toolchain, rows = scenario(cli, Path(root) / f"terrain-{index}", args.units, variant_args)
            version = subprocess.check_output([cli, "--version"], timeout=15).decode().strip()
            results.append((label + " " + version, toolchain, rows))
        cache_report = cache_scenario(args.cli.resolve(strict=True), Path(root), args.units, extra) if args.ccache else ""
        if args.ccache and args.compare_modes:
            cache_report += "\n" + cache_scenario(args.cli.resolve(strict=True), Path(root), args.units, extra, mode="quick")
        mode_report = compare_modes(args.cli.resolve(strict=True), Path(root), args.units, extra) if args.compare_modes else ""
        report(results, args.units, cache_report + mode_report)
