"""Switch compression in-place for a folder and a reusable ZIP, using the perf venv."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

from benchmark_python_compression import LEVEL, PY, check_compression
from check_builds import EXE, require, sha256


def exercise(cli, root, use_zip):
    root.mkdir()
    project = root / "Gecis"
    project.mkdir()
    # A nontrivial main script ensures compressed level-1 and level-9 data differ.
    values = list((n * 31) % 569 for n in range(4096))
    (project / "main.py").write_text(f"print(sum({values}))\n", encoding="utf-8")
    (project / "tezgah.json").write_text(
        '{"name":"Gecis","profile":"python","python_compression":"fast"}', encoding="utf-8")
    source = project
    if use_zip:
        source = root / "src.zip"
        with zipfile.ZipFile(source, "w", zipfile.ZIP_DEFLATED) as zip_out:
            for child in project.iterdir():
                zip_out.write(child, f"Gecis/{child.name}")

    env = {k: v for k, v in os.environ.items() if k.upper() not in ("PYTHONPATH", "PYTHONHOME")}
    env.update(PATH=str(PY.parent) + os.pathsep + env["PATH"], PYTHONNOUSERSITE="1",
               PYINSTALLER_CONFIG_DIR=str(root/"pyi"), PYTHONUTF8="1", PYTHONHASHSEED="0")
    env["LOCALAPPDATA" if os.name == "nt" else "XDG_CACHE_HOME"] = str(root/"i")
    original = {p: sha256(p) for p in project.iterdir()}
    if use_zip:
        original[source] = sha256(source)
    previous = {}
    workspace = None
    argv = [cli, "build", "--json", "--trusted", "--profile", "python", "--mode", "standard",
            "--project", source, "--cancel-file", root / "request.cancel"]
    if use_zip:
        argv.append("--reuse-zip")
    # No source or config edits: only the effective compression setting changes.
    for override, inherited, expected in [(None, "9", 1), ("standard", "1", 9), ("fast", "9", 1),
                                           (None, "9", 1)]:
        env[LEVEL] = inherited
        cmd = [*argv, "--python-compression", override] if override else argv
        run = subprocess.run(cmd, env=env, cwd=root, capture_output=True, timeout=300)
        require(run.returncode == 0, (run.stdout[-2500:] + run.stderr[-500:]).decode(errors="replace"))
        records = [json.loads(line) for line in run.stdout.splitlines()]
        result = records[-1]
        require(result["kind"] == "result" and len(result["outputs"]) == 1
                and result["mode"] == "standard" and result["artifact_type"] == "files",
                "Expected one single-file binary")
        binary = Path(result["outputs"][0]).resolve(strict=True)
        require(binary.is_relative_to(root) and binary.name == "Gecis" + EXE
                and binary not in previous, "Wrong or recycled output")
        if workspace is None:
            workspace = binary.parents[3]
        require(binary.parents[3] == workspace, "Unexpected workspace change")
        check_compression(binary, expected)
        with tempfile.TemporaryDirectory(dir=root) as d:
            local = shutil.copy2(binary, Path(d) / binary.name)
            got = subprocess.check_output([local], cwd=d, env=env, timeout=60)
            require(got.strip() == str(sum(values)).encode(), "Wrong result")
        previous[binary] = sha256(binary)
        require(all(sha256(p) == h for p, h in {**original, **previous}.items()),
                "A source or earlier output was modified")
        print(f"{root.name} {override or 'profile'}: inherited={inherited}, level={expected}, "
              f"output OK, {result['elapsed_ms']} ms", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="tz-", dir=os.getenv("RUNNER_TEMP")) as temp:
        root = Path(temp).resolve()
        exercise(cli, root/"folder", False)
        exercise(cli, root/"zip", True)


if __name__ == "__main__":
    main()
