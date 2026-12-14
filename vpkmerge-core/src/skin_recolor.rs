//! Per-zone hero recolor: the bake behind [`crate::skin_zones`].
//!
//! A [`SkinPick`] selects texels by any mix of a palette swatch, one zone, the
//! materials they belong to and the body areas they sit on (every filter given
//! must hold) and gives them a new color. Zones flagged as skin are left alone
//! unless a pick names them or sets [`SkinPick::include_skin`].
//!
//! Each texel's membership in the selected zones is soft (by the ratio of its
//! distances to the zone centroids in the clustering metric), and the bake blends
//! the recolored *result* by that membership, so anti-aliased texels between two
//! garments take an in-between color instead of greying out. The recolor sets
//! the texel's chromaticity `(a*, b*) / (L*+16)` to the target's, keeping its
//! offset from its zone's centroid where the target is saturated enough to carry
//! it (fabric mottling survives), and scales L*+16 so the pick's dominant zone
//! lands on the target lightness while shading ratios hold ([`relight`]).
//!
//! The material's painted NPR shadow color (`g_tNprTransmissiveColor`, same UV
//! layout) follows per texel as a tint ([`Tint`]): its own lightness, the
//! albedo's new hue. A material that is mostly recolored also turns its
//! one-value shadow color and its `g_vSolidOutlineTint` the same way. Alpha is
//! never touched: it is a data channel on material textures.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{bail, Context, Result};
use morphic::model::{Model, SegmentBy};
use morphic::{Image, ImageData};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::model::{compiled_resource_path, open_vpks, read_entry};
use crate::skin_zones::{
    area_raster, distance2, feature, lab, BodyArea, SkinZones, ZoneMaterial, ZoneTexture,
    AREA_COUNT, UNUSED,
};
use crate::texture_map::decode_model;
use crate::vmat_style::{patch_vmat_params, VmatEdit};

const SHADOW_SLOT: &str = "g_tNprTransmissiveColor";
const OUTLINE_PARAM: &str = "g_vSolidOutlineTint";
const ENGINE_DEFAULTS: &str = "materials/default/";
/// A saved pick matches the nearest swatch or zone within this clustering
/// distance; beyond it the pick is stale (that paint is gone after an update).
const MATCH_DISTANCE: f32 = 10.0;
/// Texels a material or area mask grows into texture space no triangle samples,
/// so mips and filtering at UV seams pick up the new color.
const MASK_PADDING: usize = 4;
/// Share of a material's texels a recolor must move before its one-value shadow
/// color and outline tint follow.
const CONSTANT_COVERAGE: f32 = 0.5;
/// Sampling stride when averaging a material's change.
const DELTA_STRIDE: usize = 4;
/// Most a tint's saturation grows when its albedo becomes more saturated.
const MAX_TINT_GAIN: f32 = 1.5;
/// L* where recolored highlights start to roll off toward white.
const SHOULDER: f32 = 90.0;

/// One recolor: which texels (every filter given must hold) and their new color.
/// Picks apply in order, each painting over the ones before where both reach,
/// so list general picks (an area, a whole material) before specific ones.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SkinPick {
    /// A palette swatch, by its Lab centroid ([`crate::Swatch::lab`]).
    pub swatch: Option<[f32; 3]>,
    /// One zone of one texture.
    pub zone: Option<ZoneKey>,
    /// Only texels of these materials (file stems like `mina_upper`, or entries).
    pub materials: Vec<String>,
    /// Only texels on these body areas.
    pub areas: Vec<BodyArea>,
    /// New color, `#rrggbb`.
    pub color: String,
    /// Keep every texel's L*: move hue and saturation only.
    pub keep_lightness: bool,
    /// Let a material or area pick paint zones flagged as skin. Swatch and zone
    /// picks name their zone and ignore this.
    pub include_skin: bool,
}

/// A zone by texture and Lab centroid ([`crate::Zone::lab`]), which stays put
/// when a game update re-clusters and renumbers zones.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoneKey {
    /// Texture entry or file stem.
    pub texture: String,
    pub lab: [f32; 3],
}

