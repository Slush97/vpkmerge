#[cfg(unix)]
use super::{inspect, inspect::detect_layout, SdkLayout};
use super::{ResolvedSdkConfig, SdkConfig, SdkStatus};
use anyhow::{bail, Result};
#[cfg(unix)]
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[cfg(unix)]
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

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

#[cfg(unix)]
fn is_sync_vpk(name: &str) -> bool {
    (name.starts_with("pak01_") || name.starts_with("shaders_"))
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vpk"))
}

#[cfg(unix)]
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
        std::os::unix::fs::symlink(&source, &dest)
            .with_context(|| format!("symlink {} -> {}", dest.display(), source.display()))?;
        linked.push(dest);
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn sync_resolved(_: &ResolvedSdkConfig) -> Result<SyncReport> {
    bail!("sdk sync symlinking is only supported on Unix")
}

#[cfg(unix)]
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
        fs::symlink_metadata(stage.join("game"))?.is_dir(),
        "stage game directory must not be a symlink"
    );
    let dirs =
        ["citadel", "core"].map(|subdir| (stage.join("game").join(subdir), retail.join(subdir)));
    for (stage_dir, retail_dir) in &dirs {
        ensure!(
            fs::symlink_metadata(stage_dir).is_ok_and(|m| m.is_dir()) && retail_dir.is_dir(),
            "missing or symlinked stage {}, or missing retail {}",
            stage_dir.display(),
            retail_dir.display()
        );
    }
    let original = stage.join("game/citadel/readonly_tools_asset_info.binOFF");
    let enabled = stage.join("game/citadel/readonly_tools_asset_info.bin");
    ensure!(
        fs::symlink_metadata(&original).is_ok_and(|m| m.is_file()),
        "stage lacks original readonly_tools_asset_info.binOFF"
    );
    let asset_info_enabled = match fs::symlink_metadata(&enabled) {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "enabled readonly_tools_asset_info.bin must be a regular file, not a symlink"
            );
            ensure!(
                fs::read(&enabled)? == fs::read(&original)?,
                "enabled readonly_tools_asset_info.bin differs from readonly_tools_asset_info.binOFF"
            );
            false
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let bytes = fs::read(&original)?;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&enabled)?
                .write_all(&bytes)?;
            true
        }
        Err(err) => return Err(err.into()),
    };
    let mut linked = Vec::new();
    let mut pruned = Vec::new();
    let mut preserved = 0usize;
    for (stage_dir, retail_dir) in dirs {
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
