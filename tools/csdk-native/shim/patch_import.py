#!/usr/bin/env python3
"""Rename one imported DLL in a PE file's import directory (same-length names only)."""

import struct
import sys
from pathlib import Path


def rva_to_offset(sections: list[tuple[int, int, int]], rva: int) -> int:
    for va, size, raw in sections:
        if va <= rva < va + size:
            return rva - va + raw
    raise SystemExit(f"RVA {rva:#x} is outside every section")


def main() -> int:
    if len(sys.argv) != 5:
        raise SystemExit("usage: patch_import.py IN.dll OUT.dll OLD_NAME NEW_NAME")
    src, dst, old, new = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4]
    if len(old) != len(new):
        raise SystemExit("names must be the same length")
    data = bytearray(src.read_bytes())

    pe = struct.unpack_from("<I", data, 0x3C)[0]
    n_sections = struct.unpack_from("<H", data, pe + 6)[0]
    opt_size = struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    if struct.unpack_from("<H", data, opt)[0] != 0x20B:
        raise SystemExit("not a PE32+ image")
    import_rva = struct.unpack_from("<I", data, opt + 112 + 8)[0]
    sec = opt + opt_size
    sections = []
    for i in range(n_sections):
        _, vsize, va, rawsize, raw = struct.unpack_from("<8sIIII", data, sec + 40 * i)
        sections.append((va, max(vsize, rawsize), raw))

    desc = rva_to_offset(sections, import_rva)
    patched = 0
    while True:
        name_rva = struct.unpack_from("<I", data, desc + 12)[0]
        if name_rva == 0:
            break
        off = rva_to_offset(sections, name_rva)
        name = bytes(data[off:data.index(0, off)]).decode("ascii")
        if name.lower() == old.lower():
            data[off:off + len(new)] = new.encode("ascii")
            patched += 1
        desc += 20
    if patched != 1:
        raise SystemExit(f"expected one import of {old}, patched {patched}")
    dst.write_bytes(data)
    print(f"{src.name}: import {old} -> {new}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
