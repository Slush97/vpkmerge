from __future__ import annotations

import argparse
import contextlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tools import sdk_compile

TOOLS = Path(__file__).resolve().parent
DEFAULT_REAL_BIN = Path(
    os.environ.get("SDK_TEST_REAL_BIN")
    or (Path(os.environ["CARGO_TARGET_DIR"]) / "debug/vpkmerge" if os.environ.get("CARGO_TARGET_DIR") else TOOLS.parent / "target/debug/vpkmerge")
)
WRAPPERS = (
    "hero-model-compiler/build_hero_model.py",
    "hero-model-compiler/compile_resource.py",
    "panorama-compiler/build_panorama_addon.py",
    "soul-container-compiler/build_soul_container.py",
)
FAKE_CLI = '''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

argv = sys.argv[1:]
def option(flag, default=None):
    return argv[argv.index(flag) + 1] if flag in argv else default
raw_root = (
    option("--csdk-root")
    or os.environ.get("CSDK_ROOT")
    or os.environ.get("CSDK_NATIVE_ROOT")
    or os.environ.get("SDK_TEST_DEFAULT_ROOT")
    or "/mnt/storage/csdk-native"
)
root = Path(raw_root)
layout = "native" if (root / "game/bin/win64").is_dir() else "legacy"
prefix = option("--proton-prefix", os.environ.get("RC_COMPAT_DATA_PATH") or
                os.environ.get("STEAM_COMPAT_DATA_PATH") or "/tmp/proton-csdk-rc")
Path(os.environ["SDK_TEST_CALL"]).write_text(json.dumps({
    "argv": argv,
    "prefix": prefix,
    "layout": layout,
    "cohort": option("--cohort"),
    "sdk_config": option("--sdk-config"),
}))
if argv[1] == "status":
    print(json.dumps({"ready": True, "layout": layout, "config": {"root": str(root)}}))
    sys.exit(0)
addon = argv[2]
sources = []
for token in argv[3:]:
    if token.startswith("--"):
        break
    sources.append(token)
outputs = []
for source in sources:
    rel = Path(source).relative_to(root / "content/citadel_addons" / addon)
    outputs.append(root / "game/citadel_addons" / addon / (str(rel).lower() + "_c"))
mode = os.environ.get("SDK_TEST_MODE", "success")
if mode == "success":
    for output in outputs:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text("fresh output")
report = {"exit_code": 0 if mode == "success" else 1,
          "process": {"success": mode != "process", "code": 3 if mode == "process" else 0},
          "summary": None if mode == "missing" else {"compiled": 1, "failed": int(mode == "summary")},
          "compiled_paths": list(map(str, outputs)) if mode == "success" else [],
          "log_path": "current-run.log", "diagnostics": [mode]}
print(json.dumps(report))
sys.exit(report["exit_code"])
'''


