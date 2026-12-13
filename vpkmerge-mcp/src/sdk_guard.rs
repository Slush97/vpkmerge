//! MCP requires output validation after Proton exits and before the SDK packs.
//! The SDK walks child entries without following links, but opens the root by
//! path and does not enforce MCP's filename rules. Interpose at launcher exit
//! so even a replaced addon root is rejected before the SDK reads its files.
use anyhow::{Context, Result};
use std::{fs, io::Write, path::Path};
use vpkmerge_core::sdk::{BuildReport, CompileReport, ResolvedSdkConfig};

#[cfg(unix)]
fn guard_launcher(config: &mut ResolvedSdkConfig, game: &Path) -> Result<tempfile::TempDir> {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
    let dir = tempfile::tempdir()?;
    let launcher = dir.path().join("launcher");
    // Keep paths out of shell syntax, including quotes and non-UTF8 bytes.
    let paths = [
        config.proton.as_os_str().as_bytes(),
        game.as_os_str().as_bytes(),
    ];
    fs::write(
        launcher.with_extension("paths"),
        [paths[0], b"\0", paths[1], b"\0"].concat(),
    )?;
    fs::write(&launcher, include_str!("sdk_guard.sh"))?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
    config.proton = launcher;
    Ok(dir)
}

#[cfg(not(unix))]
fn guard_launcher(_: &mut ResolvedSdkConfig, _: &Path) -> Result<tempfile::TempDir> {
    anyhow::bail!("MCP compiler output checks require a Unix Proton launcher")
}

pub(super) fn with_output_checks(
    config: &ResolvedSdkConfig,
    game: &Path,
    path: &Path,
    build: impl FnOnce(&ResolvedSdkConfig) -> Result<BuildReport>,
) -> Result<BuildReport> {
    let mut guarded = config.clone();
    let _guard = guard_launcher(&mut guarded, game)?;
    let mut result = build(&guarded);
    // A failed launcher may never open its log. A timeout also bypasses
    // CompileReport creation. Preserve the error without replacing SDK output.
    if let Err(error) = &result {
        let log = config
            .log_path
            .as_deref()
            .context("missing compiler log path")?;
        if let Ok(mut file) = fs::File::create_new(log) {
            writeln!(file, "{error:#}")?;
        }
        if let Ok(file) = fs::File::create_new(path) {
            serde_json::to_writer_pretty(
                file,
                &serde_json::json!({"error": format!("{error:#}")}),
            )?;
            return result;
        }
    }
    // Restore the configured launcher in both the wire and retained reports.
    // The SDK returns only an error for a failed compilation.
    let mut retained;
    let report = match &mut result {
        Ok(build) => &mut build.compile_report,
        Err(_) if fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) => {
            retained = serde_json::from_slice::<CompileReport>(&fs::read(path)?)?;
            &mut retained
        }
        Err(_) => return result,
    };
    report.status.config.proton.clone_from(&config.proton);
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("report parent")?)?;
    serde_json::to_writer_pretty(&mut temp, report)?;
    temp.persist(path)?;
    if !report.success() {
        let message = format!(
            "compile failed; log: {}; report: {}; diagnostics: {}",
            report.log_path.display(),
            path.display(),
            serde_json::to_string(report)?
        );
        return result.context(message);
    }
    result
}
