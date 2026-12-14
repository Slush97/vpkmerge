#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use vpkmerge_core::sdk::{self, CompileRequest, Freshness, SdkConfig, SdkLayout};

struct Fixture {
    temp: tempfile::TempDir,
    config: sdk::ResolvedSdkConfig,
    source: PathBuf,
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

impl Fixture {
    fn new(native: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sdk with spaces");
        let retail = temp.path().join("retail/game");
        let proton = temp.path().join("fake proton");
        put(
            &root.join(if native {
                "game/bin/win64/resourcecompiler.exe"
            } else {
                "game/bin_tools/win64/resourcecompiler.exe"
            }),
            "fake",
        );
        put(
            &retail.join("citadel/steam.inf"),
            "ClientVersion=10\r\nSourceRevision=20\r\n",
        );
        put(
            &root.join("game/citadel/steam.inf"),
            "ClientVersion=10\r\nSourceRevision=20\r\n",
        );
        for name in ["pak01_dir.vpk", "pak01_000.vpk"] {
            put(&retail.join("citadel").join(name), "pak");
            symlink(
                retail.join("citadel").join(name),
                root.join("game/citadel").join(name),
            )
            .unwrap();
        }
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
mode=$(<"$0.mode")
if [[ $mode == sleep ]]; then sleep 15; exit 0; fi
printf 'launcher stdout must not leak into JSON\n'
printf 'launcher stderr\n' >&2
[[ $mode != missing ]] || exit 0
[[ $mode != nologfail ]] || exit 7
if [[ $mode != stale ]]; then
    while IFS= read -r source; do
        source=${source%$'\r'}; source=${source#Z:}; source=${source//\\//}
        out=${source/\/content\//\/game\/}
        case "$(printf '%s' "$out" | LC_ALL=C tr '[:upper:]' '[:lower:]')" in
            *.wav|*.mp3) out=${out%.*}.vsnd;;
            *.css) out=${out%.*}.vcss;;
            *.xml) out=${out%.*}.vxml;;
        esac
        out=${out}_c
        mkdir -p "${out%/*}"
        printf 'new compiled output\n' > "$out"
        if [[ $mode == badpack ]]; then
            printf 'invalid path' > "${out%/*}/bad:name.vtex_c"
        fi
        if [[ $mode == dependencies ]]; then
            printf 'texture' > "${out%/*}/extra.vtex_c"
            printf 'noise' > "${out%/*}/compiler.log"
        fi
    done < "$list"
fi
if [[ $mode == mixed ]]; then
    printf 'RESOURCE COMPILE ERROR: broken source\r\n1 compiled, 1 failed, 0 skipped\r\n' > "$log"
else
    printf '0 compiled, 5 failed\r\nOK: 1 compiled, 0 failed, 0 skipped\r\n' > "$log"
fi
[[ $mode != nonzero ]] || exit 7
"#,
        );
        fs::set_permissions(&proton, fs::Permissions::from_mode(0o755)).unwrap();
        put(&proton.with_file_name("fake proton.mode"), "success");
        let source = root.join("content/citadel_addons/demo/panorama/layout/my file.vxml");
        put(&source, "source");
        let config = SdkConfig {
            root: Some(root),
            proton: Some(proton),
            steam_root: Some(temp.path().join("steam")),
            compat_data_path: Some(temp.path().join("prefix")),
            retail_game_dir: Some(retail),
            ..SdkConfig::default()
        }
        .resolve_with_env(|_| None)
        .unwrap();
        Self {
            temp,
            config,
            source,
        }
    }

    fn request(&self) -> CompileRequest {
        CompileRequest {
            addon: "demo".into(),
            sources: vec![self.source.clone()],
            ..CompileRequest::default()
        }
    }

    fn mode(&self, mode: &str) {
        put(&self.temp.path().join("fake proton.mode"), mode);
    }

    fn stamp(&self) {
        let metadata =
            fs::metadata(self.config.retail_game_dir.join("citadel/pak01_dir.vpk")).unwrap();
        put(&self.config.root.join(".stage-stamp"), &format!("STAMP_VERSION=1\r\nCLIENT_VERSION=10\r\nSOURCE_REVISION=20\r\nPAK01_DIR_SIZE={}\r\nPAK01_DIR_MTIME={}\r\nPAK01_CHUNKS=2\r\nPROFILE=retail\r\nTOOLS_BIN=$(touch should-never-execute)\r\n", metadata.len(), metadata.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()));
    }
}

#[test]
fn precedence_and_home_defaults() {
    let vars = [
        ("HOME", "/home/test"),
        ("CSDK_ROOT", "/root1"),
        ("CSDK_NATIVE_ROOT", "/root2"),
        ("PROTON", "/proton"),
        ("STEAM_ROOT", "/steam"),
        ("RC_COMPAT_DATA_PATH", "/prefix1"),
        ("STEAM_COMPAT_DATA_PATH", "/prefix2"),
        ("RC_LOG", "/rc.log"),
    ];
    let env = |key: &str| {
        vars.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| OsString::from(v))
    };
    let default = SdkConfig::default().resolve_with_env(env).unwrap();
    assert_eq!(default.root, Path::new("/root1"));
    assert_eq!(default.proton, Path::new("/proton"));
    assert_eq!(default.steam_root, Path::new("/steam"));
    assert_eq!(default.compat_data_path, Path::new("/prefix1"));
    assert_eq!(default.log_path.unwrap(), Path::new("/rc.log"));
    let second = SdkConfig::default()
        .resolve_with_env(|key| {
            if ["CSDK_ROOT", "RC_COMPAT_DATA_PATH"].contains(&key) {
                None
            } else {
                env(key)
            }
        })
        .unwrap();
    assert_eq!(second.root, Path::new("/root2"));
    assert_eq!(second.compat_data_path, Path::new("/prefix2"));
    let config = SdkConfig {
        root: Some("/explicit".into()),
        proton: Some("/explicit-proton".into()),
        steam_root: Some("/explicit-steam".into()),
        compat_data_path: Some("/explicit-prefix".into()),
        log_path: Some("/explicit.log".into()),
        ..SdkConfig::default()
    }
    .resolve_with_env(env)
    .unwrap();
    assert_eq!(config.root, Path::new("/explicit"));
    assert_eq!(config.proton, Path::new("/explicit-proton"));
    assert_eq!(config.steam_root, Path::new("/explicit-steam"));
    assert_eq!(config.compat_data_path, Path::new("/explicit-prefix"));
    let default = SdkConfig::default()
        .resolve_with_env(|key| (key == "HOME").then(|| "/home/test".into()))
        .unwrap();
    assert_eq!(default.root, Path::new("/mnt/storage/csdk-native"));
    assert_eq!(
        default.proton,
        Path::new("/home/test/.local/share/Steam/steamapps/common/Proton - Experimental/proton")
    );
    assert_eq!(default.compat_data_path, Path::new("/tmp/proton-csdk-rc"));
}

