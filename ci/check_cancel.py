"""Verify the released CLI cancels an already-started trusted build."""
import argparse
import json
import os
from pathlib import Path
from queue import Empty, Queue
import subprocess
import sys
import tempfile
from threading import Thread
from time import monotonic

from check_builds import EXE, REPO, require


def cancel(executable, project):
    (project / "build.py").write_text(
        "import threading\n"
        "from pathlib import Path\n"
        "print('CANCEL_FIXTURE_RUNNING', flush=True)\n"
        "threading.Event().wait(25)\n"
        "Path('unexpected.txt').write_text('should not complete')\n",
        encoding="utf-8",
    )
    (project / "tezgah.json").write_text(json.dumps({
        "profile": "custom",
        "command": str(Path(sys.executable).resolve()),
        "args": ["build.py"],
        "outputs": ["unexpected.txt"],
    }), encoding="utf-8")
    signal = project / ".cancel"
    proc = subprocess.Popen([
        executable, "build", "--trusted", "--json", "--project", project,
        "--cancel-file", signal,
    ], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    events = Queue()

    def read():
        with proc.stdout:
            for line in proc.stdout:
                events.put(line)
        events.put(None)

    reader = Thread(target=read, daemon=True)
    reader.start()
    deadline = monotonic() + 40
    rows = []
    canceled_after_start = False
    try:
        while True:
            remaining = deadline - monotonic()
            require(remaining > 0, "İptal testi zaman aşımına uğradı.")
            try:
                item = events.get(timeout=remaining)
            except Empty as err:
                raise RuntimeError("İptal testi zaman aşımına uğradı.") from err
            if item is None:
                break
            event = json.loads(item)
            rows.append(event)
            if not canceled_after_start and "CANCEL_FIXTURE_RUNNING" in event.get("message", ""):
                signal.touch(exist_ok=False)
                canceled_after_start = True
        status = proc.wait(timeout=5)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        reader.join(timeout=5)
    kinds = [event["kind"] for event in rows]
    require(canceled_after_start, f"Derleme aracı başlatılamadı: {rows!r}")
    require(status == 130 and kinds[-1:] == ["canceled"] and kinds.count("canceled") == 1,
            f"İptal sözleşmesi bozuk: çıkış {status}, olaylar {rows!r}")
    require("result" not in kinds and not (project / "unexpected.txt").exists(),
            "İptal edilen iş başarılı çıktı bildirdi.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=REPO / "target/release" / ("tezgah" + EXE))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="tz-cancel-", dir=os.environ.get("RUNNER_TEMP")) as folder:
        cancel(args.cli.resolve(strict=True), Path(folder))
    print("Başlamış derleme iptal edildi: çıkış 130, canceled olayı, paket yok.")
