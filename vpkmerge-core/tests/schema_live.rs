//! Validate every compiled particle system in the live pak against the game
//! schema. Gated on `DEADLOCK_PAK` (the game's `pak01_dir.vpk`) and
//! `VPKMERGE_SCHEMA_DIR` (a parsed schema directory).

use std::collections::BTreeMap;

use vpkmerge_core::schema::{Schema, SCHEMA_DIR_ENV};

/// Findings that are real in vanilla data (build 6794), not validator gaps:
/// keys the current classes no longer declare, still present in compiled files
/// the game loads anyway, and two empty strings where a float input belongs.
const KNOWN: &[&str] = &[
    "C_INIT_CreateSpiralSphere has no field m_nDensity",
    "C_INIT_CreateSpiralSphere has no field m_nControlPointNumber",
    "C_INIT_CreateSpiralSphere has no field m_nOverrideCP",
    "C_INIT_CreateWithinSphereTransform has no field m_flEndCPGrowthTime",
    "C_OP_MaxVelocity has no field m_nOverrideCP",
    "C_OP_RenderSprites has no field m_nSelfIllumPerParticle",
    "expected a number, found string",
];

#[test]
fn every_vanilla_particle_validates() {
    let (Some(pak), Some(_)) = (
        std::env::var_os("DEADLOCK_PAK"),
        std::env::var_os(SCHEMA_DIR_ENV),
    ) else {
        eprintln!("skipping: set DEADLOCK_PAK and {SCHEMA_DIR_ENV}");
        return;
    };
    let schema = Schema::load_default().unwrap();
    let vpk = valve_pak::open(&pak).unwrap();
    let entries: Vec<String> = vpk
        .file_paths()
        .filter(|p| p.ends_with(".vpcf_c"))
        .cloned()
        .collect();
    assert!(entries.len() > 1000, "only {} particles", entries.len());

    let mut known: BTreeMap<&str, usize> = BTreeMap::new();
    let mut unexpected = Vec::new();
    for entry in &entries {
        let bytes = vpk.get_file(entry).unwrap().read_all().unwrap();
        let root = morphic::decode_kv3_resource(&bytes).unwrap();
        for f in schema.validate(&root) {
            match KNOWN.iter().find(|k| **k == f.detail) {
                Some(k) => *known.entry(k).or_default() += 1,
                None => unexpected.push(format!("{entry} {} {:?} {}", f.path, f.kind, f.detail)),
            }
        }
    }
    eprintln!(
        "{} particles validated, known findings {known:?}",
        entries.len()
    );
    for line in unexpected.iter().take(40) {
        eprintln!("{line}");
    }
    assert!(
        unexpected.is_empty(),
        "{} unexpected findings",
        unexpected.len()
    );
}

#[test]
fn edits_a_vanilla_particle_by_class_path() {
    let (Some(pak), Some(_)) = (
        std::env::var_os("DEADLOCK_PAK"),
        std::env::var_os(SCHEMA_DIR_ENV),
    ) else {
        eprintln!("skipping: set DEADLOCK_PAK and {SCHEMA_DIR_ENV}");
        return;
    };
    let schema = Schema::load_default().unwrap();
    let bytes = vpkmerge_core::read_vpk_entry(
        &pak,
        "particles/abilities/viscous/viscous_restorative_goo_start_cube_shrink.vpcf_c",
    )
    .unwrap();
    let mut root = morphic::decode_kv3_resource(&bytes).unwrap();
    let path = "m_Emitters[C_OP_InstantaneousEmitter].m_nParticlesToEmit";
    let change = schema.set(&mut root, path, &serde_json::json!(4)).unwrap();
    assert_eq!(change.path, path);
    assert_eq!(change.new, serde_json::json!(4.0));
    assert!(change.old.is_some());
    assert_eq!(schema.validate(&root), vec![]);
    assert!(schema
        .set(
            &mut root,
            "m_Emitters[C_OP_InstantaneousEmitter].m_nParticlesToEmit",
            &serde_json::json!("lots")
        )
        .is_err());
}
