//! SDK discovery and resourcecompiler execution without a transport or shell.

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SdkConfig {
    pub root: Option<PathBuf>,
    pub proton: Option<PathBuf>,
    pub steam_root: Option<PathBuf>,
    pub compat_data_path: Option<PathBuf>,
    pub retail_game_dir: Option<PathBuf>,
    pub log_path: Option<PathBuf>,
    pub skip_stamp_check: Option<bool>,
    #[serde(default)]
    pub cohort: Option<String>,
    #[serde(default)]
    pub config_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedSdkConfig {
    pub root: PathBuf,
    pub proton: PathBuf,
    pub steam_root: PathBuf,
    pub compat_data_path: PathBuf,
    pub retail_game_dir: PathBuf,
    pub log_path: Option<PathBuf>,
    pub skip_stamp_check: bool,
}

#[derive(Debug, Default)]
struct FileCohort {
    root: Option<PathBuf>,
    proton: Option<PathBuf>,
    steam_root: Option<PathBuf>,
    compat_data_path: Option<PathBuf>,
    retail_game_dir: Option<PathBuf>,
    skip_stamp_check: Option<bool>,
}

#[derive(Debug, Default)]
struct SdkConfigFile {
    default: Option<String>,
    top: FileCohort,
    cohorts: BTreeMap<String, FileCohort>,
}

fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    if let (Some(rest), Some(home)) = (raw.strip_prefix("~/"), home) {
        home.join(rest)
    } else if raw == "~" {
        home.map_or_else(|| PathBuf::from(raw), Path::to_path_buf)
    } else {
        PathBuf::from(raw)
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn parse_toml_string(raw: &str) -> Result<String> {
    let raw = raw.trim();
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return Ok(inner.to_owned());
    }
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => bail!("unterminated escape in sdk.toml string"),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    bail!("expected quoted string in sdk.toml, got {raw}")
}

fn apply_cohort_key(
    target: &mut FileCohort,
    key: &str,
    val: &str,
    home: Option<&Path>,
) -> Result<()> {
    match key {
        "root" => target.root = Some(expand_tilde(&parse_toml_string(val)?, home)),
        "proton" => target.proton = Some(expand_tilde(&parse_toml_string(val)?, home)),
        "steam_root" => target.steam_root = Some(expand_tilde(&parse_toml_string(val)?, home)),
        "compat_data_path" | "proton_prefix" => {
            target.compat_data_path = Some(expand_tilde(&parse_toml_string(val)?, home));
        }
        "retail_game_dir" => {
            target.retail_game_dir = Some(expand_tilde(&parse_toml_string(val)?, home));
        }
        "skip_stamp_check" => match val.trim() {
            "true" => target.skip_stamp_check = Some(true),
            "false" => target.skip_stamp_check = Some(false),
            other => bail!("invalid boolean for skip_stamp_check in sdk.toml: {other}"),
        },
        other => bail!("unknown key '{other}' in sdk.toml"),
    }
    Ok(())
}

fn parse_sdk_toml(text: &str, home: Option<&Path>) -> Result<SdkConfigFile> {
    let mut parsed = SdkConfigFile::default();
    let mut current: Option<String> = None;
    for (idx, raw_line) in text.lines().enumerate() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let section = section.trim();
            let name = section
                .strip_prefix("cohorts.")
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .with_context(|| {
                    format!(
                        "unsupported sdk.toml section [{section}] on line {}",
                        idx + 1
                    )
                })?;
            parsed.cohorts.entry(name.to_owned()).or_default();
            current = Some(name.to_owned());
            continue;
        }
        let (key, val) = line
            .split_once('=')
            .with_context(|| format!("expected key = value in sdk.toml on line {}", idx + 1))?;
        let key = key.trim();
        if current.is_none() && key == "default" {
            parsed.default = Some(parse_toml_string(val)?);
        } else if let Some(name) = &current {
            let cohort = parsed.cohorts.entry(name.clone()).or_default();
            apply_cohort_key(cohort, key, val, home)?;
        } else {
            apply_cohort_key(&mut parsed.top, key, val, home)?;
        }
    }
    Ok(parsed)
}

