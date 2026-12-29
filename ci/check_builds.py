"""End-to-end checks. Only execute this repository's trusted, isolated examples."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import zipfile

REPO = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run_cli(cli, project, operation, *, trusted=False, reject=False, extra=(), timings=None):
    args = [cli, operation, "--project", project, "--profile", "auto", "--json"]
    if trusted:
        args.append("--trusted")
    proc = subprocess.run([*args, *extra], capture_output=True, timeout=600)
    rows = [json.loads(line) for line in proc.stdout.splitlines()]
    kinds = [event["kind"] for event in rows]
    if reject:
        require(proc.returncode != 0 and kinds[-1:] == ["error"] and "result" not in kinds,
                "Hatalı derlemeye sonuç döndü veya hata bildirilmedi.")
        return
    if proc.returncode:
        raise RuntimeError(f"{project.name}: {operation} başarısız:\n"
                           + proc.stdout[-5000:].decode(errors="replace")
                           + proc.stderr[-1000:].decode(errors="replace"))
    require("plan" in kinds and "error" not in kinds, "Plan eksik veya hata bulundu.")
    if operation == "plan":
        require("result" not in kinds, "Ön izleme derleme sonucu bildirdi.")
        return
    require(kinds.count("result") == 1 and kinds[-1] == "result", "Tek bir sonuç bekleniyordu.")
    result = rows[-1]
    require(len(result["outputs"]) == 1, f"{project.name}: tek çıktı bekleniyordu.")
    output = Path(result["outputs"][0]).resolve(strict=True)
    require(output.is_file() and output.stat().st_size > 0, "Çıktı dosyası boş.")
    if project.is_dir():
        require(output.is_relative_to(project.resolve()), "Örnek proje dışına yazdı.")
    elapsed = result["elapsed_ms"]
    require(isinstance(elapsed, int) and elapsed >= 0, "Süre ölçümü yok.")
    if timings is not None:
        for event in rows:
            if event["kind"] == "timing":
                phase, duration = event["stage"], event["elapsed_ms"]
                require(isinstance(phase, str) and isinstance(duration, int) and duration >= 0,
                        "Derleme aşaması süre kaydı geçersiz.")
                timings[phase] = duration + timings.get(phase, 0)
    return output, elapsed


def verify_executable(file):
    if os.name == "nt":
        require(file.suffix.lower() == ".exe", f"Windows EXE değil: {file}")
    proc = subprocess.run([file], cwd=file.parent, capture_output=True, timeout=45)
    require(proc.returncode == 0 and proc.stdout.strip().endswith(b"calisti."),
            f"Örnek çıktı çalışmadı: {file}; çıkış {proc.returncode}")
    return sha256(file)


def verify_apk(file):
    require(file.suffix == ".apk", "APK uzantısı yok.")
    with zipfile.ZipFile(file) as apk:
        require(apk.testzip() is None, "APK CRC hatası.")
        for name, magic in [("AndroidManifest.xml", b"\x03\x00\x08\x00"), ("classes.dex", b"dex\n")]:
            with apk.open(name) as entry:
                require(entry.read(4) == magic, f"{name} beklenen yapıda değil.")
    sdk = Path(os.environ["ANDROID_HOME"]) / "build-tools"
    tools = [p for p in sdk.iterdir() if re.fullmatch(r"\d+\.\d+\.\d+", p.name)
             and (p / "aapt").is_file() and (p / "apksigner").is_file()]
    require(tools, "Android SDK: aapt veya apksigner bulunamadı.")
    selected = max(tools, key=lambda p: tuple(map(int, p.name.split("."))))
    manifest = subprocess.check_output([selected / "aapt", "dump", "badging", file], timeout=60)
    require(b"package: name='net.tezgah.ornek'" in manifest and
            b"launchable-activity: name='net.tezgah.ornek.MainActivity'" in manifest,
            "Örnek uygulama kimliği veya ana ekranı beklenen değerle uyuşmuyor.")
    subprocess.run([selected / "apksigner", "verify", file], check=True, timeout=60)
    return sha256(file)


def report(rows):
    lines = ["### Tezgâh • örnek derlemeler", "",
             "Aynı makinede temiz proje ve değişikliksiz tekrar. Araçlar önceden kurulu; "
             "süreler yalnızca bu işin ölçümüdür. Çıktı çalıştırma/doğrulama süreye dahil değil.", "",
             "| Örnek | İlk (ms) | Tekrar (ms) | İkinci çıktının SHA-256 değeri |",
             "|---|---:|---:|---|"]
    for name, first, repeat, digest in rows:
        lines.append(f"| {name} | {first} | {repeat} | `{digest}` |")
    summary = "\n".join(lines) + "\n"
    print(summary)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write(summary)


def pair(cli, project, verify):
    run_cli(cli, project, "plan")
    first, first_ms = run_cli(cli, project, "build", trusted=True)
    previous = verify(first)
    second, next_ms = run_cli(cli, project, "build", trusted=True)
    latest = verify(second)
    print(f"{project.name}: {first_ms} ms / {next_ms} ms; SHA-256: {previous} / {latest}")
    return project.name, first_ms, next_ms, latest


def desktop(cli):
    # Keep the first and second runs in one project, not the ZIP import cache.
    with tempfile.TemporaryDirectory(prefix="Tezgah test ", dir=os.getenv("RUNNER_TEMP")) as folder:
        root = Path(folder)
        cases = ("rust-merhaba", "python-merhaba", "node-merhaba", "cmake-merhaba", "ozel-derleme")
        for name in cases:
            shutil.copytree(REPO / "ornekler" / name, root / name,
                            ignore=shutil.ignore_patterns(".tezgah", "target", "*.exe", "__pycache__"))
        if os.name != "nt":
            # The repository's custom rustc command targets Windows by default.
            config = root / "ozel-derleme" / "tezgah.json"
            config.write_text(config.read_text().replace("merhaba.exe", "merhaba"))
        project = root / "rust-merhaba"
        archive = root / "Rust kaynak.zip"
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            for path in project.rglob("*"):
                if path.is_file():
                    z.write(path, path.relative_to(root))
        archive_digest = sha256(archive)
        run_cli(cli, project, "build", reject=True)
        require(not (project / "target").exists(), "Onay olmadan derlendi.")
        rows = [pair(cli, root / name, verify_executable) for name in cases]
        run_cli(cli, archive, "plan")
        binary, ms = run_cli(cli, archive, "build", trusted=True)
        require(sha256(archive) == archive_digest and not binary.is_relative_to(project),
                "ZIP kaynağı değişti veya eski çıktı kullanıldı.")
        rows.append(("Rust ZIP", ms, "—", verify_executable(binary)))
        # A previous good build must not become a false positive on a broken edit.
        project = root / "python-merhaba"
        dist = project / ".tezgah" / "dist"
        snapshot = {p: sha256(p) for p in dist.rglob("*") if p.is_file()}
        require(snapshot, "Hata denemesi için sağlam çıktı yok.")
        (project / "main.py").write_text("def eksik(:\n", encoding="utf-8")
        run_cli(cli, project, "build", trusted=True, reject=True)
        require(snapshot == {p: sha256(p) for p in dist.rglob("*") if p.is_file()},
                "Hatalı kaynak yeni çıktı yazdı veya önceki başarılı çıktıyı bozdu.")
        print("Güven onayı olmayan derleme ve sözdizimi hatası reddedildi; eski çıktılar korundu.")
        report(rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", type=Path, default=REPO / "target" / "release" / ("tezgah" + EXE))
    parser.add_argument("--android", type=Path, help="Gradle Wrapper hazırlanmış örnek proje")
    args = parser.parse_args()
    executable = args.cli.resolve(strict=True)
    if args.android:
        report([pair(executable, args.android.resolve(strict=True), verify_apk)])
    else:
        os.environ.pop("CARGO_TARGET_DIR", None)
        desktop(executable)
