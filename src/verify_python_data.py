"""Inspect this build's PyInstaller onefile data without launching the app."""
import sys

# -E ignores PYTHONPATH; do not let the project's cwd shadow installed tooling.
if sys.path and sys.path[0] == "":
    sys.path.pop(0)

import hashlib
import os
import zlib
from PyInstaller.archive import readers

CHUNK = 64 * 1024
TABLE_LIMIT = 8 * 1024 * 1024


class BoundedReader:
    """Restrict the same PyInstaller reader's cookie/TOC reads."""

    def __init__(self, path, mode):
        self.file = open(path, mode)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.file.close()

    def read(self, length):
        if not 0 <= length <= TABLE_LIMIT:
            raise ValueError("TOC exceeds limit")
        return self.file.read(length)

    def seek(self, *args):
        return self.file.seek(*args)

    def tell(self):
        return self.file.tell()


def verify_entry(archive, file, name, size, digest):
    entry = archive.toc.get(os.path.normpath(name))
    if entry is None:
        raise ValueError("missing archive entry")
    offset, stored, length, compressed, code = entry
    start = archive._start_offset + offset  # PyInstaller reader's archive bounds
    if (code != 'x' or size != length or size < 0
            or not 0 <= stored <= size + 1024 * 1024
            or not 0 <= start <= archive._end_offset - stored
            or compressed not in (0, 1)):
        raise ValueError("invalid archive entry")
    file.seek(start)
    actual = hashlib.sha256()
    seen = 0
    decoder = zlib.decompressobj() if compressed else None

    def consume(data):
        nonlocal seen
        seen += len(data)
        if seen > size:
            raise ValueError("resource exceeds limit")
        actual.update(data)

    while stored:
        raw = file.read(min(CHUNK, stored))
        if not raw:
            raise ValueError("truncated archive entry")
        stored -= len(raw)
        if decoder is None:
            consume(raw)
        else:
            while raw:
                consume(decoder.decompress(raw, min(CHUNK, size - seen + 1)))
                if decoder.unused_data:
                    raise ValueError("trailing compressed bytes")
                raw = decoder.unconsumed_tail
    while decoder is not None and not decoder.eof:
        pending = decoder.decompress(b"", min(CHUNK, size - seen + 1))
        if not pending:
            raise ValueError("truncated compressed resource")
        consume(pending)
    if seen != size or actual.hexdigest() != digest:
        raise ValueError("content mismatch")


def main():
    path, *entries = sys.argv[1:]
    if len(entries) % 3 or not 1 <= len(entries) // 3 <= 64:
        raise ValueError("invalid verification request")
    # The generated executable is trusted tooling output; still cap reads and
    # extraction buffers so malformed entries cannot allocate unbounded memory.
    if os.path.getsize(path) > 2 * 1024 * 1024 * 1024:
        raise ValueError("bundle exceeds limit")
    readers.open = BoundedReader
    try:
        archive = readers.CArchiveReader(path)
    finally:
        del readers.open
    with open(path, "rb") as file:
        for i in range(0, len(entries), 3):
            path, size, digest = entries[i:i+3]
            verify_entry(archive, file, path, int(size), digest)
    print("TEZGAH_DATA_VERIFIED")


try:
    main()
except (OSError, ValueError, KeyError, zlib.error) as error:
    print(f"ERROR: python_data verification failed: {error}", file=sys.stderr)
    raise SystemExit(1)