#[derive(Debug, Clone, Default)]
pub struct SkinRecolorOptions {
    /// Pack every changed file here.
    pub encode_vpk: Option<PathBuf>,
    /// Write `<stem>.after.png` per recolored albedo, at zone-map size.
    pub preview_dir: Option<PathBuf>,
    /// Leave `g_vSolidOutlineTint` alone.
    pub keep_outline: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkinRecolorReport {
    pub textures: Vec<RecoloredTexture>,
    /// Painted shadow-color textures moved with their albedo.
    pub shadow_textures: Vec<String>,
    /// One-value shadow-color textures moved with their material.
    pub shadow_constants: Vec<String>,
    /// Materials whose outline tint moved.
    pub outlines: Vec<String>,
    /// Picks that selected nothing, with why.
    pub stale: Vec<String>,
    /// Textures a pick reached that cannot be re-encoded, with why.
    pub skipped: Vec<String>,
    /// Recolored materials whose color is partly baked vertex color, which this
    /// bake leaves as it is.
    pub vertex_color: Vec<String>,
    /// Files written to the VPK.
    pub entries: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoloredTexture {
    pub entry: String,
    /// Share of the texture's texels the recolor moved.
    pub changed: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_png: Option<PathBuf>,
}

/// Applies `picks` to the hero `zones` describes (from
/// [`crate::hero_skin_zones`] on the same `vpk` and `base`) and writes the
/// changed textures and materials per `opts`.
#[allow(clippy::too_many_lines)]
pub fn recolor_skin(
    vpk: impl AsRef<Path>,
    base: Option<&Path>,
    zones: &SkinZones,
    picks: &[SkinPick],
    opts: &SkinRecolorOptions,
) -> Result<SkinRecolorReport> {
    let mut report = SkinRecolorReport::default();
    let mut resolved = Vec::new();
    for (i, pick) in picks.iter().enumerate() {
        match resolve(zones, pick).with_context(|| format!("pick {}", i + 1))? {
            Ok(r) => resolved.push(r),
            Err(why) => report.stale.push(format!("pick {}: {why}", i + 1)),
        }
    }
    if resolved.is_empty() {
        bail!("no pick selects anything ({})", report.stale.join("; "));
    }

    let vpks = open_vpks(vpk.as_ref(), base)?;
    let model = decode_model(&vpks, &zones.model_entry)?;
    if let Some(dir) = &opts.preview_dir {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut packed: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for (ti, texture) in zones.textures.iter().enumerate() {
        let picks: Vec<(&Resolved, &TexturePick)> = resolved
            .iter()
            .filter_map(|r| r.textures[ti].as_ref().map(|tp| (r, tp)))
            .collect();
        if picks.is_empty() {
            continue;
        }
        let bytes = read_entry(&vpks, &texture.entry)
            .with_context(|| format!("texture {} not found", texture.entry))?;
        if let Some(why) = unencodable(&bytes) {
            report.skipped.push(format!("{}: {why}", texture.entry));
            continue;
        }
        let painter = Painter::new(&model, texture, picks);
        let original = decode_rgba(&bytes)?;

        for (mi, material) in texture.materials.iter().enumerate() {
            let Some(tint) = painter.material_tint(mi, &original) else {
                continue;
            };
            if material.vertex_color {
                report.vertex_color.push(material.material.clone());
            }
            follow_material(
                &vpks,
                material,
                &tint,
                opts.keep_outline,
                &mut packed,
                &mut report,
            )?;
        }
        for shadow in texture
            .materials
            .iter()
            .filter_map(|m| m.shadow_color.as_ref())
        {
            if packed.contains_key(shadow) {
                continue;
            }
            let Some(shadow_bytes) = read_entry(&vpks, shadow) else {
                continue;
            };
            if unencodable(&shadow_bytes).is_some() {
                report.skipped.push(format!("{shadow}: not re-encodable"));
                continue;
            }
            let shadow_image = painter.paint_shadow(&decode_rgba(&shadow_bytes)?, &original);
            packed.insert(
                shadow.clone(),
                morphic::replace_mip_chain(&shadow_bytes, &shadow_image)
                    .with_context(|| format!("encoding {shadow}"))?,
            );
            report.shadow_textures.push(shadow.clone());
        }

        let (recolored, changed) = painter.paint_albedo(&original);
        let preview_png = match &opts.preview_dir {
            Some(dir) => Some(write_preview(texture, &recolored, dir)?),
            None => None,
        };
        packed.insert(
            texture.entry.clone(),
            morphic::replace_mip_chain(&bytes, &recolored)
                .with_context(|| format!("encoding {}", texture.entry))?,
        );
        report.textures.push(RecoloredTexture {
            entry: texture.entry.clone(),
            changed,
            preview_png,
        });
    }

    if let Some(out) = &opts.encode_vpk {
        if packed.is_empty() {
            bail!("nothing to pack ({})", report.skipped.join("; "));
        }
        let refs: Vec<(&str, &[u8])> = packed
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        crate::pack(&refs, out)
            .with_context(|| format!("packing the recolor into {}", out.display()))?;
        report.entries = refs.len();
    }
    Ok(report)
}

/// Why `bytes` cannot go back through `replace_mip_chain`, if it cannot.
fn unencodable(bytes: &[u8]) -> Option<&'static str> {
    let info = morphic::inspect(bytes).ok()?;
    if info.ycocg {
        Some("YCoCg DXT5, which decodes but does not re-encode yet")
    } else if matches!(
        info.format,
        morphic::TextureFormat::Bc6h | morphic::TextureFormat::Rgba16161616F
    ) {
        Some("HDR texture")
    } else {
        None
    }
}

fn decode_rgba(bytes: &[u8]) -> Result<Image> {
    let image = morphic::decode(bytes).context("decoding texture")?;
    if !matches!(image.data, ImageData::Rgba8(_)) {
        bail!("texture did not decode to 8-bit pixels");
    }
    Ok(image)
}

fn rgba(image: &Image) -> &[u8] {
    match &image.data {
        ImageData::Rgba8(px) => px,
        ImageData::Rgba16F(_) => &[],
    }
}

/// Moves a material's one-value shadow color and outline tint by `tint`.
fn follow_material(
    vpks: &[valve_pak::VPK],
    material: &ZoneMaterial,
    tint: &Tint,
    keep_outline: bool,
    packed: &mut BTreeMap<String, Vec<u8>>,
    report: &mut SkinRecolorReport,
) -> Result<()> {
    let Some(vmat_bytes) = read_entry(vpks, &material.material) else {
        return Ok(());
    };
    let Ok(vmat) = morphic::material::parse(&vmat_bytes) else {
        return Ok(());
    };

    if material.shadow_color.is_none() {
        if let Some(entry) = vmat
            .texture_params
            .get(SHADOW_SLOT)
            .map(|p| compiled_resource_path(p))
            .filter(|e| !e.starts_with(ENGINE_DEFAULTS) && !packed.contains_key(e))
        {
            if let Some(bytes) = read_entry(vpks, &entry).filter(|b| unencodable(b).is_none()) {
                let mut image = decode_rgba(&bytes)?;
                if let ImageData::Rgba8(px) = &mut image.data {
                    for p in px.as_chunks_mut::<4>().0 {
                        let out = tint.apply([p[0], p[1], p[2]]);
                        p[..3].copy_from_slice(&out);
                    }
                }
                packed.insert(
                    entry.clone(),
                    morphic::replace_mip_chain(&bytes, &image)
                        .with_context(|| format!("encoding {entry}"))?,
                );
                report.shadow_constants.push(entry);
            }
        }
    }

    if keep_outline || vmat.dynamic_params.contains_key(OUTLINE_PARAM) {
        return Ok(());
    }
    let Some(outline) = vmat.vector_params.get(OUTLINE_PARAM) else {
        return Ok(());
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rgb =
        [outline[0], outline[1], outline[2]].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    let out = tint.apply(rgb).map(|c| f64::from(c) / 255.0);
    let edit = VmatEdit::Vector {
        name: OUTLINE_PARAM.to_owned(),
        value: [out[0], out[1], out[2], f64::from(outline[3])],
    };
    let source = packed
        .get(&material.material)
        .cloned()
        .unwrap_or(vmat_bytes);
    let (patched, stats) = patch_vmat_params(&source, &[edit])?;
    if stats.failed.is_empty() && stats.set > 0 {
        packed.insert(material.material.clone(), patched);
        report.outlines.push(material.material.clone());
    }
    Ok(())
}

fn write_preview(texture: &ZoneTexture, painted: &Image, dir: &Path) -> Result<PathBuf> {
    let rgba = image::RgbaImage::from_raw(painted.width, painted.height, rgba(painted).to_vec())
        .context("preview buffer size mismatch")?;
    let cropped = image::imageops::crop_imm(
        &rgba,
        0,
        0,
        texture.width.min(painted.width),
        texture.height.min(painted.height),
    )
    .to_image();
    let small = image::imageops::resize(
        &cropped,
        texture.map_width,
        texture.map_height,
        image::imageops::FilterType::Triangle,
    );
    let stem = texture
        .entry
        .rsplit('/')
        .next()
        .unwrap_or(&texture.entry)
        .trim_end_matches(".vtex_c");
    let path = dir.join(format!("{stem}.after.png"));
    image::DynamicImage::ImageRgba8(small)
        .to_rgb8()
        .save(&path)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

// ------------------------------------------------------------- resolution

struct Resolved {
    target: [f32; 3],
    target_chroma: [f32; 2],
    keep_lightness: bool,
    /// L* the pick's dominant zone lands on the target from.
    anchor: f32,
    /// Per texture of [`SkinZones::textures`], when the pick reaches it.
    textures: Vec<Option<TexturePick>>,
}

#[derive(Clone)]
struct TexturePick {
    /// Per zone of the texture: selected.
    zones: Vec<bool>,
    areas: Option<[bool; AREA_COUNT]>,
    /// Per material of the texture: selected.
    materials: Option<Vec<bool>>,
}

/// The pick resolved against `zones`, or why it selects nothing. A malformed
/// pick (bad color) is an error.
fn resolve(zones: &SkinZones, pick: &SkinPick) -> Result<std::result::Result<Resolved, String>> {
    let color = parse_hex(&pick.color)?;
    let target = lab(color);
    let mut textures: Vec<Option<TexturePick>> = vec![None; zones.textures.len()];
    let empty = |t: &ZoneTexture| TexturePick {
        zones: vec![false; t.zones.len()],
        areas: None,
        materials: None,
    };

    if let Some(swatch) = pick.swatch {
        let want = feature(swatch);
        let Some(best) = zones.palette.iter().min_by(|a, b| {
            distance2(feature(a.lab), want).total_cmp(&distance2(feature(b.lab), want))
        }) else {
            return Ok(Err("the hero has no palette".to_owned()));
        };
        if distance2(feature(best.lab), want) > MATCH_DISTANCE * MATCH_DISTANCE {
            return Ok(Err(format!(
                "no paint near swatch {:?} any more",
                swatch.map(f32::round)
            )));
        }
        for r in &best.members {
            textures[r.texture]
                .get_or_insert_with(|| empty(&zones.textures[r.texture]))
                .zones[usize::from(r.zone)] = true;
        }
    } else if let Some(key) = &pick.zone {
        let Some(ti) = zones
            .textures
            .iter()
            .position(|t| same_file(&t.entry, &key.texture))
        else {
            return Ok(Err(format!(
                "{} is not one of the hero's textures",
                key.texture
            )));
        };
        let t = &zones.textures[ti];
        let want = feature(key.lab);
        let Some(z) = t
            .zones
            .iter()
            .min_by(|a, b| {
                distance2(feature(a.lab), want).total_cmp(&distance2(feature(b.lab), want))
            })
            .filter(|z| distance2(feature(z.lab), want) <= MATCH_DISTANCE * MATCH_DISTANCE)
        else {
            return Ok(Err(format!(
                "no zone of {} near {:?} any more",
                key.texture,
                key.lab.map(f32::round)
            )));
        };
        let mut tp = empty(t);
        tp.zones[usize::from(z.id)] = true;
        textures[ti] = Some(tp);
    } else {
        for (slot, t) in textures.iter_mut().zip(&zones.textures) {
            let mut tp = empty(t);
            for (on, z) in tp.zones.iter_mut().zip(&t.zones) {
                *on = pick.include_skin || !z.skin;
            }
            *slot = Some(tp);
        }
    }

    if !pick.materials.is_empty() {
        for (slot, t) in textures.iter_mut().zip(&zones.textures) {
            let mask: Vec<bool> = t
                .materials
                .iter()
                .map(|m| pick.materials.iter().any(|w| same_file(&m.material, w)))
                .collect();
            if mask.contains(&true) {
                if let Some(tp) = slot {
                    tp.materials = Some(mask);
                }
            } else {
                *slot = None;
            }
        }
    }
    if !pick.areas.is_empty() {
        let mut areas = [false; AREA_COUNT];
        for a in &pick.areas {
            areas[*a as usize] = true;
        }
        for tp in textures.iter_mut().flatten() {
            tp.areas = Some(areas);
        }
    }

    let Some(anchor) = dominant_lightness(zones, &mut textures) else {
        return Ok(Err("selects no texel".to_owned()));
    };
    Ok(Ok(Resolved {
        target,
        target_chroma: chromaticity(target),
        keep_lightness: pick.keep_lightness,
        anchor,
        textures,
    }))
}

/// L* of the selected zone covering the most full-size texels across textures,
/// counted on the zone maps inside the pick's areas. Drops the textures where
/// the pick selects no texel, so they are not re-encoded for nothing.
#[allow(clippy::cast_precision_loss)]
fn dominant_lightness(zones: &SkinZones, picks: &mut [Option<TexturePick>]) -> Option<f32> {
    let mut best: Option<(f32, f32)> = None;
    for (t, slot) in zones.textures.iter().zip(picks.iter_mut()) {
        let Some(tp) = slot else { continue };
        let mut counts = vec![0usize; t.zones.len()];
        for (&z, &area) in t.zone_map.iter().zip(&t.area_map) {
            if z == UNUSED || !tp.zones[usize::from(z)] {
                continue;
            }
            if tp
                .areas
                .is_some_and(|a| !a[usize::from(area).min(AREA_COUNT - 1)])
            {
                continue;
            }
            counts[usize::from(z)] += 1;
        }
        if counts.iter().all(|&n| n == 0) {
            *slot = None;
            continue;
        }
        let scale = (t.width * t.height) as f32 / (t.map_width * t.map_height).max(1) as f32;
        for (z, &n) in t.zones.iter().zip(&counts) {
            let weight = n as f32 * scale;
            if n > 0 && best.is_none_or(|(w, _)| weight > w) {
                best = Some((weight, z.lab[0]));
            }
        }
    }
    best.map(|(_, l)| l)
}

fn same_file(entry: &str, key: &str) -> bool {
    let stem = |p: &str| {
        let file = p.rsplit('/').next().unwrap_or(p);
        file.split('.').next().unwrap_or(file).to_ascii_lowercase()
    };
    entry.eq_ignore_ascii_case(key) || stem(entry) == stem(key)
}

fn parse_hex(hex: &str) -> Result<[u8; 3]> {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    if digits.len() != 6 {
        bail!("color {hex:?} is not #rrggbb");
    }
    let byte = |i: usize| {
        u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16)
            .with_context(|| format!("color {hex:?} is not #rrggbb"))
    };
    Ok([byte(0)?, byte(1)?, byte(2)?])
}

// ---------------------------------------------------------------- painting

struct Painter<'a> {
    picks: Vec<(&'a Resolved, &'a TexturePick)>,
    /// UV raster size: the texture's real (unpadded) size.
    width: usize,
    height: usize,
    /// Body area per texel, grown into unsampled space; empty when no pick
    /// filters by area.
    areas: Vec<u8>,
    /// Material index (into [`ZoneTexture::materials`]) per texel, grown the
    /// same way.
    materials: Vec<u8>,
    centers: Vec<[f32; 3]>,
    /// Zone centroids as chromaticity `(a*, b*) / (L*+16)`.
    chroma: Vec<[f32; 2]>,
}

struct Edit {
    lab_in: [f32; 3],
    lab_out: [f32; 3],
    strength: f32,
}

/// How an albedo recolor carries to a tint color: the NPR shadow color (the
/// backlit glow, brighter and more saturated than the albedo it sits under) and
/// the outline. A tint is not a darker copy of the albedo, so it keeps its own
/// lightness, turns to the albedo's new hue, and scales its saturation by how
/// much the albedo's changed (white gloves get a neutral tint).
struct Tint {
    /// Albedo chromaticity before and after.
    from: [f32; 2],
    to: [f32; 2],
    /// How fully the albedo was recolored: the tint moves as far.
    strength: f32,
}

impl Tint {
    fn between(e: &Edit) -> Self {
        Self {
            from: chromaticity(e.lab_in),
            to: chromaticity(e.lab_out),
            strength: e.strength,
        }
    }

    fn apply(&self, rgb: [u8; 3]) -> [u8; 3] {
        let tint = lab(rgb);
        let c = chromaticity(tint);
        let norm = |v: [f32; 2]| v[0].hypot(v[1]);
        let (from, to, own) = (norm(self.from), norm(self.to), norm(c));
        let scale = (to / from.max(0.05)).min(MAX_TINT_GAIN);
        let dir = if to > 0.02 {
            [self.to[0] / to, self.to[1] / to]
        } else if own > 0.0 {
            [c[0] / own, c[1] / own]
        } else {
            [0.0, 0.0]
        };
        let turned = [dir[0] * own * scale, dir[1] * own * scale];
        let k = self.strength.clamp(0.0, 1.0);
        lab_to_srgb(from_chromaticity(
            tint[0],
            [c[0] + (turned[0] - c[0]) * k, c[1] + (turned[1] - c[1]) * k],
        ))
    }
}

impl<'a> Painter<'a> {
    fn new(
        model: &Model,
        texture: &'a ZoneTexture,
        picks: Vec<(&'a Resolved, &'a TexturePick)>,
    ) -> Self {
        let (width, height) = (texture.width as usize, texture.height as usize);
        let (w, h) = (texture.width, texture.height);
        let areas = if picks.iter().any(|(_, tp)| tp.areas.is_some()) {
            let keys = texture
                .materials
                .iter()
                .map(|m| m.material.to_ascii_lowercase())
                .collect();
            grow(area_raster(model, &keys, w, h), width, height)
        } else {
            Vec::new()
        };
        let mut materials = vec![UNUSED; width * height];
        for (mi, m) in texture.materials.iter().enumerate() {
            let index = u8::try_from(mi).unwrap_or(UNUSED - 1);
            let key = m.material.to_ascii_lowercase();
            for seg in morphic::model::segments_where(model, SegmentBy::Material, &|_, p| {
                compiled_resource_path(&p.material).to_ascii_lowercase() == key
            }) {
                seg.for_each_texel(w, h, |t| materials[t] = index);
            }
        }
        Self {
            picks,
            width,
            height,
            areas,
            materials: grow(materials, width, height),
            centers: texture.zones.iter().map(|z| z.center).collect(),
            chroma: texture
                .zones
                .iter()
                .map(|z| {
                    let scale = crate::skin_zones::CHROMA_SCALE;
                    [z.center[1] / scale, z.center[2] / scale]
                })
                .collect(),
        }
    }

    /// The edit for the albedo texel at `(x, y)` holding `rgb`.
    fn edit_at(&self, x: usize, y: usize, rgb: [u8; 3], scratch: &mut [f32]) -> Option<Edit> {
        let index = (x < self.width && y < self.height).then(|| y * self.width + x);
        let area = index
            .and_then(|i| self.areas.get(i).copied())
            .unwrap_or(UNUSED);
        let material = index.map_or(UNUSED, |i| self.materials[i]);
        edit(
            rgb,
            area,
            material,
            &self.centers,
            &self.chroma,
            &self.picks,
            scratch,
        )
    }

    /// The recolored albedo and the share of texels it moved.
    #[allow(clippy::cast_precision_loss)]
    fn paint_albedo(&self, original: &Image) -> (Image, f32) {
        let stride = original.width as usize * 4;
        let mut px = rgba(original).to_vec();
        let changed = AtomicUsize::new(0);
        px.par_chunks_mut(stride).enumerate().for_each(|(y, row)| {
            let mut scratch = vec![0f32; self.centers.len()];
            let mut moved = 0;
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if let Some(e) = self.edit_at(x, y, [p[0], p[1], p[2]], &mut scratch) {
                    p[..3].copy_from_slice(&lab_to_srgb(e.lab_out));
                    if e.strength > 0.01 {
                        moved += 1;
                    }
                }
            }
            changed.fetch_add(moved, Ordering::Relaxed);
        });
        let total = (original.width as usize * original.height as usize).max(1);
        (
            Image {
                width: original.width,
                height: original.height,
                data: ImageData::Rgba8(px),
            },
            changed.into_inner() as f32 / total as f32,
        )
    }

    /// `shadow` (a texture in the albedo's UV layout) changed per texel the way
    /// the albedo texel under it changes.
    fn paint_shadow(&self, shadow: &Image, albedo: &Image) -> Image {
        let src = rgba(albedo);
        let (aw, ah) = (albedo.width as usize, albedo.height as usize);
        let (sw, sh) = (shadow.width as usize, shadow.height as usize);
        // Map through real sizes, so padding on either side lines up.
        let (rw, rh) = (self.width.min(aw), self.height.min(ah));
        let mut px = rgba(shadow).to_vec();
        px.par_chunks_mut(sw * 4).enumerate().for_each(|(y, row)| {
            let mut scratch = vec![0f32; self.centers.len()];
            let ay = ((y * rh) / sh).min(ah - 1);
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let ax = ((x * rw) / sw).min(aw - 1);
                let i = (ay * aw + ax) * 4;
                let Some(e) = self.edit_at(ax, ay, [src[i], src[i + 1], src[i + 2]], &mut scratch)
                else {
                    continue;
                };
                let out = Tint::between(&e).apply([p[0], p[1], p[2]]);
                p[..3].copy_from_slice(&out);
            }
        });
        Image {
            width: shadow.width,
            height: shadow.height,
            data: ImageData::Rgba8(px),
        }
    }