fn load_cohort_defaults(
    config: &SdkConfig,
    env: &impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<FileCohort> {
    let explicit_path = config.config_path.clone().or_else(|| {
        env("VPKMERGE_SDK_CONFIG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });
    let path = if let Some(path) = explicit_path.as_ref() {
        ensure!(
            path.is_file(),
            "SDK config file missing: {}",
            path.display()
        );
        Some(path.clone())
    } else {
        let default_path = env("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".config")))
            .map(|dir| dir.join("vpkmerge/sdk.toml"));
        default_path.filter(|p| p.is_file())
    };
    let explicit_cohort = config.cohort.clone().or_else(|| {
        env("VPKMERGE_SDK_COHORT")
            .and_then(|v| v.into_string().ok())
            .filter(|v| !v.is_empty())
    });
    let Some(path) = path else {
        ensure!(
            explicit_cohort.is_none(),
            "cohort '{}' requested, but no sdk.toml config file was found",
            explicit_cohort.as_deref().unwrap_or_default()
        );
        return Ok(FileCohort::default());
    };
    let text =
        fs::read_to_string(&path).with_context(|| format!("read SDK config {}", path.display()))?;
    let file = parse_sdk_toml(&text, home)
        .with_context(|| format!("parse SDK config {}", path.display()))?;
    let selected = explicit_cohort.as_deref().or(file.default.as_deref());
    let chosen = if let Some(name) = selected {
        let cohort = file.cohorts.get(name).with_context(|| {
            let names: Vec<_> = file.cohorts.keys().cloned().collect();
            format!(
                "unknown SDK cohort '{name}' in {} (available: {})",
                path.display(),
                if names.is_empty() {
                    "none".into()
                } else {
                    names.join(", ")
                }
            )
        })?;
        FileCohort {
            root: cohort.root.clone().or(file.top.root),
            proton: cohort.proton.clone().or(file.top.proton),
            steam_root: cohort.steam_root.clone().or(file.top.steam_root),
            compat_data_path: cohort
                .compat_data_path
                .clone()
                .or(file.top.compat_data_path),
            retail_game_dir: cohort.retail_game_dir.clone().or(file.top.retail_game_dir),
            skip_stamp_check: cohort.skip_stamp_check.or(file.top.skip_stamp_check),
        }
    } else {
        file.top
    };
    Ok(chosen)
}

impl SdkConfig {
    pub fn resolve(&self) -> Result<ResolvedSdkConfig> {
        self.resolve_with_env(|key| std::env::var_os(key))
    }

    pub fn resolve_with_env(
        &self,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Result<ResolvedSdkConfig> {
        let value = |key| {
            env(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let home = value("HOME").or_else(|| value("USERPROFILE"));
        let file = load_cohort_defaults(self, &env, home.as_deref())?;
        let steam_root = self
            .steam_root
            .clone()
            .or_else(|| value("STEAM_ROOT"))
            .or(file.steam_root)
            .or_else(|| home.as_ref().map(|p| p.join(".local/share/Steam")))
            .context("set STEAM_ROOT or provide a home directory")?;
        let proton = self
            .proton
            .clone()
            .or_else(|| value("PROTON"))
            .or(file.proton)
            .unwrap_or_else(|| steam_root.join("steamapps/common/Proton - Experimental/proton"));
        let retail = self
            .retail_game_dir
            .clone()
            .or_else(|| value("DEADLOCK_GAME_DIR"))
            .or(file.retail_game_dir)
            .unwrap_or_else(|| {
                let storage_default =
                    PathBuf::from("/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game");
                let steam_default = steam_root.join("steamapps/common/Deadlock/game");
                if !storage_default.is_dir() && steam_default.is_dir() {
                    steam_default
                } else {
                    storage_default
                }
            });
        Ok(ResolvedSdkConfig {
            root: absolute(
                &self
                    .root
                    .clone()
                    .or_else(|| value("CSDK_ROOT"))
                    .or_else(|| value("CSDK_NATIVE_ROOT"))
                    .or(file.root)
                    .unwrap_or_else(|| PathBuf::from("/mnt/storage/csdk-native")),
            )?,
            proton: absolute(&proton)?,
            steam_root: absolute(&steam_root)?,
            compat_data_path: absolute(
                &self
                    .compat_data_path
                    .clone()
                    .or_else(|| value("RC_COMPAT_DATA_PATH"))
                    .or_else(|| value("STEAM_COMPAT_DATA_PATH"))
                    .or(file.compat_data_path)
                    .unwrap_or_else(|| PathBuf::from("/tmp/proton-csdk-rc")),
            )?,
            retail_game_dir: normalize_retail(&absolute(&retail)?),
            log_path: self
                .log_path
                .clone()
                .or_else(|| value("RC_LOG"))
                .map(|p| absolute(&p))
                .transpose()?,
            skip_stamp_check: self
                .skip_stamp_check
                .or_else(|| env("CSDK_SKIP_STAMP_CHECK").map(|v| v == "1"))
                .or(file.skip_stamp_check)
                .unwrap_or(false),
        })
    }
}

fn absolute(path: &Path) -> Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other.as_os_str()),
        }
    }
    Ok(result)
}

fn normalize_retail(path: &Path) -> PathBuf {
    if path.file_name().is_some_and(|name| name == "citadel") {
        path.parent().unwrap_or(path).to_path_buf()
    } else if path.file_name().is_some_and(|name| name == "game") {
        path.to_path_buf()
    } else {
        path.join("game")
    }
}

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

fn diagnostic(level: DiagnosticLevel, message: impl Into<String>) -> Diagnostic {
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

fn detect_layout(root: &Path, has_stamp: bool) -> (SdkLayout, Option<PathBuf>) {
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
            "CSDK13 is missing enabled game/citadel/readonly_tools_asset_info.bin; run prepare_csdk13.py",
        ));
    }
    let citadel_dir = config.root.join("game/citadel");
    let pak_dir = citadel_dir.join("pak01_dir.vpk");
    if !pak_dir.is_file() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "CSDK13 is missing retail game/citadel/pak01_dir.vpk; run prepare_csdk13.py",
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompileRequest {
    pub addon: String,
    pub sources: Vec<PathBuf>,
    pub extra_args: Vec<String>,
    pub clean: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileSummary {
    pub compiled: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessStatus {
    pub success: bool,
    pub code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompileReport {
    pub status: SdkStatus,
    pub log_path: PathBuf,
    pub filelist_path: PathBuf,
    pub summary: Option<CompileSummary>,
    pub process: ProcessStatus,
    pub compiled_paths: Vec<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    pub exit_code: i32,
}

impl CompileReport {
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }
}

pub fn read_filelist(path: &Path) -> Result<Vec<PathBuf>> {
    Ok(fs::read_to_string(path)
        .with_context(|| format!("read filelist {}", path.display()))?
        .lines()
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect())
}

pub fn map_source(config: &ResolvedSdkConfig, addon: &str, source: &Path) -> Result<PathBuf> {
    let source = absolute(source)?;
    ensure!(source.is_file(), "source missing: {}", source.display());
    let content = config.root.join("content");
    if source.starts_with(&content) {
        return Ok(source);
    }
    let real = fs::canonicalize(&source)?;
    let addon_dir = content.join("citadel_addons").join(addon);
    if let Ok(real_addon) = fs::canonicalize(&addon_dir) {
        if let Ok(relative) = real.strip_prefix(real_addon) {
            return Ok(addon_dir.join(relative));
        }
    }
    Ok(real)
}

fn wine_path(path: &Path) -> Result<String> {
    let text = path.to_str().context("SDK paths must be UTF-8")?;
    ensure!(
        !text.contains(['\r', '\n', '\0', '\\', '"']),
        "unsupported character in SDK path: {}",
        path.display()
    );
    Ok(format!("Z:{}", text.replace('/', "\\")))
}

fn file_stat(path: &Path) -> Option<(u64, SystemTime)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

fn expected_output(config: &ResolvedSdkConfig, addon: &str, source: &Path) -> Result<PathBuf> {
    let content = config.root.join("content/citadel_addons").join(addon);
    let relative = source
        .strip_prefix(&content)
        .with_context(|| format!("source must map under {}", content.display()))?;
    let relative = relative
        .to_str()
        .context("source path must be UTF-8")?
        .to_lowercase();
    let relative = match relative.rsplit_once('.') {
        Some((stem, "vmap")) => format!("{stem}.vpk"),
        Some((stem, "wav" | "mp3")) => format!("{stem}.vsnd_c"),
        Some((stem, "css")) => format!("{stem}.vcss_c"),
        Some((stem, "xml")) => format!("{stem}.vxml_c"),
        Some((_, "png" | "psd" | "tga" | "jpg")) if relative.starts_with("panorama/images/") => {
            anyhow::bail!(
                "cannot compile {relative} directly: list it in a panorama_image_list manifest and compile panorama/image_compiler.vdata instead"
            )
        }
        _ => format!("{relative}_c"),
    };
    Ok(config
        .root
        .join("game/citadel_addons")
        .join(addon.to_lowercase())
        .join(relative))
}

fn resolved_destination(path: &Path) -> Result<PathBuf> {
    let mut base = path;
    let mut suffix = Vec::new();
    while fs::symlink_metadata(base).is_err() {
        suffix.push(
            base.file_name()
                .context("destination filename")?
                .to_os_string(),
        );
        base = base.parent().context("destination parent")?;
    }
    let mut resolved = fs::canonicalize(base)?;
    for name in suffix.iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

fn validate_extra_args(args: &[String]) -> Result<()> {
    for arg in args {
        let key = arg.split('=').next().unwrap_or(arg).to_ascii_lowercase();
        ensure!(
            ![
                "-game",
                "-addon",
                "-filelist",
                "-con_logfile",
                "-consolelog",
                "-condebug",
                "-conclearlog",
                "-outroot",
                "-outdir",
                "-o"
            ]
            .contains(&key.as_str()),
            "runner-controlled RC argument: {arg}"
        );
    }
    Ok(())
}

pub fn compile(config: &SdkConfig, request: &CompileRequest) -> Result<CompileReport> {
    compile_resolved(&config.resolve()?, request)
}

struct PreparedCompile {
    status: SdkStatus,
    sources: Vec<PathBuf>,
    outputs: Vec<PathBuf>,
}

fn validate_addon(addon: &str) -> Result<()> {
    ensure!(
        !addon.is_empty()
            && addon != "."
            && addon != ".."
            && addon
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')),
        "addon must contain only ASCII letters, digits, underscores, hyphens or dots, and cannot be . or .."
    );
    Ok(())
}

fn prepare_compile(
    config: &ResolvedSdkConfig,
    request: &CompileRequest,
) -> Result<PreparedCompile> {
    validate_addon(&request.addon)?;
    ensure!(
        !request.sources.is_empty(),
        "at least one source is required"
    );
    validate_extra_args(&request.extra_args)?;
    let status = inspect(config)?;
    ensure!(
        status.ready,
        "SDK is not ready: {}",
        status
            .diagnostics
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    let sources = request
        .sources
        .iter()
        .map(|p| map_source(config, &request.addon, p))
        .collect::<Result<Vec<_>>>()?;
    let outputs = sources
        .iter()
        .map(|p| expected_output(config, &request.addon, p))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        outputs
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == outputs.len(),
        "sources have conflicting compiled output paths"
    );
    let source_real = sources
        .iter()
        .map(fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    let root_real = fs::canonicalize(&config.root)?;
    let output_root = root_real
        .join("game/citadel_addons")
        .join(request.addon.to_lowercase());
    for output in &outputs {
        ensure!(
            resolved_destination(output)?.starts_with(&output_root),
            "output escapes stage addon: {}",
            output.display()
        );
        ensure!(
            !source_real.contains(&resolved_destination(output)?),
            "output conflicts with source"
        );
        ensure!(
            !fs::symlink_metadata(output).is_ok_and(|m| !m.is_file()),
            "output is not a regular file: {}",
            output.display()
        );
    }
    if status.layout == SdkLayout::Csdk13 {
        for source in &sources {
            check_csdk13_cloth_proxy_names(source)?;
        }
    }
    Ok(PreparedCompile {
        status,
        sources,
        outputs,
    })
}

fn check_csdk13_cloth_proxy_names(source: &Path) -> Result<()> {
    if !source
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vmdl"))
    {
        return Ok(());
    }
    let Ok(text) = fs::read_to_string(source) else {
        return Ok(());
    };
    let needle = "\"ClothProxyMeshFile\"";
    let mut offset = 0;
    while let Some(pos) = text[offset..].find(needle) {
        let abs = offset + pos;
        let open = text[..abs].rfind('{');
        let close = text[abs..].find('}').map(|rel| abs + rel);
        if let (Some(open), Some(close)) = (open, close) {
            let block = &text[open..=close];
            let has_class = block
                .split("_class")
                .nth(1)
                .is_some_and(|rest| rest.trim_start().starts_with('='));
            if has_class && !block_has_non_empty_name(block) {
                bail!(
                    "CSDK13 resourcecompiler.dll crashes on ClothProxyMeshFile without a non-empty 'name' field in {}; add name = \"...\" to ClothProxyMeshFile",
                    source.display()
                );
            }
        }
        offset = abs + needle.len();
    }
    Ok(())
}

fn block_has_non_empty_name(block: &str) -> bool {
    let mut rest = block;
    while let Some(pos) = rest.find("name") {
        let before_ok = pos == 0
            || !rest[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = &rest[pos + 4..];
        if before_ok {
            let trimmed = after.trim_start();
            if let Some(val) = trimmed.strip_prefix('=') {
                let val = val.trim_start();
                if let Some(inner) = val.strip_prefix('"') {
                    if let Some(end) = inner.find('"') {
                        if !inner[..end].is_empty() {
                            return true;
                        }
                    }
                }
            }
        }
        rest = after;
    }
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReport {
    pub stage: PathBuf,
    pub retail_game_dir: PathBuf,
    pub linked: Vec<PathBuf>,
    pub pruned: Vec<PathBuf>,
    pub preserved: usize,
    pub asset_info_enabled: bool,
    pub status: SdkStatus,
}

pub fn sync(config: &SdkConfig) -> Result<SyncReport> {
    sync_resolved(&config.resolve()?)
}

fn is_sync_vpk(name: &str) -> bool {
    (name.starts_with("pak01_") || name.starts_with("shaders_"))
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vpk"))
}

fn sync_vpk_subdir(
    stage_dir: &Path,
    retail_dir: &Path,
    linked: &mut Vec<PathBuf>,
    pruned: &mut Vec<PathBuf>,
    preserved: &mut usize,
) -> Result<()> {
    let mut existing = fs::read_dir(stage_dir)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    existing.sort();
    for path in existing {
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_sync_vpk)
            && fs::symlink_metadata(&path)?.file_type().is_symlink()
            && !path.is_file()
        {
            fs::remove_file(&path)?;
            pruned.push(path);
        }
    }
    let mut sources = fs::read_dir(retail_dir)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_sync_vpk)
        })
        .collect::<Vec<_>>();
    sources.sort();
    for source in sources {
        let name = source.file_name().context("retail vpk filename")?;
        let dest = stage_dir.join(name);
        if let Ok(meta) = fs::symlink_metadata(&dest) {
            if meta.file_type().is_symlink() {
                ensure!(
                    fs::canonicalize(&dest)? == fs::canonicalize(&source)?,
                    "conflicting asset symlink: {}",
                    dest.display()
                );
            } else {
                *preserved += 1;
            }
            continue;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&source, &dest)
            .with_context(|| format!("symlink {} -> {}", dest.display(), source.display()))?;
        #[cfg(not(unix))]
        bail!("sdk sync symlinking is only supported on Unix");
        linked.push(dest);
    }
    Ok(())
}

pub fn sync_resolved(config: &ResolvedSdkConfig) -> Result<SyncReport> {
    let stamp_exists = config.root.join(".stage-stamp").exists();
    let (layout, _) = detect_layout(&config.root, stamp_exists);
    match layout {
        SdkLayout::Csdk13 => {}
        SdkLayout::Native => {
            bail!("native SDK stages are synced via tools/csdk-native/stage.sh, not sdk sync")
        }
        other => bail!("sdk sync only supports CSDK13 stages (detected {other:?})"),
    }
    let stage = fs::canonicalize(&config.root)
        .with_context(|| format!("CSDK13 stage missing: {}", config.root.display()))?;
    let retail = fs::canonicalize(&config.retail_game_dir).with_context(|| {
        format!(
            "retail Deadlock game directory missing: {}",
            config.retail_game_dir.display()
        )
    })?;
    ensure!(
        stage != retail && !stage.starts_with(&retail) && !retail.starts_with(&stage),
        "stage and retail game directories must be separate"
    );
    ensure!(
        !fs::symlink_metadata(stage.join("game"))?
            .file_type()
            .is_symlink(),
        "stage game directory must not be a symlink"
    );
    let original = stage.join("game/citadel/readonly_tools_asset_info.binOFF");
    let enabled = stage.join("game/citadel/readonly_tools_asset_info.bin");
    ensure!(
        fs::symlink_metadata(&original).is_ok_and(|m| m.is_file()),
        "stage lacks original readonly_tools_asset_info.binOFF"
    );
    let asset_info_enabled = if let Ok(meta) = fs::symlink_metadata(&enabled) {
        ensure!(
            meta.is_file(),
            "enabled readonly_tools_asset_info.bin must be a regular file, not a symlink"
        );
        ensure!(
            fs::read(&enabled)? == fs::read(&original)?,
            "enabled readonly_tools_asset_info.bin differs from readonly_tools_asset_info.binOFF"
        );
        false
    } else {
        fs::copy(&original, &enabled)?;
        true
    };
    let mut linked = Vec::new();
    let mut pruned = Vec::new();
    let mut preserved = 0usize;
    for subdir in ["citadel", "core"] {
        let stage_dir = stage.join("game").join(subdir);
        let retail_dir = retail.join(subdir);
        ensure!(
            fs::symlink_metadata(&stage_dir).is_ok_and(|m| m.is_dir()) && retail_dir.is_dir(),
            "missing or symlinked stage game/{subdir}, or missing retail {subdir}"
        );
        sync_vpk_subdir(
            &stage_dir,
            &retail_dir,
            &mut linked,
            &mut pruned,
            &mut preserved,
        )?;
    }
    let status = inspect(config)?;
    Ok(SyncReport {
        stage,
        retail_game_dir: retail,
        linked,
        pruned,
        preserved,
        asset_info_enabled,
        status,
    })
}

fn lock_compat_prefix(compat_data_path: &Path) -> Result<fs::File> {
    fs::create_dir_all(compat_data_path)?;
    let lock_path = compat_data_path.join(".vpkmerge-rc.lock");
    ensure!(
        !fs::symlink_metadata(&lock_path).is_ok_and(|m| m.file_type().is_symlink()),
        "prefix lock path must not be a symlink: {}",
        lock_path.display()
    );
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open prefix lock {}", lock_path.display()))?;
    file.lock()
        .with_context(|| format!("acquire exclusive prefix lock {}", lock_path.display()))?;
    Ok(file)
}

pub fn compile_resolved(
    config: &ResolvedSdkConfig,
    request: &CompileRequest,
) -> Result<CompileReport> {
    let PreparedCompile {
        status,
        sources,
        outputs,
    } = prepare_compile(config, request)?;
    let compiler = status.compiler.as_ref().context("compiler missing")?;
    let log_path = config.log_path.clone().unwrap_or_else(|| {
        config.root.join("game/citadel/logs").join(format!(
            "rc_{}_{}.log",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    });
    validate_log(&log_path, &sources, &outputs, compiler)?;
    let lines = sources
        .iter()
        .map(|p| wine_path(p).map(|p| format!("{p}\r\n")))
        .collect::<Result<String>>()?;
    let exe = wine_path(compiler)?;
    let wine_log = wine_path(&log_path)?;
    let _prefix_lock = lock_compat_prefix(&config.compat_data_path)?;
    let before = outputs.iter().map(|p| file_stat(p)).collect::<Vec<_>>();
    let log_dir = log_path.parent().context("log parent")?;
    fs::create_dir_all(log_dir)?;
    if log_path.exists() {
        fs::remove_file(&log_path)?;
    }
    let mut filelist = tempfile::Builder::new()
        .prefix("rc_sources_")
        .suffix(".txt")
        .tempfile_in(log_dir)?;
    filelist.write_all(lines.as_bytes())?;
    let filelist_path = filelist.path().to_path_buf();
    let wine_list = wine_path(&filelist_path)?;
    if request.clean {
        for output in &outputs {
            if output.exists() {
                fs::remove_file(output)?;
            }
        }
    }
    let output = launch(config, request, compiler, &exe, &wine_log, &wine_list)?;
    let log_bytes = fs::read(&log_path).unwrap_or_default();
    let text = String::from_utf8_lossy(&log_bytes);
    let summary = parse_summary(&text);
    let mut diagnostics = compile_diagnostics(&status, &output, &text);
    let compiled_paths = outputs
        .iter()
        .zip(&before)
        .filter(|(path, old)| {
            path.is_file() && (request.clean || file_stat(path).as_ref() != old.as_ref())
        })
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    let exit_code = if summary.is_none() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "resourcecompiler produced no summary in this run's log",
        ));
        2
    } else if !output.status.success() || summary.is_some_and(|s| s.failed != 0) {
        1
    } else if compiled_paths.len() != outputs.len() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "successful summary without fresh expected outputs",
        ));
        1
    } else {
        0
    };
    let (_, filelist_path) = filelist.keep().context("retain compiler filelist")?;
    Ok(CompileReport {
        status,
        log_path,
        filelist_path,
        summary,
        process: ProcessStatus {
            success: output.status.success(),
            code: output.status.code(),
        },
        compiled_paths,
        diagnostics,
        exit_code,
    })
}

fn compile_diagnostics(
    status: &SdkStatus,
    output: &std::process::Output,
    text: &str,
) -> Vec<Diagnostic> {
    let mut diagnostics = status.diagnostics.clone();
    for line in text.lines().filter(|line| {
        (line.contains("ERROR") || line.contains("Failed to"))
            && !line.contains("Failed loading resource")
            && !line.contains("Look for \"")
    }) {
        diagnostics.push(diagnostic(DiagnosticLevel::Error, line));
    }
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        if !text.trim().is_empty() {
            diagnostics.push(diagnostic(DiagnosticLevel::Warning, text.trim()));
        }
    }
    if !output.status.success() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            format!("resourcecompiler process failed: {}", output.status),
        ));
    }
    diagnostics
}

