"""Benchmark both Tezgah modes with an already-downloaded official SQLite amalgamation."""
import argparse
import hashlib
import json
import re
import statistics
import subprocess
import tempfile
import time
import zipfile
from pathlib import Path

CMAKE = """cmake_minimum_required(VERSION 3.15)
project(sqlite_profiles C)
find_package(Threads REQUIRED)
add_library(sqlite STATIC sqlite3.c)
target_compile_definitions(sqlite PRIVATE SQLITE_THREADSAFE=0 SQLITE_OMIT_LOAD_EXTENSION)
add_executable(sqlite_probe main.c)
target_link_libraries(sqlite_probe PRIVATE sqlite Threads::Threads)
if(UNIX)
    target_link_libraries(sqlite_probe PRIVATE m)
endif()
"""
C_SOURCE = """#include <stdio.h>
#include "sqlite3.h"
int main(void) {
    sqlite3 *db = 0;
    sqlite3_stmt *q = 0;
    if (sqlite3_open(":memory:", &db) != SQLITE_OK) return 1;
    const char *sql = "WITH RECURSIVE nums(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM nums WHERE n < 100000) SELECT sum(n) FROM nums";
    if (sqlite3_prepare_v2(db, sql, -1, &q, 0) != SQLITE_OK) return 2;
    long long total = 0;
    for (int i=0; i<12; ++i) {
        if (sqlite3_step(q) != SQLITE_ROW) return 3;
        total += sqlite3_column_int64(q, 0);
        if (sqlite3_reset(q) != SQLITE_OK) return 4;
    }
    sqlite3_finalize(q);
    sqlite3_close(db);
    printf("%lld\\n", total);
    return total == 60000600000LL ? 0 : 5;
}
"""


def read_sources(path):
    with zipfile.ZipFile(path) as archive:
        files = {}
        for name in ("sqlite3.c", "sqlite3.h"):
            matches = [i for i in archive.infolist() if re.fullmatch(rf"sqlite-amalgamation-\d+/{re.escape(name)}", i.filename)]
            if len(matches) != 1 or not (0 < matches[0].file_size < 20 * 1024**2):
                raise ValueError(f"Expected one SQLite source: {name}")
            files[name] = archive.read(matches[0])
        return files


def run(cli, project, mode, jobs, files):
    project.mkdir()
    for name, contents in files.items():
        (project / name).write_bytes(contents)
    (project / "CMakeLists.txt").write_text(CMAKE, encoding="utf-8")
    (project / "main.c").write_text(C_SOURCE, encoding="utf-8")
    cmd = [str(cli), "build", "--project", str(project), "--profile", "cmake",
           "--mode", mode, "--jobs", str(jobs), "--trusted", "--json"]
    out = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", timeout=900)
    if out.returncode:
        raise RuntimeError(out.stdout[-5000:] + out.stderr[-1000:])
    row = json.loads(out.stdout.splitlines()[-1])
    if row["kind"] != "result" or row.get("mode") != mode or len(row["outputs"]) != 1:
        raise RuntimeError(f"Unexpected result: {row}")
    binary = Path(row["outputs"][0]).resolve()
    if not binary.is_relative_to(project):
        raise RuntimeError("Output escaped the test project.")
    times = []
    for _ in range(3):
        begin = time.perf_counter()
        got = subprocess.check_output([binary], cwd=project, timeout=45, text=True).strip()
        times.append(round((time.perf_counter()-begin)*1000))
        if got != "60000600000":
            raise RuntimeError(f"Unexpected SQLite query output: {got}")
    print(json.dumps({"mode":mode,"build_ms":row["elapsed_ms"],"binary_bytes":binary.stat().st_size,
                      "median_run_ms":statistics.median(times),"query_result":got,
                      "sha256":hashlib.sha256(binary.read_bytes()).hexdigest()}), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("cli", type=Path)
    parser.add_argument("sqlite_zip", type=Path)
    parser.add_argument("--jobs", type=int, default=2, choices=range(1,65))
    parser.add_argument("--first", choices=("quick","standard"), default="quick")
    a = parser.parse_args()
    files = read_sources(a.sqlite_zip)
    print(json.dumps({"jobs":a.jobs,"sqlite_archive_sha256":hashlib.sha256(a.sqlite_zip.read_bytes()).hexdigest()}), flush=True)
    with tempfile.TemporaryDirectory(prefix="tezgah-sqlite-modlari-") as scratch:
        for mode in (a.first, "standard" if a.first == "quick" else "quick"):
            run(a.cli.resolve(), Path(scratch)/mode, mode, a.jobs, files)


if __name__ == "__main__":
    main()