def load_wrapper(relative: str):
    spec = importlib.util.spec_from_file_location(Path(relative).stem, TOOLS / relative)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class CompileBridgeTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="sdk bridge ")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.binary = self.root / "fake cli"
        self.binary.write_text(FAKE_CLI)
        self.binary.chmod(0o755)
        self.call = self.root / "call.json"
        self.env = patch.dict(os.environ, {
            "PATH": os.environ["PATH"], "HOME": str(Path.home()),
            "VPKMERGE_BIN": str(self.binary), "SDK_TEST_CALL": str(self.call),
        }, clear=True)
        self.env.start()
        self.addCleanup(self.env.stop)
        self.stdout = contextlib.redirect_stdout(io.StringIO())
        self.stdout.__enter__()
        self.addCleanup(self.stdout.__exit__, None, None, None)

    def args(self, *extra: str, hero: bool = False) -> argparse.Namespace:
        parser = argparse.ArgumentParser()
        sdk_compile.add_arguments(parser, hero=hero)
        args = parser.parse_args(extra)
        args.addon = "test_addon"
        return args

    def fixture(self, layout: str = "bin") -> tuple[argparse.Namespace, Path]:
        sdk = self.root / layout
        (sdk / "game" / layout / "win64").mkdir(parents=True)
        source = sdk / "content/citadel_addons/test_addon/particles/a b.vpcf"
        source.parent.mkdir(parents=True)
        source.write_text("source")
        return self.args("--csdk-root", str(sdk)), source

    def test_defaults_and_cohort_delegation(self) -> None:
        self.assertIsNone(self.args().csdk_root)
        self.assertIsNone(self.args(hero=True).csdk_root)
        self.assertEqual(sdk_compile.options(self.args()), [])
        self.assertEqual(sdk_compile.options(self.args(hero=True)), [])

        cohort_args = self.args("--cohort", "csdk13", "--sdk-config", "/tmp/sdk.toml")
        opts = sdk_compile.options(cohort_args)
        self.assertEqual(opts, ["--cohort", "csdk13", "--sdk-config", "/tmp/sdk.toml"])

        explicit = self.args("--csdk-root", "/explicit", "--retail-game-dir", "/retail")
        self.assertEqual(explicit.csdk_root, Path("/explicit"))
        self.assertEqual(
            sdk_compile.options(explicit),
            ["--csdk-root", "/explicit", "--retail-game-dir", "/retail"],
        )

        cohort_sdk = self.root / "cohort-sdk"
        cohort_sdk.mkdir()
        with patch.dict(os.environ, {"SDK_TEST_DEFAULT_ROOT": str(cohort_sdk)}):
            resolved = sdk_compile.resolve_root(self.args("--cohort", "csdk13"))
        self.assertEqual(resolved, cohort_sdk.resolve())
        call = json.loads(self.call.read_text())
        self.assertEqual(call["cohort"], "csdk13")
        self.assertNotIn("--csdk-root", call["argv"])

        # Explicit --csdk-root with require_ready_check=False skips invoking the CLI.
        self.call.unlink()
        self.assertEqual(
            sdk_compile.resolve_root(self.args("--csdk-root", str(cohort_sdk)), require_ready_check=False),
            cohort_sdk.resolve(),
        )
        self.assertFalse(self.call.exists())

    def test_binary_selection(self) -> None:
        self.assertEqual(sdk_compile.cli_command(), [str(self.binary)])
        with patch.dict(os.environ, {"VPKMERGE_BIN": ""}), patch.object(sdk_compile, "REPO_ROOT", self.root):
            command = sdk_compile.cli_command()
            self.assertEqual(command[0], "cargo")
            self.assertIn(str(self.root / "Cargo.toml"), command)
            for profile in ("release", "debug"):
                binary = self.root / "target" / profile / "vpkmerge"
                binary.parent.mkdir(parents=True)
                binary.touch(mode=0o755)
                self.assertEqual(sdk_compile.cli_command(), [str(binary)])

    def test_both_layouts_and_argv_quoting(self) -> None:
        for layout in ("bin", "bin_tools"):
            with self.subTest(layout=layout):
                args, source = self.fixture(layout)
                args.proton = self.root / "Proton ' quoted"
                args.steam_root = self.root / "Steam root"
                args.proton_prefix = self.root / "prefix ; literal"
                sdk_compile.require_ready(args)
                report = sdk_compile.compile_assets(args, [source], extra_args=("-threads", "2"))
                self.assertEqual(Path(report["compiled_paths"][0]).read_text(), "fresh output")
                call = json.loads(self.call.read_text())
                self.assertEqual(call["prefix"], str(args.proton_prefix))
                self.assertEqual(call["layout"], "native" if layout == "bin" else "legacy")
                for value in (str(source), str(args.proton), str(args.steam_root), "--extra-arg=-threads"):
                    self.assertIn(value, call["argv"])

    def test_prefix_environment_is_delegated_and_explicit_wins(self) -> None:
        args, source = self.fixture()
        cases = [({}, "/tmp/proton-csdk-rc"),
                 ({"STEAM_COMPAT_DATA_PATH": "/steam prefix"}, "/steam prefix"),
                 ({"STEAM_COMPAT_DATA_PATH": "/steam", "RC_COMPAT_DATA_PATH": "/rc"}, "/rc")]
        for env, expected in cases:
            with patch.dict(os.environ, env):
                sdk_compile.compile_assets(args, [source])
                self.assertEqual(json.loads(self.call.read_text())["prefix"], expected)
                args.proton_prefix = Path("/explicit prefix")
                sdk_compile.compile_assets(args, [source])
                self.assertEqual(json.loads(self.call.read_text())["prefix"], "/explicit prefix")
                args.proton_prefix = None

    def test_failed_runs_never_accept_old_output(self) -> None:
        args, source = self.fixture()
        report = sdk_compile.compile_assets(args, [source])
        output = Path(report["compiled_paths"][0])
        output.write_text("old output")
        for mode in ("process", "summary", "missing", "stale"):
            with self.subTest(mode=mode), patch.dict(os.environ, {"SDK_TEST_MODE": mode}):
                with self.assertRaisesRegex(SystemExit, "current-run.log"):
                    sdk_compile.compile_assets(args, [source])
                self.assertEqual(output.read_text(), "old output")

    def test_bad_cli_reports_and_spawn_errors(self) -> None:
        args = self.args()
        reports = ["not json", "[]", '{"error":"preflight"}',
                   '{"exit_code":0,"process":{"success":false},"summary":{"failed":0}}',
                   '{"exit_code":0,"process":{"success":true},"summary":null}',
                   '{"exit_code":0,"process":{"success":true},"summary":{"failed":1}}']
        for stdout in reports:
            with (self.subTest(stdout=stdout),
                  patch.object(sdk_compile.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, stdout, "")),
                  self.assertRaises(SystemExit)):
                sdk_compile.compile_assets(args, [Path("source")])
        with (patch.object(sdk_compile.subprocess, "run", side_effect=FileNotFoundError("missing CLI")),
              self.assertRaisesRegex(SystemExit, "cannot run SDK")):
            sdk_compile.require_ready(args)

    def test_staging_symlinks_and_traversal(self) -> None:
        outside = self.root / "outside"
        outside.mkdir()
        target = outside / "donor"
        target.write_text("untouched")
        link = self.root / "link"
        link.symlink_to(outside, target_is_directory=True)
        for path in (link, link / "donor", self.root):
            with self.assertRaisesRegex(SystemExit, "symlinked"):
                sdk_compile.check_staging(path)
        for value in ("../escape", "/absolute", "."):
            with self.assertRaises(SystemExit):
                sdk_compile.relative_path(value)
        for addon in ("..", ".", "a/b"):
            with self.assertRaises(SystemExit):
                sdk_compile.validate_addon(addon)
        self.assertEqual(target.read_text(), "untouched")

    def test_wrapper_help(self) -> None:
        for wrapper in WRAPPERS:
            result = subprocess.run([sys.executable, str(TOOLS / wrapper), "--help"], capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 0, result.stderr)
            for flag in ("--cohort", "--sdk-config", "--csdk-root", "--proton", "--proton-prefix", "--steam-root", "--retail-game-dir"):
                self.assertIn(flag, result.stdout)
        self.assertFalse(self.call.exists())

    def test_compile_resource_failure_and_symlink_refusal(self) -> None:
        module = load_wrapper(WRAPPERS[1])
        args, source = self.fixture()
        incoming = self.root / "incoming.vpcf"
        incoming.write_text("new source")
        argv = ["compile_resource", str(incoming), "particles/a b.vpcf", "--addon", args.addon, "--csdk-root", str(args.csdk_root)]
        with patch.object(sys, "argv", argv):
            self.assertEqual(module.main(), 0)
            output = args.csdk_root / "game/citadel_addons/test_addon/particles/a b.vpcf_c"
            output.write_text("old")
            with patch.dict(os.environ, {"SDK_TEST_MODE": "summary"}), self.assertRaises(SystemExit):
                module.main()
            self.assertEqual(output.read_text(), "old")
            source.unlink()
            source.symlink_to(incoming)
            with self.assertRaisesRegex(SystemExit, "symlinked"):
                module.main()
            self.assertEqual(incoming.read_text(), "new source")

    def test_hero_stage_and_finish_without_sdk(self) -> None:
        module = load_wrapper(WRAPPERS[0])
        glb = self.root / "input.glb"
        glb.write_text("fixture")
        sdk = self.root / "no SDK"
        output = self.root / "result.vpk"
        argv = ["hero", str(glb), "--csdk-root", str(sdk), "--output", str(output), "--keep-staging"]

        def run(command: list[str], **kwargs: object) -> None:
            if command[0] == "blender":
                (Path(command[-1]) / "familiar.vmdl").write_text("staged")
            elif "pack_tree" in command:
                output.write_text("packed")
            else:
                self.fail(f"unexpected command: {command}")

        with patch.object(module, "run", side_effect=run), patch.object(sys, "argv", [*argv, "--stage-only"]):
            self.assertEqual(module.main(), 0)
        compiled = sdk / "game/citadel_addons/bmo_familiar/models/heroes_wip/familiar/familiar.vmdl_c"
        compiled.parent.mkdir(parents=True)
        compiled.write_text("GUI output")
        with patch.object(module, "run", side_effect=run), patch.object(sys, "argv", [*argv, "--finish-only"]):
            self.assertEqual(module.main(), 0)
        self.assertEqual(compiled.read_text(), "GUI output")
        self.assertEqual(output.read_text(), "packed")
        self.assertFalse(self.call.exists())

    def test_builders_do_not_pack_after_compile_failure(self) -> None:
        for wrapper in (WRAPPERS[0], WRAPPERS[2], WRAPPERS[3]):
            with self.subTest(wrapper=wrapper):
                module = load_wrapper(wrapper)
                work = self.root / Path(wrapper).stem
                work.mkdir()
                source = work / "input"
                if "panorama" in wrapper:
                    (source / "panorama").mkdir(parents=True)
                    (source / "panorama/test.vxml").write_text("source")
                else:
                    source.write_text("glb")
                argv = ["builder", str(source), "--csdk-root", str(work / "sdk"), "--output", str(work / "out.vpk")]

                def run(command: list[str], wrapper: str = wrapper, **kwargs: object) -> None:
                    self.assertNotIn("pack_tree", command)
                    model = "familiar" if "hero" in wrapper else "soul_container"
                    (Path(command[-1]) / f"{model}.vmdl").write_text("source")

                with (patch.object(sys, "argv", argv), patch.object(module, "run", side_effect=run),
                      patch.dict(os.environ, {"SDK_TEST_MODE": "summary"}),
                      self.assertRaisesRegex(SystemExit, "current-run.log")):
                    module.main()
                self.assertFalse((work / "out.vpk").exists())

    def test_builders_pack_fresh_outputs_and_keep_staging(self) -> None:
        for wrapper in (WRAPPERS[0], WRAPPERS[2], WRAPPERS[3]):
            with self.subTest(wrapper=wrapper):
                module = load_wrapper(wrapper)
                work = self.root / Path(wrapper).stem
                work.mkdir()
                source = work / "input"
                if "panorama" in wrapper:
                    (source / "panorama").mkdir(parents=True)
                    (source / "panorama/test.vxml").write_text("source")
                else:
                    source.write_text("glb")
                output = work / "out.vpk"
                argv = ["builder", str(source), "--csdk-root", str(work / "sdk"),
                        "--output", str(output), "--keep-staging"]
                packed = []

                def run(command: list[str], wrapper: str = wrapper,
                        packed: list[Path] = packed, **kwargs: object) -> None:
                    if "pack_tree" in command:
                        tree = Path(command[-2])
                        files = [p for p in tree.rglob("*") if p.is_file()]
                        self.assertTrue(files)
                        self.assertTrue(all(p.read_text() == "fresh output" for p in files))
                        packed.extend(files)
                        Path(command[-1]).write_text("packed")
                    else:
                        model = "familiar" if "hero" in wrapper else "soul_container"
                        (Path(command[-1]) / f"{model}.vmdl").write_text("source")

                with patch.object(sys, "argv", argv), patch.object(module, "run", side_effect=run):
                    self.assertEqual(module.main(), 0)
                self.assertEqual(output.read_text(), "packed")
                self.assertTrue(all(p.exists() for p in packed))

    def test_cli_nonzero_overrides_success_report(self) -> None:
        report = {"exit_code": 0, "process": {"success": True},
                  "summary": {"compiled": 1, "failed": 0},
                  "compiled_paths": ["old.vpcf_c"], "log_path": "current.log"}
        result = subprocess.CompletedProcess([], 3, json.dumps(report), "")
        with patch.object(sdk_compile.subprocess, "run", return_value=result), self.assertRaisesRegex(SystemExit, "exit 3"):
            sdk_compile.compile_assets(self.args(), [Path("source")])

    def test_panorama_dotted_addon_with_actual_sdk_cli(self) -> None:
        binary = Path(os.environ.get("SDK_TEST_REAL_BIN", DEFAULT_REAL_BIN))
        self.assertTrue(binary.is_file(), "build vpkmerge-cli before running this integration test")
        module = load_wrapper(WRAPPERS[2])
        sdk = self.root / "sdk"
        compiler = sdk / "game/bin_tools/win64/resourcecompiler.exe"
        compiler.parent.mkdir(parents=True)
        compiler.write_text("fake")
        launcher = self.root / "fake launcher"
        launcher.write_text('''#!/usr/bin/env python3
import sys
from pathlib import Path
args = sys.argv[1:]
Path(__file__ + ".called").write_text(args[args.index("-addon") + 1])
def path(flag):
    return Path(args[args.index(flag) + 1].removeprefix("Z:").replace(chr(92), "/"))
for source in path("-filelist").read_text().splitlines():
    source = source.removeprefix("Z:").replace(chr(92), "/")
    output = Path(source.replace("/content/", "/game/") + "_c")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text("fresh output")
path("-con_logfile").write_text("1 compiled, 0 failed\\n")
''')
        launcher.chmod(0o755)
        source = self.root / "input/panorama/test.vxml"
        source.parent.mkdir(parents=True)
        source.write_text("source")
        stages = [sdk / tree / "citadel_addons/demo.v1" for tree in ("content", "game")]
        for stage in stages:
            stage.mkdir(parents=True)
            (stage / "sentinel").write_text("preserve until validation")
        output = self.root / "out.vpk"
        argv = ["panorama", str(source.parent.parent), "--addon", "demo.v1",
                "--csdk-root", str(sdk), "--proton", str(launcher),
                "--proton-prefix", str(self.root / "prefix"), "--steam-root", str(self.root / "steam"),
                "--output", str(output), "--force", "--keep-staging"]

        def pack(command: list[str], **kwargs: object) -> None:
            self.assertIn("pack_tree", command)
            self.assertEqual((Path(command[-2]) / "panorama/test.vxml_c").read_text(), "fresh output")
            Path(command[-1]).write_text("packed")

        with (patch.dict(os.environ, {"VPKMERGE_BIN": str(binary)}),
              patch.object(sys, "argv", argv), patch.object(module, "run", side_effect=pack) as packed):
            self.assertEqual(module.main(), 0)
        packed.assert_called_once()
        self.assertEqual(Path(str(launcher) + ".called").read_text(), "demo.v1")
        self.assertTrue(all(not (stage / "sentinel").exists() for stage in stages))
        self.assertEqual(output.read_text(), "packed")

    def test_panorama_cohort_config_with_actual_sdk_cli(self) -> None:
        binary = Path(os.environ.get("SDK_TEST_REAL_BIN", DEFAULT_REAL_BIN))
        self.assertTrue(binary.is_file(), "build vpkmerge-cli before running this integration test")
        module = load_wrapper(WRAPPERS[2])
        sdk = self.root / "csdk13_cohort"
        compiler = sdk / "game/bin/win64/resourcecompiler.exe"
        compiler.parent.mkdir(parents=True)
        compiler.write_text("fake")
        (sdk / "csdkcfg.exe").write_text("fake")
        (sdk / "content/citadel").mkdir(parents=True)
        (sdk / "game/citadel/gameinfo.gi").parent.mkdir(parents=True)
        (sdk / "game/citadel/gameinfo.gi").write_text("GameInfo {}\n")
        (sdk / "game/citadel/steam.inf").write_text("ClientVersion=6836\nSourceRevision=11193655\n")
        (sdk / "game/citadel/readonly_tools_asset_info.bin").write_bytes(b"fake")
        (sdk / "game/citadel/pak01_dir.vpk").write_bytes(b"fake")
        launcher = self.root / "fake proton"
        launcher.write_text('''#!/usr/bin/env python3
import sys
from pathlib import Path
args = sys.argv[1:]
def path(flag):
    return Path(args[args.index(flag) + 1].removeprefix("Z:").replace(chr(92), "/"))
for source in path("-filelist").read_text().splitlines():
    source = source.removeprefix("Z:").replace(chr(92), "/")
    output = Path(source.replace("/content/", "/game/") + "_c")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text("fresh cohort output")
path("-con_logfile").write_text("1 compiled, 0 failed\\n")
''')
        launcher.chmod(0o755)
        config = self.root / "sdk.toml"
        config.write_text(
            'default = "csdk13"\n\n'
            "[cohorts.csdk13]\n"
            f'root = "{sdk}"\n'
            f'proton = "{launcher}"\n'
            f'compat_data_path = "{self.root / "prefix"}"\n'
            f'steam_root = "{self.root / "steam"}"\n'
        )
        source = self.root / "input/panorama/test.vxml"
        source.parent.mkdir(parents=True)
        source.write_text("source")
        output = self.root / "cohort.vpk"
        argv = [
            "panorama",
            str(source.parent.parent),
            "--addon",
            "cohort_demo",
            "--sdk-config",
            str(config),
            "--cohort",
            "csdk13",
            "--output",
            str(output),
            "--force",
        ]

        def pack(command: list[str], **kwargs: object) -> None:
            self.assertIn("pack_tree", command)
            self.assertEqual((Path(command[-2]) / "panorama/test.vxml_c").read_text(), "fresh cohort output")
            Path(command[-1]).write_text("packed cohort")

        with (
            patch.dict(os.environ, {"VPKMERGE_BIN": str(binary)}),
            patch.object(sys, "argv", argv),
            patch.object(module, "run", side_effect=pack) as packed,
        ):
            self.assertEqual(module.main(), 0)
        packed.assert_called_once()
        self.assertEqual(output.read_text(), "packed cohort")

    def test_builders_invalid_addons_preserve_staging_under_force(self) -> None:
        sdk = self.root / "sdk"
        sentinels = [sdk / tree / "citadel_addons/sentinel" for tree in ("content", "game")]
        for sentinel in sentinels:
            sentinel.parent.mkdir(parents=True)
            sentinel.write_text("preserve")
        for wrapper in (WRAPPERS[2], WRAPPERS[3]):
            module = load_wrapper(wrapper)
            for addon in ("", ".", "..", "../escape", "a/b", "a\\b", "/absolute", "a b"):
                argv = ["builder", str(self.root), "--addon", addon, "--csdk-root", str(sdk), "--force"]
                with (self.subTest(wrapper=wrapper, addon=addon), patch.object(sys, "argv", argv),
                      patch.object(sdk_compile, "require_ready") as ready,
                      patch.object(module, "run") as packed,
                      self.assertRaisesRegex(SystemExit, "file-name safe|invalid addon name")):
                    module.main()
                ready.assert_not_called()
                packed.assert_not_called()
                self.assertTrue(all(path.read_text() == "preserve" for path in sentinels))
        self.assertFalse(self.call.exists())


if __name__ == "__main__":
    unittest.main()
