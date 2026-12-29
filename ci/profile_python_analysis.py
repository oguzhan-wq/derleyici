"""Observe PyInstaller Analysis intervals without changing Tezgâh or third-party sources.

Run via a disposable Python 3.12 venv containing ci/python_fixture/requirements.txt:
    python ci/profile_python_analysis.py --cli target/release/tezgah.exe --report analysis.json
A second short-lived venv copies only the pinned distributions. sys.monitoring
runs inside its packager process, not in the built executables or Tezgâh itself.
Diagnostic timings, not performance claims: instrumentation and OS caches matter.
"""
import argparse
import importlib.metadata as md
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import sysconfig
import tempfile
import venv

from PyInstaller.archive.readers import CArchiveReader

from benchmark_python_windows import FIXTURE, NAME, SOURCES, exercise
from check_builds import EXE, require, sha256


# A disposable Python 3.12 sitecustomize. Observe only the -m PyInstaller parent,
# leaving helper interpreters, source probes, graphs and cached data untouched.
OBSERVER = r"""
import sys
if sys.orig_argv[1:3] == ['-m', 'PyInstaller']:
    import collections, json, os, time
    mon = sys.monitoring
    tool = mon.PROFILER_ID
    clock = time.perf_counter_ns
    groups = {
        'Analysis.__init__': 'setup',
        'Analysis.assemble': 'other',
        'Analysis._check_guts': 'receipt',
        'initialize_modgraph': 'graph_init',
        'PyiModuleGraph._analyze_base_modules': 'graph_base',
        'PyiModuleGraph.add_script': 'graph_app',
        'PyiModuleGraph.add_hiddenimports': 'graph_app',
        'PyiModuleGraph._cache_hooks': 'hook_setup',
        'PyiModuleGraph.process_post_graph_hooks': 'hooks',
        'PyiModuleGraph.analyze_runtime_hooks': 'hooks',
        'ModuleHook._load_hook_module': 'hooks',
        'PyiModuleGraph.metadata_required': 'metadata',
        'ModuleGraph.scan_legacy_namespace_packages': 'metadata',
        'get_python_library_path': 'binary',
        'classify_binary_vs_data': 'binary',
        'scan_code_for_ctypes': 'binary',
        'find_binary_dependencies': 'binary',
        'Analysis._write_warnings': 'reports',
        'Analysis._write_graph_debug': 'reports',
        'create_base_library_zip': 'base_zip',
    }
    # These are subdivisions of the caller, not additional slices of the total.
    detail = {'ModuleGraph._load_module', 'ModuleGraph._scan_code',
              'ModuleGraph._scan_ast', 'ModuleGraph._scan_bytecode'}
    count_only = {'ModuleGraph._find_module_path', 'ModuleHook._load_hook_metadata',
                  'get_imports', 'Python.call'}
    tracked = set()
    unique_hooks = set()
    detail_ns = collections.Counter()
    stack = []
    times, calls, inclusive, volume = [collections.Counter() for _ in range(4)]
    errors = []

    def start(code, _offset):
        name = code.co_qualname
        group = groups.get(name)
        if group is None and name not in count_only and name not in detail:
            return mon.DISABLE
        if '/PyInstaller/' not in code.co_filename.replace(chr(92), '/'):
            return mon.DISABLE
        if not stack and name != 'Analysis.__init__':
            return
        calls[name] += 1
        if name in detail:
            group = stack[-1][3]
        if group is None:
            return
        if name == 'ModuleHook._load_hook_module':
            unique_hooks.add(sys._getframe(1).f_locals['self'].hook_filename)
        tracked.add(code)
        stack.append([code, clock(), 0, group])

    def finish(code, _offset, _retval):
        if code not in tracked:
            if code.co_qualname not in groups and code.co_qualname not in detail:
                return mon.DISABLE
            return
        now = clock()
        if not stack or stack[-1][0] != code:
            errors.append(code.co_qualname)
            return
        _, entered, nested, group = stack.pop()
        elapsed = now - entered
        if stack:
            stack[-1][2] += elapsed
        times[group] += elapsed - nested
        if code.co_qualname in detail:
            detail_ns[code.co_qualname] += elapsed - nested
        inclusive[code.co_qualname] += elapsed
        if code.co_qualname == 'Analysis.__init__':
            mon.set_events(tool, 0)
            obj = sys._getframe(1).f_locals['self']
            for key in ['pure','datas','binaries','scripts']:
                volume[key] = len(getattr(obj, key))
            volume['sqlite_extensions'] = sum(
                '_sqlite3' in dest.lower() and kind == 'EXTENSION' for dest, src, kind in obj.binaries)
            graph = getattr(obj, 'graph', None)
            if graph is not None:
                volume['base_modules'] = len(graph._base_modules)
            volume['unique_hook_files'] = len(unique_hooks)
            out = dict(exclusive_ns=times, detail_ns=detail_ns, calls=calls,
                       inclusive_ns=inclusive, volume=volume, errors=errors)
            with open(os.environ['TZ_ANALYSIS_FILE'], 'x', encoding='utf-8') as file:
                json.dump(out, file)
    def unwind(code, _offset, exc):
        # Some platform checks may legitimately probe an absent module.
        if stack and stack[-1][0] == code and code.co_qualname != 'Analysis.__init__':
            finish(code, _offset, None)

    mon.use_tool_id(tool, 'tezgah-analysis')
    mon.register_callback(tool, mon.events.PY_START, start)
    mon.register_callback(tool, mon.events.PY_RETURN, finish)
    mon.register_callback(tool, mon.events.PY_UNWIND, unwind)
    mon.set_events(tool, mon.events.PY_START | mon.events.PY_RETURN | mon.events.PY_UNWIND)
"""

