"""Isolated tests for the Linux ability capture helper."""
import contextlib
import io
import json
import os
import shutil
import struct
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from tools import ability_capture as capture


class CaptureTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        env = patch.dict(os.environ, {"HOME": str(self.root)}, clear=True)
        env.start()
        self.addCleanup(env.stop)

    def test_paths(self):
        steam = self.root / ".steam/steam"
        (steam / "steamapps").mkdir(parents=True)
        self.assertEqual(capture.steam_root(), steam)
        library = self.root / "secondary"
        game = library / "steamapps/common/Deadlock/game"
        game.mkdir(parents=True)
        (steam / "steamapps/libraryfolders.vdf").write_text(f'"path" "{library}"')
        args = capture.parse_args(["--hero", "haze", "--out-mp4", "out.mp4"])
        self.assertEqual(args.retail, game)
        self.assertEqual(args.proton, steam / "steamapps/common/Proton - Experimental/proton")
        storage = self.root / "storage"
        cache = self.root / ".cache/vpkmerge/deadlock-capture"
        self.assertEqual(capture.capture_paths(storage), (cache / "game", cache / "prefix"))
        storage.mkdir()
        self.assertEqual(capture.capture_paths(storage),
                         (storage / "deadlock-capture/game", storage / "proton-deadlock-capture"))
        os.environ.update(STEAM_ROOT=str(library), DEADLOCK_CAPTURE_STAGE="/custom/stage",
                          DEADLOCK_CAPTURE_PREFIX="/custom/prefix")
        self.assertEqual(capture.steam_root(), library)
        self.assertEqual(capture.capture_paths(storage), (Path("/custom/stage"), Path("/custom/prefix")))

    def test_mount_order_and_chunks(self):
        retail = self.root / "retail"
        stage = self.root / "stage"
        (retail / "citadel").mkdir(parents=True)
        (retail / "citadel/gameinfo.gi").write_text("    Game    citadel\n")
        single, split, chunk = [self.root / name for name in
                                ("single.vpk", "mod[1]_dir.vpk", "mod[1]_000.vpk")]
        for path in [single, split, chunk]:
            path.write_text(path.name)
        capture.stage_capture_tree(retail, stage, [single, split])
        mount = stage / "citadel/capture_mod"
        self.assertEqual((mount / "pak01_dir.vpk").read_text(), single.name)
        self.assertEqual((mount / "pak02_dir.vpk").read_text(), split.name)
        self.assertEqual((mount / "pak02_000.vpk").resolve(), chunk)
        capture.stage_capture_tree(retail, stage, [])
        self.assertEqual(list(mount.iterdir()), [])

    def test_studio_mounts_alongside_mods(self):
        retail = self.root / "retail"
        (retail / "citadel").mkdir(parents=True)
        (retail / "citadel/gameinfo.gi").write_text("Game citadel\n")
        mod = self.root / "skin.vpk"
        mod.write_bytes(b"skin")
        stage = self.root / "game"
        for preset, folder in [("gray", "studios"), ("dark", "custom")]:
            root = self.root / folder
            if folder == "custom":
                os.environ["DEADLOCK_CAPTURE_STUDIOS"] = str(root)
            args = capture.parse_args(["--hero", "chrono", "--studio", preset, "--stage", str(stage),
                                       "--retail", str(retail), "--mod", str(mod), "--out-mp4", "x.mp4"])
            self.assertEqual(args.map, f"capture_studio_{preset}")
            with self.assertRaisesRegex(FileNotFoundError, "DEADLOCK_CAPTURE_STUDIOS"):
                capture.stage_capture_assets(args)
            (root / "maps").mkdir(parents=True)
            (root / "maps" / f"{args.map}.vpk").write_text(preset)
            (root / f"studio_{preset}_dir.vpk").write_bytes(b"matte")
            capture.stage_capture_assets(args)
            mounted = stage / "citadel/capture_mod"
            self.assertEqual((mounted / "pak01_dir.vpk").read_bytes(), b"skin")
            self.assertEqual((mounted / "pak02_dir.vpk").read_bytes(), b"matte")
            self.assertEqual(list((mounted / "maps").iterdir()), [mounted / "maps" / f"{args.map}.vpk"])
            self.assertEqual(args.mods, [mod])

    def test_studio_cli(self):
        argv = ["--hero", "chrono", "--out-mp4", "out.mp4", "--stage", str(self.root / "game")]
        with contextlib.redirect_stderr(io.StringIO()):
            for flags in [["--studio", "red"], ["--studio", "dark", "--map", "other"]]:
                with self.assertRaises(SystemExit):
                    capture.parse_args(argv + flags)
        stdout = io.StringIO()
        with patch.object(capture, "capture"), contextlib.redirect_stdout(stdout):
            capture.main(argv + ["--studio", "gray", "--json"])
        self.assertEqual(json.loads(stdout.getvalue())["studio"], "gray")

    def test_lock_blocks_second_caller(self):
        waiting = threading.Event()
        entered = threading.Event()

        def second():
            waiting.set()
            with capture.capture_lock(self.root):
                entered.set()

        with capture.capture_lock(self.root):
            thread = threading.Thread(target=second, daemon=True)
            thread.start()
            self.assertTrue(waiting.wait(2))
            self.assertFalse(entered.wait(0.1))
        thread.join(2)
        self.assertTrue(entered.is_set())

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
    def test_contact_sheet_from_synthetic_clip(self):
        mp4 = self.root / "mock.mp4"
        png = self.root / "sheet.png"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "testsrc2=size=160x90:rate=12:duration=2", "-c:v", "mpeg4",
                        str(mp4)], check=True)
        capture.contact_sheet(mp4, png)
        self.assertEqual(struct.unpack(">II", png.read_bytes()[16:24]), (1452, 549))

    def test_turntable(self):
        for orbit_only in (False, True):
            with self.subTest(orbit_only=orbit_only):
                argv = ["--hero", "chrono", "--out-mp4", "skin.mp4", "--turntable",
                        "--ability", "3", "--yaw", "20"]
                args = capture.parse_args(argv + (["--no-ability"] if orbit_only else []))
                client = Mock()
                with patch.object(capture.time, "sleep"), patch.object(capture.time, "monotonic", return_value=3):
                    self.assertEqual(capture.record_action(client, args, 0), 2.75)
                cmds = [call.args[0] for call in client.send_cmd.call_args_list]
                self.assertEqual(cmds[1:9], [
                    "+forward", "-forward", "citadel_camera_overrides_enabled 1",
                    "citadel_camera_override_x_offset -95", "citadel_camera_override_y_offset 0",
                    "citadel_camera_override_pivot_z_offset 58", "citadel_camera_override_fov 62",
                    "citadel_camera_inspect_mode 1",
                ])
                end = 560 if orbit_only else 605
                self.assertEqual(cmds[9:], [f"setang 14.0 {yaw}.0 0" for yaw in range(200, end + 1)]
                                 + ([] if orbit_only else ["citadel_camera_inspect_mode 2",
                                    "+in_ability3", "-in_ability3", "+attack", "-attack"]))

    def test_studio_turntable_frames_full_body(self):
        args = capture.parse_args(["--hero", "yamato", "--out-mp4", "skin.mp4",
                                   "--turntable", "--studio", "gray"])
        client = Mock()
        with patch.object(capture.time, "sleep"):
            capture.record_action(client, args, 0)
        commands = [call.args[0] for call in client.send_cmd.call_args_list]
        self.assertIn("citadel_camera_override_x_offset -128", commands)
        self.assertIn("citadel_camera_override_pivot_z_offset 48", commands)

    def test_standard_cast_does_not_orbit(self):
        args = capture.parse_args(["--hero", "chrono", "--out-mp4", "cast.mp4", "--no-confirm"])
        client = Mock()
        with patch.object(capture.time, "sleep"):
            self.assertEqual(capture.record_action(client, args, 0), 0.5)
        self.assertEqual([call.args[0] for call in client.send_cmd.call_args_list],
                         ["setang 14.0 12.0 0", "+in_ability1", "-in_ability1"])

    def test_cli_and_json(self):
        stdout, stderr = io.StringIO(), io.StringIO()
        with patch.object(capture, "capture", side_effect=lambda args: print("running")) as run, \
                patch.object(capture, "contact_sheet") as sheet, \
                contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            capture.main(["--stage", str(self.root / "stage"), "--hero", "chrono", "--ability", "3",
                          "--mod-vpk", "one.vpk", "--mod", "two_dir.vpk", "--spawn-dummy",
                          "--out-mp4", "out.mp4", "--contact-sheet", "out.png", "--json"])
        self.assertTrue(run.call_args.args[0].spawn_dummy)
        sheet.assert_called_once_with(Path("out.mp4"), Path("out.png"))
        self.assertEqual(stderr.getvalue(), "running\n")
        self.assertEqual(json.loads(stdout.getvalue()), {
            "hero": "chrono", "studio": None, "ability": 3, "mods": ["one.vpk", "two_dir.vpk"],
            "mp4": "out.mp4", "gif": None, "contact_sheet": "out.png",
            "duration": 6.0, "width": 1280, "height": 720, "fps": 60,
        })


if __name__ == "__main__":
    unittest.main()