fn launch(
    config: &ResolvedSdkConfig,
    request: &CompileRequest,
    compiler: &Path,
    exe: &str,
    wine_log: &str,
    wine_list: &str,
) -> Result<std::process::Output> {
    Command::new(&config.proton)
        .current_dir(compiler.parent().context("compiler parent")?)
        .env("STEAM_COMPAT_DATA_PATH", &config.compat_data_path)
        .env("RC_COMPAT_DATA_PATH", &config.compat_data_path)
        .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &config.steam_root)
        .env("SteamAppId", "1422450")
        .env("SteamGameId", "1422450")
        .env("VPROJECT", "1")
        .env(
            "WINEDEBUG",
            std::env::var("WINEDEBUG")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "err+module,fixme-all".into()),
        )
        .args([
            "run",
            exe,
            "-game",
            "citadel",
            "-addon",
            &request.addon,
            "-fshallow",
            "-nop4",
            "-v",
            "-consoleapp",
            "-con_logfile",
            wine_log,
            "-toconsole",
            "-danger_mode_ignore_schema_mismatches",
        ])
        .args(&request.extra_args)
        .args(["-filelist", wine_list])
        .stdin(Stdio::null())
        .output()
        .context("launch resourcecompiler through Proton")
}

fn validate_log(
    log: &Path,
    sources: &[PathBuf],
    outputs: &[PathBuf],
    compiler: &Path,
) -> Result<()> {
    ensure!(
        log.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("log"))
            && !log
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("console.log")),
        "RC log must be a .log file other than console.log"
    );
    ensure!(
        !fs::symlink_metadata(log).is_ok_and(|m| m.file_type().is_symlink() || !m.is_file()),
        "RC log is not a regular file"
    );
    let resolved = resolved_destination(log)?;
    for path in sources
        .iter()
        .chain(outputs)
        .chain(std::iter::once(&compiler.to_path_buf()))
    {
        if resolved == resolved_destination(path)? {
            bail!("RC log conflicts with source, output or compiler");
        }
    }
    Ok(())
}

