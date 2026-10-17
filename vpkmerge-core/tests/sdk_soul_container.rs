#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::process::Command;
use vpkmerge_core::{
    compile_soul_container_source, ResourceCompilerBackend, SoulContainerCompileBackend,
    SoulContainerImportOptions,
};

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn isolated_sdk_consumers() {
    for layout in ["bin", "bin_tools"] {
        for mode in [
            "success",
            "failed",
            "missing",
            "stale",
            "nonzero",
            "collision",
            "symlink",
            "discard",
            ".",
            "..",
            "../escape",
            "a/b",
            "a\\b",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "sdk_consumer_child", "--nocapture"])
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", temp.path())
                .env("SOUL_TEST_ROOT", temp.path())
                .env("SOUL_TEST_LAYOUT", layout)
                .env("SOUL_TEST_MODE", mode)
                .env("DEADLOCK_GAME_DIR", temp.path().join("retail/game"))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{layout}/{mode}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn sdk_consumer_child() {
    let Some(root) = std::env::var_os("SOUL_TEST_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    let layout = std::env::var("SOUL_TEST_LAYOUT").unwrap();
    let mode = std::env::var("SOUL_TEST_MODE").unwrap();
    let invalid_addon = [".", "..", "../escape", "a/b", "a\\b"].contains(&mode.as_str());
    let sdk = root.join("sdk space");
    let compiler = sdk.join(format!("game/{layout}/win64/resourcecompiler.exe"));
    put(&compiler, "fake");
    let retail = root.join("retail/game/citadel");
    put(
        &retail.join("steam.inf"),
        "ClientVersion=10\nSourceRevision=20\n",
    );
    put(&retail.join("pak01_dir.vpk"), "pak");
    put(
        &sdk.join("game/citadel/steam.inf"),
        "ClientVersion=10\nSourceRevision=20\n",
    );
    symlink(
        retail.join("pak01_dir.vpk"),
        sdk.join("game/citadel/pak01_dir.vpk"),
    )
    .unwrap();
    let proton = root.join("fake proton");
    put(
        &proton,
        r#"#!/bin/bash
set -eu
printf '%s\n' "$@" > "$0.args"
printf '%s\n' "$PWD" "$STEAM_COMPAT_DATA_PATH" "$STEAM_COMPAT_CLIENT_INSTALL_PATH" > "$0.env"
[[ $1 == run && $2 == Z:\\*resourcecompiler.exe ]] || exit 90
shift 2
while (($#)); do
    case "$1" in
        -con_logfile) log=${2#Z:}; log=${log//\\//}; shift 2;;
        -filelist) list=${2#Z:}; list=${list//\\//}; shift 2;;
        *) shift;;
    esac
done
while IFS= read -r source; do
    source=${source%$'\r'}; source=${source#Z:}; source=${source//\\//}
    out=${source/\/content\//\/game\/}_c
    mkdir -p "${out%/*}"
    if [[ $SOUL_TEST_MODE != stale ]]; then
        printf 'compiled model' > "$out"
    fi
done < "$list"
case "$SOUL_TEST_MODE" in
    failed) printf 'RESOURCE COMPILE ERROR: test\n0 compiled, 1 failed\n' > "$log";;
    missing) exit 0;;
    *) printf '1 compiled, 0 failed\n' > "$log";;
esac
[[ $SOUL_TEST_MODE != nonzero ]] || exit 7
"#,
    );
    fs::set_permissions(&proton, fs::Permissions::from_mode(0o755)).unwrap();
    let options = SoulContainerImportOptions::default();
    let source = root.join("source");
    put(
        &source.join(&options.model_rel).join("soul_container.vmdl"),
        "model source",
    );
    let content = sdk.join("content/citadel_addons/demo.v1");
    let game = sdk.join("game/citadel_addons/demo.v1");
    let old_output = game.join(&options.model_rel).join("soul_container.vmdl_c");
    if mode == "symlink" {
        fs::create_dir_all(content.parent().unwrap()).unwrap();
        symlink(&source, &content).unwrap();
    } else {
        put(&content.join("sentinel"), "preserve");
    }
    put(&old_output, "old compiled output");
    let output = root.join("out_dir.vpk");
    let backend = ResourceCompilerBackend {
        addon: if invalid_addon {
            mode.clone()
        } else {
            "demo.v1".into()
        },
        csdk_root: sdk,
        proton: proton.clone(),
        steam_root: root.join("steam"),
        proton_prefix: root.join("prefix"),
        force: mode != "collision",
        keep_staging: mode != "discard",
        extra_args: vec!["-threads".into(), "2".into()],
    };
    let result = compile_soul_container_source(
        &source,
        &options,
        &SoulContainerCompileBackend::ResourceCompiler(backend),
        &output,
    );
    if ["success", "discard"].contains(&mode.as_str()) {
        assert_eq!(result.unwrap().packed_entries, 1);
        assert_eq!(
            vpkmerge_core::inspect(&output).unwrap().file_paths,
            vec![format!("{}/soul_container.vmdl_c", options.model_rel)]
        );
        assert!(root.join("prefix").is_dir());
        let args = fs::read_to_string(proton.with_file_name("fake proton.args")).unwrap();
        assert!(args.contains(&format!(
            "Z:{}",
            compiler.to_string_lossy().replace('/', "\\")
        )));
        assert!(args.contains("-threads\n2\n"));
        assert!(args.contains("-addon\ndemo.v1\n"));
        let env = fs::read_to_string(proton.with_file_name("fake proton.env")).unwrap();
        assert!(env.contains(root.join("prefix").to_str().unwrap()));
        assert!(env.contains(root.join("steam").to_str().unwrap()));
        assert_eq!(content.exists(), mode != "discard");
        assert_eq!(game.exists(), mode != "discard");
    } else {
        let error = result.unwrap_err().to_string();
        assert!(!output.exists());
        if invalid_addon || ["collision", "symlink"].contains(&mode.as_str()) {
            assert!(!proton.with_file_name("fake proton.args").exists());
            assert!(!root.join("prefix").exists());
            if invalid_addon {
                assert!(error.contains("addon name"), "{error}");
                assert_eq!(
                    fs::read_to_string(content.join("sentinel")).unwrap(),
                    "preserve"
                );
            }
            assert_eq!(
                fs::read_to_string(&old_output).unwrap(),
                "old compiled output"
            );
        } else {
            assert!(error.contains("log:"), "{error}");
            assert!(content.exists());
        }
    }
}
