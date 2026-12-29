"""Private CI diagnostic: Tezgâh test worker, not a shipping cache or timing guarantee.

From a fresh CPython 3.12 venv:
    python -m pip install -r ci/python_fixture/requirements.txt
    python ci/run_asset_trial.py --report trial.json
This runs only the hard-coded synthetic project. No project path, prior graph
or archive supplied by the caller. Report contains no absolute paths.
"""
import argparse
import importlib.metadata as md
import json
import os
from pathlib import Path
import platform
import re
from statistics import median
import subprocess
import sys
import tempfile

from check_builds import REPO, require

STOCK = ('stock_repeat', 'stock_repeat_2', 'stock_repeat_3')
REPEATS = ('repeat', 'repeat_2', 'repeat_3')
PHASES = ('stock', *STOCK, 'cold', *REPEATS, 'malformed', 'cancel', 'recovery',
          'asset_edit', 'asset_repeat', 'dest_edit', 'app_edit', 'app_repeat')
HITS = (*REPEATS, 'asset_repeat', 'app_repeat')
TRACE = re.compile(r'(\d+) INFO: checking (Analysis|PYZ|PKG|EXE)$')
TEST = 'python_resources::asset_trial::exact_assets'


def failure_summary(text):
    """Only literal allowlisted labels + source line numbers, never raw lines."""
    stage = 'compile'
    codes = []
    for line in text.splitlines():
        phase = line.partition('TRIAL_BEGIN ')[2]
        if phase in PHASES:
            stage, codes = phase, []
        rust = re.search(r'asset_trial\.rs:(\d{1,5}):(\d{1,4})',line)
        if rust:
            codes.append('asset_trial.rs:' + rust[1] + ':' + rust[2])
        py = re.search(r'(verify_asset_trial|benchmark_python_windows|check_builds)\.py", line (\d{1,5})',line)
        if py:
            codes.append(py[1] + '.py:' + py[2])
        for phrase in ('checking Analysis','checking PYZ','checking PKG','checking EXE',
                       'Python veri doğrulama','"kind":"result"','assertion failed',
                       'assertion `left == right` failed','trial checker failed','invalid or changed checkpoint',
                       'ASSET_PATH', 'ASSET_KIND', 'ASSET_BYTES', 'ValueError:', 'TypeError:', 'KeyError:', 'FileNotFoundError:', 'PermissionError:',
                       'OSError:', 'RuntimeError:', 'AttributeError:', 'ModuleNotFoundError:',
                       'CalledProcessError:', 'TimeoutExpired:', 'BadZipFile:', 'UnicodeDecodeError:'):
            if phrase in line:
                codes.append(phrase)
    return 'phase=' + stage + '; ' + ' > '.join(codes[-12:])


def parse(text):
    seen, rows = [], []
    pending, canceled = None, False
    markers = {}
    for line in text.splitlines():
        if 'TRIAL_BEGIN ' in line:
            require(pending is None, 'Missing previous trial event')
            pending = line.partition('TRIAL_BEGIN ')[2]
            seen.append(pending)
            markers = {}
            result = None
            built = dict.fromkeys(('Analysis', 'PYZ', 'PKG', 'EXE'), False)
        elif line.startswith('{') and pending:
            event = json.loads(line)
            if event['kind'] == 'result':
                require(result is None and event['mode']=='standard' and event['artifact_type']=='files'
                        and len(event['outputs'])==1, 'Wrong result count or type')
                result = event['elapsed_ms']
            if event['kind'] != 'log':
                continue
            msg = event['message']
            match = TRACE.search(msg)
            if match:
                markers[match[2]] = int(match[1])
            for name, marker in [('Analysis','Running Analysis Analysis-00.toc'),
                                 ('PYZ','Building PYZ (ZlibArchive)'), ('PKG','Building PKG (CArchive)'),
                                 ('EXE','Building EXE from EXE-00.toc')]:
                built[name] |= 'INFO: ' + marker in msg
        elif line.startswith('TRIAL_ROW '):
            row = json.loads(line.removeprefix('TRIAL_ROW '))
            expected = pending in HITS
            require(result is not None and pending == row['phase'] and row['old'] == len(rows),
                    'Incomplete output verification')
            require(list(markers) == list(built) and list(markers.values()) == sorted(markers.values()),
                    'Outer stage markers missing')
            require(row['hit'] == expected and built['Analysis'] != expected
                    and all(built[k] for k in ('PYZ','PKG','EXE')), 'Wrong stages ran: ' + pending)
            require((row['retained_bytes'] == 0) == pending.startswith('stock')
                    and row['retained_bytes'] <= 12 << 20, 'Unexpected checkpoint volume')
            row.update(cli_ms=result, analysis_ms=markers['PYZ']-markers['Analysis'],
                       rebuilt=built)
            rows.append(row)
            pending = None
        elif line.startswith('TRIAL_CANCELED '):
            require(pending=='cancel' and result is None and line=='TRIAL_CANCELED true',
                    'Cancellation must be after restore and before output publication')
            pending, canceled = None, True
    require(tuple(seen)==PHASES and not pending and canceled and len(rows)==len(PHASES)-1,
            'Incomplete trial')
    return rows