#[must_use]
pub fn parse_summary(text: &str) -> Option<CompileSummary> {
    let mut result = None;
    for line in text.lines() {
        let words = line.split_whitespace().collect::<Vec<_>>();
        for words in words.windows(4) {
            if words[1] == "compiled," && words[3].trim_end_matches(',') == "failed" {
                if let (Ok(compiled), Ok(failed)) = (words[0].parse(), words[2].parse()) {
                    result = Some(CompileSummary { compiled, failed });
                }
            }
        }
    }
    result
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildRequest {
    pub source_dir: PathBuf,
    /// Relative entry points. An empty list discovers known resource sources.
    pub sources: Vec<PathBuf>,
    pub out: PathBuf,
    pub addon: Option<String>,
    pub keep_addon: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildReport {
    pub vpk: PathBuf,
    /// Includes compiled dependencies generated alongside the requested sources.
    pub compiled_count: usize,
    pub packed_files: Vec<String>,
    pub compile_report: CompileReport,
    pub addon_kept: bool,
    pub addon_name: String,
}

fn is_resource_source(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "vmdl"
                | "vmat"
                | "vtex"
                | "vpcf"
                | "wav"
                | "mp3"
                | "vsnd"
                | "vsndevts"
                | "vmix"
                | "xml"
                | "css"
                | "vxml"
                | "vcss"
                | "vjs"
                | "vts"
                | "vsvg"
                | "vdata"
                | "vpost"
                | "vfx"
                | "vanim"
                | "vanmgrph"
                | "vagrp"
                | "vphys"
                | "vmesh"
                | "vcompmat"
                | "vsmart"
        )
    )
}

