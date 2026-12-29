"""Windows one-file ZIP cache comparison on a synthetic scientific reporting application."""
import argparse
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import zipfile

from benchmark_python_windows import PY, measure
from check_builds import EXE, REPO, require, sha256

FIXTURE=REPO/"ci/heavy_fixture"
NAME="EnerjiRaporu"


def archive(path,factor):
    with zipfile.ZipFile(path,"w",zipfile.ZIP_DEFLATED) as z:
        z.writestr(f"{NAME}/tezgah.json",json.dumps({"profile":"python","name":NAME}))
        z.write(FIXTURE/"main.py",f"{NAME}/main.py")
        z.writestr(f"{NAME}/policy.py",f"FACTOR = {factor}\n")


def execute(binary,factor,root,env):
    expected={"rows":4096,"total":sum(i*17%101 for i in range(4096))*factor,"factor":factor,"bands":2049}
    with tempfile.TemporaryDirectory(prefix="exe-", dir=root) as p:
        d=Path(p)
        local=d/binary.name
        shutil.copy2(binary,local)
        runtime={k:v for k,v in env.items() if k.upper() not in ("PYTHONHOME","PYTHONPATH")}
        out=subprocess.check_output([local],cwd=d,env=runtime,text=True,timeout=75)
        got=json.loads(out)
        require(got==expected,f"Wrong scientific report: {got!r}")
        with (d/"enerji.png").open("rb") as f:
            header=f.read(24)
        require(header[:8]==b"\x89PNG\r\n\x1a\n" and struct.unpack(">II",header[16:24])==(800,400),
                "Expected an independent 800×400 PNG.")
        return got

def main():
    p=argparse.ArgumentParser(__doc__)
    p.add_argument("--cli",type=Path,required=True)
    p.add_argument("--report",type=Path,required=True)
    cfg=p.parse_args()
    cli=cfg.cli.resolve(strict=True)
    report=[]
    with tempfile.TemporaryDirectory(prefix="tz-big-",dir=os.getenv("RUNNER_TEMP")) as work:
        root=Path(work)
        initial,edited=root/"src.zip",root/"edit.zip"
        archive(initial,2); archive(edited,3)
        source_hashes={a:sha256(a) for a in (initial,edited)}
        previous={}
        env={k:v for k,v in os.environ.items() if k.upper() not in ("PYTHONHOME","PYTHONPATH")}
        env.update(PATH=str(PY.parent)+os.pathsep+env["PATH"],PYTHONUTF8="1",
                   PYTHONNOUSERSITE="1",PYTHONHASHSEED="0",PYINSTALLER_CONFIG_DIR=str(root/"pi"))
        env["LOCALAPPDATA" if os.name=="nt" else "XDG_CACHE_HOME"]=str(root/"i")
        for phase,src,factor,modes in (
                ("cold",initial,2,("fresh","reuse")),
                ("repeat",initial,2,("reuse","fresh")),
                ("changed",edited,3,("fresh","reuse"))):
            for mode in modes:
                argv=[str(cli),"build","--trusted","--project",str(src),"--profile","python","--mode","standard","--json"]
                if mode=="reuse":
                    argv.append("--reuse-zip")
                out,metric=measure(argv,root,env,direct=False)
                result=json.loads(out.splitlines()[-1])
                require(result["kind"]=="result" and result["artifact_type"]=="files" and
                        result["mode"]=="standard" and len(result["outputs"])==1,"Expected exactly one executable")
                exe=Path(result["outputs"][0]).resolve(strict=True)
                require(exe.name==NAME+EXE and exe.is_relative_to(root),"Unexpected executable path")
                require(exe not in previous and all(sha256(k)==v for k,v in previous.items()),
                        "Prior executable was overwritten")
                require(all(sha256(k)==v for k,v in source_hashes.items()),"Original archive mutated")
                got=execute(exe,factor,root,env)
                digest=sha256(exe)
                previous[exe]=digest
                row=dict(phase=phase,route=mode,bytes=exe.stat().st_size,sha256=digest,output=got,**metric)
                report.append(row)
                print(json.dumps(row),flush=True)
    cfg.report.write_text(json.dumps(report,indent=2)+"\n",encoding="utf-8")
    if summary:=os.getenv("GITHUB_STEP_SUMMARY"):
        with open(summary,"a",encoding="utf-8") as f:
            f.write("\n### NumPy, pandas ve Matplotlib • tek Windows EXE\n\n")
            f.write("| Durum | ZIP aktarımı | Duvar (sn) | CPU ≈ (sn) | Tepe RSS ≈ (MiB) | EXE (MiB) |\n|---|---|---:|---:|---:|---:|\n")
            for r in report:
                f.write(f"| {r['phase']} | {r['route']} | {r['wall_ms']/1000:.3f} | {r['cpu_ms']/1000:.3f} | {r['peak_rss_bytes']/2**20:.1f} | {r['bytes']/2**20:.1f} |\n")
            f.write("\nTek tur, her çıktı gerçekten çalıştırıldı. Kaynak ve eski çıktılar değişmedi. Süreler paketleyici kurulumu ve çıktı çalıştırmasını içermez.\n")


if __name__=="__main__":
    main()
