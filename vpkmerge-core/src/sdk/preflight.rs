use super::{config::absolute, inspect, CompileRequest, ResolvedSdkConfig, SdkLayout, SdkStatus};
use anyhow::{ensure, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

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

pub(super) fn wine_path(path: &Path) -> Result<String> {
    let text = path.to_str().context("SDK paths must be UTF-8")?;
    ensure!(
        !text.contains(['\r', '\n', '\0', '\\', '"']),
        "unsupported character in SDK path: {}",
        path.display()
    );
    Ok(format!("Z:{}", text.replace('/', "\\")))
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
        Some((_, "png" | "psd" | "tga" | "jpg" | "jpeg"))
            if relative.starts_with("panorama/images/") =>
        {
            anyhow::bail!(
                "cannot compile {relative} directly: list it in a panorama_image_list manifest and compile panorama/image_compiler.vdata instead"
            )
        }
        Some((stem, ext)) => format!("{stem}.{}_c", resource_extension(ext)),
        None => format!("{relative}_c"),
    };
    Ok(config
        .root
        .join("game/citadel_addons")
        .join(addon.to_lowercase())
        .join(relative))
}

pub(super) fn resolved_destination(path: &Path) -> Result<PathBuf> {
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

pub(super) struct PreparedCompile {
    pub(super) status: SdkStatus,
    pub(super) sources: Vec<PathBuf>,
    pub(super) outputs: Vec<PathBuf>,
}

pub(super) fn validate_addon(addon: &str) -> Result<()> {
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

pub(super) fn prepare_compile(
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
    ensure!(cloth_proxies_named(&text),
        "CSDK13 resourcecompiler.dll crashes on ClothProxyMeshFile without a non-empty 'name' field in {}; add name = \"...\" to ClothProxyMeshFile",
        source.display());
    Ok(())
}

pub(super) fn resource_extension(ext: &str) -> &str {
    match ext {
        "wav" | "mp3" => "vsnd",
        "css" => "vcss",
        "xml" => "vxml",
        other => other,
    }
}

// Keep separate state per object so fields can appear in either order, even
// with nested objects between them. Skip quoted text and comments as units.
fn cloth_proxies_named(mut rest: &str) -> bool {
    #[derive(Default)]
    struct Block {
        proxy: bool,
        named: bool,
    }
    let mut stack = Vec::new();
    while let Some(c) = rest.chars().next() {
        let token = rest;
        rest = &rest[c.len_utf8()..];
        match c {
            '{' => stack.push(Block::default()),
            '}' => {
                if stack.pop().is_some_and(|b| b.proxy && !b.named) {
                    return false;
                }
            }
            '/' if rest.starts_with('/') => {
                rest = rest.split_once('\n').map_or("", |(_, tail)| tail);
            }
            '/' if rest.starts_with('*') => {
                rest = rest[1..].split_once("*/").map_or("", |(_, tail)| tail);
            }
            '"' => {
                quoted_value(&mut rest);
            }
            '_' | 'a'..='z' | 'A'..='Z' | '0'..='9' => {
                let end = rest
                    .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .unwrap_or(rest.len());
                let key = &token[..=end];
                rest = &rest[end..];
                let Some(block) = stack.last_mut() else {
                    continue;
                };
                let Some(value) = rest
                    .trim_start()
                    .strip_prefix('=')
                    .and_then(|v| v.trim_start().strip_prefix('"'))
                else {
                    continue;
                };
                rest = value;
                let Some(value) = quoted_value(&mut rest) else {
                    continue;
                };
                match key {
                    "_class" => block.proxy = value == "ClothProxyMeshFile",
                    "name" => block.named = !value.trim().is_empty(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    true
}

fn quoted_value<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let mut chars = rest.char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '"' => {
                let value = &rest[..index];
                *rest = chars.as_str();
                return Some(value);
            }
            _ => {}
        }
    }
    *rest = "";
    None
}

#[cfg(test)]
mod tests {
    use super::cloth_proxies_named;

    #[test]
    fn nested_object_before_proxy_name_is_allowed() {
        assert!(cloth_proxies_named(
            r#"{ _class = "ClothProxyMeshFile" child = { text = "}\"{" } name = "skirt" }"#
        ));
    }

    #[test]
    fn nested_name_cannot_name_parent_proxy() {
        assert!(!cloth_proxies_named(
            r#"{ _class = "ClothProxyMeshFile" child = { name = "child" } }"#
        ));
    }
}
