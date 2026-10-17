#!/usr/bin/env python3
"""Check optional shader chunks and config patch idempotence on temporary copies."""

import shutil
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parents[2]


def main() -> None:
    with tempfile.TemporaryDirectory() as directory:
        scratch = Path(directory)
        src = scratch / "shaders_test_dir.vpk"
        chunk = scratch / "shaders_test_000.vpk"
        src.write_bytes(b"directory")
        stage = (HERE / "stage.sh").read_text()
        start = stage.index('      inputs=("$src")')
        end = stage.index("\n      if ", start)
        code = 'set -euo pipefail\nsrc=$1\n' + stage[start:end] + '\nprintf "%s\\n" "$fp"'

        def fingerprint() -> str:
            return subprocess.check_output(["bash", "-c", code, "check", str(src)], text=True)

        alone = fingerprint()
        assert len(alone.splitlines()) == 1
        chunk.write_bytes(b"chunk")
        both = fingerprint()
        assert len(both.splitlines()) == 2 and both.startswith(alone)
        chunk.write_bytes(b"changed chunk")
        assert fingerprint() != both
        chunk.unlink()
        assert fingerprint() == alone
        print("shader fingerprint: absent, present, changed, removed chunk PASS")

        files = [scratch / name for name in ("assettypes_common.txt", "sdkenginetools.txt")]
        for path in files:
            shutil.copyfile(Path("/mnt/storage/cs2-tools/game/bin") / path.name, path)
        cmd = ["python3", str(HERE / "patch_toolconfig.py"), *map(str, files)]
        subprocess.run(cmd, check=True, capture_output=True)
        first = [path.read_bytes() for path in files]
        result = subprocess.run(cmd, check=True, capture_output=True)
        assert not result.stdout and first == [path.read_bytes() for path in files]
        print("tool config patch idempotence PASS")


if __name__ == "__main__":
    main()