TAIL = """
import os
from pathlib import Path
tag = 11
sql_ok = False
# IMPORT_MARKER
if str(tag) != os.environ['TZ_TAG'] or str(sql_ok) != os.environ['TZ_SQL']:
    raise RuntimeError('stale source or missing sqlite exercise')
if os.environ['TZ_ASSET']:
    value = (Path(__file__).parent / 'assets' / 'etiket.txt').read_text(encoding='utf-8')
    if value != os.environ['TZ_ASSET']:
        raise RuntimeError('stale resource')
"""
SQL = """import sqlite3
with sqlite3.connect(':memory:') as connection:
    sql_ok = connection.execute('SELECT 6*7').fetchone() == (42,)"""


def instrumented_env(base):
    """Do not install into, inject into or write to the current interpreter."""
    require(sys.implementation.name == "cpython" and sys.version_info[:2] == (3, 12),
            "Use CPython 3.12")
    require(sys.prefix != sys.base_prefix, "Run from an isolated perf venv")
    src = Path(sysconfig.get_path('purelib')).resolve()
    require(src.is_relative_to(Path(sys.prefix).resolve()), "Expected private site-packages")
    venv.EnvBuilder(with_pip=False, symlinks=False).create(base)
    bin_dir = base / ("Scripts" if os.name == "nt" else "bin")
    lib = base / ("Lib/site-packages" if os.name == "nt" else "lib/python3.12/site-packages")
    require((bin_dir / ('python.exe' if os.name == 'nt' else 'python3')).is_file()
            and lib.is_dir(), 'Unexpected disposable venv layout')
    for line in (FIXTURE / 'requirements.txt').read_text(encoding='utf-8').splitlines():
        if not line.strip() or line.startswith('#') or (';' in line and os.name != 'nt'):
            continue
        name, expected = line.partition(';')[0].strip().split('==')
        dist = md.distribution(name)
        require(dist.version == expected and dist.files, f"Missing pinned distribution: {name}")
        for entry in dist.files:
            rel = Path(entry)
            if rel.anchor or '..' in rel.parts or '__pycache__' in rel.parts:
                continue
            file = Path(dist.locate_file(entry)).resolve()
            require(file.is_relative_to(src) and file.is_file(), "Unexpected package location")
            destination = lib / rel
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(file, destination)
            shutil.copymode(file, destination)
    with (lib / 'sitecustomize.py').open('x', encoding='utf-8') as target:
        target.write(OBSERVER)
    return bin_dir


def change(file, old, new):
    data = file.read_bytes()
    require(data.count(old) == 1, 'Unexpected fixture')
    st = file.stat()
    file.write_bytes(data.replace(old, new))
    os.utime(file, ns=(st.st_atime_ns, st.st_mtime_ns))
    require(file.stat().st_mtime_ns == st.st_mtime_ns, 'Fixture mtime not restored')


def verify_archive(binary):
    """Confirm the temporary observer did not become a runtime dependency."""
    archive = CArchiveReader(str(binary))
    pyz = [name for name in archive.toc if name.lower().endswith('.pyz')]
    require(len(pyz) == 1, 'Expected exactly one module archive')
    inner = archive.open_embedded_archive(pyz[0])
    require('sitecustomize' not in inner.toc
            and not any('sitecustomize' in name.lower() for name in archive.toc),
            'Observer unexpectedly packaged')


