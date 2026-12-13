use super::{ResolvedSdkConfig, SdkConfig};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SdkLayout {
    Native,
    Csdk13,
    Csdk12,
    Missing,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Current,
    Stale,
    Unknown,
    CommunityUnverified,
    LegacyUnverified,
    Bypassed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticLevel {
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub level: DiagnosticLevel,
    pub message: String,
}

pub(super) fn diagnostic(level: DiagnosticLevel, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        level,
        message: message.into(),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildVersion {
    pub client_version: Option<String>,
    pub source_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageStamp {
    pub version: Option<String>,
    pub build: BuildVersion,
    pub profile: Option<String>,
    pub pak01_dir_size: Option<u64>,
    pub pak01_dir_mtime: Option<u64>,
    pub pak01_chunks: Option<u64>,
    pub tools_bin: Option<String>,
    pub donor_manifests: Option<String>,
    pub staged_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdkStatus {
    pub config: ResolvedSdkConfig,
    pub layout: SdkLayout,
    pub profile: Option<String>,
    pub compiler: Option<PathBuf>,
    pub proton_present: bool,
    pub stamp: Option<StageStamp>,
    pub stage_build: BuildVersion,
    pub retail_build: BuildVersion,
    pub freshness: Freshness,
    pub ready: bool,
    pub diagnostics: Vec<Diagnostic>,
}

fn read_values(path: &Path) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for line in fs::read_to_string(path).unwrap_or_default().lines() {
        if let Some((key, value)) = line.split_once('=') {
            values
                .entry(key.to_owned())
                .or_insert_with(|| value.trim_end_matches('\r').to_owned());
        }
    }
    values
}

fn build(values: &BTreeMap<String, String>, version: &str, revision: &str) -> BuildVersion {
    BuildVersion {
        client_version: values.get(version).filter(|s| !s.is_empty()).cloned(),
        source_revision: values.get(revision).filter(|s| !s.is_empty()).cloned(),
    }
}

pub fn status(config: &SdkConfig) -> Result<SdkStatus> {
    inspect(&config.resolve()?)
}

fn read_stamp(path: &Path) -> Option<StageStamp> {
    let values = read_values(path);
    path.exists().then(|| StageStamp {
        version: values.get("STAMP_VERSION").cloned(),
        build: build(&values, "CLIENT_VERSION", "SOURCE_REVISION"),
        profile: values.get("PROFILE").cloned(),
        pak01_dir_size: values.get("PAK01_DIR_SIZE").and_then(|s| s.parse().ok()),
        pak01_dir_mtime: values.get("PAK01_DIR_MTIME").and_then(|s| s.parse().ok()),
        pak01_chunks: values.get("PAK01_CHUNKS").and_then(|s| s.parse().ok()),
        tools_bin: values.get("TOOLS_BIN").cloned(),
        donor_manifests: values.get("DONOR_MANIFESTS").cloned(),
        staged_at: values.get("STAGED_AT").cloned(),
    })
}

pub(super) fn detect_layout(root: &Path, has_stamp: bool) -> (SdkLayout, Option<PathBuf>) {
    let native = root.join("game/bin/win64/resourcecompiler.exe");
    let legacy = root.join("game/bin_tools/win64/resourcecompiler.exe");
    let csdk13_marker = root.join("csdkcfg.exe").is_file()
        || root
            .join("game/citadel/readonly_tools_asset_info.binOFF")
            .is_file();
    if native.is_file() && !has_stamp && csdk13_marker {
        (SdkLayout::Csdk13, Some(native))
    } else if native.is_file() {
        (SdkLayout::Native, Some(native))
    } else if legacy.is_file() {
        (SdkLayout::Csdk12, Some(legacy))
    } else if root.exists() {
        (SdkLayout::Unknown, None)
    } else {
        (SdkLayout::Missing, None)
    }
}

pub fn inspect(config: &ResolvedSdkConfig) -> Result<SdkStatus> {
    let stamp = read_stamp(&config.root.join(".stage-stamp"));
    let (layout, compiler) = detect_layout(&config.root, stamp.is_some());
    let stage_build = stamp.as_ref().map_or_else(
        || {
            build(
                &read_values(&config.root.join("game/citadel/steam.inf")),
                "ClientVersion",
                "SourceRevision",
            )
        },
        |stamp| stamp.build.clone(),
    );
    let retail_build = build(
        &read_values(&config.retail_game_dir.join("citadel/steam.inf")),
        "ClientVersion",
        "SourceRevision",
    );
    let mut diagnostics = Vec::new();
    let freshness = match layout {
        SdkLayout::Csdk12 => {
            diagnostics.push(diagnostic(
                DiagnosticLevel::Warning,
                "CSDK12 is legacy/unverified; native stage freshness does not apply",
            ));
            Freshness::LegacyUnverified
        }
        SdkLayout::Csdk13 => check_csdk13(config, &stage_build, &retail_build, &mut diagnostics)?,
        SdkLayout::Native if config.skip_stamp_check => {
            diagnostics.push(diagnostic(
                DiagnosticLevel::Warning,
                "stamp check bypassed; native stage freshness is unverified",
            ));
            Freshness::Bypassed
        }
        SdkLayout::Native => check_freshness(
            config,
            stamp.as_ref(),
            &stage_build,
            &retail_build,
            &mut diagnostics,
        )?,
        _ => Freshness::Unknown,
    };
    if compiler.is_none() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "resourcecompiler.exe missing in all supported SDK layouts",
        ));
    }
    let proton_present = config.proton.is_file();
    if !proton_present {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            format!("Proton launcher missing: {}", config.proton.display()),
        ));
    }
    if config.compat_data_path == Path::new("/tmp/proton-csdk-native") {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Warning,
            "RC shares the tools engine prefix; set RC_COMPAT_DATA_PATH to a separate prefix",
        ));
    }
    Ok(SdkStatus {
        config: config.clone(),
        layout,
        profile: match layout {
            SdkLayout::Csdk12 => Some("legacy".into()),
            SdkLayout::Csdk13 => Some("csdk13".into()),
            SdkLayout::Native => stamp
                .as_ref()
                .and_then(|s| s.profile.clone())
                .or_else(|| Some("retail".into())),
            SdkLayout::Missing | SdkLayout::Unknown => None,
        },
        compiler,
        proton_present,
        stamp,
        stage_build,
        retail_build,
        freshness,
        ready: !diagnostics
            .iter()
            .any(|d| d.level == DiagnosticLevel::Error),
        diagnostics,
    })
}

