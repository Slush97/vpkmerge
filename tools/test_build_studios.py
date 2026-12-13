"""Studio builder tests using synthetic maps and a temporary Proton prefix."""
import fcntl
import os
import struct
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest.mock import patch

from tools import build_studios as studios


class StudioTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_room_requires_each_substitution(self):
        fields = ['materials/dev/reflectivity_30.vmat', 'materials/tools/toolsskybox.vmat',
                  '"-448 480 -224"', '"max_lightmap_resolution" "string" "0"',
                  '"pvstype" "string" "10"']
        src = '\n'.join(fields[:3]) + (
            '\n\t\t\t"CMapEntity"\n\t\t\t{\n\t\t\t\t{\n\t\t\t\t\t"classname" "string" "old"'
            '\n\t\t\t\t}\n\t\t\t},\n\t\t]\n') + '\n'.join(fields[3:])
        result = studios.room(src, "gray", 1)
        self.assertEqual(result.count("materials/gray/matte.vmat"), 2)
        for expected in ['"-1152 1152 -384"', '"max_lightmap_resolution" "string" "512"',
                         '"pvstype" "string" "0"', 'info_team_spawn']:
            self.assertIn(expected, result)
        for field in fields:
            with self.subTest(field=field), self.assertRaisesRegex(RuntimeError, "volumetric_test"):
                studios.room(src.replace(field, "changed"), "gray", 1)

    def test_pack_vpk_v1(self):
        out = self.root / "maps/test_dir.vpk"
        studios.pack_vpk_v1({"models/b.bin": b"BBB", "a.bin": b"AA"}, out)
        raw = out.read_bytes()
        magic, version, size = struct.unpack_from("<III", raw)
        self.assertEqual((magic, version), (0x55AA1234, 1))

        def entry(data, offset):
            return struct.pack("<IHHIIH", zlib.crc32(data), 0, 0x7FFF, offset, len(data), 0xFFFF)

        tree = (b"bin\0 \0a\0" + entry(b"AA", 0) + b"\0models\0b\0" +
                entry(b"BBB", 2) + b"\0\0\0")
        self.assertEqual(raw[12:12+size], tree)
        self.assertEqual(raw[12+size:], b"AABBB")

    def test_proton_runs_under_prefix_lock(self):
        lock = self.root / ".vpkmerge-rc.lock"

        def check_lock(*args, **kwargs):
            with lock.open() as other, self.assertRaises(BlockingIOError):
                fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)

        with patch.object(studios, "COMPAT_DATA_PATH", self.root), \
                patch.object(studios.subprocess, "run", side_effect=check_lock) as run:
            for tool in ("dmxconvert", "resourcecompiler"):
                studios.run(self.root, tool)
            self.assertEqual(run.call_count, 2)
        with lock.open() as other:
            fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
        lock.unlink()
        lock.symlink_to(self.root / "unexpected")
        with self.assertRaises(OSError), studios.prefix_lock(self.root):
            self.fail("followed lock symlink")
        self.assertFalse(lock.resolve().exists())

    def test_output_selection(self):
        with patch.dict(os.environ, DEADLOCK_CAPTURE_STUDIOS=str(self.root)), \
                patch.object(studios, "build") as build:
            studios.main(["gray"])
            build.assert_called_once_with("gray", self.root)
            studios.main(["--out-dir", str(self.root / "other"), "dark"])
            build.assert_called_with("dark", self.root / "other")
