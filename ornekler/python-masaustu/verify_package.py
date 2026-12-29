"""Build Sarf Defteri through Tezgâh, then exercise the stand-alone package."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


EXPECTED = {
    "pencere": "Sarf Defteri",
    "dugmeler": ["kaydet", "sil"],
    "gecersiz_adet_reddedildi": True,
    "tablo": [["Ölçü şeridi", 2]],
    "sqlite_tekrar_acildi": [["Ölçü şeridi", 2]],
    "sqlite_butunluk": "ok",
}
HERE = Path(__file__).resolve().parent


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(cmd, *, seconds, environment, directory, context):
    result = subprocess.run(
        cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        env=environment, cwd=directory, timeout=seconds, check=False,
    )
    if result.returncode:
        logs = result.stdout[-5000:] + result.stderr[-2000:]
        raise RuntimeError(f"{context} başarısız ({result.returncode}).\n" + logs.decode("utf-8", "replace"))
    return result.stdout


def verify(cli, compression=None):
    with tempfile.TemporaryDirectory(prefix="tz-tk-", dir=os.getenv("RUNNER_TEMP")) as tmp:
        tmp = Path(tmp).resolve()
        src = tmp / "Kaynak Örnek"
        src.mkdir()
        run_dir = tmp / "Bağımsız Uygulama"
        run_dir.mkdir()
        stage_dir = tmp / "pyi-temp"
        stage_dir.mkdir()
        for name in ("main.py", "tezgah.json"):
            shutil.copyfile(HERE / name, src / name)
        environment = {
            key: value for key, value in os.environ.items()
            if key.upper() not in {"PYTHONPATH", "PYTHONHOME"}
        }
        environment.update(
            PATH=str(Path(sys.executable).parent) + os.pathsep + environment["PATH"],
            PYTHONUTF8="1", PYTHONNOUSERSITE="1", PYINSTALLER_CONFIG_DIR=str(tmp / "pyinstaller"),
        )
        version = run(
            [cli, "--version"], seconds=3, environment=environment, directory=tmp,
            context="Tezgâh sürümü",
        ).decode("utf-8").strip()
        optional = ["--python-compression", compression] if compression else []
        raw = run(
            [cli, "build", "--project", src, "--mode", "standard", "--trusted", "--json",
             "--cancel-file", tmp / "iptal", *optional],
            seconds=65, environment=environment, directory=tmp, context="Tek dosya derlemesi",
        )
        events = [json.loads(line) for line in raw.splitlines()]
        result = events[-1]
        require(
            sum(e["kind"] == "result" for e in events) == 1
            and result["kind"] == "result" and result["mode"] == "standard"
            and result["artifact_type"] == "files" and len(result["outputs"]) == 1,
            "Tek bir standart çalıştırılabilir dosya bekleniyor.",
        )
        artifact = Path(result["outputs"][0])
        expected_name = "SarfDefteri.exe" if os.name == "nt" else "SarfDefteri"
        require(
            artifact.name == expected_name and artifact.resolve(strict=True).is_relative_to(src),
            "Derlenen dosya adı veya yolu beklenenle eşleşmedi.",
        )
        copy = run_dir / artifact.name
        shutil.copy2(artifact, copy)
        require(list(run_dir.iterdir()) == [copy], "Çalıştırma dizininde EXE dışında dosya var.")
        report = run_dir / "sonuc.json"
        require(not report.exists(), "Başlamadan önce test raporu mevcut.")
        if os.name == "nt":
            runtime_env = dict(environment)
            runtime_env.update(
                # A frozen executable must not resolve the Python toolchain
                # from PATH, nor read the source project's local environment.
                PATH=str(Path(os.environ["SystemRoot"]) / "System32"),
                TEMP=str(stage_dir), TMP=str(stage_dir),
            )
        else:
            runtime_env = dict(environment, TMPDIR=str(stage_dir))
        run(
            [copy, "--smoke", report], seconds=18, environment=runtime_env,
            directory=run_dir, context="Bağımsız Tk penceresi",
        )
        require(report.is_file() and report.stat().st_size < 2048, "Taze Tk test raporu yazılmadı.")
        require(json.loads(report.read_text(encoding="utf-8")) == EXPECTED,
                "Widget sonuçları veya kalıcı SQLite satırı beklenenle eşleşmedi.")
        require(set(run_dir.iterdir()) == {copy, report}, "Uygulama dizinine beklenmeyen dosya geldi.")
        with copy.open("rb") as file:
            digest = hashlib.file_digest(file, "sha256").hexdigest()
        return {"tezgah": version, "platform": sys.platform, "compression": compression or "default", "bytes": copy.stat().st_size,
                "sha256": digest, "smoke": EXPECTED}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--compression", choices=("standard", "fast"))
    args = parser.parse_args()
    result = verify(args.cli.resolve(strict=True), args.compression)
    text = json.dumps(result, ensure_ascii=False, sort_keys=True, indent=2) + "\n"
    if args.report:
        with args.report.open("x", encoding="utf-8") as output:
            output.write(text)
    print(text, end="")


if __name__ == "__main__":
    main()
