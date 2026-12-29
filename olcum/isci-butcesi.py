#!/usr/bin/env python3
"""Run clean Tezgah C++ builds under different worker budgets; measure OS resources."""
import argparse
from collections import defaultdict
import json
from pathlib import Path
import platform
from statistics import median
import subprocess
import sys
import tempfile
import time

import psutil

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "ci"))
from benchmark_cmake import make_project, expected_value


def measure(argv, project):
    per_process_cpu = defaultdict(float)
    samples = peak = missed = 0
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        begin = time.perf_counter()
        with subprocess.Popen(argv, cwd=project, stdout=out, stderr=err, stdin=subprocess.DEVNULL) as child:
            root = psutil.Process(child.pid)
            deadline = time.monotonic() + 600
            while child.poll() is None:
                if time.monotonic() > deadline:
                    for p in reversed(root.children(recursive=True)):
                        try:
                            p.kill()
                        except psutil.NoSuchProcess:
                            continue
                    child.kill()
                    raise TimeoutError("Worker-limit run exceeded 600 seconds.")
                try:
                    processes = [root, *root.children(recursive=True)]
                except psutil.NoSuchProcess:
                    break
                rss = 0
                for p in processes:
                    try:
                        with p.oneshot():
                            key = (p.pid, p.create_time())
                            times = p.cpu_times()
                            per_process_cpu[key] = max(per_process_cpu[key], times.user+times.system)
                            rss += p.memory_info().rss
                    except (psutil.NoSuchProcess, psutil.AccessDenied):
                        missed += 1
                peak = max(peak, rss)
                samples += 1
                try:
                    child.wait(timeout=0.025)
                except subprocess.TimeoutExpired:
                    pass
            wall_ms = (time.perf_counter()-begin)*1000
            status = child.wait(timeout=10)
        out.seek(0)
        data = out.read()
        if status:
            err.seek(0)
            raise RuntimeError((data[-3500:]+err.read()[-1500:]).decode("utf-8","replace"))
    rows = [json.loads(line) for line in data.splitlines()]
    final = rows[-1]
    if final.get("kind") != "result" or final.get("mode") != "standard" or len(final.get("outputs",[])) != 1:
        raise RuntimeError("Build did not report one standard executable.")
    if not samples or not peak or len(per_process_cpu)<2:
        raise RuntimeError("No usable process-tree samples.")
    exe = Path(final["outputs"][0]).resolve(strict=True)
    if not exe.is_relative_to(project):
        raise RuntimeError("Build path escaped the disposable test project.")
    return exe, dict(wall_ms=round(wall_ms), cpu_ms=round(sum(per_process_cpu.values())*1000),
                     peak_tree_rss_bytes=peak, samples=samples, missed_process_reads=missed,
                     observed_pids=len(per_process_cpu))


def main():
    ap=argparse.ArgumentParser(__doc__)
    ap.add_argument("cli",type=Path)
    ap.add_argument("--units",type=int,choices=range(8,129),default=48)
    ap.add_argument("--workers",nargs="+",type=int,choices=range(1,17),default=[1,2,4])
    ap.add_argument("--rounds",type=int,choices=range(1,5),default=2)
    ap.add_argument("--work-root",type=Path)
    opt=ap.parse_args()
    cli=opt.cli.resolve(strict=True)
    assert opt.units%2==0 and len(opt.workers)==len(set(opt.workers))
    result=[]
    with tempfile.TemporaryDirectory(prefix="tezgah-worker-test-",dir=opt.work_root) as tmp:
        for r in range(opt.rounds):
            for workers in (opt.workers if r%2==0 else reversed(opt.workers)):
                project=Path(tmp)/f"r{r}-{workers}"
                make_project(project,opt.units)
                argv=[str(cli),"build","--project",str(project),"--profile","cmake","--mode","standard",
                      "--jobs",str(workers),"--trusted","--json"]
                exe,stat=measure(argv,project)
                output=subprocess.check_output([exe],cwd=project,text=True,timeout=60).strip()
                if output!=f"Cost {expected_value(opt.units)}":
                    raise RuntimeError("Unexpected executable output.")
                row=dict(round=r+1,workers=workers,output=output,**stat)
                print(json.dumps(row),flush=True)
                result.append(row)
    summary=[]
    for w in opt.workers:
        rows=[r for r in result if r["workers"]==w]
        summary.append(dict(workers=w,**{k:round(median(r[k] for r in rows)) for k in
                            ("wall_ms","cpu_ms","peak_tree_rss_bytes")}))
    print(json.dumps(dict(platform=platform.platform(), sources=opt.units+1, rounds=opt.rounds,
                          medians=summary, note="RSS and CPU are sampled process sums, not system peaks.")),flush=True)


if __name__=="__main__":
    main()
