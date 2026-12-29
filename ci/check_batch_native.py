"""Run the installed command's queue with actual Go and Python programs."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from check_builds import EXE, REPO, require, verify_executable


def check(tool):
    with tempfile.TemporaryDirectory(prefix="tezgah-real-queue-") as temp:
        work = Path(temp)
        queue = work / "kuyruk"
        queue.mkdir()
        for name in ("go", "python"):
            shutil.copytree(REPO / "ornekler" / (name + "-merhaba"), queue / (name + " proje"))
        manifest = queue / "liste.json"
        manifest.write_text(json.dumps({"projects": [
            {"path": name + " proje", "profile": name, "mode": "standard", "jobs": 1}
            for name in ("go", "python")
        ]}), encoding="utf-8")
        env = dict(os.environ, GOTOOLCHAIN="local", GOFLAGS="", GOPROXY="off", GOSUMDB="off")

        def run(*extra):
            proc = subprocess.run([tool, "batch", "--json", "--file", manifest, *extra],
                                  cwd=work, env=env, capture_output=True, timeout=240)
            require(proc.returncode == 0, (proc.stdout + proc.stderr)[-6000:].decode("utf-8", "replace"))
            rows = [json.loads(line) for line in proc.stdout.splitlines()]
            require(rows[-1]["kind"] == "batch_result" and rows[-1]["status"] == "ok", "Missing successful queue result")
            return rows

        plan = run()
        require(plan[-1]["planned"] == 2 and plan[-1]["built"] == 0 and not list(queue.rglob(".tezgah")),
                "Default preview executed or wrote into a project")
        rows = run("--trusted")
        require(rows[-1]["built"] == 2, "Two actual build results required")
        states = [(r["index"], r["status"]) for r in rows if r["kind"] == "batch_item"]
        require(states == [(1, "started"), (1, "built"), (2, "started"), (2, "built")], "Jobs were not serial")
        emitted = [(r["index"], r["event"]["outputs"]) for r in rows
                   if r["kind"] == "batch_project_event" and r["event"]["kind"] == "result"]
        require([i for i, _ in emitted] == [1, 2] and all(len(out) == 1 for _, out in emitted),
                "Missing per-project executable")
        for index, outputs in emitted:
            path = Path(outputs[0]).resolve(strict=True)
            name = ("go", "python")[index - 1]
            project = (queue / (name + " proje")).resolve(strict=True)
            require(path.is_relative_to(project), f"Unexpected output location: {path.name} for {project.name}")
            isolated = work / (name + " isolated")
            isolated.mkdir()
            verify_executable(shutil.copy2(path, isolated / ("program" + EXE)))
        print(f"Serial Go + Python standalone outputs ran successfully; queue {rows[-1]['elapsed_ms']} ms.")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve(strict=True))
