"""Check default and explicit Ninja builds can coexist in one trusted fixture."""
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

from check_builds import REPO, require, run_cli, sha256, verify_executable


def main(cli):
    with tempfile.TemporaryDirectory(prefix="tz-ninja-optin-",dir=os.getenv("RUNNER_TEMP")) as temp:
        root=Path(temp).resolve()/"ornek"
        shutil.copytree(REPO/"ornekler/cmake-merhaba",root)
        normal,_=run_cli(cli,root,"build",trusted=True)
        verify_executable(normal)
        old_cache=root/".tezgah/cmake/CMakeCache.txt"
        old_state=sha256(old_cache)
        cfg=root/"tezgah.json"
        cfg.write_text(json.dumps({"profile":"cmake","cmake_generator":"ninja"}),encoding="utf-8")
        run_cli(cli,root,"plan")
        require(not (root/".tezgah/cmake-ninja").exists(),"Ninja plan created a build folder")
        new,_=run_cli(cli,root,"build",trusted=True)
        verify_executable(new)
        debug,_=run_cli(cli,root,"build",trusted=True,extra=("--mode","quick"),expected_mode="quick")
        verify_executable(debug)
        for folder in ("cmake-ninja","cmake-ninja-debug"):
            cache=(root/".tezgah"/folder/"CMakeCache.txt").read_text(encoding="utf-8")
            require("CMAKE_GENERATOR:INTERNAL=Ninja" in cache,"Ninja was not selected")
        require(normal!=new!=debug and normal!=debug and sha256(old_cache)==old_state,
                "A different generator wrote into the existing build workspace")
        verify_executable(normal)
        original_debug=sha256(debug)
        cmake=root/"CMakeLists.txt"
        base=cmake.read_text(encoding="utf-8")
        cmake.write_text(base+'\nset(CMAKE_RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_SOURCE_DIR}/.tezgah/cmake-ninja-debug")\n'
                         'add_executable(overlap main.cpp)\nset_target_properties(overlap PROPERTIES OUTPUT_NAME merhaba)\n',encoding="utf-8")
        update={"profile":"cmake","cmake_generator":"ninja","bin":"overlap"}
        cfg.write_text(json.dumps(update),encoding="utf-8")
        run_cli(cli,root,"build",trusted=True,reject=True,error_mentions=("çıkış", "çıktı", "hızlı denemenin"))
        require(sha256(debug)==original_debug,"Rejected Release touched the Debug output")
        cmake.write_text(base,encoding="utf-8")
        cfg.write_text(json.dumps({"profile":"cmake","cmake_generator":"unrecognized"}),encoding="utf-8")
        run_cli(cli,root,"plan",reject=True,error_mentions=("cmake_generator",))
        print("Default, Ninja Release and Ninja Debug outputs all executed independently.")


if __name__=="__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