#[test]
fn layouts_fallback_stamp_drift_and_staleness() {
    let fixture = Fixture::new(true);
    let initial = sdk::inspect(&fixture.config).unwrap();
    assert_eq!(initial.layout, SdkLayout::Native);
    assert_eq!(initial.freshness, Freshness::Current);
    assert!(initial.stamp.is_none());
    fixture.stamp();
    let stamped = sdk::inspect(&fixture.config).unwrap();
    assert!(stamped.ready);
    assert!(stamped.diagnostics.is_empty());
    assert_eq!(
        stamped.stamp.unwrap().tools_bin.as_deref(),
        Some("$(touch should-never-execute)")
    );
    put(
        &fixture.config.retail_game_dir.join("citadel/pak01_dir.vpk"),
        "drifted size",
    );
    let drift = sdk::inspect(&fixture.config).unwrap();
    assert!(drift.ready);
    assert_eq!(drift.diagnostics.len(), 1);
    for text in [
        "ClientVersion=11\nSourceRevision=20",
        "ClientVersion=10\nSourceRevision=21",
    ] {
        put(
            &fixture.config.retail_game_dir.join("citadel/steam.inf"),
            text,
        );
        assert_eq!(
            sdk::inspect(&fixture.config).unwrap().freshness,
            Freshness::Stale
        );
    }
    let mut config = fixture.config.clone();
    config.skip_stamp_check = true;
    let bypass = sdk::inspect(&config).unwrap();
    assert!(bypass.ready);
    assert_eq!(bypass.freshness, Freshness::Bypassed);
    assert!(!bypass.diagnostics.is_empty());
    let legacy = Fixture::new(false);
    fs::remove_dir_all(legacy.config.retail_game_dir.parent().unwrap()).unwrap();
    let status = sdk::inspect(&legacy.config).unwrap();
    assert_eq!(status.layout, SdkLayout::Csdk12);
    assert_eq!(status.freshness, Freshness::LegacyUnverified);
    assert!(status.ready);
}

#[test]
fn missing_dangling_unknown_and_retail_normalization() {
    let fixture = Fixture::new(true);
    let link = fixture.config.root.join("game/citadel/pak01_000.vpk");
    fs::remove_file(&link).unwrap();
    assert_eq!(
        sdk::inspect(&fixture.config).unwrap().freshness,
        Freshness::Stale
    );
    symlink("/no-such-pak", &link).unwrap();
    assert_eq!(
        sdk::inspect(&fixture.config).unwrap().freshness,
        Freshness::Stale
    );
    fs::remove_file(&link).unwrap();
    symlink(
        fixture.config.retail_game_dir.join("citadel/pak01_000.vpk"),
        link,
    )
    .unwrap();
    symlink(
        "/no-such-pak",
        fixture.config.root.join("game/citadel/pak01_999.vpk"),
    )
    .unwrap();
    assert_eq!(
        sdk::inspect(&fixture.config).unwrap().freshness,
        Freshness::Stale
    );
    put(&fixture.config.root.join(".stage-stamp"), "STAMP_VERSION=9");
    assert_eq!(
        sdk::inspect(&fixture.config).unwrap().freshness,
        Freshness::Unknown
    );
    for path in [
        fixture
            .config
            .retail_game_dir
            .parent()
            .unwrap()
            .to_path_buf(),
        fixture.config.retail_game_dir.clone(),
        fixture.config.retail_game_dir.join("citadel"),
    ] {
        let config = SdkConfig {
            retail_game_dir: Some(path),
            ..SdkConfig::default()
        }
        .resolve_with_env(|key| (key == "HOME").then(|| "/home/test".into()))
        .unwrap();
        assert_eq!(config.retail_game_dir, fixture.config.retail_game_dir);
    }
}

#[test]
fn status_creates_nothing_and_does_not_fall_back_from_explicit_root() {
    let fixture = Fixture::new(true);
    let mut config = fixture.config.clone();
    config.root = fixture.temp.path().join("missing-root");
    config.proton = fixture.temp.path().join("missing-proton");
    config.retail_game_dir = fixture.temp.path().join("missing-retail");
    config.log_path = Some(fixture.temp.path().join("missing-logs/test.log"));
    let before = fs::metadata(fixture.temp.path())
        .unwrap()
        .modified()
        .unwrap();
    let status = sdk::inspect(&config).unwrap();
    assert_eq!(status.layout, SdkLayout::Missing);
    assert!(!status.ready);
    assert!(!config.root.exists());
    assert!(!config.compat_data_path.exists());
    assert!(!config.log_path.unwrap().parent().unwrap().exists());
    assert_eq!(
        before,
        fs::metadata(fixture.temp.path())
            .unwrap()
            .modified()
            .unwrap()
    );
}

