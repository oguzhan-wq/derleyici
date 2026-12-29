"""Native CMake generator process-tree comparison, two workers each."""
import importlib.util
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

here=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location("worker_budget",here/"isci-butcesi.py")
budget=importlib.util.module_from_spec(spec)
spec.loader.exec_module(budget)
from benchmark_cmake import cmake_toolchain,object_state

cli=Path(sys.argv[1]).resolve(strict=True)
generators=("Visual Studio 17 2022","Ninja")
rows=[]
with tempfile.TemporaryDirectory(prefix="tz-generator-resource-",dir=os.environ["RUNNER_TEMP"]) as root:
    for i,generator in enumerate((*generators,*reversed(generators))):
        os.environ["CMAKE_GENERATOR"]=generator
        project=Path(root).resolve()/str(i)
        budget.make_project(project,48)
        exe,metrics=budget.measure([cli,"build","--project",project,"--profile","cmake",
                                    "--jobs","2","--trusted","--json"],project)
        measured,_,digest=cmake_toolchain(project,"cmake")
        if measured!=generator or len(object_state(project,48,generator))!=49:
            raise RuntimeError("Configured generator or compiled objects differ")
        actual=subprocess.check_output([exe],cwd=project,text=True,timeout=30).strip()
        if actual!=f"Cost {budget.expected_value(48)}":
            raise RuntimeError("Invalid executable calculation")
        result=dict(generator=generator,compiler_sha256=digest,output=actual,**metrics)
        print(json.dumps(result),flush=True)
        rows.append(result)
if len({r["compiler_sha256"] for r in rows})!=1:
    raise RuntimeError("Different MSVC executables")
stats={g:{k:median(x[k] for x in rows if x["generator"]==g)
          for k in ("wall_ms","cpu_ms","peak_tree_rss_bytes")} for g in generators}
print(json.dumps({"medians":stats,"jobs":2,"source_units":49,"trials":len(rows),
                  "note":"Sampled process sums, not guaranteed system peaks."}),flush=True)
