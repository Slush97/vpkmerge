use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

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
                    Some('r') => out.push('\r'),
                    Some(other) => bail!("unknown escape \\{other} in sdk.toml string"),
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
    let mut keys = std::collections::BTreeSet::new();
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
            ensure!(
                !parsed.cohorts.contains_key(name),
                "duplicate sdk.toml section [{section}] on line {}",
                idx + 1
            );
            parsed.cohorts.entry(name.to_owned()).or_default();
            keys.clear();
            current = Some(name.to_owned());
            continue;
        }
        let (key, val) = line
            .split_once('=')
            .with_context(|| format!("expected key = value in sdk.toml on line {}", idx + 1))?;
        let key = key.trim();
        ensure!(
            keys.insert(key),
            "duplicate sdk.toml key '{key}' on line {}",
            idx + 1
        );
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

pub(super) fn absolute(path: &Path) -> Result<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_duplicate_keys_and_sections() {
        for text in [
            "root='a'\nroot='b'",
            "default='a'\ndefault='b'",
            "[cohorts.a]\nroot='a'\nroot='b'",
            "[cohorts.a]\n[cohorts.b]\n[cohorts.a]",
        ] {
            assert!(parse_sdk_toml(text, None).is_err(), "{text}");
        }
        parse_sdk_toml(
            "root='a'\n[cohorts.a]\nroot='b'\n[cohorts.b]\nroot='c'",
            None,
        )
        .unwrap();
    }

    #[test]
    fn double_quoted_escapes_are_strict() {
        assert!(parse_sdk_toml(r#"root = "bad\q""#, None).is_err());
        assert_eq!(parse_toml_string(r#""\\\"\n\t\r""#).unwrap(), "\\\"\n\t\r");
    }
}