    /// The average change over material `mi`'s recolored texels, when the
    /// recolor moves at least [`CONSTANT_COVERAGE`] of its texels.
    #[allow(clippy::cast_precision_loss)]
    fn material_tint(&self, mi: usize, original: &Image) -> Option<Tint> {
        let index = u8::try_from(mi).ok()?;
        let src = rgba(original);
        let aw = original.width as usize;
        let mut scratch = vec![0f32; self.centers.len()];
        let (mut count, mut strength) = (0usize, 0f32);
        let (mut from, mut to) = ([0f32; 2], [0f32; 2]);
        for y in (0..self.height.min(original.height as usize)).step_by(DELTA_STRIDE) {
            for x in (0..self.width.min(aw)).step_by(DELTA_STRIDE) {
                if self.materials[y * self.width + x] != index {
                    continue;
                }
                count += 1;
                let i = (y * aw + x) * 4;
                let Some(e) = self.edit_at(x, y, [src[i], src[i + 1], src[i + 2]], &mut scratch)
                else {
                    continue;
                };
                let t = Tint::between(&e);
                strength += e.strength;
                for c in 0..2 {
                    from[c] += t.from[c] * e.strength;
                    to[c] += t.to[c] * e.strength;
                }
            }
        }
        if count == 0 || strength / (count as f32) < CONSTANT_COVERAGE {
            return None;
        }
        Some(Tint {
            from: from.map(|v| v / strength),
            to: to.map(|v| v / strength),
            strength: 1.0,
        })
    }
}