#[test]
fn lexical_and_external_symlink_mapping() {
    let fixture = Fixture::new(false);
    let addon = fixture.config.root.join("content/citadel_addons/demo");
    symlink(addon.join("panorama"), addon.join("linked")).unwrap();
    let lexical = addon.join("linked/layout/my file.vxml");
    assert_eq!(
        sdk::map_source(&fixture.config, "demo", &lexical).unwrap(),
        lexical
    );
    let external = fixture.temp.path().join("external-link");
    symlink(&addon, &external).unwrap();
    assert_eq!(
        sdk::map_source(
            &fixture.config,
            "demo",
            &external.join("panorama/layout/my file.vxml")
        )
        .unwrap(),
        fixture.source
    );
    let moved = fixture.temp.path().join("real addon");
    fs::rename(&addon, &moved).unwrap();
    symlink(&moved, &addon).unwrap();
    assert_eq!(
        sdk::map_source(
            &fixture.config,
            "demo",
            &moved.join("panorama/layout/my file.vxml")
        )
        .unwrap(),
        fixture.source
    );
    assert_eq!(
        sdk::map_source(&fixture.config, "demo", &fixture.source).unwrap(),
        fixture.source
    );
}

#[test]
fn fake_launcher_success_and_report() {
    for native in [true, false] {
        let fixture = Fixture::new(native);
        let console = fixture.config.root.join("game/citadel/console.log");
        put(&console, "old engine log: 99 compiled, 0 failed");
        let report = sdk::compile_resolved(&fixture.config, &fixture.request()).unwrap();
        assert!(report.success(), "{report:?}");
        assert_eq!(report.summary.unwrap().compiled, 1);
        assert_eq!(report.compiled_paths.len(), 1);
        assert!(report.log_path.is_file());
        let filelist = fs::read_to_string(&report.filelist_path).unwrap();
        assert!(filelist.ends_with("\r\n"));
        assert!(filelist.contains("my file.vxml"));
        let args = fs::read_to_string(fixture.temp.path().join("fake proton.args")).unwrap();
        assert!(args.contains("-danger_mode_ignore_schema_mismatches"));
        assert!(!args.contains("-consolelog"));
        let env = fs::read_to_string(fixture.temp.path().join("fake proton.env")).unwrap();
        assert!(env.contains(fixture.config.compat_data_path.to_str().unwrap()));
        assert_eq!(
            fs::read_to_string(console).unwrap(),
            "old engine log: 99 compiled, 0 failed"
        );
    }
}

#[test]
fn failures_and_stale_log_output_contamination() {
    for (mode, code) in [
        ("mixed", 1),
        ("nonzero", 1),
        ("missing", 2),
        ("nologfail", 2),
        ("stale", 1),
    ] {
        let mut fixture = Fixture::new(false);
        fixture.mode(mode);
        fixture.config.log_path = Some(fixture.temp.path().join("old.log"));
        put(
            fixture.config.log_path.as_ref().unwrap(),
            "99 compiled, 0 failed",
        );
        let old_output = fixture
            .config
            .root
            .join("game/citadel_addons/demo/panorama/layout/my file.vxml_c");
        put(&old_output, "old output");
        let report = sdk::compile_resolved(&fixture.config, &fixture.request()).unwrap();
        assert_eq!(report.exit_code, code, "{mode}: {report:?}");
        if ["missing", "nologfail", "stale"].contains(&mode) {
            assert_eq!(report.compiled_paths, Vec::<PathBuf>::new());
        }
        if mode == "nonzero" {
            assert_eq!(report.process.code, Some(7));
        }
    }
}

#[test]
fn dotted_addon_names_compile() {
    for addon in ["demo.v1", ".demo", "demo..v1", "demo.", "..."] {
        let fixture = Fixture::new(false);
        let source = fixture
            .config
            .root
            .join("content/citadel_addons")
            .join(addon)
            .join("test.vxml");
        put(&source, "source");
        let report = sdk::compile_resolved(
            &fixture.config,
            &CompileRequest {
                addon: addon.into(),
                sources: vec![source],
                ..CompileRequest::default()
            },
        )
        .unwrap();
        assert!(report.success(), "{addon}: {report:?}");
        assert_eq!(
            report.compiled_paths,
            vec![fixture
                .config
                .root
                .join("game/citadel_addons")
                .join(addon)
                .join("test.vxml_c")]
        );
    }
}

#[test]
fn rejected_requests_do_not_mutate_or_launch() {
    let mut fixture = Fixture::new(false);
    let mut invalid = vec![];
    for addon in [
        "",
        ".",
        "..",
        "../unsafe",
        "a/b",
        "a\\b",
        "/absolute",
        "a b",
    ] {
        let mut request = fixture.request();
        request.addon = addon.into();
        request.clean = true;
        invalid.push(request);
    }
    let mut request = fixture.request();
    request.sources.clear();
    invalid.push(request);
    let mut request = fixture.request();
    request.sources.push(fixture.source.clone());
    invalid.push(request);
    let mut request = fixture.request();
    request.extra_args = vec!["-consolelog".into()];
    invalid.push(request);
    let mut request = fixture.request();
    request.sources.push(fixture.temp.path().join("missing"));
    invalid.push(request);
    for request in invalid {
        assert!(sdk::compile_resolved(&fixture.config, &request).is_err());
    }
    fixture.config.log_path = Some(fixture.config.root.join("game/citadel/console.log"));
    assert!(sdk::compile_resolved(&fixture.config, &fixture.request()).is_err());
    fixture.config.log_path = Some(fixture.temp.path().join("link.log"));
    symlink(&fixture.source, fixture.config.log_path.as_ref().unwrap()).unwrap();
    assert!(sdk::compile_resolved(&fixture.config, &fixture.request()).is_err());
    fixture.config.log_path = None;
    let out = fixture.config.root.join("game/citadel_addons/demo");
    fs::create_dir_all(out.parent().unwrap()).unwrap();
    symlink(fixture.temp.path(), out).unwrap();
    assert!(sdk::compile_resolved(&fixture.config, &fixture.request()).is_err());
    assert!(!fixture.config.compat_data_path.exists());
    assert!(!fixture.temp.path().join("fake proton.args").exists());
    assert_eq!(fs::read_to_string(&fixture.source).unwrap(), "source");
}

