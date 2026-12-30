"""Exercise the opt-in resolver with an actual, initially empty Python on Windows.

Run after linking the release binaries and before installing any CI packaging tools.
Only the synthetic project below is built, and only on a disposable hosted runner.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

from check_builds import REPO, require, run_cli, sha256

PREPARE = ("--prepare-deps",)
REQUIREMENTS = "colorama==0.4.6\n"
NAME = "EnerjiTest"


def packages(interpreter):
    return subprocess.check_output([
        interpreter, "-I", "-c", "import importlib.metadata as m; "
        "print(sorted((d.name, d.version) for d in m.distributions()))"
    ], timeout=30).strip()


def fixture(root):
    project = root / "Enerji Örneği"
    project.mkdir()
    (project / "main.py").write_text(
        "import colorama\n"
        "from pathlib import Path\n"
        "p = Path(__file__).parent / 'veri' / 'olcum.csv'\n"
        "print(colorama.__version__, sum(map(int, p.read_text().splitlines())))\n",
        encoding="utf-8")
    (project / "olcum.csv").write_bytes(b"1\n2\n3\n")
    (project / "requirements.txt").write_text(REQUIREMENTS, encoding="utf-8")
    (project / "tezgah.json").write_text(json.dumps({
        "profile": "python", "entry": "main.py", "name": NAME,
        "python_data": [{"source": "olcum.csv", "dest": "veri"}]
    }), encoding="utf-8")
    archive = root / "Enerji test.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as target:
        for path in project.iterdir():
            target.write(path, "Enerji/" + path.name)
    return project, archive


def source_hashes(project):
    return {path.name: sha256(path) for path in project.iterdir() if path.is_file()}


def cancel_during_setup(cli, project, cache):
    """Do not send cancellation until the venv process has actually started."""
    signal = project.parent / "cancel"
    with tempfile.TemporaryFile() as log:
        proc = subprocess.Popen([
            cli, "build", "--project", project, "--json", "--trusted",
            *PREPARE, "--cancel-file", signal,
        ], stdout=log, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 60
            while proc.poll() is None and time.monotonic() < deadline:
                if next(cache.glob("*/pyvenv.cfg"), None):
                    signal.touch(exist_ok=False)
                    break
                time.sleep(.05)
            code = proc.wait(timeout=30)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
        log.seek(0)
        rows = [json.loads(line) for line in log]
    kinds = [e["kind"] for e in rows]
    require(signal.exists() and code == 130 and kinds[-1:] == ["canceled"] and
            "result" not in kinds, f"Kurulum iptali başarısız: {code}, {rows[-5:]!r}")
    require(not list(cache.glob("*/.ready")), "İptal edilen ortam kullanıma açıldı.")


def verify_package(output, root, quick):
    """Start only an isolated copy, so assets cannot leak in from the source."""
    require(output.is_relative_to(root), "Dağıtım geçici deneme dizininin dışında.")
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        if quick:
            app = shutil.copytree(output, Path(tmp) / "kopya")
            binary = app / (NAME + ".exe")
        else:
            binary = Path(shutil.copy2(output, tmp))
        require(binary.name == NAME + ".exe", "Yanlış çalıştırılabilir dosya.")
        result = subprocess.run([binary], cwd=tmp, capture_output=True, timeout=60)
        require(result.returncode == 0 and result.stdout.strip() == b"0.4.6 6",
                f"Paket bağımlılık/veri testi başarısız: {result.stderr[-1500:]!r}")


def check_cli(cli, root):
    # Match the user's error without modifying/uninstalling any runner packages.
    base = root / "base"
    subprocess.run([sys.executable, "-I", "-m", "venv", "--without-pip", base],
                   check=True, timeout=60)
    python = base / "Scripts/python.exe"
    os.environ["PATH"] = str(python.parent) + os.pathsep + os.environ["PATH"]
    require(packages(python) == b"[]", "Başlangıç ortamı boş değil.")
    previous = packages(sys.executable)
    project, archive = fixture(root)
    sources = source_hashes(project)
    archive_hash = sha256(archive)
    cache = Path(os.environ["LOCALAPPDATA"]) / "Tezgah/Python"
    run_cli(cli, project, "plan", extra=PREPARE)
    run_cli(cli, archive, "plan", extra=PREPARE)
    require(not list((cache.parent / "AktarilanProjeler").glob("*")),
            "ZIP ön izlemesi kalıcı çalışma alanı bıraktı.")
    run_cli(cli, project, "build", extra=PREPARE, reject=True, error_mentions=("--trusted",))
    require(not (project / ".tezgah").exists() and sources == source_hashes(project),
            "Önizleme veya onaysız istek kaynak dizinine yazdı.")
    run_cli(cli, project, "build", trusted=True, reject=True, error_mentions=("PyInstaller",))
    require(not cache.exists(), "Açık hazırlama onayı olmadan ortam oluşturuldu.")
    manifest = project / "requirements.txt"
    manifest.write_text("--no-index\n" + REQUIREMENTS, encoding="utf-8")
    run_cli(cli, project, "build", trusted=True, extra=PREPARE, reject=True)
    require(not cache.exists(), "Desteklenmeyen pip yönergesi ile kurulum başlatıldı.")
    manifest.write_text(REQUIREMENTS, encoding="utf-8")
    # Inherited pip options must not redirect installations outside the venv.
    target = root / "unwanted-pip-target"
    os.environ["PIP_TARGET"] = str(target)
    cancel_during_setup(cli, project, cache)
    print("Plan, izinler, geçersiz bildirim ve başlamış kurulumun iptali doğrulandı.")

    # ZIP + onedir + data reproduces the reported case. PyInstaller is deliberately
    # absent from requirements.txt: the tool itself must arrange the packager.
    first, first_ms = run_cli(cli, archive, "build", trusted=True,
                              extra=(*PREPARE, "--mode", "quick"),
                              expected_mode="quick", artifact_type="application-directory")
    verify_package(first, root, quick=True)
    require(sha256(archive) == archive_hash, "Kaynak ZIP değişti.")
    ready = list(cache.glob("*/.ready"))
    require(len(ready) == 1, "Tam olarak bir hazır Python ortamı bekleniyordu.")
    managed = ready[0].parent / "Scripts/python.exe"
    subprocess.run([managed, "-I", "-c",
                    "import colorama, PyInstaller, sys; from pathlib import Path; "
                    "assert colorama.__version__ == '0.4.6'; "
                    "assert int(PyInstaller.__version__.split('.')[0]) == 6; "
                    "assert all(Path(m.__file__).is_relative_to(sys.prefix) "
                    "for m in (colorama, PyInstaller))"], check=True, timeout=30)
    print(f"Temiz ortam → ZIP + hızlı klasör, EXE ve veri doğrulandı: {first_ms} ms.")

    # Reopen the actual imported folder, not a second copy. An ordinary ZIP
    # import uses a fresh workspace; matching declarations alone are not identity.
    project = next(p.parent for p in first.parents if p.name == ".tezgah")
    manifest = project / "requirements.txt"
    require(source_hashes(project) == sources, "ZIP aktarımı kaynakları değiştirdi.")
    second, second_ms = run_cli(cli, project, "build", trusted=True, extra=PREPARE,
                                expected_mode="standard")
    verify_package(second, root, quick=False)
    require(list(cache.glob("*/.ready")) == ready, "Aynı bağımlılıklar için ikinci ortam açıldı.")
    require(sources == source_hashes(project), "Kurulum kaynakları değiştirdi.")
    original = sha256(second)
    published = set(second.parent.parent.iterdir())
    manifest.write_text("colorama==99000.0.1\n", encoding="utf-8")
    run_cli(cli, project, "build", trusted=True, extra=PREPARE, reject=True)
    require(list(cache.glob("*/.ready")) == ready, "Başarısız kurulum hazır olarak işaretlendi.")
    require(sha256(second) == original and published == set(second.parent.parent.iterdir()),
            "Başarısız kurulum dağıtım klasörünü değiştirdi.")
    require(not target.exists(), "Sistemden gelen pip kurulum hedefi kullanıldı.")
    require(packages(python) == b"[]" and packages(sys.executable) == previous,
            "Temel veya sistem Python paketleri değişti.")
    print(f"Tek EXE ({second_ms} ms), ortamın yeniden kullanımı ve başarısız kurulum doğrulandı.")


def check_android_plans(cli, root):
    # Use the hosted runner's real JDK outside the project and off PATH.
    java = Path(os.environ["JAVA_HOME_17_X64"]).resolve(strict=True)
    require((java / "bin/javac.exe").is_file(), "Windows JDK 17 eksik.")
    project = shutil.copytree(REPO / "ornekler/android-merhaba", root / "android")
    (project / "gradlew.bat").write_bytes(b"@echo unexpected>ran.txt\r\n@exit /b 1\r\n")
    wrapper = project / "gradle/wrapper/gradle-wrapper.properties"
    wrapper.parent.mkdir(parents=True)
    env = os.environ.copy()
    env["PATH"] = str(Path(os.environ["SystemRoot"]) / "System32")
    env.pop("JAVA_HOME", None)

    def preview(version):
        wrapper.write_text(f"distributionUrl=https://services.gradle.org/distributions/"
                           f"gradle-{version}-bin.zip\n", encoding="utf-8")
        proc = subprocess.run([cli, "plan", "--project", project, "--profile", "android",
                               *PREPARE, "--json"], env=env, capture_output=True, timeout=30)
        rows = [json.loads(line) for line in proc.stdout.splitlines()]
        require(proc.returncode == 0 and not any(e["kind"] in {"error", "result"} for e in rows),
                f"Android planı oluşturulamadı: {rows[-5:]!r}")
        require(not (project / "ran.txt").exists() and not (project / ".tezgah").exists(),
                "Android ön izlemesi projeyi çalıştırdı veya önbelleğe yazdı.")
        return "\n".join(e.get("message", "") for e in rows)

    notes = preview("8.9")
    require("JDK 17" in notes and str(java).casefold() in notes.casefold(), notes)
    env["JAVA_HOME"] = str(java)
    (project / "app/build.gradle").write_text(
        "plugins { id 'com.android.application' version '4.1.0' }\n", encoding="utf-8")
    old = preview("6.8")
    require("JDK 17" in old and "uyumsuz" in old.casefold(), old)
    print("Gerçek yerel Windows JDK 17 keşfi ve uyumsuz Gradle uyarısı doğrulandı.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=REPO / "target/release/tezgah.exe")
    args = parser.parse_args()
    if os.name != "nt" or os.getenv("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("Bu ağ testi yalnızca geçici GitHub Windows makinesinde çalıştırılır.")
    with tempfile.TemporaryDirectory(prefix="tz-", dir=os.environ["RUNNER_TEMP"]) as folder:
        root = Path(folder).resolve()
        for key in ("PYTHONPATH", "PYTHONHOME", "VIRTUAL_ENV"):
            os.environ.pop(key, None)
        os.environ.update(LOCALAPPDATA=str(root / "local"), PYTHONUTF8="1",
                          PYINSTALLER_CONFIG_DIR=str(root / "pyi"), PYTHONNOUSERSITE="1")
        (root / "local").mkdir()
        cli = args.cli.resolve(strict=True)
        check_android_plans(cli, root)
        check_cli(cli, root)


if __name__ == "__main__":
    main()
