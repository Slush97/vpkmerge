//! Live test for KV3 text decompile against the real pak: every `.vpcf_c`
//! decompiles to text that parses back to the same tree.
//!
//! Gated on `DEADLOCK_PAK` pointing at `citadel/pak01_dir.vpk`; CI skips.
//!
//! ```sh
//! DEADLOCK_PAK=~/.../Deadlock/game/citadel/pak01_dir.vpk \
//!   cargo test -p vpkmerge-core --test decompile_live -- --nocapture
//! ```

use morphic::kv3::text::{canonical, parse};
use morphic::kv3::{decode_lossless, Node, Val};

const DONOR: &str = "particles/abilities/bookworm/bookworm_ultimate_model.vpcf_c";

fn pak() -> Option<String> {
    let pak = std::env::var("DEADLOCK_PAK").ok();
    if pak.is_none() {
        eprintln!("DEADLOCK_PAK not set; skipping live decompile test");
    }
    pak
}

/// Node equality where NaN matches NaN (text has one NaN spelling).
fn same(a: &Node, b: &Node) -> bool {
    a.tag == b.tag
        && a.flag == b.flag
        && match (&a.val, &b.val) {
            (Val::F64(x), Val::F64(y)) => x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()),
            (Val::Array(x), Val::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
            }
            (Val::Object(x), Val::Object(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|((k, p), (l, q))| k == l && same(p, q))
            }
            (x, y) => x == y,
        }
}

#[test]
fn every_particle_round_trips_through_text() {
    let Some(pak) = pak() else { return };
    let vpk = valve_pak::open(&pak).expect("opens pak01");
    let entries: Vec<String> = vpk
        .file_paths()
        .filter(|p| p.ends_with(".vpcf_c"))
        .cloned()
        .collect();
    let mut bad = Vec::new();
    let mut bytes_of_text = 0usize;
    for entry in &entries {
        let bytes = vpk
            .get_file(entry)
            .and_then(|mut f| f.read_all())
            .expect("reads entry");
        let original = decode_lossless(&morphic::kv3_resource_data_block(&bytes).expect("DATA"))
            .expect("binary KV3");
        let text = vpkmerge_core::decompile(&bytes, "vpcf").expect("decompiles");
        bytes_of_text += text.len();
        match parse(&text) {
            Ok(p) if p.format == original.format && same(&p.root, &canonical(&original.root)) => {}
            Ok(_) => bad.push(format!("{entry}: tree differs")),
            Err(e) => bad.push(format!("{entry}: {e}")),
        }
    }
    eprintln!(
        "{} particles round-tripped, {} MB of text, {} failed",
        entries.len(),
        bytes_of_text / 1_000_000,
        bad.len()
    );
    assert!(
        entries.len() > 10_000,
        "only {} particles in the pak",
        entries.len()
    );
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn donor_matches_vrfs_decompile() {
    let Some(pak) = pak() else { return };
    let bytes = vpkmerge_core::read_vpk_entry(&pak, DONOR).expect("donor in pak01");
    let ours = vpkmerge_core::decompile(&bytes, "vpcf").expect("decompiles");
    let vrf = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tools/csdk-native/probes/capabilities/sources/particles/vanilla.vpcf"
    ))
    .expect("VRF reference source");
    let body = |t: &str| {
        t.split_once('\n')
            .map(|(_, b)| b.to_string())
            .unwrap_or_default()
    };
    assert_eq!(body(&ours), body(&vrf));
    assert_eq!(parse(&ours).unwrap().format, parse(&vrf).unwrap().format);
}