#[test]
fn clean_removes_only_expected_old_output_and_crlf_filelist() {
    let fixture = Fixture::new(false);
    fixture.mode("missing");
    let out = fixture
        .config
        .root
        .join("game/citadel_addons/demo/panorama/layout/my file.vxml_c");
    put(&out, "old");
    let unrelated = out.with_file_name("unrelated.vxml_c");
    put(&unrelated, "keep");
    let list = fixture.temp.path().join("input.txt");
    put(&list, &format!("{}\r\n\r\n", fixture.source.display()));
    let mut request = fixture.request();
    request.sources = sdk::read_filelist(&list).unwrap();
    request.clean = true;
    assert_eq!(request.sources, vec![fixture.source.clone()]);
    let report = sdk::compile_resolved(&fixture.config, &request).unwrap();
    assert_eq!(report.exit_code, 2);
    assert!(!out.exists());
    assert!(unrelated.exists());
}

#[test]
fn stale_native_and_log_source_conflict_fail_before_mutation() {
    let mut fixture = Fixture::new(true);
    put(
        &fixture.config.root.join("game/citadel/steam.inf"),
        "ClientVersion=9\nSourceRevision=20",
    );
    assert!(sdk::compile_resolved(&fixture.config, &fixture.request()).is_err());
    assert!(!fixture.config.compat_data_path.exists());
    assert!(!fixture.temp.path().join("fake proton.args").exists());
    fixture.config.skip_stamp_check = true;
    let source = fixture.source.with_extension("log");
    put(&source, "source log asset");
    fixture.config.log_path = Some(source.clone());
    let mut request = fixture.request();
    request.sources = vec![source.clone()];
    assert!(sdk::compile_resolved(&fixture.config, &request).is_err());
    assert_eq!(fs::read_to_string(source).unwrap(), "source log asset");
    assert!(!fixture.config.compat_data_path.exists());
}

#[test]
fn map_cleanup_uses_lowercase_vpk_output() {
    let fixture = Fixture::new(false);
    fixture.mode("missing");
    let source = fixture
        .config
        .root
        .join("content/citadel_addons/demo/maps/Test_Map.vmap");
    put(&source, "map source");
    let output = fixture
        .config
        .root
        .join("game/citadel_addons/demo/maps/test_map.vpk");
    put(&output, "old map");
    let request = CompileRequest {
        addon: "demo".into(),
        sources: vec![source],
        clean: true,
        ..CompileRequest::default()
    };
    assert_eq!(
        sdk::compile_resolved(&fixture.config, &request)
            .unwrap()
            .exit_code,
        2
    );
    assert!(!output.exists());
}

#[test]
fn csdk13_layout_detection_and_preparation_checks() {
    let fixture = Fixture::new(true);
    // Mark the stage as a CSDK 13 package with an older bundled build than retail.
    put(&fixture.config.root.join("csdkcfg.exe"), "launcher");
    put(
        &fixture
            .config
            .root
            .join("game/citadel/readonly_tools_asset_info.binOFF"),
        "asset-info",
    );
    put(
        &fixture.config.root.join("game/citadel/steam.inf"),
        "ClientVersion=6836\nSourceRevision=11193655\n",
    );
    put(
        &fixture.config.retail_game_dir.join("citadel/steam.inf"),
        "ClientVersion=6913\nSourceRevision=11337474\n",
    );

    // Without enabled readonly_tools_asset_info.bin, CSDK13 is detected but not ready.
    let unprepared = sdk::inspect(&fixture.config).unwrap();
    assert_eq!(unprepared.layout, SdkLayout::Csdk13);
    assert_eq!(unprepared.profile.as_deref(), Some("csdk13"));
    assert_eq!(unprepared.freshness, Freshness::CommunityUnverified);
    assert!(!unprepared.ready);

    // Enabling readonly_tools_asset_info.bin makes CSDK13 ready despite build delta.
    put(
        &fixture
            .config
            .root
            .join("game/citadel/readonly_tools_asset_info.bin"),
        "asset-info",
    );
    let prepared = sdk::inspect(&fixture.config).unwrap();
    assert_eq!(prepared.layout, SdkLayout::Csdk13);
    assert_eq!(prepared.profile.as_deref(), Some("csdk13"));
    assert_eq!(prepared.freshness, Freshness::CommunityUnverified);
    assert!(prepared.ready);
    assert!(prepared
        .diagnostics
        .iter()
        .any(|d| d.message.contains("6836") && d.message.contains("6913")));

    // A dangling pak symlink marks CSDK13 stale and not ready.
    symlink(
        "/no-such-pak",
        fixture.config.root.join("game/citadel/pak01_999.vpk"),
    )
    .unwrap();
    let dangling = sdk::inspect(&fixture.config).unwrap();
    assert_eq!(dangling.layout, SdkLayout::Csdk13);
    assert_eq!(dangling.freshness, Freshness::Stale);
    assert!(!dangling.ready);
}