/// Grows labeled texels into [`UNUSED`] neighbors, [`MASK_PADDING`] rings.
fn grow(mut map: Vec<u8>, w: usize, h: usize) -> Vec<u8> {
    for _ in 0..MASK_PADDING {
        let prev = map.clone();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if prev[i] != UNUSED {
                    continue;
                }
                let neighbors = [
                    (x > 0).then(|| i - 1),
                    (x + 1 < w).then(|| i + 1),
                    (y > 0).then(|| i - w),
                    (y + 1 < h).then(|| i + w),
                ];
                if let Some(v) = neighbors
                    .into_iter()
                    .flatten()
                    .map(|n| prev[n])
                    .find(|&v| v != UNUSED)
                {
                    map[i] = v;
                }
            }
        }
    }
    map
}

/// One texel's recolor under every pick reaching it, each blended over the
/// last by its membership.
fn edit(
    rgb: [u8; 3],
    area: u8,
    material: u8,
    centers: &[[f32; 3]],
    chroma: &[[f32; 2]],
    picks: &[(&Resolved, &TexturePick)],
    weights: &mut [f32],
) -> Option<Edit> {
    if centers.is_empty() {
        return None;
    }
    let lab_in = lab(rgb);
    let f = feature(lab_in);
    // Fuzzy c-means membership, 1 / d^4: by distance ratio, so a texel halfway
    // between two zones splits evenly however far apart they are, and one a
    // quarter of the way belongs 99% to the near zone.
    let mut total = 0.0;
    for (w, &c) in weights.iter_mut().zip(centers) {
        let d2 = distance2(f, c) + 1.0;
        *w = 1.0 / (d2 * d2);
        total += *w;
    }

    // Picks layer in order: each paints over the result so far by its
    // membership, so a later, more specific pick wins where they overlap.
    let mut out = lab_in;
    let mut untouched = 1.0f32;
    for (resolved, tp) in picks {
        if let Some(areas) = &tp.areas {
            if area == UNUSED || !areas[usize::from(area).min(AREA_COUNT - 1)] {
                continue;
            }
        }
        if let Some(materials) = &tp.materials {
            if !materials
                .get(usize::from(material))
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
        }
        let mut m = 0.0;
        let mut best = (0, 0.0);
        for (k, (&on, &w)) in tp.zones.iter().zip(weights.iter()).enumerate() {
            if on {
                m += w;
                if w > best.1 {
                    best = (k, w);
                }
            }
        }
        let m = m / total;
        if m < 1e-3 {
            continue;
        }
        let target = retarget(lab_in, resolved, chroma[best.0]);
        for (o, t) in out.iter_mut().zip(target) {
            *o += m * (t - *o);
        }
        untouched *= 1.0 - m;
    }
    let strength = 1.0 - untouched;
    if strength < 1e-3 {
        return None;
    }
    Some(Edit {
        lab_in,
        lab_out: out,
        strength,
    })
}