fn check_csdk13(
    config: &ResolvedSdkConfig,
    stage: &BuildVersion,
    retail: &BuildVersion,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Freshness> {
    let asset_info = config
        .root
        .join("game/citadel/readonly_tools_asset_info.bin");
    if !fs::symlink_metadata(&asset_info).is_ok_and(|m| m.is_file()) {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "CSDK13 is missing enabled game/citadel/readonly_tools_asset_info.bin; run 'vpkmerge sdk sync'",
        ));
    }
    let citadel_dir = config.root.join("game/citadel");
    let pak_dir = citadel_dir.join("pak01_dir.vpk");
    if !pak_dir.is_file() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "CSDK13 is missing retail game/citadel/pak01_dir.vpk; run 'vpkmerge sdk sync'",
        ));
    }
    let mut dangling = false;
    for subdir in ["game/citadel", "game/core"] {
        for path in pak_paths(&config.root.join(subdir))? {
            if fs::symlink_metadata(&path)?.file_type().is_symlink() && !path.is_file() {
                dangling = true;
                diagnostics.push(diagnostic(
                    DiagnosticLevel::Error,
                    format!("dangling pak link: {}", path.display()),
                ));
            }
        }
    }
    if dangling {
        return Ok(Freshness::Stale);
    }
    let detail = match (&stage.client_version, &retail.client_version) {
        (Some(s), Some(r)) if s != r => format!(
            "CSDK13 is a standalone community cohort (stage build {s} vs retail {r}); runtime compatibility is unverified"
        ),
        _ => "CSDK13 is a standalone community cohort; runtime compatibility is unverified"
            .to_owned(),
    };
    diagnostics.push(diagnostic(DiagnosticLevel::Warning, detail));
    Ok(Freshness::CommunityUnverified)
}

fn check_freshness(
    config: &ResolvedSdkConfig,
    stamp: Option<&StageStamp>,
    stage: &BuildVersion,
    retail: &BuildVersion,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Freshness> {
    if stamp.is_some_and(|s| s.version.as_deref() != Some("1"))
        || stage.client_version.is_none()
        || stage.source_revision.is_none()
        || retail.client_version.is_none()
        || retail.source_revision.is_none()
    {
        diagnostics.push(diagnostic(DiagnosticLevel::Error, "native freshness unknown: missing build data or unsupported stamp version; restage the SDK"));
        return Ok(Freshness::Unknown);
    }
    if stage.client_version != retail.client_version
        || stage.source_revision != retail.source_revision
    {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "native stage build/revision differs from retail; restage the SDK",
        ));
        return Ok(Freshness::Stale);
    }
    let retail_dir = config.retail_game_dir.join("citadel");
    let stage_dir = config.root.join("game/citadel");
    let retail_paks = pak_paths(&retail_dir)?;
    if retail_paks.is_empty() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "retail pak01 files missing; native freshness unknown",
        ));
        return Ok(Freshness::Unknown);
    }
    for path in retail_paks {
        let link = stage_dir.join(path.file_name().context("pak filename")?);
        if !fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) || !link.is_file()
        {
            diagnostics.push(diagnostic(
                DiagnosticLevel::Error,
                format!("missing or dangling pak link: {}", link.display()),
            ));
        }
    }
    for path in pak_paths(&stage_dir)? {
        if fs::symlink_metadata(&path)?.file_type().is_symlink() && !path.is_file() {
            diagnostics.push(diagnostic(
                DiagnosticLevel::Error,
                format!("dangling pak link: {}", path.display()),
            ));
        }
    }
    if diagnostics
        .iter()
        .any(|d| d.level == DiagnosticLevel::Error)
    {
        return Ok(Freshness::Stale);
    }
    if let Some(stamp) = stamp {
        let stat = file_stat(&retail_dir.join("pak01_dir.vpk"));
        if stat.as_ref().map(|s| s.0) != stamp.pak01_dir_size
            || stat.and_then(|s| s.1.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs()))
                != stamp.pak01_dir_mtime
        {
            diagnostics.push(diagnostic(
                DiagnosticLevel::Warning,
                "retail pak01_dir.vpk stat changed within the same build",
            ));
        }
    }
    Ok(Freshness::Current)
}

fn pak_paths(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    fs::read_dir(dir)?
        .filter_map(|entry| match entry {
            Ok(entry)
                if entry.file_name().to_str().is_some_and(|n| {
                    n.starts_with("pak01_")
                        && Path::new(n).extension().is_some_and(|ext| ext == "vpk")
                }) =>
            {
                Some(Ok(entry.path()))
            }
            Ok(_) => None,
            Err(error) => Some(Err(error.into())),
        })
        .collect()
}

pub(super) fn file_stat(path: &Path) -> Option<(u64, SystemTime)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}
