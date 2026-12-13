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
    def test_stage_repairs_and_prunes_links(self):
        retail, stage, old = self.root / "retail", self.root / "stage", self.root / "old"
        old.mkdir()
        folders = ("bin/win64", "citadel", "core")
        for folder in folders:
            (retail / folder).mkdir(parents=True)
            (stage / folder).mkdir(parents=True)
            (stage / folder / "stale").symlink_to(old)
            (stage / folder / "local").touch()
        (retail / "citadel/gameinfo.gi").write_text("Game citadel\n")
        (stage / "citadel/addons").symlink_to(old)
        for folder in ("", "bin", *folders):
            (retail / folder / "asset").touch()
            (stage / folder / "asset").symlink_to(old)
        capture.stage_capture_tree(retail, stage, [])
        for folder in ("", "bin", *folders):
            self.assertEqual((stage / folder / "asset").resolve(), retail / folder / "asset")
        for folder in folders:
            self.assertFalse((stage / folder / "stale").is_symlink())
            self.assertTrue((stage / folder / "local").is_file())
        self.assertEqual((stage / "citadel/addons").resolve(), old)
        shutil.rmtree(stage / "bin/win64")
        (stage / "bin/win64").symlink_to(old)
        capture.stage_capture_tree(retail, stage, [])
        self.assertFalse((stage / "bin/win64").is_symlink())
        self.assertEqual(list(old.iterdir()), [])

    def test_preflight(self):
        with patch.object(capture.shutil, "which", return_value=None), \
                self.assertRaisesRegex(RuntimeError, "gamescope.*gst-launch.*ffmpeg.*ffprobe"):
            capture.check_runtime_deps()
        for index, name in enumerate(["nvh264enc", "vaapih264enc", "x264enc"]):
            with patch.object(subprocess, "run", side_effect=[Mock(returncode=1)] * index +
                              [Mock(returncode=0)]):
                encoder = capture.select_h264_encoder()
                self.assertEqual(encoder[0], name)
                if index == 2:
                    self.assertIn("tune=zerolatency", encoder)
        with patch.object(subprocess, "run", return_value=Mock(returncode=1)), \
                self.assertRaisesRegex(RuntimeError, "No GStreamer"):
            capture.select_h264_encoder()
        with patch.object(subprocess, "check_output", return_value="0"), \
                self.assertRaisesRegex(RuntimeError, "positive"):
            capture.contact_sheet("clip", self.root / "out.png")

    def test_archived_state_and_failure_cleanup(self):
        for flags in ([], ["--turntable"], ["--studio", "gray"]):
            args = capture.parse_args(["--hero", "chrono", "--out-mp4", "out.mp4", "--keep-hud",
                                       "--stage", str(self.root / "game"), "--prefix", str(self.root / "p"),
                                       "--proton", str(self.root / "proton"), *flags])
            client = Mock()

            def fail_after_setup(*args):
                client.send_cmd.side_effect = OSError("disconnected")
                raise RuntimeError("recorder failed")

            def launch(*a, **kw):
                (self.root / "capture_engine.log").write_text(f"Created physics for {args.map}")
                return Mock(**{"poll.return_value": None})

            with patch.object(capture, "check_runtime_deps"), \
                    patch.object(capture, "select_h264_encoder", return_value=["x264enc"]), \
                    patch.object(capture, "stage_capture_assets"), \
                    patch.object(subprocess, "Popen", side_effect=launch), \
                    patch.object(capture, "find_gamescope_pw_node", return_value=1), \
                    patch.object(capture, "VConsoleClient", return_value=client), \
                    patch.object(capture, "start_pipewire_recorder", side_effect=fail_after_setup), \
                    patch.object(os, "killpg"), contextlib.redirect_stdout(io.StringIO()), \
                    self.assertRaisesRegex(RuntimeError, "recorder failed"):
                capture.capture(args)
            commands = [call.args[0] for call in client.send_cmd.call_args_list]
            start = commands.index("citadel_ability_cooldown_max 1") + 1
            reset = "citadel_camera_overrides_enabled 0"
            self.assertEqual(commands[start:start+4], [reset, "citadel_hud_visible 1",
                                                        "cl_drawhud 1", "r_drawpanorama 1"])
            self.assertEqual(commands.count(reset), 2 if flags else 1)
            client.close.assert_called_once()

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

    def test_spawn_dummy_uses_deadlock_commands(self):
        client = Mock()
        capture.spawn_dummy(client)
        self.assertEqual([call.args[0] for call in client.send_cmd.call_args_list], [
            "citadel_bot_brain_disable_movement 1",
            "citadel_bot_brain_disable_attacks 1",
            "citadel_create_unit hero_targetdummy enemy",
        ])
        client.drain.assert_called_once_with(1.0)

    def test_patch_gameinfo_addons(self):
        retail = self.root / "retail.gi"
        staged = self.root / "gameinfo.gi"
        for config in ("", '  AddonConfig { "RestrictFlatFileAddonsToTools" "1" }\r\n'):
            original = ('GameInfo\r\n{\r\n  SearchPaths\r\n  {\r\n    Game citadel\r\n  }\r\n'
                        + config + '}\r\n').encode()
            retail.write_bytes(original)
            staged.unlink(missing_ok=True)
            staged.symlink_to(retail)
            capture.patch_gameinfo_addons(staged)
            first = staged.read_bytes()
            capture.patch_gameinfo_addons(staged)
            self.assertEqual(staged.read_bytes(), first)
            self.assertEqual(retail.read_bytes(), original)
            self.assertEqual(first.count(b"AddonRoot\t\t\tcitadel_addons"), 1)
            self.assertEqual(first.count(b"AddonConfig"), 1)
            self.assertIn(b'"RestrictFlatFileAddonsToTools" "0"', first)
            self.assertNotIn(b"\n", first.replace(b"\r\n", b""))

    def test_hotload_addon_and_symlink_cleanup(self):
        single, split, chunk = [self.root / name for name in
                                ("a.vpk", "b_dir.vpk", "b_000.vpk")]
        for path in (single, split, chunk):
            path.write_text(path.name)
        root = self.root / "citadel_addons"
        root.symlink_to(self.root)
        capture.prune_addons(self.root)
        self.assertIsNone(capture.stage_hotload_addon(self.root, []))
        self.assertFalse(root.exists())
        name = capture.stage_hotload_addon(self.root, [single, split])
        self.assertRegex(name, r"^hot_\d+_\d+$")
        self.assertNotEqual(name, capture.stage_hotload_addon(self.root, [single]))
        self.assertEqual((root / name / "pak01_dir.vpk").read_text(), single.name)
        self.assertEqual((root / name / "pak02_dir.vpk").read_text(), split.name)
        self.assertEqual((root / name / "pak02_000.vpk").resolve(), chunk)

    def session_fixture(self):
        args = capture.parse_args(["--hero", "chrono", "--out-mp4", str(self.root / "out.mp4"),
                                   "--stage", str(self.root / "game"), "--hotload",
                                   "--prefix", str(self.root / "prefix"), "--proton", str(self.root / "proton"),
                                   "--retail", str(self.root / "retail")])
        args.stage.mkdir()
        log = self.root / "capture_engine.log"
        log.write_text(f"Created physics for {args.map}\n")
        state = dict(capture.session_config(args), pid=45678, pgid=45678, node_id=15,
                     last_addon=None, studios_mounted=[], log_path=str(log))
        capture.save_session(args.stage, state)
        return args, state

    def test_stop_cli_and_timeout(self):
        args, state = self.session_fixture()
        self.assertEqual(args.idle_timeout, 600)
        argv = ["--stop-session", "--stage", str(args.stage), "--json"]
        with contextlib.redirect_stderr(io.StringIO()):
            for bad in ["nan", "inf", "0", "-1"]:
                with self.assertRaises(SystemExit):
                    capture.parse_args(argv + ["--idle-timeout", bad])
            with self.assertRaises(SystemExit):
                capture.parse_args(["--hotload"])
        (args.stage / "citadel_addons/old").mkdir(parents=True)
        (args.prefix / "pfx").mkdir(parents=True)
        server = args.proton.parent / "files/bin/wineserver"
        server.parent.mkdir(parents=True)
        server.touch()
        out = io.StringIO()
        with patch.object(os, "kill"), patch.object(os, "killpg", side_effect=ProcessLookupError) as kill, \
                patch.object(capture.time, "sleep"), patch.object(capture, "VConsoleClient") as console, \
                patch.object(subprocess, "run") as run, contextlib.redirect_stdout(out):
            capture.main(argv)
            capture.main(argv)
        self.assertEqual([json.loads(line) for line in out.getvalue().splitlines()],
                         [{"stopped": True}, {"stopped": False}])
        console.return_value.send_cmd.assert_called_once_with("quit")
        kill.assert_called_once_with(state["pgid"], capture.signal.SIGTERM)
        self.assertEqual(run.call_args.kwargs["env"]["WINEPREFIX"], str(args.prefix / "pfx"))
        self.assertFalse(capture.session_path(args.stage).exists())
        self.assertFalse((args.stage / "citadel_addons").exists())

    def test_watchdog(self):
        args, state = self.session_fixture()
        with patch.object(capture, "stop_session") as stop, patch.object(os, "kill"), \
                patch.object(capture.time, "time", return_value=state["updated_at"] + 600):
            capture.watchdog(args.stage, state["pid"] + 1)
            stop.assert_not_called()
            capture.watchdog(args.stage, state["pid"])
            stop.assert_called_once_with(args.stage)
            capture.session_path(args.stage).unlink()
            capture.watchdog(args.stage, state["pid"])
            stop.assert_called_once()

    def test_stale_session_checks(self):
        args, state = self.session_fixture()
        with patch.object(os, "kill") as kill, patch.object(subprocess, "check_output") as dump, \
                patch.object(capture, "VConsoleClient", side_effect=OSError) as console:
            dump.return_value = "[]"
            self.assertIsNone(capture.reconnect(args, state))
            dump.return_value = '[{"id":15,"type":"PipeWire:Interface:Node"}]'
            args.studio = "dark"
            self.assertIsNone(capture.reconnect(args, state))
            args.studio = None
            kill.side_effect = ProcessLookupError
            self.assertIsNone(capture.reconnect(args, state))
            console.assert_not_called()
            kill.side_effect = None
            self.assertIsNone(capture.reconnect(args, state))
            console.assert_called_once()
        with patch.object(capture.time, "monotonic", side_effect=[0, 1, 31]), \
                patch.object(capture.time, "sleep"), self.assertRaisesRegex(RuntimeError, "Timed out"):
            capture.switch_map(args, Mock(), state)
        capture.session_path(args.stage).write_text("broken")
        self.assertIsNone(capture.read_session(args.stage))

    def test_hotload_lifecycle(self):
        args, state = self.session_fixture()
        capture.session_path(args.stage).unlink()
        (args.retail / "citadel").mkdir(parents=True)
        (args.retail / "citadel/gameinfo.gi").write_text("GameInfo\n{\n SearchPaths\n {\n Game citadel\n }\n}\n")
        (self.root / "studios/maps").mkdir(parents=True)
        for preset in ("gray", "dark"):
            (self.root / f"studios/studio_{preset}_dir.vpk").write_text(preset)
            (self.root / f"studios/maps/capture_studio_{preset}.vpk").touch()
        mod = self.root / "skin.vpk"
        mod.write_text("skin")
        args.mods = [mod]
        commands = []

        def send(cmd):
            commands.append(cmd)
            if cmd.startswith("map "):
                with Path(state["log_path"]).open("a") as log:
                    log.write(f"Created physics for {cmd.split()[1]}\n")

        def launch(cmd, **kwargs):
            Path(state["log_path"]).write_text(f"Created physics for {args.map}\n")
            return Mock(pid=45678 + game.call_count, **{"poll.return_value": None})

        args.out_mp4.touch()
        (self.root / "raw_pipewire.mkv").write_bytes(bytes(11000))
        recorder = Mock(returncode=0, **{"poll.return_value": None, "communicate.return_value": ("", None)})
        with patch.object(capture, "check_runtime_deps"), patch.object(capture.time, "sleep"), \
                patch.object(capture, "select_h264_encoder", return_value=["x264enc"]), \
                patch.object(capture, "start_watchdog") as watchdog, patch.object(os, "kill"), \
                patch.object(os, "killpg", side_effect=ProcessLookupError), \
                patch.object(capture, "node_active", return_value=True), \
                patch.object(capture, "find_gamescope_pw_node", return_value=15), \
                patch.object(capture, "VConsoleClient", return_value=Mock(send_cmd=send)), \
                patch.object(subprocess, "Popen", side_effect=launch) as game, \
                patch.object(capture, "start_pipewire_recorder", return_value=recorder), \
                patch.object(capture, "finalize_outputs"), contextlib.redirect_stdout(io.StringIO()):
            self.assertFalse(capture.capture(args))
            first = capture.read_session(args.stage)
            self.assertEqual(first["studios_mounted"], ["gray", "dark"])
            mounted = args.stage / "citadel/capture_mod"
            self.assertEqual(len(list((mounted / "maps").glob("*.vpk"))), 2)
            self.assertEqual((mounted / "pak02_dir.vpk").read_text(), "dark")
            (mounted / "sentinel").touch()
            args.studio, args.map = "dark", "capture_studio_dark"
            self.assertTrue(capture.capture(args))
            second = capture.read_session(args.stage)
            self.assertIn(f"map {args.map} customgamemode={second['last_addon']}", commands)
            root = args.stage / "citadel_addons"
            self.assertFalse((root / first["last_addon"]).exists())
            self.assertTrue((root / second["last_addon"]).is_dir())
            args.mods = []
            self.assertTrue(capture.capture(args))
            self.assertIn(f"map {args.map}", commands)
            self.assertEqual(list(root.iterdir()), [])
            self.assertTrue((mounted / "sentinel").exists())
            self.assertNotIn("quit", commands)
            self.assertEqual(game.call_count, 1)
            args.width = 1920
            self.assertFalse(capture.capture(args))
            self.assertEqual(capture.read_session(args.stage)["width"], 1920)
            self.assertEqual(commands.count("quit"), 1)
            args.hotload = False
            self.assertFalse(capture.capture(args))
            self.assertEqual(commands.count("quit"), 3)
            self.assertEqual(game.call_count, 3)
            self.assertEqual(watchdog.call_count, 2)
            self.assertFalse(capture.session_path(args.stage).exists())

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
            "duration": 6.0, "width": 1280, "height": 720, "fps": 60, "hotloaded": False,
        })


if __name__ == "__main__":
    unittest.main()