// Never follow links out of the source tree or into stale compiler outputs.
fn visit_files(dir: &Path, visit: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            visit_files(&path, visit)?;
        } else {
            ensure!(kind.is_file(), "not a regular file: {}", path.display());
            visit(&path)?;
        }
    }
    Ok(())
}

fn fresh_addon(parent: &Path, name: &str, keep: bool) -> Result<tempfile::TempDir> {
    fs::create_dir_all(parent)?;
    // Exact name, exclusive creation. Only a newly created directory gets a guard.
    tempfile::Builder::new()
        .prefix(name)
        .rand_bytes(0)
        .disable_cleanup(keep)
        .tempdir_in(parent)
        .with_context(|| format!("create fresh addon {}", parent.join(name).display()))
}

fn validate_build_paths(
    config: &ResolvedSdkConfig,
    request: &BuildRequest,
    addon_name: &str,
) -> Result<PathBuf> {
    validate_addon(addon_name)?;
    let source = fs::canonicalize(&request.source_dir)
        .with_context(|| format!("resolve source directory {}", request.source_dir.display()))?;
    ensure!(source.is_dir(), "source must be a directory");
    let retail = resolved_destination(&config.retail_game_dir)?;
    ensure!(
        !source.starts_with(&retail) && !retail.starts_with(&source),
        "source tree overlaps retail game directory"
    );
    for path in &request.sources {
        ensure!(
            path.components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
                && !path.to_string_lossy().contains(['\\', ':'])
                && source.join(path).is_file(),
            "expected a relative source file: {}",
            path.display()
        );
    }
    let root = fs::canonicalize(&config.root)?;
    ensure!(
        request
            .out
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vpk")),
        "output must be a .vpk path"
    );
    let out = resolved_destination(&std::env::current_dir()?.join(&request.out))?;
    ensure!(
        !out.starts_with(&retail),
        "cannot pack into the retail game directory"
    );
    let game_name = addon_name.to_ascii_lowercase();
    for (subdir, name) in [
        ("content/citadel_addons", addon_name),
        ("game/citadel_addons", game_name.as_str()),
    ] {
        let dir = root.join(subdir).join(name);
        ensure!(
            resolved_destination(&dir)? == dir
                && !dir.starts_with(&retail)
                && !dir.starts_with(&source)
                && !out.starts_with(&dir),
            "unsafe addon destination: {}",
            dir.display()
        );
    }
    if let Some(log) = &config.log_path {
        let log = resolved_destination(log)?;
        ensure!(
            !log.starts_with(&source)
                && log != out
                && !log.starts_with(root.join("game/citadel_addons").join(&game_name)),
            "RC log conflicts with build inputs or outputs"
        );
    }
    Ok(source)
}

