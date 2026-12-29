"""Prove repeated trusted ZIP imports reuse build state and still rebuild edited inputs."""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import tempfile
import zipfile

from benchmark_python_windows import FIXTURE, NAME, PY, SOURCES, exercise, measure
from check_builds import EXE, require, sha256


def archive(path, days, tag):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as out:
        # Tag separates otherwise identical raw ZIP bytes between paired rounds.
        out.comment = tag.encode("ascii")
        for name in SOURCES:
            data = (FIXTURE / name).read_bytes()
            if name == "stok.py" and days == 14:
                require(data.count(b"DAYS = 7") == 1, "Fixture changed")
                data = data.replace(b"DAYS = 7", b"DAYS = 14")
            out.writestr(f"{NAME}/{name}", data)
        out.writestr(f"{NAME}/tezgah.json", json.dumps({"profile":"python","name":NAME}))


def tests(cli, temporary, rounds):
    previous = {}
    allrows = []
    for n in range(1, rounds+1):
        root = temporary / f"tur{n}"
        root.mkdir()
        env = {k:v for k,v in os.environ.items() if k.upper() not in ("PYTHONHOME","PYTHONPATH")}
        env.update(PATH=str(PY.parent)+os.pathsep+env["PATH"], PYTHONUTF8="1", PYTHONNOUSERSITE="1",
                   PYTHONHASHSEED="0", PYINSTALLER_CONFIG_DIR=str(root/"pyi-config"))
        # Use disposable LOCALAPPDATA or XDG cache so neither case borrows a prior runner's import receipts.
        env["LOCALAPPDATA" if os.name=="nt" else "XDG_CACHE_HOME"]=str(root/"i")
        original, edit = root/"kaynak.zip",root/"duzenlenmis.zip"
        archive(original,7,f"round-{n}");archive(edit,14,f"round-{n}")
        source_hashes={p:sha256(p) for p in (original,edit)}
        roots={}
        for phase,source,days in (("cold",original,7),("repeat",original,7),("edit",edit,14)):
            for mode in (("fresh","reuse") if n%2 else ("reuse","fresh")):
                args=[str(cli),"build","--project",str(source),"--profile","python",
                      "--mode","standard","--trusted","--json"]
                if mode=="reuse":
                    args.append("--reuse-zip")
                data,stats=measure(args,root,env,direct=False)
                events=[json.loads(line) for line in data.splitlines()]
                result=events[-1]
                require(result["kind"]=="result" and result["mode"]=="standard"
                        and result["artifact_type"]=="files" and len(result["outputs"])==1,
                        "Expected a fresh single executable")
                out=Path(result["outputs"][0]).resolve(strict=True)
                require(out.name==NAME+EXE and out not in previous and out.is_file(),
                        "Missing or reused output path")
                workspace=out.parents[3]
                if phase=="cold":
                    roots[mode]=workspace
                elif phase=="repeat":
                    require((workspace==roots[mode]) == (mode=="reuse"),
                            "Unexpected same-ZIP workspace policy")
                else:
                    require(workspace!=roots[mode],"Changed archive incorrectly reused the old workspace")
                elapsed,total=exercise(out,days,env)
                digest=sha256(out)
                for prior, expected in previous.items():
                    require(sha256(prior)==expected,"Prior published executable changed")
                require(all(sha256(p)==expected for p,expected in source_hashes.items()),
                        "Original source ZIP changed")
                previous[out]=digest
                row=dict(round=n,phase=phase,route=mode,output_result=total,execution_ms=elapsed,
                         bytes=out.stat().st_size,sha256=digest,**stats)
                print(json.dumps(row),flush=True)
                allrows.append(row)
    return allrows


def main():
    p=argparse.ArgumentParser(__doc__)
    p.add_argument("--cli",type=Path,required=True)
    p.add_argument("--rounds",type=int,choices=(1,2,3),default=1)
    p.add_argument("--report",type=Path)
    cfg=p.parse_args()
    with tempfile.TemporaryDirectory(prefix="tz-", dir=os.getenv("RUNNER_TEMP")) as temp:
        rows=tests(cfg.cli.resolve(strict=True),Path(temp),cfg.rounds)
    groups=[]
    for phase in ("cold","repeat","edit"):
        for route in ("fresh","reuse"):
            selected=[row for row in rows if row["phase"]==phase and row["route"]==route]
            groups.append(dict(phase=phase,route=route,wall_ms=median(row["wall_ms"] for row in selected),
                               cpu_ms=median(row["cpu_ms"] for row in selected),
                               peak_rss_mib=round(median(row["peak_rss_bytes"] for row in selected)/2**20,1)))
    result={"rounds":cfg.rounds,"raw":rows,"medians":groups,
            "note":"Results from this fixture only. The edit has different ZIP bytes and starts a different workspace."}
    print(json.dumps(result["medians"]),flush=True)
    if cfg.report:
        cfg.report.write_text(json.dumps(result,indent=2)+"\n",encoding="utf-8")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a",encoding="utf-8") as f:
            f.write("\n### Tezgah Python ZIP tekrar derleme\n\n")
            f.write("| Durum | Yol | Duvar (ms) | CPU ≈ (ms) | Tepe RSS ≈ (MiB) |\n|---|---|---:|---:|---:|\n")
            for g in groups:
                f.write(f"| {g['phase']} | {g['route']} | {g['wall_ms']:.1f} | {g['cpu_ms']:.1f} | {g['peak_rss_mib']:.1f} |\n")


if __name__=="__main__":
    main()
