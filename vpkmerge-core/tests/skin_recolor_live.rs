//! Live test for outfit zones and the per-zone recolor against the real pak.
//!
//! Gated on `DEADLOCK_PAK` pointing at `citadel/pak01_dir.vpk`; CI skips.
//!
//! ```sh
//! DEADLOCK_PAK=~/.../Deadlock/game/citadel/pak01_dir.vpk \
//!   cargo test -p vpkmerge-core --test skin_recolor_live -- --nocapture
//! ```

use vpkmerge_core::{
    hero_skin_zones, read_vpk_entry, recolor_skin, BodyArea, SkinPick, SkinRecolorOptions, ZoneKey,
    ZoneTexture,
};

fn pak() -> Option<String> {
    let pak = std::env::var("DEADLOCK_PAK").ok();
    if pak.is_none() {
        eprintln!("DEADLOCK_PAK not set; skipping live skin recolor test");
    }
    pak
}

/// RGBA at full (padded) size and its width.
fn decode(bytes: &[u8]) -> (Vec<u8>, usize) {
    let image = morphic::decode(bytes).expect("decodes");
    let morphic::ImageData::Rgba8(px) = image.data else {
        panic!("not 8-bit");
    };
    (px, image.width as usize)
}

/// Full-size texel indices under each zone-map texel of zone `id`.
fn texels_of(t: &ZoneTexture, id: u8, width: usize) -> Vec<usize> {
    let (mw, mh) = (t.map_width as usize, t.map_height as usize);
    (0..mw * mh)
        .filter(|&i| t.zone_map[i] == id)
        .map(|i| {
            let x = (i % mw) * t.width as usize / mw + t.width as usize / mw / 2;
            let y = (i / mw) * t.height as usize / mh + t.height as usize / mh / 2;
            y * width + x
        })
        .collect()
}

fn hands_share(z: &vpkmerge_core::Zone) -> f32 {
    z.areas
        .iter()
        .find(|a| a.area == BodyArea::Hands)
        .map_or(0.0, |a| a.share)
}

#[test]
fn mina_gloves_recolor_leaves_the_coat_alone() {
    let Some(pak) = pak() else { return };
    let zones = hero_skin_zones(&pak, None, "vampirebat").expect("zones");
    let upper = zones
        .textures
        .iter()
        .find(|t| t.entry.contains("mina_upper_color"))
        .expect("Mina's upper albedo is zoned");
    let gloves = upper
        .zones
        .iter()
        .max_by(|a, b| hands_share(a).total_cmp(&hands_share(b)))
        .filter(|z| hands_share(z) > 0.5)
        .expect("a zone sits mostly on the hands");
    let coat = upper
        .zones
        .iter()
        .filter(|z| !z.skin && z.id != gloves.id)
        .max_by(|a, b| a.share.total_cmp(&b.share))
        .expect("a coat zone");

    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("gloves_dir.vpk");
    let report = recolor_skin(
        &pak,
        None,
        &zones,
        &[SkinPick {
            zone: Some(ZoneKey {
                texture: upper.entry.clone(),
                lab: gloves.lab,
            }),
            color: "#30c050".into(),
            ..Default::default()
        }],
        &SkinRecolorOptions {
            encode_vpk: Some(out.clone()),
            ..Default::default()
        },
    )
    .expect("recolor");
    assert!(report.stale.is_empty(), "{:?}", report.stale);
    assert!(
        report
            .shadow_textures
            .iter()
            .any(|e| e.contains("mina_upper_shadow")),
        "the painted shadow color follows: {report:?}"
    );

    let (before, width) = decode(&read_vpk_entry(&pak, &upper.entry).unwrap());
    let (after, _) = decode(&read_vpk_entry(&out, &upper.entry).unwrap());
    let greenness =
        |px: &[u8], i: usize| i32::from(px[i * 4 + 1]) - i32::from(px[i * 4].max(px[i * 4 + 2]));

    let glove_texels = texels_of(upper, gloves.id, width);
    let turned = glove_texels
        .iter()
        .filter(|&&i| greenness(&after, i) > greenness(&before, i) + 20)
        .count();
    #[allow(clippy::cast_precision_loss)]
    let share = turned as f32 / glove_texels.len().max(1) as f32;
    assert!(share > 0.9, "only {share:.2} of glove texels turned green");

    let coat_texels = texels_of(upper, coat.id, width);
    let drift: u64 = coat_texels
        .iter()
        .flat_map(|&i| (0..3).map(move |c| (i, c)))
        .map(|(i, c)| u64::from(before[i * 4 + c].abs_diff(after[i * 4 + c])))
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let mean = drift as f64 / (coat_texels.len().max(1) * 3) as f64;
    assert!(mean < 4.0, "coat moved by {mean:.2} per channel");
}

#[test]
fn an_area_pick_reaches_only_textures_painted_there() {
    let Some(pak) = pak() else { return };
    let zones = hero_skin_zones(&pak, None, "vampirebat").expect("zones");
    let dir = tempfile::tempdir().unwrap();
    let report = recolor_skin(
        &pak,
        None,
        &zones,
        &[SkinPick {
            areas: vec![BodyArea::Hair],
            color: "#f0e0a0".into(),
            ..Default::default()
        }],
        &SkinRecolorOptions {
            encode_vpk: Some(dir.path().join("hair_dir.vpk")),
            ..Default::default()
        },
    )
    .expect("recolor");
    assert!(
        report
            .textures
            .iter()
            .any(|t| t.entry.contains("mina_hair")),
        "{report:?}"
    );
    assert!(
        report
            .textures
            .iter()
            .all(|t| !t.entry.contains("mina_upper")),
        "the coat has no hair: {report:?}"
    );
}