#[test]
fn sdk_toml_cohorts_and_precedence() {
    let temp = tempfile::TempDir::new().unwrap();
    let home = temp.path().join("home");
    let cfg = home.join(".config/vpkmerge/sdk.toml");
    put(
        &cfg,
        r#"
# default cohort for local builds
default = "csdk13"
retail_game_dir = "/retail/top"

[cohorts.csdk13]
root = "~/csdk13/Reduced_CSDK_13"
compat_data_path = "/mnt/storage/proton-csdk13-rc"

[cohorts.native]
root = "/mnt/storage/csdk-native"
skip_stamp_check = true
"#,
    );
    let env_map = |key: &str| -> Option<OsString> {
        match key {
            "HOME" => Some(home.as_os_str().to_owned()),
            _ => None,
        }
    };
    let resolved = SdkConfig::default().resolve_with_env(env_map).unwrap();
    assert_eq!(resolved.root, home.join("csdk13/Reduced_CSDK_13"));
    assert_eq!(
        resolved.compat_data_path,
        Path::new("/mnt/storage/proton-csdk13-rc")
    );
    assert_eq!(resolved.retail_game_dir, Path::new("/retail/top/game"));
    assert!(!resolved.skip_stamp_check);

    // Selecting another cohort overrides default.
    let native = SdkConfig {
        cohort: Some("native".into()),
        ..SdkConfig::default()
    }
    .resolve_with_env(env_map)
    .unwrap();
    assert_eq!(native.root, Path::new("/mnt/storage/csdk-native"));
    assert!(native.skip_stamp_check);

    // Env vars beat sdk.toml; explicit flags beat env vars.
    let env_override = SdkConfig::default()
        .resolve_with_env(|key| match key {
            "HOME" => Some(home.as_os_str().to_owned()),
            "CSDK_ROOT" => Some("/from-env".into()),
            _ => None,
        })
        .unwrap();
    assert_eq!(env_override.root, Path::new("/from-env"));

    // Unknown cohort fails clearly.
    let err = SdkConfig {
        cohort: Some("missing".into()),
        ..SdkConfig::default()
    }
    .resolve_with_env(env_map)
    .unwrap_err();
    assert!(err.to_string().contains("unknown SDK cohort 'missing'"));
}

#[test]
fn sdk_sync_prepares_links_prunes_dangling_and_preserves_package_files() {
    let temp = tempfile::TempDir::new().unwrap();
    let stage = temp.path().join("csdk13");
    let retail = temp.path().join("retail/game");
    let proton = temp.path().join("proton");
    put(&proton, "#!/bin/sh\n");
    put(&stage.join("csdkcfg.exe"), "launcher");
    put(&stage.join("game/bin/win64/resourcecompiler.exe"), "rc");
    put(
        &stage.join("game/citadel/readonly_tools_asset_info.binOFF"),
        "asset-info-bytes",
    );
    put(
        &stage.join("game/citadel/steam.inf"),
        "ClientVersion=6836\nSourceRevision=11193655\n",
    );
    put(
        &stage.join("game/core/shaders_pc_000.vpk"),
        "bundled-shader",
    );
    fs::create_dir_all(stage.join("game/core")).unwrap();
    symlink("/no-such-chunk", stage.join("game/citadel/pak01_999.vpk")).unwrap();
    put(&retail.join("citadel/pak01_dir.vpk"), "dir");
    put(&retail.join("citadel/pak01_000.vpk"), "chunk0");
    put(&retail.join("citadel/shaders_pc_dir.vpk"), "sdir");
    put(
        &retail.join("citadel/steam.inf"),
        "ClientVersion=6913\nSourceRevision=11337474\n",
    );
    put(&retail.join("core/pak01_dir.vpk"), "core-dir");
    put(&retail.join("core/shaders_pc_000.vpk"), "retail-shader");

    let config = SdkConfig {
        root: Some(stage.clone()),
        proton: Some(proton),
        steam_root: Some(temp.path().join("steam")),
        compat_data_path: Some(temp.path().join("prefix")),
        retail_game_dir: Some(retail),
        ..SdkConfig::default()
    }
    .resolve_with_env(|_| None)
    .unwrap();

    let report = sdk::sync_resolved(&config).unwrap();
    assert!(report.asset_info_enabled);
    assert_eq!(report.pruned.len(), 1);
    assert_eq!(report.linked.len(), 4);
    assert_eq!(report.preserved, 1);
    assert!(report.status.ready);
    assert_eq!(
        fs::read_to_string(stage.join("game/core/shaders_pc_000.vpk")).unwrap(),
        "bundled-shader"
    );

    // Running sync a second time is a no-op.
    let again = sdk::sync_resolved(&config).unwrap();
    assert!(!again.asset_info_enabled);
    assert_eq!(again.linked, Vec::<PathBuf>::new());
    assert_eq!(again.pruned, Vec::<PathBuf>::new());
    assert!(again.status.ready);
}

#[test]
fn compile_waits_for_exclusive_compat_prefix_lock() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::Duration;

    let fixture = Fixture::new(true);
    fs::create_dir_all(&fixture.config.compat_data_path).unwrap();
    let lock_path = fixture.config.compat_data_path.join(".vpkmerge-rc.lock");
    let guard = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    guard.lock().unwrap();

    let done = Arc::new(AtomicBool::new(false));
    let done_bg = Arc::clone(&done);
    let cfg = fixture.config.clone();
    let req = fixture.request();
    let handle = std::thread::spawn(move || {
        let report = sdk::compile_resolved(&cfg, &req).unwrap();
        done_bg.store(true, Ordering::SeqCst);
        report
    });

    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !done.load(Ordering::SeqCst),
        "compile should block while prefix lock is held"
    );
    drop(guard);
    let report = handle.join().unwrap();
    assert!(report.success());
    assert!(done.load(Ordering::SeqCst));
}

