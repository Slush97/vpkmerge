use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::{
    compile_resolved,
    preflight::{resolved_destination, resource_extension, validate_addon},
    CompileReport, CompileRequest, ResolvedSdkConfig, SdkConfig,
};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildRequest {
    pub source_dir: PathBuf,
    /// Relative entry points. An empty list discovers known resource sources.
    pub sources: Vec<PathBuf>,
    pub out: PathBuf,
    pub addon: Option<String>,
    pub keep_addon: bool,
    /// Save the compiler report even when compilation reports failure.
    #[serde(default)]
    pub report_path: Option<PathBuf>,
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
            .as_deref()
            .map(resource_extension),
        Some(
            "vmdl"
                | "vmat"
                | "vtex"
                | "vpcf"
                | "vsnd"
                | "vsndevts"
                | "vmix"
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
        if kind.is_symlink() {
            anyhow::bail!("symlink in file tree: {}", path.display());
        } else if kind.is_dir() {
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

fn reject_map(path: &Path) -> Result<()> {
    ensure!(!path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("vmap")),
        "{}: .vmap compiles to a standalone map .vpk archive. Use 'vpkmerge sdk rc' instead of packing it inside another VPK with 'sdk build'", path.display());
    Ok(())
}

struct BuildPaths {
    source: PathBuf,
    files: Vec<PathBuf>,
    report: Option<PathBuf>,
    expected_game: PathBuf,
}

fn validate_source(request: &BuildRequest, retail: &Path) -> Result<PathBuf> {
    let source = fs::canonicalize(&request.source_dir)
        .with_context(|| format!("resolve source directory {}", request.source_dir.display()))?;
    ensure!(source.is_dir(), "source must be a directory");
    ensure!(
        !source.starts_with(retail) && !retail.starts_with(&source),
        "source tree overlaps retail game directory"
    );
    for path in &request.sources {
        reject_map(path)?;
        ensure!(
            path.components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
                && !path.to_string_lossy().contains(['\\', ':'])
                && source.join(path).is_file(),
            "expected a relative source file: {}",
            path.display()
        );
    }
    Ok(source)
}

fn validate_build_paths(
    config: &ResolvedSdkConfig,
    request: &BuildRequest,
    addon_name: &str,
) -> Result<BuildPaths> {
    validate_addon(addon_name)?;
    let retail = resolved_destination(&config.retail_game_dir)?;
    let source = validate_source(request, &retail)?;
    let root = fs::canonicalize(&config.root)?;
    ensure!(
        request
            .out
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vpk")),
        "output must be a .vpk path"
    );
    ensure!(
        !fs::symlink_metadata(&request.out).is_ok_and(|m| !m.is_file()),
        "VPK output must be a regular file"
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
    let log = config
        .log_path
        .as_deref()
        .map(resolved_destination)
        .transpose()?;
    if let Some(log) = &log {
        ensure!(
            !log.starts_with(&source)
                && log != &out
                && !log.starts_with(root.join("game/citadel_addons").join(&game_name)),
            "RC log conflicts with build inputs or outputs"
        );
    }
    let report = request
        .report_path
        .as_ref()
        .map(|path| {
            let path = std::env::current_dir()?.join(path);
            ensure!(
                !fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()),
                "report must be a regular file"
            );
            let report = resolved_destination(&path)?;
            for protected in [
                config.proton.clone(),
                root.join("game/bin/win64/resourcecompiler.exe"),
                root.join("game/bin_tools/win64/resourcecompiler.exe"),
                config.compat_data_path.join(".vpkmerge-rc.lock"),
            ] {
                ensure!(
                    report != resolved_destination(&protected)?,
                    "report path conflicts with {}",
                    protected.display()
                );
            }
            ensure!(
                !report.starts_with(&source)
                    && !report.starts_with(&retail)
                    && !report.starts_with(root.join("content/citadel_addons"))
                    && !report.starts_with(root.join("game/citadel_addons"))
                    && report != out
                    && Some(&report) != log.as_ref(),
                "report path conflicts with build inputs or outputs"
            );
            Ok::<_, anyhow::Error>(report)
        })
        .transpose()?;
    let mut files = Vec::new();
    visit_files(&source, &mut |path| {
        if request.sources.is_empty() {
            reject_map(path)?;
        }
        files.push(path.strip_prefix(&source)?.to_owned());
        Ok(())
    })?;
    let expected_game = root.join("game/citadel_addons").join(&game_name);
    Ok(BuildPaths {
        source,
        files,
        report,
        expected_game,
    })
}

// Replace the directory entry atomically, without truncating a hard-linked file.
fn write_report(path: &Path, report: &CompileReport) -> Result<()> {
    use std::io::Write;
    let parent = path.parent().context("report parent")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&serde_json::to_vec_pretty(report)?)?;
    temp.persist(path)?;
    Ok(())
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
    let BuildPaths {
        source,
        files,
        report,
        expected_game,
    } = validate_build_paths(config, request, &addon_name)?;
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
    for relative in files {
        let path = source.join(&relative);
        let dest = content.path().join(relative);
        fs::create_dir_all(dest.parent().context("source parent")?)?;
        fs::copy(&path, &dest).with_context(|| format!("stage {}", path.display()))?;
        if request.sources.is_empty() && is_resource_source(&path) {
            sources.push(dest);
        }
    }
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
    if let Some(path) = report {
        write_report(&path, &compile_report)
            .with_context(|| format!("write compile report {}", path.display()))?;
    }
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
    let packed_files = pack_compiled_assets(game.path(), &expected_game, &request.out)?;
    Ok(BuildReport {
        vpk: request.out.clone(),
        compiled_count: packed_files.len(),
        packed_files,
        compile_report,
        addon_kept: request.keep_addon,
        addon_name,
    })
}

fn pack_compiled_assets(game: &Path, expected_game: &Path, out: &Path) -> Result<Vec<String>> {
    ensure!(
        fs::symlink_metadata(game)?.file_type().is_dir()
            && fs::canonicalize(game)? == expected_game,
        "symlink output addon root: {}",
        game.display()
    );
    let mut packed_files = Vec::new();
    visit_files(game, &mut |path| {
        let relative = path
            .strip_prefix(game)?
            .to_str()
            .context("compiled path must be UTF-8")?;
        ensure!(
            !relative.contains(['\\', ':', '\n', '\r']),
            "unsafe source filename: {relative}"
        );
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
    let parent = out.parent().context("VPK output parent")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::Builder::new()
        .prefix(".vpkmerge_tmp_")
        .suffix(".vpk")
        .tempfile_in(parent)?;
    crate::pack(&files, temp.path())?;
    temp.persist(out)
        .with_context(|| format!("saving {}", out.display()))?;
    Ok(packed_files)
}