def profile(cli, root):
    scripts = instrumented_env(root/'env')
    env = {k: v for k, v in os.environ.items() if k.upper() not in
           ('PYTHONPATH','PYTHONHOME','PYINSTALLER_ZLIB_COMPRESSION_LEVEL','VIRTUAL_ENV')}
    env.update(PATH=str(scripts)+os.pathsep+env['PATH'], PYTHONNOUSERSITE='1', PYTHONUTF8='1',
               PYTHONHASHSEED='0', PYI_LOG_LEVEL='INFO', PYINSTALLER_CONFIG_DIR=str(root/'pyi'))
    project = root / NAME
    project.mkdir()
    for name in SOURCES:
        shutil.copyfile(FIXTURE/name, project/name)
    main = project/'main.py'
    with main.open('a', encoding='utf-8') as tail:
        tail.write(TAIL)
    asset = project/'etiket.txt'
    cfg = project/'tezgah.json'
    cfg.write_text('{"profile":"python"}', encoding='utf-8')
    prior, rows = {}, []
    env.update(TZ_SQL='False', TZ_ASSET='', TZ_TAG='11')
    for phase in ['cold', 'repeat', 'app', 'import', 'asset_add', 'asset_repeat', 'asset_edit']:
        if phase == 'app':
            change(main, b'tag = 11', b'tag = 12')
            env['TZ_TAG'] = '12'
        elif phase == 'import':
            change(main, b'# IMPORT_MARKER', SQL.encode())
            env['TZ_SQL'] = 'True'
        elif phase == 'asset_add':
            cfg.write_text(json.dumps(dict(profile='python', python_data=[
                dict(source='etiket.txt', dest='assets')])), encoding='utf-8')
            asset.write_text('K1', encoding='utf-8')
            env['TZ_ASSET'] = 'K1'
        elif phase == 'asset_edit':
            change(asset, b'K1', b'K2')
            env['TZ_ASSET'] = 'K2'
        path = root / f'{phase}.json'
        env['TZ_ANALYSIS_FILE'] = str(path)
        source = {f: sha256(f) for f in project.iterdir() if f.is_file()}
        cmd = [cli, 'build', '--project', project, '--profile', 'python', '--mode', 'standard',
               '--python-compression', 'fast', '--trusted', '--json']
        call = subprocess.run(cmd, cwd=root, env=env, capture_output=True, timeout=300)
        if call.returncode != 0 or not path.is_file():
            raise RuntimeError(f"Profiling failed: {phase}, exit={call.returncode}, trace={path.is_file()}")
        events = [json.loads(x) for x in call.stdout.splitlines()]
        packager = [e['message'].strip().partition(' ["-m",')[0] for e in events
                    if e['kind'] == 'plan' and ' ["-m", "PyInstaller",' in e['message']]
        expected = scripts / ('python.exe' if os.name == 'nt' else 'python3')
        require(len(packager) == 1 and Path(packager[0]) == expected,
                'CLI did not select the disposable venv')
        result = events[-1]
        require(result['kind']=='result' and result['artifact_type']=='files' and len(result['outputs'])==1,
                'No unique packaged output')
        binary = Path(result['outputs'][0]).resolve(strict=True)
        require(binary.is_relative_to(project) and binary.name == NAME+EXE and binary not in prior,
                'Unexpected output path')
        stats = json.loads(path.read_text(encoding='utf-8'))
        ns = stats['exclusive_ns']
        elapsed = stats['inclusive_ns']['Analysis.__init__']
        require(not stats['errors'] and sum(ns.values()) == elapsed, 'Unbalanced monitoring events')
        require(bool(stats['calls'].get('Analysis.assemble')) == (phase != 'repeat'),
                'Unexpected analysis reuse')
        require(env['TZ_SQL'] != 'True' or stats['volume']['sqlite_extensions'] > 0,
                'Wrong dependency graph')
        verify_archive(binary)
        runtime_env = {k:v for k,v in env.items() if k != 'TZ_ANALYSIS_FILE'}
        _, total = exercise(binary, 7, runtime_env)
        require(all(sha256(f)==digest for f,digest in {**source, **prior}.items()), 'Prior data mutated')
        prior[binary] = sha256(binary)
        row = dict(phase=phase, total=total, cli_ms=result['elapsed_ms'],
                   analysis_ms=round(elapsed/1e6, 1),
                   exclusive_ms={key:round(value/1e6, 1) for key,value in ns.items()},
                   graph_detail_ms={key:round(value/1e6, 1) for key,value in stats['detail_ns'].items()},
                   volume=stats['volume'], calls=stats['calls'], output_sha256=prior[binary])
        rows.append(row)
        print(json.dumps(row), flush=True)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cli', type=Path, required=True)
    parser.add_argument('--report', type=Path, required=True)
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    require(not args.report.exists(), 'Use a fresh report path')
    with tempfile.TemporaryDirectory(prefix='tz-p-', dir=os.getenv('RUNNER_TEMP')) as temp:
        rows = profile(cli, Path(temp).resolve())
    with args.report.open('x', encoding='utf-8') as report:
        json.dump(dict(platform=platform.platform(), python=platform.python_version(),
                       pyinstaller=md.version('pyinstaller'), cli_sha256=sha256(cli),
                       diagnostic_only=True, rows=rows), report, indent=2)


if __name__ == '__main__':
    main()
