"""Inspect this build's PyInstaller onefile data without launching the app."""
import sys

# -E ignores PYTHONPATH; do not let the project's cwd shadow installed tooling.
if __name__ == "__main__" and sys.path and sys.path[0] == "":
    sys.path.pop(0)

import hashlib
import ntpath
import os
import struct
import zlib
from PyInstaller.archive import readers
from PyInstaller.loader.pyimod01_archive import ArchiveReadError

CHUNK = 64 * 1024
TABLE_LIMIT = 8 * 1024 * 1024
FILE_CODES = {"b", "x", "n", "Z"}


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


def file_key(name, windows):
    # Validate the raw name rather than collapsing '.' and '..'. On Windows
    # both separators and case variants can refer to the same extracted file.
    if windows:
        name = name.replace("\\", "/")
    parts = name.split("/")
    if (any(part in {"", ".", ".."} for part in parts)
            or any(ord(char) < 32 for char in name)
            or (windows and (":" in name or any(p.endswith((".", " ")) for p in parts)))):
        raise ValueError("invalid archive path")
    return ntpath.normcase(name) if windows else name


class ResourceArchive(readers.CArchiveReader):
    def __init__(self, filename, windows):
        self.windows = windows
        self.files = {}
        super().__init__(filename)

    def _parse_toc(self, data):
        # The upstream reader exposes only a dict (later exact duplicates
        # overwrite earlier records). Guard competing payloads before lookup.
        names = set()
        toc = {}
        options = []
        cursor = 0
        while cursor < len(data):
            entry_size, offset, stored, length, compressed, code = struct.unpack_from(
                self._TOC_ENTRY_FORMAT, data, cursor)
            end = cursor + entry_size
            if entry_size <= self._TOC_ENTRY_LENGTH or end > len(data):
                raise ValueError("invalid archive table")
            name = data[cursor + self._TOC_ENTRY_LENGTH:end].rstrip(b"\0").decode("utf-8")
            cursor = end
            code = code.decode("ascii")
            if code == "o":
                options.append(name)
                continue
            if name in names:
                raise ValueError("duplicate archive entry")
            names.add(name)
            if code == "d":  # External PyInstaller MERGE dependency, not a standalone package.
                raise ValueError("external archive dependency")
            entry = offset, stored, length, compressed, code
            toc[name] = entry
            if code in FILE_CODES:
                key = file_key(name, self.windows)
                if key in self.files:
                    raise ValueError("duplicate archive path")
                self.files[key] = entry
        self.data_end = self._end_offset - self._COOKIE_LENGTH - cursor
        if not 0 <= self._start_offset <= self.data_end:
            raise ValueError("invalid archive bounds")
        return toc, options


def open_archive(path, *, windows=(os.name == "nt")):
    if os.path.getsize(path) > 2 * 1024 * 1024 * 1024:
        raise ValueError("bundle exceeds limit")
    readers.open = BoundedReader
    try:
        return ResourceArchive(path, windows)
    finally:
        del readers.open


def verify_entry(archive, file, name, size, digest):
    entry = archive.files.get(file_key(name, archive.windows))
    if entry is None:
        raise ValueError("missing archive entry")
    offset, stored, length, compressed, code = entry
    start = archive._start_offset + offset  # PyInstaller reader's archive bounds
    # PyInstaller writes DATA as 'b' if os.access(source, X_OK) is true.
    # Windows treats ordinary readable files as executable for that check.
    if (code not in {"x", "b"} or size != length or size < 0
            or not 0 <= stored <= size + 1024 * 1024
            or not archive._start_offset <= start <= archive.data_end - stored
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
    archive = open_archive(path)
    with open(path, "rb") as file:
        for i in range(0, len(entries), 3):
            path, size, digest = entries[i:i+3]
            verify_entry(archive, file, path, int(size), digest)
    print("TEZGAH_DATA_VERIFIED")


if __name__ == "__main__":
    try:
        main()
    except (ArchiveReadError, OSError, ValueError, struct.error, zlib.error) as error:
        print(f"ERROR: python_data verification failed: {error}", file=sys.stderr)
        raise SystemExit(1)