#[test]
fn csdk13_rejects_unnamed_cloth_proxy_mesh_file_before_launch() {
    let fixture = Fixture::new(true);
    put(&fixture.config.root.join("csdkcfg.exe"), "launcher");
    put(
        &fixture
            .config
            .root
            .join("game/citadel/readonly_tools_asset_info.binOFF"),
        "asset-info",
    );
    put(
        &fixture
            .config
            .root
            .join("game/citadel/readonly_tools_asset_info.bin"),
        "asset-info",
    );
    let unnamed = fixture
        .config
        .root
        .join("content/citadel_addons/demo/models/unnamed_cloth.vmdl");
    put(
        &unnamed,
        r#"{ _class = "ClothProxyMeshFile" filename = "models/proxy.dmx" }"#,
    );
    let err = sdk::compile_resolved(
        &fixture.config,
        &CompileRequest {
            addon: "demo".into(),
            sources: vec![unnamed],
            ..CompileRequest::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("ClothProxyMeshFile"));
    assert!(!fixture.temp.path().join("fake proton.args").exists());

    let request = fixture.build_request();
    put(
        &request.source_dir.join("models/bad.vmdl"),
        r#"{ _class = "ClothProxyMeshFile" filename = "models/proxy.dmx" }"#,
    );
    let err = sdk::build_resolved(&fixture.config, &request).unwrap_err();
    assert!(err.to_string().contains("ClothProxyMeshFile"));
    fixture.assert_removed("oneshot");
    assert!(!fixture.temp.path().join("fake proton.args").exists());

    let named = fixture
        .config
        .root
        .join("content/citadel_addons/demo/models/named_cloth.vmdl");
    put(
        &named,
        r#"{ _class = "ClothProxyMeshFile" name = "skirt" filename = "models/proxy.dmx" }"#,
    );
    let ok = sdk::compile_resolved(
        &fixture.config,
        &CompileRequest {
            addon: "demo".into(),
            sources: vec![named],
            ..CompileRequest::default()
        },
    )
    .unwrap();
    assert!(ok.success());
}

impl Fixture {
    fn build_request(&self) -> sdk::BuildRequest {
        let source_dir = self.temp.path().join("source tree");
        for file in [
            "hat.vmdl",
            "hat.vmat",
            "hat.obj",
            "hat.png",
            "hat.tga",
            "hat.wav",
            "old.vtex_c",
        ] {
            put(&source_dir.join("models").join(file), file);
        }
        sdk::BuildRequest {
            source_dir,
            out: self.temp.path().join("dist/mod_dir.vpk"),
            addon: Some("oneshot".into()),
            ..Default::default()
        }
    }

    fn assert_removed(&self, name: &str) {
        for side in ["content", "game"] {
            assert!(!self
                .config
                .root
                .join(side)
                .join("citadel_addons")
                .join(name)
                .exists());
        }
    }
}

#[test]
fn build_discovers_sources_and_packs_only_fresh_compiled_files() {
    let fixture = Fixture::new(false);
    fixture.mode("dependencies");
    let mut request = fixture.build_request();
    request.addon = None;
    let report = sdk::build_resolved(&fixture.config, &request).unwrap();
    assert!(report.addon_name.starts_with("build_"));
    assert!(!report.addon_kept);
    fixture.assert_removed(&report.addon_name);
    assert_eq!(report.vpk, request.out);
    assert_eq!(report.compile_report.compiled_paths.len(), 3);
    assert_eq!(report.compiled_count, 4);
    assert_eq!(
        report.packed_files,
        [
            "models/extra.vtex_c",
            "models/hat.vmat_c",
            "models/hat.vmdl_c",
            "models/hat.vsnd_c"
        ]
    );
    let mut files = vpkmerge_core::inspect(&report.vpk).unwrap().file_paths;
    files.sort();
    assert_eq!(files, report.packed_files);
    assert_eq!(
        vpkmerge_core::read_vpk_entry(&report.vpk, "models/extra.vtex_c").unwrap(),
        b"texture"
    );
}

#[test]
fn build_explicit_selection_stages_all_dependencies_and_keeps_addon() {
    let fixture = Fixture::new(false);
    let mut request = fixture.build_request();
    request.sources = vec!["models/hat.vmdl".into()];
    request.keep_addon = true;
    request.out.set_file_name("mod.vpk");
    let report = sdk::build_resolved(&fixture.config, &request).unwrap();
    assert!(report.addon_kept);
    assert_eq!(report.packed_files, ["models/hat.vmdl_c"]);
    assert_eq!(vpkmerge_core::inspect(&request.out).unwrap().file_count, 1);
    let content = fixture
        .config
        .root
        .join("content/citadel_addons/oneshot/models");
    assert_eq!(
        fs::read_to_string(content.join("hat.obj")).unwrap(),
        "hat.obj"
    );
    assert!(content.join("hat.vmat").is_file());
    assert!(fixture
        .config
        .root
        .join("game/citadel_addons/oneshot/models/hat.vmdl_c")
        .is_file());
    request.keep_addon = false;
    assert!(sdk::build_resolved(&fixture.config, &request).is_err());
    assert!(content.join("hat.obj").is_file());
}

#[test]
fn build_cleans_up_after_compiler_and_pack_failures() {
    let fixture = Fixture::new(false);
    let request = fixture.build_request();
    for mode in ["mixed", "nonzero", "missing", "stale"] {
        fixture.mode(mode);
        let err = sdk::build_resolved(&fixture.config, &request).unwrap_err();
        assert!(err.to_string().contains("resourcecompiler failed"));
        fixture.assert_removed("oneshot");
        assert!(!request.out.exists());
    }
    fixture.mode("success");
    fs::create_dir_all(&request.out).unwrap();
    let err = sdk::build_resolved(&fixture.config, &request).unwrap_err();
    assert!(err.to_string().contains("regular file"));
    fixture.assert_removed("oneshot");
}

#[test]
fn build_rejects_unsafe_inputs_and_preserves_existing_game_addon() {
    let fixture = Fixture::new(false);
    let mut request = fixture.build_request();
    for path in [
        fixture.source.clone(),
        "../source tree/models/hat.vmdl".into(),
        "missing.vmdl".into(),
    ] {
        request.sources = vec![path];
        assert!(sdk::build_resolved(&fixture.config, &request).is_err());
    }
    request.sources.clear();
    let original = request.source_dir.clone();
    for dir in [
        fixture.config.retail_game_dir.join("citadel"),
        fixture.source.clone(),
        fixture.temp.path().join("missing"),
    ] {
        request.source_dir = dir;
        assert!(sdk::build_resolved(&fixture.config, &request).is_err());
    }
    request.source_dir = original;
    request.addon = Some("../escape".into());
    assert!(sdk::build_resolved(&fixture.config, &request).is_err());
    request.addon = Some("oneshot".into());
    let link = request.source_dir.join("link");
    symlink(&fixture.config.retail_game_dir, &link).unwrap();
    assert!(sdk::build_resolved(&fixture.config, &request).is_err());
    fixture.assert_removed("oneshot");
    fs::remove_file(link).unwrap();
    let existing = fixture
        .config
        .root
        .join("game/citadel_addons/oneshot/old.vmdl_c");
    put(&existing, "original");
    assert!(sdk::build_resolved(&fixture.config, &request).is_err());
    assert_eq!(fs::read_to_string(existing).unwrap(), "original");
    assert!(!fixture
        .config
        .root
        .join("content/citadel_addons/oneshot")
        .exists());
    assert!(!fixture.temp.path().join("fake proton.args").exists());
}

#[test]
fn failed_build_can_keep_addon_for_diagnosis() {
    let fixture = Fixture::new(false);
    fixture.mode("mixed");
    let mut request = fixture.build_request();
    request.keep_addon = true;
    assert!(sdk::build_resolved(&fixture.config, &request).is_err());
    for side in ["content", "game"] {
        assert!(fixture
            .config
            .root
            .join(side)
            .join("citadel_addons/oneshot/models")
            .is_dir());
    }
    assert!(!request.out.exists());
}

#[test]
fn aliases_use_compiled_paths_for_freshness_and_cleanup() {
    let fixture = Fixture::new(false);
    let mut request = fixture.request();
    let content = fixture.config.root.join("content/citadel_addons/demo");
    let game = fixture.config.root.join("game/citadel_addons/demo");
    for (input, output) in [
        ("sounds/tone.WaV", "sounds/tone.vsnd_c"),
        ("sounds/song.MP3", "sounds/song.vsnd_c"),
        ("panorama/styles/foo.CSS", "panorama/styles/foo.vcss_c"),
        ("panorama/layout/bar.Xml", "panorama/layout/bar.vxml_c"),
    ] {
        put(&content.join(input), "source");
        request.sources = vec![content.join(input)];
        request.clean = false;
        fixture.mode("success");
        let report = sdk::compile_resolved(&fixture.config, &request).unwrap();
        assert!(report.success(), "{report:?}");
        assert_eq!(report.compiled_paths, [game.join(output)]);
        fixture.mode("stale");
        let stale = sdk::compile_resolved(&fixture.config, &request).unwrap();
        assert!(!stale.success());
        assert_eq!(stale.compiled_paths, Vec::<PathBuf>::new());
        assert!(game.join(output).exists());
        request.clean = true;
        let missing = sdk::compile_resolved(&fixture.config, &request).unwrap();
        assert!(!missing.success());
        assert!(!game.join(output).exists());
    }
}

#[test]
fn aliases_and_direct_panorama_images_fail_before_launch() {
    let fixture = Fixture::new(false);
    let content = fixture.config.root.join("content/citadel_addons/demo");
    let mut request = fixture.request();
    for (a, b) in [
        ("css", "vcss"),
        ("xml", "vxml"),
        ("wav", "vsnd"),
        ("mp3", "wav"),
    ] {
        request.sources = vec![
            content.join(format!("Foo.{a}")),
            content.join(format!("foo.{b}")),
        ];
        for path in &request.sources {
            put(path, "source");
        }
        let err = sdk::compile_resolved(&fixture.config, &request).unwrap_err();
        assert!(err
            .to_string()
            .contains("conflicting compiled output paths"));
    }
    for ext in ["PNG", "psd", "tga", "jpg", "JPEG"] {
        let image = content.join(format!("Panorama/Images/icons/foo.{ext}"));
        put(&image, "image");
        request.sources = vec![image];
        let err = sdk::compile_resolved(&fixture.config, &request)
            .unwrap_err()
            .to_string();
        assert!(err.contains("panorama_image_list"));
        assert!(err.contains("panorama/image_compiler.vdata"));
    }
    assert!(!fixture.temp.path().join("fake proton.args").exists());
}

#[test]
fn timeout_kills_sleeping_launcher_and_releases_prefix_lock() {
    use std::time::{Duration, Instant};
    let fixture = Fixture::new(false);
    fixture.mode("sleep");
    let mut request = fixture.request();
    request.timeout_secs = Some(0);
    assert!(sdk::compile_resolved(&fixture.config, &request)
        .unwrap_err()
        .to_string()
        .contains("positive"));
    assert!(!fixture.temp.path().join("fake proton.args").exists());
    request.timeout_secs = Some(1);
    let start = Instant::now();
    let err = sdk::compile_resolved(&fixture.config, &request).unwrap_err();
    assert!(err.to_string().contains("timed out after 1"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(5));
    let lock = fs::File::open(fixture.config.compat_data_path.join(".vpkmerge-rc.lock")).unwrap();
    lock.try_lock().unwrap();
}

#[test]
fn only_default_logs_and_filelists_are_pruned() {
    for custom in [false, true] {
        let mut fixture = Fixture::new(false);
        let dir = fixture.config.root.join("game/citadel/logs");
        if custom {
            fixture.config.log_path = Some(dir.join("rc_custom.log"));
        }
        for i in 0..45 {
            for name in [format!("rc_123_{i}.log"), format!("rc_sources_{i:06}.txt")] {
                let path = dir.join(name);
                put(&path, "old");
                fs::File::open(path)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(i))
                    .unwrap();
            }
        }
        put(&dir.join("console.log"), "keep");
        let report = sdk::compile_resolved(&fixture.config, &fixture.request()).unwrap();
        assert!(report.filelist_path.is_file() && report.log_path.is_file());
        assert!(dir.join("console.log").is_file());
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            if custom { 93 } else { 81 }
        );
        for i in 0..45 {
            assert_eq!(
                dir.join(format!("rc_123_{i}.log")).exists(),
                custom || i >= 6
            );
            assert_eq!(
                dir.join(format!("rc_sources_{i:06}.txt")).exists(),
                custom || i >= 6
            );
        }
    }
}

