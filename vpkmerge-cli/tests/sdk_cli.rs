#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn command(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_vpkmerge"));
    for key in [
        "VPKMERGE_SDK_CONFIG",
        "VPKMERGE_SDK_COHORT",
        "CSDK_ROOT",
        "CSDK_NATIVE_ROOT",
        "PROTON",
        "STEAM_ROOT",
        "RC_COMPAT_DATA_PATH",
        "STEAM_COMPAT_DATA_PATH",
        "RC_LOG",
        "RC_CLEAN",
        "RC_TIMEOUT_SECS",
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

#[test]
fn build_json_discovery_selection_cleanup_and_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("sdk");
    let bin = root.join("game/bin_tools/win64");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("resourcecompiler.exe"), "fake").unwrap();
    let source = temp.path().join("source tree");
    fs::create_dir_all(source.join("models")).unwrap();
    for name in ["a.vmdl", "b.vmat", "c.vtex", "mesh.obj"] {
        fs::write(source.join("models").join(name), name).unwrap();
    }
    for name in [
        "sounds/tone.wav",
        "sounds/song.mp3",
        "sounds/encoding.txt",
        "panorama/styles/foo.css",
        "panorama/layout/bar.xml",
        "panorama/images/foo.png",
        "panorama/image_compiler.vdata",
    ] {
        let path = source.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name).unwrap();
    }
    let launcher = temp.path().join("fake launcher");
    fs::write(
        &launcher,
        r#"#!/bin/bash
set -eu
while (($#)); do
    case "$1" in
        -con_logfile) log=${2#Z:}; log=${log//\\//}; shift 2;;
        -filelist) list=${2#Z:}; list=${list//\\//}; shift 2;;
        *) shift;;
    esac
done
if [[ $FAILED == missing* ]]; then
    printf 'Failed to find compiler for file "unknown"\n0 compiled, 0 failed\n' > "$log"
    [[ $FAILED == missing ]] || exit 1
    exit 0
fi
count=0
while IFS= read -r src; do
    src=${src%$'\r'}; src=${src#Z:}; src=${src//\\//}
    out=${src/\/content\//\/game\/}
    case "$src" in
        *.wav|*.mp3) test -f "${src%/*}/encoding.txt"; out=${out%.*}.vsnd;;
        *.css) out=${out%.*}.vcss;;
        *.xml) out=${out%.*}.vxml;;
        *.vdata)
            test -f "${src%/*}/images/foo.png"
            mkdir -p "${out%/*}/images"
            printf 'texture' > "${out%/*}/images/foo_png.vtex_c";;
        *.vmdl|*.vmat|*.vtex) test -f "${src%/*}/mesh.obj";;
        *) exit 99;;
    esac
    out=${out}_c
    mkdir -p "${out%/*}"
    cp "$src" "$out"
    count=$((count+1))
done < "$list"
printf '%d compiled, %d failed\n' "$count" "$FAILED" > "$log"
"#,
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();

    let run = |name: &str, failed: &str, args: &[&str]| {
        command(temp.path())
            .args(["sdk", "build"])
            .arg(&source)
            .args(["--addon", name, "--root"])
            .arg(&root)
            .arg("--proton")
            .arg(&launcher)
            .arg("--proton-prefix")
            .arg(temp.path().join("prefix"))
            .arg("--out")
            .arg(temp.path().join(format!("{name}.vpk")))
            .args(args)
            .env("FAILED", failed)
            .output()
            .unwrap()
    };

    let all = run("auto_dir", "0", &["--json"]);
    assert!(all.status.success(), "{all:?}");
    let report = json(&all);
    assert_eq!(report["compiled_count"], 9);
    assert_eq!(report["compile_report"]["summary"]["compiled"], 8);
    assert_eq!(report["compile_report"]["exit_code"], 0);
    assert_eq!(report["addon_name"], "auto_dir");
    assert_eq!(report["addon_kept"], false);
    assert_eq!(report["packed_files"][0], "models/a.vmdl_c");
    assert_eq!(
        vpkmerge_core::inspect(temp.path().join("auto_dir.vpk"))
            .unwrap()
            .file_count,
        9
    );
    let vpk = temp.path().join("auto_dir.vpk");
    for (path, contents) in [
        ("sounds/tone.vsnd_c", "sounds/tone.wav"),
        ("sounds/song.vsnd_c", "sounds/song.mp3"),
        ("panorama/styles/foo.vcss_c", "panorama/styles/foo.css"),
        ("panorama/layout/bar.vxml_c", "panorama/layout/bar.xml"),
        (
            "panorama/image_compiler.vdata_c",
            "panorama/image_compiler.vdata",
        ),
        ("panorama/images/foo_png.vtex_c", "texture"),
    ] {
        assert_eq!(
            vpkmerge_core::read_vpk_entry(&vpk, path).unwrap(),
            contents.as_bytes()
        );
    }

    let selected = run(
        "selected",
        "0",
        &[
            "--source",
            "models/a.vmdl",
            "--source",
            "models/b.vmat",
            "--keep-addon",
        ],
    );
    assert!(selected.status.success(), "{selected:?}");
    assert!(String::from_utf8_lossy(&selected.stdout).contains("Packed 2"));
    let vpk = temp.path().join("selected.vpk");
    assert_eq!(vpkmerge_core::inspect(&vpk).unwrap().file_count, 2);
    assert_eq!(
        vpkmerge_core::read_vpk_entry(&vpk, "models/b.vmat_c").unwrap(),
        b"b.vmat"
    );

    let failed = run("failed", "1", &["--json"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(json(&failed)["error"]
        .as_str()
        .unwrap()
        .contains("resourcecompiler failed"));
    assert!(!temp.path().join("failed.vpk").exists());
    for mode in ["missing", "missing_nonzero"] {
        let result = run(mode, mode, &["--json"]);
        assert_eq!(result.status.code(), Some(1));
        assert!(json(&result)["error"]
            .as_str()
            .unwrap()
            .contains("Failed to find compiler for file"));
    }

    let image = run(
        "image",
        "0",
        &["--json", "--source", "panorama/images/foo.png"],
    );
    assert_eq!(image.status.code(), Some(1));
    let error = json(&image);
    let message = error["error"].as_str().unwrap();
    assert!(message.contains("panorama_image_list"));
    assert!(message.contains("panorama/image_compiler.vdata"));

    fs::write(source.join("panorama/styles/foo.vcss"), "alias").unwrap();
    let collision = run("collision", "0", &["--json"]);
    assert_eq!(collision.status.code(), Some(1));
    assert!(json(&collision)["error"]
        .as_str()
        .unwrap()
        .contains("conflicting compiled output paths"));
    for side in ["content", "game"] {
        let addons = root.join(side).join("citadel_addons");
        assert!(!addons.join("auto_dir").exists());
        assert!(!addons.join("failed").exists());
        assert!(addons.join("selected").is_dir());
    }
}

#[test]
fn invalid_timeout_environment_is_rejected_before_launch() {
    let temp = tempfile::tempdir().unwrap();
    for value in ["0", "-1", "abc"] {
        let output = command(temp.path())
            .args(["sdk", "rc", "demo", "--json", "--csdk-root"])
            .arg(temp.path().join("sdk"))
            .env("RC_TIMEOUT_SECS", value)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = json(&output);
        assert!(error.to_string().contains("RC_TIMEOUT_SECS"), "{error}");
    }
}