def windows_gate(env, offline):
    # Build the normal program from this exact checkout first. libtest is not
    # the normal CLI, so current_exe() there cannot service a Windows job gate.
    cmd = ['cargo','build','--release','--locked','--bin','tezgah','--message-format=json']
    if offline:
        cmd.append('--offline')
    proc = subprocess.run(cmd,cwd=REPO,env=env,capture_output=True,timeout=180)
    require(proc.returncode == 0, 'Could not build stock Windows gate')
    outputs = []
    for line in proc.stdout.splitlines():
        row = json.loads(line)
        target = row.get('target',{})
        if (row.get('reason') == 'compiler-artifact' and target.get('name') == 'tezgah'
                and target.get('kind') == ['bin'] and Path(target['src_path']).resolve() == REPO/'src/main.rs'
                and row.get('executable')):
            outputs.append(Path(row['executable']))
    require(len(outputs) == 1, 'Expected a single stock Windows gate')
    gate = outputs[0]
    require(gate.is_absolute() and gate.is_file() and not gate.is_symlink()
            and gate.name == 'tezgah.exe', 'Invalid stock Windows gate')
    return str(gate)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--report', type=Path, required=True)
    parser.add_argument('--offline', action='store_true', help='Use pre-fetched Cargo dependencies only')
    args = parser.parse_args()
    require(not args.report.exists(), 'Fresh report required')
    require(sys.implementation.name == 'cpython' and sys.version_info[:2]==(3,12)
            and sys.prefix != sys.base_prefix, 'Use a disposable CPython 3.12 venv')
    for line in (REPO/'ci/python_fixture/requirements.txt').read_text(encoding='utf-8').splitlines():
        if not line.strip() or line.startswith('#') or (';' in line and os.name != 'nt'):
            continue
        name, expected = line.partition(';')[0].strip().split('==')
        require(md.version(name)==expected, f'Missing pinned {name}')
    env = {k:v for k,v in os.environ.items() if k.upper() not in
           ('PYTHONPATH','PYTHONHOME','PYTHONOPTIMIZE','PYINSTALLER_ZLIB_COMPRESSION_LEVEL','TZ_ASSET_TEST_GATE')}
    env.update(PATH=str(Path(sys.executable).parent)+os.pathsep+env['PATH'], PYTHONUTF8='1',
               PYTHONNOUSERSITE='1', PYTHONHASHSEED='0', PYTHONDONTWRITEBYTECODE='1', PYI_LOG_LEVEL='INFO')
    command=['cargo','test','--release','--locked','--bin','tezgah']
    if args.offline:
        command.append('--offline')
    command += [TEST,'--','--ignored','--exact','--nocapture','--test-threads=1']
    with tempfile.TemporaryDirectory(prefix='tz-ci-', dir=os.getenv('RUNNER_TEMP')) as work:
        env.update(PYINSTALLER_CONFIG_DIR=str(Path(work)/'pyi'), TEMP=work, TMP=work, TMPDIR=work)
        if os.name == 'nt':
            env['TZ_ASSET_TEST_GATE'] = windows_gate(env, args.offline)
        p=subprocess.run(command,cwd=REPO,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=840)
    text=p.stdout.decode('utf-8',errors='replace')
    if p.returncode:
        raise RuntimeError('Worker failed: ' + failure_summary(text) + '; no report')
    rows=parse(text)
    report=dict(system=platform.system(), python=platform.python_version(), pyinstaller=md.version('pyinstaller'),
                diagnostic_only=True, actual_shipping_feature=False, cancellation_after_restore=True,
                prior_output_hash_checks=sum(r['old'] for r in rows),
                stock_repeat_median_ms=median(r['cli_ms'] for r in rows if r['phase'] in STOCK),
                trial_repeat_median_ms=median(r['cli_ms'] for r in rows if r['phase'] in REPEATS),
                rows=rows)
    with args.report.open('x',encoding='utf-8') as stream:
        json.dump(report,stream,indent=2)
    for row in rows:
        print(row['phase'],row['cli_ms'],row['analysis_ms'],row['hit'])


if __name__ == '__main__':
    main()
