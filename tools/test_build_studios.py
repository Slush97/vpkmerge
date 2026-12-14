"""Studio builder tests using synthetic maps and a temporary Proton prefix."""
import fcntl
import os
import runpy
import signal
import struct
import subprocess
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest.mock import Mock, call, patch

from tools import build_studios as studios


class StudioTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_room_requires_each_substitution(self):
        fields = ['"0 96 224"', 'materials/dev/reflectivity_30.vmat', 'materials/tools/toolsskybox.vmat',
                  '"-448 480 -224"', '"max_lightmap_resolution" "string" "0"',
                  '"pvstype" "string" "10"']
        src = '\n'.join(fields[:4]) + (
            '\n\t\t\t"CMapEntity"\n\t\t\t{\n\t\t\t\t{\n\t\t\t\t\t"classname" "string" "old"'
            '\n\t\t\t\t}\n\t\t\t},\n\t\t]\n') + '\n'.join(fields[4:])
        result = studios.room(src, "gray", 1)
        self.assertEqual(result.count("materials/gray/matte.vmat"), 2)
        for expected in ['"-1152 1152 -384"', '"max_lightmap_resolution" "string" "512"',
                         '"pvstype" "string" "0"', 'info_team_spawn']:
            self.assertIn(expected, result)
        for field in fields + ['"classname"']:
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

        proc = Mock(pid=1234)

        def launch_locked(*args, **kwargs):
            check_lock()
            return proc

        def wait(timeout=None):
            check_lock()
            if timeout is not None:
                raise subprocess.TimeoutExpired("mock", timeout)
            return 0

        with patch.object(studios, "COMPAT_DATA_PATH", self.root), \
                patch.object(studios.subprocess, "Popen", side_effect=launch_locked) as launch, \
                patch.object(os, "killpg", side_effect=check_lock) as kill:
            proc.wait.return_value = 0
            for tool in ("dmxconvert", "resourcecompiler"):
                studios.run(self.root, tool)
            self.assertEqual(launch.call_count, 2)
            self.assertTrue(launch.call_args.kwargs["start_new_session"])
            proc.wait.side_effect = wait
            with self.assertRaises(subprocess.TimeoutExpired):
                studios.run(self.root, "resourcecompiler")
            self.assertEqual(kill.call_args_list, [call(proc.pid, signal.SIGTERM), call(proc.pid, signal.SIGKILL)])
            proc.wait.assert_called_with()
        with lock.open() as other:
            fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
        lock.unlink()
        lock.symlink_to(self.root / "unexpected")
        with self.assertRaises(OSError), studios.prefix_lock(self.root):
            self.fail("followed lock symlink")
        self.assertFalse(lock.resolve().exists())

    def test_xdg_and_proton(self):
        with patch.dict(os.environ, XDG_CACHE_HOME=str(self.root), PROTON="~/custom/proton"):
            config = runpy.run_path(studios.__file__)
        self.assertEqual(config["DEFAULT_OUT"], self.root / "vpkmerge/deadlock-capture/studios")
        self.assertEqual(config["PROTON"], Path.home() / "custom/proton")

    def test_output_selection(self):
        with patch.dict(os.environ, DEADLOCK_CAPTURE_STUDIOS=str(self.root)), \
                patch.object(studios, "build") as build:
            studios.main(["gray"])
            build.assert_called_once_with("gray", self.root)
            studios.main(["--out-dir", str(self.root / "other"), "dark"])
            build.assert_called_with("dark", self.root / "other")
