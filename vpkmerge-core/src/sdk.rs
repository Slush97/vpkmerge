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
        let steam_root = self
            .steam_root
            .clone()
            .or_else(|| value("STEAM_ROOT"))
            .or_else(|| home.as_ref().map(|p| p.join(".local/share/Steam")))
            .context("set STEAM_ROOT or provide a home directory")?;
        let proton = self
            .proton
            .clone()
            .or_else(|| value("PROTON"))
            .unwrap_or_else(|| steam_root.join("steamapps/common/Proton - Experimental/proton"));
        let retail = self
            .retail_game_dir
            .clone()
            .or_else(|| value("DEADLOCK_GAME_DIR"))
            .unwrap_or_else(|| {
                PathBuf::from("/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game")
            });
        Ok(ResolvedSdkConfig {
            root: absolute(
                &self
                    .root
                    .clone()
                    .or_else(|| value("CSDK_ROOT"))
                    .or_else(|| value("CSDK_NATIVE_ROOT"))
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
                .unwrap_or_else(|| env("CSDK_SKIP_STAMP_CHECK").is_some_and(|v| v == "1")),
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

pub fn inspect(config: &ResolvedSdkConfig) -> Result<SdkStatus> {
    let native = config.root.join("game/bin/win64/resourcecompiler.exe");
    let legacy = config
        .root
        .join("game/bin_tools/win64/resourcecompiler.exe");
    let (layout, compiler) = if native.is_file() {
        (SdkLayout::Native, Some(native))
    } else if legacy.is_file() {
        (SdkLayout::Csdk12, Some(legacy))
    } else if config.root.exists() {
        (SdkLayout::Unknown, None)
    } else {
        (SdkLayout::Missing, None)
    };
    let stamp = read_stamp(&config.root.join(".stage-stamp"));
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
            "resourcecompiler.exe missing in both supported SDK layouts",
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
        profile: if layout == SdkLayout::Csdk12 {
            Some("legacy".into())
        } else {
            stamp
                .as_ref()
                .and_then(|s| s.profile.clone())
                .or_else(|| (layout == SdkLayout::Native).then(|| "retail".into()))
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
    let relative = relative
        .strip_suffix(".vmap")
        .map_or_else(|| format!("{relative}_c"), |stem| format!("{stem}.vpk"));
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

fn prepare_compile(
    config: &ResolvedSdkConfig,
    request: &CompileRequest,
) -> Result<PreparedCompile> {
    ensure!(
        !request.addon.is_empty()
            && request.addon != "."
            && request.addon != ".."
            && request
                .addon
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')),
        "addon must contain only ASCII letters, digits, underscores, hyphens or dots, and cannot be . or .."
    );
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
    Ok(PreparedCompile {
        status,
        sources,
        outputs,
    })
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
    let before = outputs.iter().map(|p| file_stat(p)).collect::<Vec<_>>();
    fs::create_dir_all(&config.compat_data_path)?;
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