/// Compile a source tree in a fresh SDK addon and pack all generated `*_c` files.
/// The report retains compiler paths for diagnostics even when the addon is removed.
pub fn build_source_tree(config: &SdkConfig, request: &BuildRequest) -> Result<BuildReport> {
    build_resolved(&config.resolve()?, request)
}

pub fn build_resolved(config: &ResolvedSdkConfig, request: &BuildRequest) -> Result<BuildReport> {
    let addon_name = request.addon.clone().unwrap_or_else(|| {
        format!(
            "build_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )
    });
    let source = validate_build_paths(config, request, &addon_name)?;
    let content = fresh_addon(
        &config.root.join("content/citadel_addons"),
        &addon_name,
        request.keep_addon,
    )?;
    let game = fresh_addon(
        &config.root.join("game/citadel_addons"),
        &addon_name.to_ascii_lowercase(),
        request.keep_addon,
    )?;
    let mut sources = request
        .sources
        .iter()
        .map(|p| content.path().join(p))
        .collect::<Vec<_>>();
    visit_files(&source, &mut |path| {
        let dest = content.path().join(path.strip_prefix(&source)?);
        fs::create_dir_all(dest.parent().context("source parent")?)?;
        fs::copy(path, &dest).with_context(|| format!("stage {}", path.display()))?;
        if request.sources.is_empty() && is_resource_source(path) {
            sources.push(dest);
        }
        Ok(())
    })?;
    if request.sources.is_empty() {
        sources.sort();
    }
    ensure!(!sources.is_empty(), "no compilable sources found");
    let compile_report = compile_resolved(
        config,
        &CompileRequest {
            addon: addon_name.clone(),
            sources,
            ..CompileRequest::default()
        },
    )?;
    if !compile_report.success() {
        let mut message = format!(
            "resourcecompiler failed (exit {}, log: {})",
            compile_report.exit_code,
            compile_report.log_path.display()
        );
        for line in compile_report
            .diagnostics
            .iter()
            .flat_map(|d| d.message.lines())
        {
            if line.contains("Failed to find compiler for file") {
                message.push('\n');
                message.push_str(line);
            }
        }
        anyhow::bail!(message);
    }
    let packed_files = pack_compiled_assets(game.path(), &request.out)?;
    Ok(BuildReport {
        vpk: request.out.clone(),
        compiled_count: packed_files.len(),
        packed_files,
        compile_report,
        addon_kept: request.keep_addon,
        addon_name,
    })
}

fn pack_compiled_assets(game: &Path, out: &Path) -> Result<Vec<String>> {
    let mut packed_files = Vec::new();
    visit_files(game, &mut |path| {
        let relative = path
            .strip_prefix(game)?
            .to_str()
            .context("compiled path must be UTF-8")?;
        if relative.ends_with("_c") {
            packed_files.push(relative.to_owned());
        }
        Ok(())
    })?;
    ensure!(!packed_files.is_empty(), "no compiled assets to pack");
    packed_files.sort();
    let data = packed_files
        .iter()
        .map(|p| fs::read(game.join(p)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let files = packed_files
        .iter()
        .zip(&data)
        .map(|(p, bytes)| (p.as_str(), bytes.as_slice()))
        .collect::<Vec<_>>();
    crate::pack(&files, out)?;
    Ok(packed_files)
}
