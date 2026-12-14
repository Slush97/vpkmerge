//! KV3 text round-trip against committed Valve files: soundevents, blob-bearing
//! NM clips and materials. Every file writes to text that parses back to the
//! canonical form of its binary tree under the same format GUID. The pak-wide
//! gate (every particle in pak01) is `vpkmerge-core/tests/decompile_live.rs`.

use morphic::kv3::text::{canonical, parse, write};
use morphic::kv3::{decode_lossless, Val};

const FIXTURES: &[&str] = &[
    "kv3/gigawatt.vsndevts_c",
    "nm/yamato_flinch_back.vnmclip_c",
    "nm/yamato_reload_idle_quick.vnmclip_c",
    "nm/yamato_rope_climb_idle.vnmclip_c",
    "nm/yamato_ui_hero_select.vnmclip_c",
    "material/necro_gravestone.vmat_c",
    "material/necro_hands.vmat_c",
    "material/necro_picker_hand_effect.vmat_c",
    "material/picker_hand_glow.vmat_c",
    "material/vindicta_headv2.vmat_c",
];

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {path}: {e}"))
}

#[test]
fn valve_files_round_trip_through_text() {
    let mut blobs = 0;
    for name in FIXTURES {
        let doc = decode_lossless(&morphic::kv3_resource_data_block(&fixture(name)).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let text = write(&doc.root, doc.format, "test");
        let parsed = parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(parsed.format, doc.format, "{name}");
        assert_eq!(parsed.root, canonical(&doc.root), "{name}");
        blobs += text.matches("#[").count();
    }
    assert!(blobs > 0, "no fixture exercised a blob");
}

#[test]
fn soundevents_keep_their_flags_in_text() {
    let doc = decode_lossless(
        &morphic::kv3_resource_data_block(&fixture("kv3/gigawatt.vsndevts_c")).unwrap(),
    )
    .unwrap();
    let text = write(&doc.root, doc.format, "vsndevts");
    let flagged = canonical(&doc.root);
    let mut stack = vec![&flagged];
    let mut flags = 0;
    while let Some(n) = stack.pop() {
        flags += usize::from(n.flag.is_some());
        match &n.val {
            Val::Array(items) => stack.extend(items),
            Val::Object(m) => stack.extend(m.iter().map(|(_, c)| c)),
            _ => {}
        }
    }
    let prefixes = [
        "resource:",
        "resource_name:",
        "panorama:",
        "soundevent:",
        "subclass:",
    ]
    .iter()
    .map(|p| text.matches(p).count())
    .sum::<usize>();
    assert_eq!(prefixes, flags);
}
