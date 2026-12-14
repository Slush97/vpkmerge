//! Drives the real binary over stdio as an MCP host would: handshake, tool list,
//! and tool calls that need no game install.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Host {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Host {
    /// Start the server with no discoverable Deadlock install.
    fn start(home: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_vpkmerge-mcp"))
            .env_remove("DEADLOCK_PAK")
            .env_remove("DEADLOCK_GAME_DIR")
            .env_remove("VPKMERGE_DOCS_DIRS")
            .env_remove("XDG_DATA_HOME")
            .env_remove("CSDK_NATIVE_ROOT")
            .env_remove("CSDK_SKIP_STAMP_CHECK")
            .env_remove("RC_LOG")
            .env_remove("RC_EXTRA")
            .env_remove("RC_CLEAN")
            .env_remove("STEAM_COMPAT_DATA_PATH")
            .env("CSDK_ROOT", home.join("missing-sdk"))
            .env("PROTON", home.join("missing-proton"))
            .env("STEAM_ROOT", home.join("steam"))
            .env("RC_COMPAT_DATA_PATH", home.join("prefix"))
            .env("VPKMERGE_CAPTURE_TIMEOUT_SECS", "1")
            .env("VPKMERGE_CAPTURE_KILL_GRACE_MS", "2000")
            .env("VPKMERGE_CAPTURE_SCRIPT", home.join("fake_capture.py"))
            .env("HOME", home)
            .env("VPKMERGE_STAGING_DIR", home.join("staging"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn vpkmerge-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut host = Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        };
        let init = host.request(
            "initialize",
            &json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }),
        );
        assert!(init["instructions"]
            .as_str()
            .unwrap()
            .contains("Discover first"));
        host.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        host
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "server closed stdout"
            );
            let message: Value = serde_json::from_str(&line).expect("server wrote non-JSON");
            if message["id"] == id {
                assert!(message["error"].is_null(), "{method} failed: {message}");
                return message["result"].clone();
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> Value {
        self.request(
            "tools/call",
            &json!({ "name": tool, "arguments": arguments }),
        )
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn serves_tools_docs_and_recoverable_errors() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(home.path());

    let tools = host.request("tools/list", &json!({}));
    check_capture_schema(&tools);
    let mut names: Vec<&str> = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "browse_sounds",
            "browse_textures",
            "capture_ability",
            "compile_assets",
            "game_status",
            "inspect_mod",
            "list_hero_animations",
            "list_hero_textures",
            "list_heroes",
            "make_sound_louder",
            "map_texture_regions",
            "merge_mods",
            "open_in_grimoire",
            "preview_hero",
            "preview_hero_animation",
            "read_doc",
            "recolor_hero_vfx",
            "replace_textures",
            "sdk_status",
            "sdk_sync",
            "search_docs",
            "swap_hero_sound",
            "swap_sound_clip",
        ]
    );
    for tool in tools["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object", "{}", tool["name"]);
        assert!(!tool["description"].as_str().unwrap().is_empty());
        if tool["name"] == "sdk_status" {
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
        }
        if tool["name"] == "compile_assets" {
            assert_eq!(tool["annotations"]["destructiveHint"], false);
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            for field in ["sourceTree", "sources", "name"] {
                assert!(tool["inputSchema"]["properties"][field]["description"].is_string());
            }
        }
        // Sync may prune obsolete SDK links. Other tools leave existing outputs intact.
        let hints = &tool["annotations"];
        assert_eq!(hints["openWorldHint"], false, "{}", tool["name"]);
        if tool["name"] == "sdk_sync" {
            assert_eq!(hints["destructiveHint"], true);
            continue;
        }
        assert!(
            hints["readOnlyHint"] == true || hints["destructiveHint"] == false,
            "{}",
            tool["name"]
        );
    }

    // The knowledge base needs no game install.
    let found = host.call(
        "search_docs",
        &json!({ "query": "randomizer pool sound event" }),
    );
    let hit = &found["structuredContent"]["results"][0];
    assert_eq!(hit["doc"], "guides/audio-soundevents.md");
    let section = host.call(
        "read_doc",
        &json!({ "doc": hit["doc"], "section": hit["section"] }),
    );
    assert!(section["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with('#'));

    // A tool that needs the game fails as a tool error that says how to fix it.
    let heroes = host.call("list_heroes", &json!({}));
    assert_eq!(heroes["isError"], true);
    assert!(heroes["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("DEADLOCK_GAME_DIR"));

    let status = host.call("game_status", &json!({}));
    let status = &status["structuredContent"];
    assert!(status["pak"].is_null());
    assert!(status["problem"]
        .as_str()
        .unwrap()
        .contains("DEADLOCK_GAME_DIR"));
    assert!(status["stagingDir"].as_str().unwrap().ends_with("staging"));
}

#[test]
fn sdk_status_and_compile_errors_are_read_only_without_configuration() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(home.path());
    let status = host.call("sdk_status", &json!({}));
    assert_eq!(status["structuredContent"]["sdk"]["layout"], "missing");
    assert_eq!(status["structuredContent"]["sdk"]["ready"], false);
    assert!(!home.path().join("staging").exists());
    assert!(!home.path().join("prefix").exists());
    let failed = host.call(
        "compile_assets",
        &json!({
            "sourceTree": home.path().join("missing-source"), "sources": ["x.vxml"], "name": "test"
        }),
    );
    assert_eq!(failed["isError"], true);
    let error = failed["content"][0]["text"].as_str().unwrap();
    assert!(error.contains("sdk_status") && error.contains("compile_assets"));
    std::fs::create_dir(home.path().join("source")).unwrap();
    std::fs::write(home.path().join("source/x.vxml"), "source").unwrap();
    for sources in [json!([]), json!(["../x.vxml"]), json!(["x.vxml"])] {
        let failed = host.call(
            "compile_assets",
            &json!({
                "sourceTree": home.path().join("source"), "sources": sources, "name": "test"
            }),
        );
        assert_eq!(failed["isError"], true);
        let error = failed["content"][0]["text"].as_str().unwrap();
        assert!(error.contains("sdk_status") && error.contains("compile_assets"));
    }
    assert!(!home.path().join("staging").exists());
    assert!(!home.path().join("prefix").exists());
}

#[cfg(unix)]
#[test]
#[allow(clippy::too_many_lines)]
fn compile_packs_generated_dependencies_and_rejects_unsafe_outputs() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    for directory in [
        "missing-sdk/game/bin_tools/win64",
        "missing-sdk/game/citadel",
        "source/models",
        "outside",
    ] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    fs::write(
        root.join("missing-sdk/game/bin_tools/win64/resourcecompiler.exe"),
        "fake",
    )
    .unwrap();
    fs::write(root.join("missing-sdk/game/citadel/gameinfo.gi"), "fake").unwrap();
    fs::write(root.join("source/models/test.vmdl"), "source").unwrap();
    fs::write(root.join("outside/sentinel"), "preserved").unwrap();
    let launcher = root.join("missing-proton");
    fs::write(
        &launcher,
        r#"#!/bin/bash
set -eu
shift 2
while (($#)); do
    case "$1" in
        -con_logfile) log=${2#Z:}; log=${log//\\//}; shift 2;;
        -filelist) list=${2#Z:}; list=${list//\\//}; shift 2;;
        *) shift;;
    esac
done
IFS= read -r source < "$list"
source=${source%$'\r'}; source=${source#Z:}; source=${source//\\//}
out=${source/\/content\//\/game\/}_c
addon=${out%/models/*}
test -z "$(ls -A "$addon")"
mkdir -p "${out%/*}"
printf 'models/generated.vmesh_c' > "$out"
printf 'generated mesh' > "${out%/*}/generated.vmesh_c"
mode=$(<"$0.mode")
case "$mode" in
    fail) printf '2 compiled, 1 failed\n' > "$log"; exit 1;;
    no_log) exit 1;;
    missing) printf 'no summary\n' > "$log"; exit 0;;
    file_link) ln -s "${0%/*}/outside/sentinel" "$addon/link.vmesh_c";;
    directory_link) ln -s "${0%/*}/outside" "$addon/escape";;
    root_link) mv "$addon" "$addon.saved"; ln -s "$addon.saved" "$addon";;
    traversal) printf 'escape' > "$addon/..\\escape.vmesh_c";;
    special) mkfifo "$addon/pipe";;
esac
printf '2 compiled, 0 failed\n' > "$log"
"#,
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.join("missing-proton.mode"), "success").unwrap();
    let mut host = Host::start(root);
    let arguments = |name: &str| {
        json!({
            "sourceTree": root.join("source"), "sources": ["models/test.vmdl"], "name": name
        })
    };
    let success = host.call("compile_assets", &arguments("success"));
    assert_ne!(success["isError"], true, "{success}");
    let result = &success["structuredContent"];
    assert_eq!(result["compiled"], 2);
    let vpk = result["vpk"].as_str().unwrap();
    let original = fs::read(vpk).unwrap();
    let mut entries = vpkmerge_core::inspect(vpk).unwrap().file_paths;
    entries.sort();
    assert_eq!(entries, ["models/generated.vmesh_c", "models/test.vmdl_c"]);
    assert_eq!(result["entries"], json!(entries));
    assert_eq!(
        vpkmerge_core::read_vpk_entry(vpk, "models/test.vmdl_c").unwrap(),
        b"models/generated.vmesh_c"
    );
    assert_eq!(
        vpkmerge_core::read_vpk_entry(vpk, "models/generated.vmesh_c").unwrap(),
        b"generated mesh"
    );
    for (mode, diagnostic) in [
        ("fail", "compile failed"),
        ("no_log", "compile failed"),
        ("missing", "compile failed"),
        ("file_link", "symlink"),
        ("directory_link", "symlink"),
        ("root_link", "symlink"),
        ("traversal", "unsafe source filename"),
        ("special", "regular file"),
    ] {
        fs::write(root.join("missing-proton.mode"), mode).unwrap();
        let failed = host.call("compile_assets", &arguments(mode));
        assert_eq!(failed["isError"], true, "{mode}: {failed}");
        assert!(
            failed["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(diagnostic),
            "{mode}: {failed}"
        );
        assert!(!root.join(format!("staging/{mode}/assets_dir.vpk")).exists());
        assert!(root.join(format!("staging/{mode}/report.json")).is_file());
        assert!(root.join(format!("staging/{mode}/compiler.log")).is_file());
        assert_eq!(fs::read(vpk).unwrap(), original);
        assert_eq!(
            fs::read(root.join("outside/sentinel")).unwrap(),
            b"preserved"
        );
    }
}

#[test]
fn capture_uses_configured_helper_and_fresh_staging_paths() {
    use std::fs;
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let mut host = Host::start(root);
    let mods = [root.join("one.vpk"), root.join("two_dir.vpk")];
    for path in &mods {
        fs::write(path, "mock").unwrap();
    }
    fs::write(
        root.join("fake_capture.py"),
        r#"
import json, pathlib, sys
args = sys.argv[1:]
def value(flag):
    return args[args.index(flag)+1]
assert "--json" in args
mp4, gif = value("--out-mp4"), value("--out-gif")
sheet = value("--contact-sheet") if "--contact-sheet" in args else None
mods = [args[i+1] for i, arg in enumerate(args) if arg == "--mod"]
orbit = "--no-ability" in args
assert ("--turntable" in args) == (bool(mods) or orbit)
assert ("--hotload" in args) == bool(mods)
assert ("--no-confirm" in args) == bool(mods)
if orbit:
    assert value("--studio") == "gray"
if mods:
    assert value("--pitch") == "-7" and value("--yaw") == "20"
    assert "--spawn-dummy" in args and sheet is None
else:
    assert "--spawn-dummy" not in args and sheet
for path in [mp4, gif, sheet]:
    if path:
        pathlib.Path(path).write_bytes(b"mock")
print(json.dumps(dict(mp4=mp4, gif=gif, contact_sheet=sheet, hero=value("--hero"),
    ability=None if orbit else int(value("--ability")), studio="gray" if orbit else None, mods=mods, duration=float(value("--duration")),
    width=1280, height=720, fps=60, **({"hotloaded": True} if mods else {}))))
"#,
    )
    .unwrap();
    for bad in [
        json!({"hero":"chrono","name":"../outside"}),
        json!({"hero":"chrono","name":"test","mods":["relative.vpk"]}),
        json!({"hero":"chrono","name":"test","ability":5}),
        json!({"hero":"chrono","name":"test","no_ability":true}),
        json!({"hero":"chrono;quit","name":"test"}),
    ] {
        assert_eq!(host.call("capture_ability", &bad)["isError"], true);
    }
    assert!(!root.join("staging").exists());
    let args = json!({"hero":"chrono","name":"test"});
    let first = host.call("capture_ability", &args);
    let result = &first["structuredContent"];
    assert_eq!(result["ability"], 1, "{first}");
    assert_eq!(result["duration"], 6.0);
    assert_eq!(result["hotloaded"], false);
    assert_eq!(
        result["contactSheet"],
        json!(root.join("staging/test/contact.png"))
    );
    assert_eq!(result["gif"], json!(root.join("staging/test/capture.gif")));
    assert!(result["nextCall"].is_string());
    assert_eq!(host.call("capture_ability", &args)["isError"], true);
    let second = host.call(
        "capture_ability",
        &json!({
            "hero":"haze","name":"second","hotload":true,"mods":mods,"ability":3,"duration":4.5,
            "pitch":-7,"yaw":20,"spawnDummy":true,"contactSheet":false,"turntable":true,"noConfirm":true
        }),
    );
    let result = &second["structuredContent"];
    assert_eq!(result["mods"], json!(mods), "{second}");
    assert_eq!(result["ability"], 3);
    assert_eq!(result["duration"], 4.5);
    assert_eq!(result["hotloaded"], true);
    assert_eq!(result["hero"], "haze");
    assert_eq!(
        result["mp4"],
        json!(root.join("staging/second/capture.mp4"))
    );
    assert!(result["contactSheet"].is_null());
    let orbit = host.call(
        "capture_ability",
        &json!({
            "hero":"haze","name":"orbit","turntable":true,"noAbility":true,"studio":"gray"
        }),
    );
    let output = &orbit["structuredContent"];
    assert_eq!(output["studio"], "gray", "{orbit}");
    assert_eq!(output.get("ability"), Some(&Value::Null));
}

#[test]
fn capture_timeout_leaves_server_responsive() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(home.path());
    std::fs::write(
        home.path().join("fake_capture.py"),
        "import time, sys\nsys.stderr.write('x' * 200000)\ntime.sleep(15)\n",
    )
    .unwrap();
    let start = std::time::Instant::now();
    let result = host.call("capture_ability", &json!({"hero":"chrono","name":"hung"}));
    assert_eq!(result["isError"], true);
    assert!(
        result.to_string().contains("timed out after 1s"),
        "{result}"
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(host.request("tools/list", &json!({}))["tools"].is_array());
}

#[cfg(unix)]
#[test]
fn capture_timeout_waits_for_detached_child_cleanup() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(home.path());
    std::fs::write(
        home.path().join("fake_capture.py"),
        r#"import pathlib, signal, subprocess, time
child = subprocess.Popen(["sleep", "15"], start_new_session=True)
def cleanup(*_):
    time.sleep(0.3)
    child.terminate()
    assert child.wait(timeout=1) == -signal.SIGTERM
    (pathlib.Path.home() / "reaped").touch()
    raise SystemExit
signal.signal(signal.SIGINT, cleanup)
signal.pause()
"#,
    )
    .unwrap();
    let result = host.call(
        "capture_ability",
        &json!({"hero":"chrono","name":"detached"}),
    );
    assert!(
        result.to_string().contains("timed out after 1s"),
        "{result}"
    );
    assert!(home.path().join("reaped").is_file());
}

#[cfg(unix)]
#[test]
fn capture_timeout_covers_inherited_output_pipes() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Host::start(home.path());
    std::fs::write(
        home.path().join("fake_capture.py"),
        "import subprocess, sys\nsubprocess.Popen([sys.executable, '-c', 'import time; time.sleep(15)'])\n",
    )
    .unwrap();
    let start = std::time::Instant::now();
    let result = host.call(
        "capture_ability",
        &json!({"hero":"chrono","name":"inherited"}),
    );
    assert!(
        result.to_string().contains("timed out after 1s"),
        "{result}"
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

fn check_capture_schema(tools: &Value) {
    let schema = &tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "capture_ability")
        .unwrap()["inputSchema"];
    assert_eq!(
        schema["$defs"]["StudioPreset"]["enum"],
        json!(["gray", "dark"]),
        "{schema}"
    );
    for field in ["noAbility", "noConfirm"] {
        assert!(schema["properties"][field].is_object());
    }
}
