"""Inspect resource version, DATA GUID and external references without modifying it."""

import argparse
import hashlib
import json
import struct
import uuid
from pathlib import Path


def inspect(path: Path) -> dict:
    data = path.read_bytes()
    size, header, version, offset, count = struct.unpack_from("<IHHII", data)
    assert header == 12 and size <= len(data)
    blocks = {}
    refs = []
    guid = None
    for index in range(count):
        pos = 8 + offset + index * 12
        tag, relative, length = struct.unpack_from("<4sII", data, pos)
        start = pos + 4 + relative
        assert start + length <= len(data)
        blocks[tag.decode()] = length
        if tag == b"DATA" and data[start + 1 : start + 4] == b"3VK":
            guid = str(uuid.UUID(bytes_le=data[start + 4 : start + 20]))
        if tag == b"RERL":
            rel, entries = struct.unpack_from("<II", data, start)
            for item in range(entries):
                record = start + rel + item * 16
                name = record + 8 + struct.unpack_from("<q", data, record + 8)[0]
                refs.append(data[name : data.index(b"\0", name)].decode())
    return {"file": str(path), "sha256": hashlib.sha256(data).hexdigest(),
            "version": version, "blocks": blocks, "data_guid": guid, "references": refs}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--expect-version", type=int)
    args = parser.parse_args()
    result = inspect(args.file)
    if args.expect_version is not None:
        assert result["version"] == args.expect_version, result
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
