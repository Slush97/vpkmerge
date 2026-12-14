//! Editable KV3 text for compiled resources.
//!
//! A resource whose `DATA` block is binary KV3 decompiles to the KV3 text
//! resourcecompiler takes as input. For formats whose source is that same KV3
//! tree (particles, soundevents), the text is the editable source: compiling it
//! reproduces the original `DATA` and `RERL`. The text keeps value flags
//! (`resource:"..."`) and the original format GUID, which is what
//! resourcecompiler keys on; the header's format name is cosmetic.

use anyhow::{Context, Result};

/// Decompile a compiled KV3 resource to KV3 text, naming the format
/// `format_name` in the header.
///
/// # Errors
/// Fails when the container does not parse or its `DATA` block is not KV3.
pub fn decompile(file_bytes: &[u8], format_name: &str) -> Result<String> {
    let data = morphic::kv3_resource_data_block(file_bytes).context("reading the DATA block")?;
    let doc = morphic::kv3::decode_lossless(&data).context("decoding DATA as binary KV3")?;
    Ok(morphic::kv3::text::write(
        &doc.root,
        doc.format,
        format_name,
    ))
}

/// The header format name for a compiled entry path: its extension without the
/// compiled `_c` suffix (`particles/x.vpcf_c` -> `vpcf`).
#[must_use]
pub fn format_name_for(path: &str) -> &str {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = file.rsplit_once('.').map_or(file, |(_, e)| e);
    ext.strip_suffix("_c").unwrap_or(ext)
}

#[cfg(test)]
mod tests {
    use super::format_name_for;

    #[test]
    fn format_name_drops_the_compiled_suffix() {
        assert_eq!(format_name_for("particles/a/b.vpcf_c"), "vpcf");
        assert_eq!(format_name_for(r"C:\x\y.vsndevts_c"), "vsndevts");
        assert_eq!(format_name_for("x.vpcf"), "vpcf");
    }
}
