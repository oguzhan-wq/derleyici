"""Package and run the repository's trusted dynamic price-list example on Windows or Linux.

python ci/check_python_assets.py --cli target/release/tezgah.exe [--zip]
Only temporary, explicitly enumerated input files are built. Requires PyInstaller 6.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from unittest.mock import patch
import zipfile

from PyInstaller.archive.writers import CArchiveWriter

from check_builds import EXE, REPO, require, run_cli, sha256

FIXTURE = REPO / "ci/python_assets"
ASSET = "girdi/fiyat listesi.json"
FILES = ("main.py", "tezgah.json", ASSET,
         "ornek_kurallar/__init__.py", "ornek_kurallar/toptan.py")
PLUGIN = "ornek_kurallar.toptan"
BINARY = "Sepet" + EXE


class RawNamesWriter(CArchiveWriter):
    """Real CArchive encoding; skip path cleanup to test malformed raw names."""

    def _write_entry(self, file, entry):
        name, payload, compressed, code = entry
        return self._write_blob(file, payload, name, code, compress=compressed)


def archive_cases(root):
    spec = importlib.util.spec_from_file_location("verify_python_data", REPO / "src/verify_python_data.py")
    verifier = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(verifier)
    path = root / "archive.pkg"
    name = "katalog\\fiyat listesi.json"
    data = b'{"discount": 10}'
    digest = hashlib.sha256(data).hexdigest()
    for code in ("x", "b"):
        RawNamesWriter(str(path), [(name, data, True, code)], pylib_name="python.dll")
        archive = verifier.open_archive(path, windows=True)
        with path.open("rb") as file:
            verifier.verify_entry(archive, file, "Katalog/fiyat listesi.json", len(data), digest)
            try:
                verifier.verify_entry(archive, file, name, len(data), "0" * 64)
            except ValueError as error:
                require(str(error) == "content mismatch", repr(error))
            else:
                raise AssertionError("CArchive içeriğinin özeti denetlenmedi.")

    for bad, message in ((name, "duplicate archive entry"),
                         ("Katalog/fiyat listesi.json", "duplicate archive path"),
                         ("katalog/../fiyat listesi.json", "invalid archive path"),
                         ("C:\\katalog\\fiyat listesi.json", "invalid archive path"),
                         ("katalog/fiyat listesi.json.", "invalid archive path")):
        RawNamesWriter(str(path), [(name, data, True, "b"), (bad, data, False, "x")],
                       pylib_name="python.dll")
        try:
            verifier.open_archive(path, windows=True)
        except ValueError as error:
            require(str(error) == message, repr(error))
        else:
            raise AssertionError(f"Bozuk CArchive kaydı kabul edildi: {bad!r}")
    print("Windows CArchive: normal/çalıştırılabilir veri, yanlış içerik, çift kayıt ve kaçış doğrulandı.",
          flush=True)


def copy_project(project):
    for name in FILES:
        (project / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(FIXTURE / name, project / name)


def plan(cli, project, mode):
    command = [cli, "plan", "--project", project, "--mode", mode, "--json"]
    raw = subprocess.run(command, capture_output=True, timeout=30)
    require(not raw.returncode, raw.stdout.decode(errors="replace"))
    events = [json.loads(line) for line in raw.stdout.splitlines()]
    require(not any(e["kind"] in {"result", "error"} for e in events), "Plan derleme yaptı.")
    require(not (project / ".tezgah").exists(), "Ön izleme proje önbelleğini değiştirdi.")
    plans = [e["message"] for e in events
             if e["kind"] == "plan" and '"-m", "PyInstaller"' in e["message"]]
    require(len(plans) == 1, f"PyInstaller komut satırı bulunamadı: {events!r}")
    # The Windows py launcher can put a -3 selector before -m.
    args = json.loads(plans[0][plans[0].index(' ["') + 1:])
    dist = Path(args[args.index("--distpath") + 1])
    require(dist.parent == project / ".tezgah" / ("dist-quick" if mode == "quick" else "dist"),
            "Plan proje dışına yazıyor.")
    scratch = dist / ".tezgah-python-data"
    staged = scratch / "0" / Path(ASSET).name
    for flag, value in (("--add-data", f"{staged}:katalog"), ("--hidden-import", PLUGIN),
                        ("--workpath", str(scratch / "work")), ("--specpath", str(scratch / "spec"))):
        require(args.count(flag) == 1 and args[args.index(flag) + 1] == value,
                f"Plan yanlış veya yinelenen argüman içeriyor: {flag} {args!r}")


def check_package(output, mode, discount, root):
    """Run only a copied distribution; the source uses a different data directory."""
    with tempfile.TemporaryDirectory(dir=root) as folder:
        isolated = Path(folder)
        if mode == "quick":
            app = shutil.copytree(output, isolated / "paket")
            binary = app / BINARY
            asset = app / "_internal/katalog" / Path(ASSET).name
            require(asset.is_file() and json.loads(asset.read_bytes())["discount"] == discount,
                    "Uygulama klasöründe fiyat listesi eski veya eksik.")
        else:
            require(output.name == BINARY and output.is_file(), "Tek dosya çıktısı bulunamadı.")
            binary = shutil.copy2(output, isolated / BINARY)
        proc = subprocess.run([binary], cwd=isolated, capture_output=True, timeout=60)
        require(not proc.returncode,
                f"{mode}: paket çalışmadı: {proc.stderr[-1600:].decode(errors='replace')}")
        expected = {"items": 12, "gross": 9820, "net": {10: 8838, 20: 7856}[discount]}
        require(json.loads(proc.stdout) == expected, f"Eski veya hatalı fiyat sonucu: {proc.stdout!r}")
        return sha256(binary)


def build(cli, project, mode, discount, root, *, reuse=False):
    timings = {}
    output, ms = run_cli(cli, project, "build", trusted=True, expected_mode=mode, timings=timings,
                         artifact_type="application-directory" if mode == "quick" else "files",
                         extra=("--mode", mode, "--reuse-zip") if reuse else ("--mode", mode))
    require(output.is_relative_to(root), "Çıktı geçici çalışma alanı dışında.")
    if mode == "standard":
        require("Python veri doğrulama" in timings, "Tek dosya içindeki veri doğrulanmadı.")
    require(list(output.parent.iterdir()) == [output], "Geçici veri veya ara dosya yayımlandı.")
    digest = check_package(output, mode, discount, root)
    print(f"{'ZIP' if reuse else 'klasör'} / {mode}: %{discount}, {ms} ms, SHA-256 {digest}",
          flush=True)
    return output, digest


def change_asset(project):
    asset = project / ASSET
    original = asset.stat()
    data = asset.read_bytes()
    require(data.count(b'"discount": 10') == 1, "Deneme verisinin biçimi değişmiş.")
    asset.write_bytes(data.replace(b'"discount": 10', b'"discount": 20'))
    os.utime(asset, ns=(original.st_atime_ns, original.st_mtime_ns))
    now = asset.stat()
    require((now.st_size, now.st_mtime_ns) == (original.st_size, original.st_mtime_ns),
            "Dosyanın boyutu ve değiştirme zamanı korunmalı.")


def folder_cases(cli, root):
    project = root / "sepet ornek"
    copy_project(project)
    modes = ("standard", "quick")
    for mode in modes:
        plan(cli, project, mode)
    previous = {mode: build(cli, project, mode, 10, root) for mode in modes}
    change_asset(project)
    for mode in modes:
        current, current_hash = build(cli, project, mode, 20, root)
        old, old_hash = previous[mode]
        require(current != old, f"{mode}: eski sonuç yolunun üzerine yazıldı.")
        # An onedir launcher can be byte-identical: its price list is a sidecar.
        if mode == "standard":
            require(current_hash != old_hash, "Gömülü liste değişti ama tek dosya değişmedi.")
    for mode, (old, old_hash) in previous.items():
        require(check_package(old, mode, 10, root) == old_hash, "Önceki dağıtım değiştirildi.")
    for name in ("py-work", "py-work-quick", "spec", "spec-quick"):
        require(not (project / ".tezgah" / name).exists(), "Geçici paketleme dosyaları kaldı.")


def zip_cases(cli, root):
    project = root / "s"
    copy_project(project)
    archive = root / "s.zip"
    results = []
    for discount in (10, 20):
        if discount == 20:
            change_asset(project)
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            for name in FILES:
                z.write(project / name, f"Sepet/{name}")
        digest = sha256(archive)
        results.append(build(cli, archive, "standard", discount, root, reuse=True))
        require(sha256(archive) == digest, "Girdi arşivi değişti.")
    (first, old_hash), (second, new_hash) = results
    require(first != second and old_hash != new_hash, "ZIP içindeki yeni varlık pakete yansımadı.")
    require(check_package(first, "standard", 10, root) == old_hash, "İlk ZIP sonucu değişti.")


def reject_cases(cli, root):
    project = root / "negative"
    copy_project(project)
    outside = root / "other.json"
    outside.write_bytes(b"{}")
    invalid = [
        ("../other.json", "katalog"),
        (str(outside), "katalog"),
        (ASSET, "../outside"),
        ("girdi/yok.json", "katalog"),
        ("girdi", "katalog"),
    ]
    if os.name != "nt":
        (project / "link.json").symlink_to(outside)
        invalid.append(("link.json", "katalog"))
    for source, dest in invalid:
        config = json.loads((FIXTURE / "tezgah.json").read_bytes())
        config["python_data"] = [{"source": source, "dest": dest}]
        (project / "tezgah.json").write_text(json.dumps(config), encoding="utf-8")
        for operation in ("plan", "build"):
            run_cli(cli, project, operation, trusted=operation == "build",
                    reject=True, error_mentions=("python_data",))
        require(not (project / ".tezgah").exists(), "Hatalı veri listesiyle paketleme başladı.")
    require(outside.read_bytes() == b"{}", "Proje dışındaki veri değişti.")

    missing = root / "missing"
    copy_project(missing)
    config = json.loads((missing / "tezgah.json").read_bytes())
    config["python_hidden_imports"].append("../hata")
    (missing / "tezgah.json").write_text(json.dumps(config), encoding="utf-8")
    run_cli(cli, missing, "plan", reject=True, error_mentions=("python_hidden_imports",))
    config["python_hidden_imports"][-1] = "ornek_kurallar.missing"
    (missing / "tezgah.json").write_text(json.dumps(config), encoding="utf-8")
    # PyInstaller can exit 0 after logging a missing hidden import. Do not
    # accept that as a working distribution or publish a result for this run.
    base = missing / ".tezgah/dist-quick"
    previous = base / "existing" / "other.txt"
    previous.parent.mkdir(parents=True)
    previous.write_bytes(b"keep")
    # An inherited quiet log level must not hide a missing dependency.
    with patch.dict(os.environ, {"PYI_LOG_LEVEL": "FATAL"}):
        run_cli(cli, missing, "build", trusted=True, reject=True, extra=("--mode", "quick"),
                error_mentions=("python_hidden_imports",))
    require(list(base.iterdir()) == [previous.parent] and previous.read_bytes() == b"keep",
            "Eksik modüle rağmen paket yayımlandı veya önceki çıktı değişti.")
    print(f"{len(invalid)} geçersiz veri bildirimi, bozuk ve eksik eklenti reddedildi.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=REPO / "target/release" / ("tezgah" + EXE))
    parser.add_argument("--zip", action="store_true", help="ayrıca güvenilen ZIP girdisini dene")
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="tz-a-", dir=os.getenv("RUNNER_TEMP")) as folder:
        root = Path(folder).resolve()
        for key in ("PYTHONHOME", "PYTHONPATH"):
            os.environ.pop(key, None)
        os.environ["LOCALAPPDATA" if os.name == "nt" else "XDG_CACHE_HOME"] = str(root / "i")
        os.environ["PYINSTALLER_CONFIG_DIR"] = str(root / "pyi")
        archive_cases(root)
        folder_cases(cli, root)
        reject_cases(cli, root)
        if args.zip:
            zip_cases(cli, root)


if __name__ == "__main__":
    main()
