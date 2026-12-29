"""Build and run isolated CMake outputs via the actual release CLI."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from check_builds import REPO, require, run_cli, sha256, verify_executable


def main(cli, ccache):
    with tempfile.TemporaryDirectory(prefix="tz-ninja-", dir=os.getenv("RUNNER_TEMP")) as temp:
        root = Path(temp).resolve() / "CMake ornek"
        shutil.copytree(REPO / "ornekler/cmake-merhaba", root,
                        ignore=shutil.ignore_patterns(".tezgah"))
        cfg = root / "tezgah.json"
        cmake = root / "CMakeLists.txt"
        base = cmake.read_text(encoding="utf-8") + (
            '\nfile(WRITE "${CMAKE_BINARY_DIR}/selected-cxx.txt" "${CMAKE_CXX_COMPILER}")\n'
        )
        cmake.write_text(base, encoding="utf-8")
        source = root / "main.cpp"
        source.write_text(
            '#include <cstdio>\nint main(){\n#ifdef NDEBUG\nputs("release calisti.");\n'
            '#else\nputs("debug calisti.");\n#endif\n}\n', encoding="utf-8")
        ninja = {"profile": "cmake", "cmake_generator": "ninja"}
        work = root / ".tezgah"

        def config(value):
            cfg.write_text(json.dumps(value), encoding="utf-8")

        # An unrecognized generator or a missing Ninja must fail before configure.
        config({"profile": "cmake", "cmake_generator": "unrecognized"})
        run_cli(cli, root, "plan", reject=True, error_mentions=("cmake_generator",))
        config({"profile": "python", "cmake_generator": "ninja"})
        run_cli(cli, root, "plan", reject=True, error_mentions=("cmake_generator",))
        config(ninja)
        missing = subprocess.run(
            [cli, "build", "--project", root, "--trusted", "--json"],
            capture_output=True, env=dict(os.environ, PATH=str(root)), timeout=30)
        events = [json.loads(line) for line in missing.stdout.splitlines()]
        require(missing.returncode and events and events[-1]["kind"] == "error"
                and "Ninja PATH" in events[-1]["message"] and not work.exists(),
                f"Missing Ninja was not rejected cleanly: {events!r}")

        # Invalid CXX in an isolated build must not fall back to an unrelated
        # compiler or default generator. The guidance is shown by the GUI too.
        missing_cxx = root.parent / "no-compiler"
        missing_cxx.mkdir()
        for name in ("CMakeLists.txt", "main.cpp", "tezgah.json"):
            shutil.copy2(root / name, missing_cxx / name)
        failed = subprocess.run(
            [cli, "build", "--project", missing_cxx, "--trusted", "--json"],
            capture_output=True, env=dict(os.environ, CXX="tezgah-missing-cxx-compiler"), timeout=90)
        errors = [json.loads(line) for line in failed.stdout.splitlines()]
        require(failed.returncode and errors and errors[-1]["kind"] == "error"
                and "Ninja" in errors[-1]["message"] and "C/C++" in errors[-1]["message"]
                and ("MSVC" if os.name == "nt" else "CC/CXX") in errors[-1]["message"]
                and all(event["kind"] != "result" for event in errors),
                f"Missing compiler needs actionable guidance: {errors[-1:]}")

        cfg.unlink()
        normal, _ = run_cli(cli, root, "build", trusted=True)
        normal_digest = verify_executable(normal)
        old_cache = work / "cmake/CMakeCache.txt"
        old_state = sha256(old_cache)
        default = os.getenv("CMAKE_GENERATOR")
        if default:
            require(f"CMAKE_GENERATOR:INTERNAL={default}" in old_cache.read_text(encoding="utf-8"),
                    "Default generator changed")
        config(ninja)
        run_cli(cli, root, "plan")
        require(not (work / "cmake-ninja").exists(), "Ninja plan created a build folder")
        run_cli(cli, root, "build", reject=True)
        require(not (work / "cmake-ninja").exists(), "Untrusted build started")

        outputs = {}
        for cached in ([False, True] if ccache else [False]):
            for quick in (False, True):
                mode = "quick" if quick else "standard"
                folder = "cmake-ninja" + ("-ccache" if cached else "") + ("-debug" if quick else "")
                extra = ["--mode", mode, "--jobs", "2"]
                if cached:
                    extra.extend(["--compiler-cache", "ccache"])
                path, _ = run_cli(cli, root, "build", trusted=True, extra=extra, expected_mode=mode)
                require(path.is_relative_to(work / folder), f"Incorrect workspace: {path}")
                verify_executable(path)
                expected = b"debug calisti." if quick else b"release calisti."
                require(subprocess.check_output([path], timeout=30).strip() == expected,
                        f"Unexpected build configuration: {path}")
                cache = (work / folder / "CMakeCache.txt").read_text(encoding="utf-8")
                require("CMAKE_GENERATOR:INTERNAL=Ninja" in cache, "Ninja not selected")
                if cached:
                    require("CMAKE_CXX_COMPILER_LAUNCHER:FILEPATH=" in cache,
                            "ccache compiler launcher missing")
                if os.getenv("TEZGAH_EXPECT_CXX"):
                    selected = (work / folder / "selected-cxx.txt").read_text(encoding="utf-8")
                    require(Path(selected).samefile(os.environ["TEZGAH_EXPECT_CXX"]),
                            f"Unexpected compiler: {selected}")
                outputs[folder] = path
        require(sha256(old_cache) == old_state and sha256(normal) == normal_digest,
                "Ninja modified the default workspace")

        new = outputs["cmake-ninja"]
        repeat, _ = run_cli(cli, root, "build", trusted=True)
        require(repeat == new, "Incremental build changed the output path")
        source.write_text('#include <cstdio>\nint main(){ puts("changed calisti."); }\n',
                          encoding="utf-8")
        edited, _ = run_cli(cli, root, "build", trusted=True)
        require(edited == new and subprocess.check_output([edited], timeout=30).strip() == b"changed calisti.",
                "Ninja returned stale code after a source edit")

        # These trusted fixtures exercise the target declared in the File API,
        # not side effects of arbitrary CMake scripts.
        source.write_text('#include <cstdio>\nint main(){ puts("collision"); }\n', encoding="utf-8")
        for profile, other in [(ninja, normal), (ninja, outputs["cmake-ninja-debug"]),
                               ({"profile": "cmake"}, new)]:
            config(profile)
            digest = sha256(other)
            directory = other.parent.relative_to(root).as_posix()
            cmake.write_text(
                base + 'set_target_properties(merhaba PROPERTIES RUNTIME_OUTPUT_DIRECTORY_RELEASE '
                '"${CMAKE_SOURCE_DIR}/' + directory + '")\n', encoding="utf-8")
            run_cli(cli, root, "build", trusted=True, reject=True, error_mentions=("çıktı",))
            require(sha256(other) == digest, "Rejected build changed a sibling executable")
        print(f"Default and {len(outputs)} Ninja configurations: runtime, edit, trust and isolation OK.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("cli", type=Path)
    parser.add_argument("--ccache", action="store_true")
    args = parser.parse_args()
    main(args.cli.resolve(strict=True), args.ccache)