#[test]
fn build_rejects_selected_and_discovered_maps_before_staging() {
    let fixture = Fixture::new(false);
    let mut request = fixture.build_request();
    let map = PathBuf::from("maps/demo.VMAP");
    put(&request.source_dir.join(&map), "map");
    request.keep_addon = true;
    for sources in [vec![map], vec![]] {
        request.sources = sources;
        let err = sdk::build_resolved(&fixture.config, &request)
            .unwrap_err()
            .to_string();
        assert!(err.contains("standalone map .vpk") && err.contains("vpkmerge sdk rc"));
        fixture.assert_removed("oneshot");
    }
}

#[test]
fn build_retains_compile_report_on_success_and_failure() {
    let fixture = Fixture::new(false);
    let mut request = fixture.build_request();
    let path = fixture.temp.path().join("reports/report.json");
    request.report_path = Some(path.clone());
    for mode in ["success", "mixed"] {
        fixture.mode(mode);
        let result = sdk::build_resolved(&fixture.config, &request);
        assert_eq!(result.is_ok(), mode == "success");
        let report: sdk::CompileReport = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(report.success(), mode == "success");
        assert!(report.filelist_path.is_file());
        fixture.assert_removed("oneshot");
    }
}

#[test]
fn report_cannot_overwrite_build_paths() {
    let fixture = Fixture::new(false);
    let mut request = fixture.build_request();
    let alias = fixture.temp.path().join("alias");
    symlink(&request.source_dir, &alias).unwrap();
    for path in [
        fixture.config.proton.clone(),
        fixture
            .config
            .root
            .join("game/bin/win64/resourcecompiler.exe"),
        fixture
            .config
            .root
            .join("game/bin_tools/win64/resourcecompiler.exe"),
        fixture.config.compat_data_path.join(".vpkmerge-rc.lock"),
        alias.join("models/hat.vmdl"),
        request.source_dir.join("report.json"),
        fixture.config.retail_game_dir.join("report.json"),
        fixture
            .config
            .root
            .join("content/citadel_addons/oneshot/report.json"),
        fixture
            .config
            .root
            .join("game/citadel_addons/oneshot/report.json"),
        request.out.clone(),
    ] {
        request.report_path = Some(path);
        assert!(sdk::build_resolved(&fixture.config, &request)
            .unwrap_err()
            .to_string()
            .contains("report"));
    }
    assert!(!fixture.temp.path().join("fake proton.args").exists());
}