/// The full-strength recolor of one texel whose zone centroid has chromaticity
/// `zone_chroma`.
fn retarget(lab_in: [f32; 3], pick: &Resolved, zone_chroma: [f32; 2]) -> [f32; 3] {
    let l = if pick.keep_lightness {
        lab_in[0]
    } else {
        relight(lab_in[0], pick.anchor, pick.target[0])
    };
    let c = chromaticity(lab_in);
    let norm = |v: [f32; 2]| v[0].hypot(v[1]);
    // Detail rides along at most as strong as the target can carry it: a pale
    // target keeps a vivid zone's mottling from turning into color noise.
    let detail = (norm(pick.target_chroma) / norm(zone_chroma).max(0.05)).min(1.0);
    from_chromaticity(
        l,
        [
            pick.target_chroma[0] + (c[0] - zone_chroma[0]) * detail,
            pick.target_chroma[1] + (c[1] - zone_chroma[1]) * detail,
        ],
    )
}

/// Moves `l` so `anchor` lands on `target`. Luminance goes as `(L*+16)^3`, so
/// scaling `L*+16` keeps every shading ratio: a pure hue change (`target ==
/// anchor`) leaves lightness exactly as it was, and darkening keeps it too.
/// A big lift would also blow up texture noise in a near-black paint, so the
/// ratio is softened by `1 / (1 + ln(k) / 2)` there, and a shoulder above
/// [`SHOULDER`] rolls highlights off instead of clipping them.
fn relight(l: f32, anchor: f32, target: f32) -> f32 {
    let k = (target + 16.0) / (anchor + 16.0);
    let gamma = 1.0 / (1.0 + 0.5 * k.ln().max(0.0));
    let lit = (target + 16.0) * ((l + 16.0) / (anchor + 16.0)).powf(gamma) - 16.0;
    if lit <= SHOULDER {
        lit.max(0.0)
    } else {
        100.0 - (100.0 - SHOULDER) * (-(lit - SHOULDER) / (100.0 - SHOULDER)).exp()
    }
}

