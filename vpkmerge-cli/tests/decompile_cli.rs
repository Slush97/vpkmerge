use std::process::Command;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../morphic/fixtures/kv3/gigawatt.vsndevts_c"
);

fn vpkmerge() -> Command {
    Command::new(env!("CARGO_BIN_EXE_vpkmerge"))
}

#[test]
fn decompile_prints_kv3_text_for_a_file() {
    let out = vpkmerge()
        .args(["decompile", "--file", FIXTURE])
        .output()
        .expect("runs vpkmerge");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf-8");
    assert!(text.starts_with(
        "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} format:vsndevts:version{"
    ));
    assert!(text.contains("vsnd_files"), "{text}");
    assert!(text.ends_with("}\n"));
}

#[test]
fn decompile_writes_out_and_rejects_non_kv3() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("gigawatt.vsndevts");
    let status = vpkmerge()
        .args(["decompile", "--file", FIXTURE, "--out"])
        .arg(&out)
        .status()?;
    assert!(status.success());
    assert!(std::fs::read_to_string(&out)?.contains("format:vsndevts:"));

    let junk = dir.path().join("junk.vpcf_c");
    std::fs::write(&junk, b"not a resource")?;
    let failed = vpkmerge()
        .args(["decompile", "--file"])
        .arg(&junk)
        .output()?;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("decompiling"));
    Ok(())
}