#[test]
fn build_replaces_hard_link_and_preserves_valid_vpk_on_pack_failure() {
    let fixture = Fixture::new(false);
    let request = fixture.build_request();
    let original = fixture.temp.path().join("original");
    put(&original, "keep");
    fs::create_dir_all(request.out.parent().unwrap()).unwrap();
    fs::hard_link(&original, &request.out).unwrap();
    sdk::build_resolved(&fixture.config, &request).unwrap();
    assert_eq!(fs::read(&original).unwrap(), b"keep");
    vpkmerge_core::inspect(&request.out).unwrap();
    let valid = fs::read(&request.out).unwrap();
    fixture.mode("badpack");
    let error = sdk::build_resolved(&fixture.config, &request).unwrap_err();
    assert!(error.to_string().contains("unsafe source filename"));
    assert_eq!(fs::read(&request.out).unwrap(), valid);

    fs::remove_file(&request.out).unwrap();
    symlink(&original, &request.out).unwrap();
    assert!(sdk::build_resolved(&fixture.config, &request)
        .unwrap_err()
        .to_string()
        .contains("regular file"));
    assert_eq!(fs::read(&original).unwrap(), b"keep");
}

#[test]
fn sync_rejects_symlinked_citadel_before_enabling_asset_info() {
    let fixture = Fixture::new(true);
    let game = fixture.config.root.join("game");
    let outside = fixture.temp.path().join("external");
    fs::rename(game.join("citadel"), &outside).unwrap();
    symlink(&outside, game.join("citadel")).unwrap();
    put(
        &outside.join("readonly_tools_asset_info.binOFF"),
        "original",
    );
    fs::create_dir(game.join("core")).unwrap();
    fs::create_dir(fixture.config.retail_game_dir.join("core")).unwrap();
    let error = sdk::sync_resolved(&fixture.config).unwrap_err();
    assert!(error.to_string().contains("symlinked stage"));
    assert!(!outside.join("readonly_tools_asset_info.bin").exists());
}

#[test]
fn internal_output_aliases_conflict_before_launch() {
    let fixture = Fixture::new(false);
    let mut request = fixture.request();
    let alias = fixture
        .config
        .root
        .join("content/citadel_addons/demo/alias/my file.vxml");
    put(&alias, "second source");
    request.sources.push(alias);
    let addon = fixture.config.root.join("game/citadel_addons/demo");
    fs::create_dir_all(addon.join("panorama/layout")).unwrap();
    symlink(addon.join("panorama/layout"), addon.join("alias")).unwrap();
    let error = sdk::compile_resolved(&fixture.config, &request).unwrap_err();
    assert!(error.to_string().contains("conflicting compiled output"));
    assert!(!fixture.temp.path().join("fake proton.args").exists());
}

#[test]
fn repeated_default_runs_preserve_custom_logs_and_lists() {
    let fixture = Fixture::new(false);
    let dir = fixture.config.root.join("game/citadel/logs");
    let custom = [dir.join("rc_custom.log"), dir.join("rc_sources_manual.txt")];
    for path in &custom {
        put(path, "keep");
    }
    for _ in 0..42 {
        sdk::compile_resolved(&fixture.config, &fixture.request()).unwrap();
    }
    for path in custom {
        assert_eq!(fs::read(path).unwrap(), b"keep");
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 82);
}