// ------------------------------------------------------------------ color

fn chromaticity(lab: [f32; 3]) -> [f32; 2] {
    let d = lab[0] + 16.0;
    [lab[1] / d, lab[2] / d]
}

fn from_chromaticity(l: f32, c: [f32; 2]) -> [f32; 3] {
    let d = l + 16.0;
    [l, c[0] * d, c[1] * d]
}

fn lab_to_linear(lab: [f32; 3]) -> [f32; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let inv = |t: f32| {
        let t3 = t * t * t;
        if t3 > 0.008_856 {
            t3
        } else {
            (t - 16.0 / 116.0) / 7.787
        }
    };
    let xyz = [
        inv(fy + lab[1] / 500.0) * 0.950_47,
        inv(fy),
        inv(fy - lab[2] / 200.0) * 1.088_83,
    ];
    [
        3.240_6 * xyz[0] - 1.537_2 * xyz[1] - 0.498_6 * xyz[2],
        -0.968_9 * xyz[0] + 1.875_8 * xyz[1] + 0.041_5 * xyz[2],
        0.055_7 * xyz[0] - 0.204_0 * xyz[1] + 1.057_0 * xyz[2],
    ]
}

/// Lab to sRGB, pulling out-of-gamut colors toward grey at the same L*.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn lab_to_srgb(lab: [f32; 3]) -> [u8; 3] {
    let l = lab[0].clamp(0.0, 100.0);
    let in_gamut = |c: [f32; 3]| c.iter().all(|v| (-1e-4..=1.0 + 1e-4).contains(v));
    let mut linear = lab_to_linear([l, lab[1], lab[2]]);
    if !in_gamut(linear) {
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..12 {
            let mid = f32::midpoint(lo, hi);
            if in_gamut(lab_to_linear([l, lab[1] * mid, lab[2] * mid])) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        linear = lab_to_linear([l, lab[1] * lo, lab[2] * lo]);
    }
    linear.map(|c| {
        let c = c.clamp(0.0, 1.0);
        let s = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round().clamp(0.0, 255.0) as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(target: [u8; 3], anchor: f32, keep_lightness: bool) -> Resolved {
        let target = lab(target);
        Resolved {
            target,
            target_chroma: chromaticity(target),
            keep_lightness,
            anchor,
            textures: Vec::new(),
        }
    }

    #[test]
    fn srgb_round_trips_through_lab() {
        for rgb in [
            [0, 0, 0],
            [255, 255, 255],
            [130, 7, 7],
            [40, 45, 90],
            [200, 170, 130],
        ] {
            let back = lab_to_srgb(lab(rgb));
            for c in 0..3 {
                assert!(back[c].abs_diff(rgb[c]) <= 1, "{rgb:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn retarget_lands_the_anchor_on_the_target_and_keeps_shading() {
        let navy = lab([20, 22, 45]);
        let pick = resolved([150, 190, 230], navy[0], false);
        let zone = chromaticity(navy);
        let lit = retarget(navy, &pick, zone);
        assert!((lit[0] - pick.target[0]).abs() < 0.01);
        let shade = lab([10, 11, 25]);
        let shaded = retarget(shade, &pick, zone);
        assert!(
            shaded[0] < lit[0] - 5.0,
            "the fold stays darker: {shaded:?}"
        );
        let highlight = retarget(lab([60, 66, 120]), &pick, zone);
        assert!(highlight[0] > lit[0] && highlight[0] < 100.0);

        let kept = retarget(shade, &resolved([150, 190, 230], navy[0], true), zone);
        assert!((kept[0] - shade[0]).abs() < 1e-4);
    }

    #[test]
    fn a_hue_change_keeps_lightness_and_darkening_keeps_ratios() {
        for l in [5.0, 20.0, 45.0, 80.0] {
            assert!((relight(l, 30.0, 30.0) - l).abs() < 1e-3);
        }
        let ratio = |a: f32, b: f32| (a + 16.0) / (b + 16.0);
        let (lit, fold) = (relight(60.0, 60.0, 30.0), relight(40.0, 60.0, 30.0));
        assert!((ratio(fold, lit) - ratio(40.0, 60.0)).abs() < 1e-3);
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn edit_moves_only_the_selected_zone_and_blends_between() {
        let navy = feature(lab([20, 22, 45]));
        let red = feature(lab([130, 10, 10]));
        let centers = [navy, red];
        let chroma = centers.map(|c| [c[1] / 50.0, c[2] / 50.0]);
        let pick = resolved([60, 200, 60], lab([130, 10, 10])[0], false);
        let tp = TexturePick {
            zones: vec![false, true],
            areas: None,
            materials: None,
        };
        let picks = [(&pick, &tp)];
        let mut scratch = [0f32; 2];
        let mut run = |rgb| edit(rgb, 0, 0, &centers, &chroma, &picks, &mut scratch);

        assert!(run([20, 22, 45]).is_none_or(|e| e.strength < 0.01));
        let on_red = run([130, 10, 10]).expect("red is selected");
        assert!(on_red.strength > 0.99);
        let out = lab_to_srgb(on_red.lab_out);
        assert!(out[1] > out[0] && out[1] > out[2], "{out:?} is not green");

        // Anti-aliased texels along a navy-to-red edge move by a share that
        // grows with how red they are, with real in-between values.
        let strengths: Vec<f32> = (0..=20u8)
            .map(|step| {
                let t = f32::from(step) / 20.0;
                let mix = |a: u8, b: u8| {
                    (f32::from(a) * (1.0 - t) + f32::from(b) * t)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                run([mix(20, 130), mix(22, 10), mix(45, 10)]).map_or(0.0, |e| e.strength)
            })
            .collect();
        assert!(
            strengths.windows(2).all(|w| w[1] >= w[0] - 1e-3),
            "{strengths:?}"
        );
        assert!(
            strengths.iter().filter(|&&s| s > 0.05 && s < 0.95).count() >= 3,
            "{strengths:?}"
        );
    }

    #[test]
    fn area_and_material_filters_gate_the_pick() {
        let centers = [feature(lab([130, 10, 10]))];
        let chroma = [[0.0, 0.0]];
        let pick = resolved([60, 200, 60], 30.0, false);
        let mut areas = [false; AREA_COUNT];
        areas[BodyArea::Hands as usize] = true;
        let tp = TexturePick {
            zones: vec![true],
            areas: Some(areas),
            materials: Some(vec![false, true]),
        };
        let picks = [(&pick, &tp)];
        let mut scratch = [0f32; 1];
        let hands = BodyArea::Hands as u8;
        let torso = BodyArea::Torso as u8;
        let mut run = |area, material| {
            edit(
                [130, 10, 10],
                area,
                material,
                &centers,
                &chroma,
                &picks,
                &mut scratch,
            )
        };
        assert!(run(hands, 1).is_some());
        assert!(run(torso, 1).is_none());
        assert!(run(hands, 0).is_none());
        assert!(run(UNUSED, 1).is_none());
    }

    #[test]
    fn a_later_pick_paints_over_an_earlier_one() {
        let centers = [feature(lab([130, 10, 10]))];
        let chroma = [chromaticity(lab([130, 10, 10]))];
        let anchor = lab([130, 10, 10])[0];
        let (blue, green) = (
            resolved([40, 60, 220], anchor, false),
            resolved([40, 200, 60], anchor, false),
        );
        let tp = TexturePick {
            zones: vec![true],
            areas: None,
            materials: None,
        };
        let mut scratch = [0f32; 1];
        let e = edit(
            [130, 10, 10],
            0,
            0,
            &centers,
            &chroma,
            &[(&blue, &tp), (&green, &tp)],
            &mut scratch,
        )
        .expect("both picks reach the texel");
        let out = lab_to_srgb(e.lab_out);
        assert!(
            out[1] > out[0] && out[1] > out[2],
            "{out:?}: the later green wins"
        );
        assert!(e.strength > 0.99);
    }

    #[test]
    fn hex_colors_parse() {
        assert_eq!(parse_hex("#88aaff").unwrap(), [0x88, 0xaa, 0xff]);
        assert_eq!(parse_hex("10203a").unwrap(), [0x10, 0x20, 0x3a]);
        assert!(parse_hex("#abc").is_err());
        assert!(parse_hex("#gg0000").is_err());
    }
}
