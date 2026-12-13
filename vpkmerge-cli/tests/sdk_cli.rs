#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn command(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_vpkmerge"));
    for key in [
        "CSDK_ROOT",
        "CSDK_NATIVE_ROOT",
        "PROTON",
        "STEAM_ROOT",
        "RC_COMPAT_DATA_PATH",
        "STEAM_COMPAT_DATA_PATH",
        "RC_LOG",
        "RC_CLEAN",
        "CSDK_SKIP_STAMP_CHECK",
        "DEADLOCK_GAME_DIR",
    ] {
        command.env_remove(key);
    }
    command.env("HOME", home);
    command
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn status_json_is_read_only_with_missing_paths() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    let output = command(&missing)
        .args(["sdk", "status", "--json", "--csdk-root"])
        .arg(missing.join("sdk"))
        .arg("--proton-prefix")
        .arg(missing.join("prefix"))
        .arg("--retail-game-dir")
        .arg(missing.join("retail"))
        .arg("--log")
        .arg(missing.join("rc.log"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let value = json(&output);
    assert_eq!(value["layout"], "missing");
    assert_eq!(value["ready"], false);
    assert!(!missing.exists());
}

#[test]
fn rc_json_filelist_flags_and_exit_codes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("sdk space");
    let bin = root.join("game/bin_tools/win64");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("resourcecompiler.exe"), "fake").unwrap();
    let source = root.join("content/citadel_addons/demo.v1/my file.vxml");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, "source").unwrap();
    let compiled = root.join("game/citadel_addons/demo.v1/my file.vxml_c");
    let launcher = temp.path().join("fake launcher");
    fs::write(
        &launcher,
        r#"#!/bin/bash
set -eu
printf 'noise on stdout\n'
printf 'noise on stderr\n' >&2
while (($#)); do
    case "$1" in
        -con_logfile) log=${2#Z:}; log=${log//\\//}; shift 2;;
        *) shift;;
    esac
done
[[ $FAKE_MODE != missing ]] || exit 0
mkdir -p "${FAKE_OUTPUT%/*}"
printf 'fresh output\n' > "$FAKE_OUTPUT"
if [[ $FAKE_MODE == mixed ]]; then
    printf '1 compiled, 1 failed\r\n' > "$log"
else
    printf '1 compiled, 0 failed\r\n' > "$log"
fi
[[ $FAKE_MODE != nonzero ]] || exit 7
"#,
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    let filelist = temp.path().join("sources.txt");
    fs::write(&filelist, format!("{}\r\n", source.display())).unwrap();
    for (mode, code) in [("success", 0), ("mixed", 1), ("nonzero", 1), ("missing", 2)] {
        let log = temp.path().join("run.log");
        fs::write(&log, "123 compiled, 0 failed").unwrap();
        let output = command(temp.path())
            .args(["sdk", "rc", "demo.v1", "--json", "--csdk-root"])
            .arg(&root)
            .arg("--proton")
            .arg(&launcher)
            .arg("--proton-prefix")
            .arg(temp.path().join("prefix"))
            .arg("--filelist")
            .arg(&filelist)
            .arg("--log")
            .arg(log)
            .arg("--extra-arg=-threads")
            .arg("--extra-arg=2")
            .env("FAKE_MODE", mode)
            .env("FAKE_OUTPUT", &compiled)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(json(&output)["exit_code"], code);
        assert_eq!(output.stderr, Vec::<u8>::new());
    }
}

#[test]
fn invalid_request_is_json_and_does_not_create_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().join("prefix");
    let launcher = temp.path().join("launcher");
    fs::write(&launcher, "#!/bin/sh\ntouch \"$0.called\"\n").unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    let log = temp.path().join("existing.log");
    fs::write(&log, "preserve").unwrap();
    for addon in ["", ".", "..", "../bad", "a/b", "a\\b", "/absolute", "a b"] {
        let output = command(temp.path())
            .args(["sdk", "rc", addon, "--json", "--clean", "--proton-prefix"])
            .arg(&prefix)
            .arg("--proton")
            .arg(&launcher)
            .arg("--log")
            .arg(&log)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(json(&output)["error"].as_str().unwrap().contains("addon"));
        assert!(!prefix.exists());
        assert!(!launcher.with_extension("called").exists());
        assert_eq!(fs::read_to_string(&log).unwrap(), "preserve");
    }
}

#[test]
fn filelist_cannot_be_used_as_the_log() {
    let temp = tempfile::tempdir().unwrap();
    let list = temp.path().join("sources.log");
    fs::write(&list, "/unused/source.vxml\r\n").unwrap();
    let output = command(temp.path())
        .args(["sdk", "rc", "demo", "--json", "--filelist"])
        .arg(&list)
        .arg("--log")
        .arg(&list)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(json(&output)["error"]
        .as_str()
        .unwrap()
        .contains("filelist"));
    assert_eq!(fs::read_to_string(list).unwrap(), "/unused/source.vxml\r\n");
}
