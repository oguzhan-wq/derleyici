"""Independent checker for the disposable, Rust unit-test-only asset worker."""
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import re
import sys
import sysconfig
import zipfile

import PyInstaller
from PyInstaller.building.utils import create_base_library_zip
from PyInstaller.archive.readers import CArchiveReader


def require(ok):
    if not ok:
        raise ValueError('Unsafe or different runtime; do not restore the graph')


def read(path, limit):
    require(path.resolve(strict=True) == path and path.is_file() and 0 < path.stat().st_size <= limit)
    with path.open('rb') as file:
        data = file.read(limit + 1)
    require(len(data) <= limit)
    return data


def tool_stamp():
    require(sys.implementation.name == 'cpython' and sys.version_info[:2] == (3, 12)
            and sys.flags.isolated and not sys.flags.optimize
            and sys.prefix != sys.base_prefix and PyInstaller.__version__ == '6.22.3')
    package = Path(PyInstaller.__file__).resolve().parent
    require(package.is_relative_to(Path(sys.prefix).resolve()))
    h = sha256()
    for file in [Path(sys.executable).resolve(), Path(sys._base_executable).resolve(),
                 *sorted(package.rglob('*.py'))]:
        h.update(str(file).encode('utf-8') + b'\0')
        h.update(sha256(read(file, 128 << 20)).digest())
    return h.hexdigest()


def runtime(data):
    # Do not deserialize old marshaled code. Reconstruct all bytes, including
    # ZIP headers and order, from canonical standard library .py sources.
    require(0 < len(data) <= 8 << 20)
    base = Path(sysconfig.get_path('stdlib')).resolve(strict=True)
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        names = z.namelist()
    require(0 < len(names) <= 512 and len(set(n.casefold() for n in names)) == len(names))
    toc, code = [], {}
    remaining = 16 << 20
    for entry in names:
        require(len(entry) <= 160 and re.fullmatch(r'(?:[A-Za-z_]\w*/)*[A-Za-z_]\w*\.pyc',entry,re.ASCII))
        module = entry[:-4].replace('/', '.').removesuffix('.__init__')
        require(module.partition('.')[0] in sys.stdlib_module_names and module not in code)
        source = base / entry[:-1]
        raw = read(source, min(2 << 20, remaining))
        remaining -= len(raw)
        code[module] = compile(raw, str(source), 'exec', dont_inherit=True, optimize=0)
        toc.append((module, str(source), 'PYMODULE'))
    expected = io.BytesIO()
    create_base_library_zip(expected, toc, code_cache=code)
    require(expected.getvalue() == data)
    return len(names)


def exercise_output(binary, tag, asset, dest, runtime_digest):
    # Trusted fixture and checker, never an imported user project.
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from benchmark_python_windows import exercise
    archive = CArchiveReader(str(binary))
    base = archive.extract('base_library.zip')
    runtime(base)
    if runtime_digest != '-':
        require(sha256(base).hexdigest() == runtime_digest)
    matches = [n for n in archive.toc if os.path.normcase(n.replace(chr(92), '/').rsplit('/',1)[-1]) == 'etiket.txt']
    if len(matches) != 1 or matches[0].replace(chr(92), '/') != dest + '/etiket.txt':
        raise ValueError('ASSET_PATH')
    # Windows os.access(X_OK) can make PyInstaller store ordinary DATA as b.
    key = matches[0]
    if archive.toc[key][4] not in ({'x', 'b'} if os.name == 'nt' else {'x'}):
        raise ValueError('ASSET_KIND')
    if archive.toc[key][2] != len(asset.encode()) or archive.extract(key) != asset.encode():
        raise ValueError('ASSET_BYTES')
    env = dict(os.environ, TZ_TAG=tag, TZ_DEST=dest, TZ_ASSET=asset)
    elapsed, total = exercise(binary, 7, env)
    require(total == 15655)
    print(json.dumps(dict(execution_ms=elapsed, total=total)))


if __name__ == '__main__':
    if sys.argv[1] == 'tool':
        print(tool_stamp())
    elif sys.argv[1] == 'runtime':
        require(tool_stamp() == sys.argv[3])
        print(runtime(read(Path(sys.argv[2]), 8 << 20)))
    elif sys.argv[1] == 'exercise':
        exercise_output(Path(sys.argv[2]), *sys.argv[3:])
    else:
        raise ValueError('unexpected mode')
