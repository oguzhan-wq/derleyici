"""Real Go application packages; exercises both hosted Windows EXEs and Linux ELF."""
from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile

from check_builds import EXE, REPO, require, sha256


def cli(tool, project, env, *extra, success=True):
    completed=subprocess.run([str(tool),"build","--project",str(project),
                              "--profile","auto","--trusted","--json",*extra],
                             stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=env,timeout=180)
    events=[json.loads(line) for line in completed.stdout.splitlines()]
    if success:
        require(completed.returncode==0 and events[-1]["kind"]=="result",
                (completed.stdout+completed.stderr)[-5000:].decode("utf-8","replace"))
        require(events[-1]["mode"]=="standard" and len(events[-1]["outputs"])==1,
                "Unexpected Go result")
        return Path(events[-1]["outputs"][0]).resolve(strict=True),events[-1]["elapsed_ms"]
    require(completed.returncode != 0 and not any(x["kind"]=="result" for x in events),
            "Library or unsupported mode was accepted as an executable.")
    return None


def check(binary, token):
    out=subprocess.check_output([binary],text=True,timeout=20).strip()
    require(out==token,f"Wrong Go executable result: {out!r}")


def main():
    tool=Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="tezgah-go-") as folder:
        base=Path(folder)
        env=dict(os.environ,GOCACHE=str(base/"go-build-cache"),GOTOOLCHAIN="local",GOFLAGS="")
        project=base/"Go Ornek"
        project.mkdir()
        go_mod='module example.test/tezgahsmoke\n\ngo 1.21\n'
        original='package main\nimport "fmt"\nfunc main() { fmt.Println("ilk derleme") }\n'
        (project/"go.mod").write_text(go_mod,encoding="utf-8")
        (project/"main.go").write_text(original,encoding="utf-8")
        before=sha256(project/"go.mod")
        one,first=cli(tool,project,env)
        dry,second=cli(tool,project,env)
        check(one,"ilk derleme");check(dry,"ilk derleme")
        require(one!=dry, "Success overwrote its previous output.")
        old_hash=sha256(one)
        (project/"main.go").write_text(original.replace("ilk derleme","yeni kaynak"),encoding="utf-8")
        three,change=cli(tool,project,env)
        check(three,"yeni kaynak")
        require(sha256(one)==old_hash and sha256(project/"go.mod")==before,"Source or previous output was modified.")
        cli(tool,project,env,"--mode","quick",success=False)

        nested=base/"nested"
        cmd=nested/"cmd"/"uygulama"
        cmd.mkdir(parents=True)
        (nested/"go.mod").write_text(go_mod,encoding="utf-8")
        (nested/"tezgah.json").write_text('{"profile":"go","entry":"cmd/uygulama","name":"GoOrnek"}',encoding="utf-8")
        (cmd/"main.go").write_text(original,encoding="utf-8")
        exe,_=cli(tool,nested,env)
        require(exe.name=="GoOrnek"+EXE,"Manifest name not used.")
        check(exe,"ilk derleme")

        archive=base/"ornek.zip"
        with zipfile.ZipFile(archive,"w",zipfile.ZIP_DEFLATED) as z:
            z.writestr("GoArsiv/go.mod",go_mod)
            z.writestr("GoArsiv/main.go",original)
        digest=sha256(archive)
        exe,_=cli(tool,archive,env)
        require(sha256(archive)==digest,"Original ZIP changed.")
        check(exe,"ilk derleme")

        lib=base/"library"
        lib.mkdir()
        (lib/"go.mod").write_text(go_mod,encoding="utf-8")
        (lib/"lib.go").write_text("package library\nfunc New() int { return 17 }\n",encoding="utf-8")
        cli(tool,lib,env,success=False)
        print(f"Go real outputs verified: clean {first} ms, repeat {second} ms, edited {change} ms; nested and ZIP passed.")


if __name__=="__main__":
    main()
