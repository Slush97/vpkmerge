//! Outfit zones for per-zone hero recoloring.
//!
//! A hero's outfit is already split two ways before any pixel is touched. Most
//! heroes give each garment group its own material (Mina: upper, lower, bag,
//! hair, umbrella), and inside one albedo the artist paints each garment in a
//! few flat colors with shading on top. [`hero_skin_zones`] clusters every
//! albedo the live model samples by painted color, with lightness weighted down
//! so the shading inside one garment does not split it, and reports where on
//! the body each zone sits from the skin bones of the triangles that sample it.
//!
//! UV islands are not used: they follow the exporter's seams, not garments
//! (Calico's whole head is one island, Yamato's atlas is thousands of
//! fragments). Bone areas only name zones here; they never split one.
//!
//! Each zone carries its Lab centroid, which is the key a saved pick matches
//! by: a game update re-clusters and may renumber zones, but the same garment
//! lands on a near-identical centroid. The per-texel zone map is at most
//! [`MAP_EDGE`] px; a bake recomputes soft membership per texel at full size
//! from the centroids, so the map is for previews and picking.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use morphic::model::{Model, SegmentBy};
use morphic::DecodeOptions;
use serde::{Deserialize, Serialize};

use crate::model::{compiled_resource_path, live_hero_materials, open_vpks, read_entry};
use crate::texture_map::{decode_model, has_vertex_color, rgba8};

const ALBEDO_SLOT: &str = "g_tColor";
/// The NPR shadow color: on 17 heroes a painted texture in the albedo's layout,
/// elsewhere a 1x1 constant. A recolor that skips it keeps the old color in shade.
const SHADOW_SLOT: &str = "g_tNprTransmissiveColor";
const ENGINE_DEFAULTS: &str = "materials/default/";

/// Longest edge of the zone and area maps.
pub const MAP_EDGE: u32 = 1024;
/// Shortest long edge of the maps: small textures are upsampled so the UV
/// raster still lands texel centers inside their triangles.
const MIN_MAP_EDGE: u32 = 256;
/// Map value for texels no triangle samples.
pub const UNUSED: u8 = u8::MAX;

/// Lightness weight in the clustering metric. Shading moves L* far more than
/// chromaticity inside one garment, so full weight splits a coat into its shades.
const LIGHTNESS_WEIGHT: f32 = 0.4;
/// Scales the chromaticity axes (a*, b* over L*+16) back to roughly a*b* units
/// at mid lightness, so [`MERGE_DISTANCE`] reads like a Lab distance.
pub(crate) const CHROMA_SCALE: f32 = 50.0;
const INITIAL_CLUSTERS: usize = 12;
const KMEANS_ROUNDS: usize = 25;
const SAMPLE_TEXELS: usize = 40_000;
/// Clusters closer than this in the weighted Lab metric become one zone.
const MERGE_DISTANCE: f32 = 9.0;
/// Chroma under which a color reads as black, grey or white (also where
/// [`color_name`] stops naming a hue).
const NEUTRAL_CHROMA: f32 = 8.0;
/// Zones on different textures closer than this link into one palette swatch.
/// Tighter than [`MERGE_DISTANCE`]: a false link recolors two garments at once.
const LINK_DISTANCE: f32 = 6.0;
/// Zones under this share of the used texels fold into their nearest neighbor.
const MIN_ZONE_SHARE: f32 = 0.004;
/// Body areas under this share of a zone are left out of its name and list.
const MIN_AREA_SHARE: f32 = 0.05;

/// Every recolorable albedo of a hero's live model, split into zones.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkinZones {
    pub codename: String,
    pub model_entry: String,
    /// The hero's paints: zones on different textures that hold the same color
    /// (Bebop's red over five materials) linked into one swatch, largest first.
    /// The pick list; per-zone rows are the override level below it.
    pub palette: Vec<Swatch>,
    /// Body textures first, then weapons; most sampled texels first.
    pub textures: Vec<ZoneTexture>,
    /// Albedo entries a live material names but the pak does not hold.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// Albedos no rendered triangle samples (Mina's 2D portrait head, hidden
    /// teeth): nothing there shows in game.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsampled: Vec<String>,
    /// The [`BodyArea`] each value of an area map stands for, by index.
    pub area_order: [BodyArea; AREA_COUNT],
}

/// One albedo texture and the zones painted on it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneTexture {
    /// Compiled texture entry (`.vtex_c`).
    pub entry: String,
    /// The live materials sampling it as their albedo.
    pub materials: Vec<ZoneMaterial>,
    /// Every material sampling it belongs to a weapon.
    pub weapon: bool,
    pub width: u32,
    pub height: u32,
    pub map_width: u32,
    pub map_height: u32,
    /// Share of the map's texels any triangle samples.
    pub used: f32,
    /// Every texel holds one color: a placeholder, often multiplied by vertex
    /// colors, so its one zone recolors as a constant.
    pub flat: bool,
    /// Largest first; `id` is the value in [`ZoneTexture::zone_map`].
    pub zones: Vec<Zone>,
    /// Zone id per map texel (row-major, top-left origin), [`UNUSED`] where no
    /// triangle samples.
    #[serde(skip)]
    pub zone_map: Vec<u8>,
    /// [`BodyArea`] per map texel, [`UNUSED`] where no triangle samples.
    #[serde(skip)]
    pub area_map: Vec<u8>,
    /// The albedo's RGB at map size.
    #[serde(skip)]
    pub albedo: Vec<u8>,
    /// Set by [`write_zone_maps`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone_map_png: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area_map_png: Option<PathBuf>,
    /// The albedo's RGB at map size, without its alpha (a data channel that
    /// can be 0 where the color is real, which premultiplying viewers erase).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub albedo_png: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_png: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneMaterial {
    /// Compiled material entry (`.vmat_c`).
    pub material: String,
    pub meshes: Vec<String>,
    pub weapon: bool,
    /// Additive blend: a glow shell, not cloth.
    pub additive: bool,
    /// The draw calls carry a non-white vertex color that multiplies the
    /// albedo, so part of this material's color lives in the mesh.
    pub vertex_color: bool,
    /// The material's painted NPR shadow-color texture, which a recolor must
    /// move with the albedo. `None` when the slot is a 1x1 constant or default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_color: Option<String>,
}

/// One painted color family on a texture.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Zone {
    pub id: u8,
    /// Color plus body area, e.g. "dark red · hands".
    pub name: String,
    /// Mean color, `#rrggbb`.
    pub hex: String,
    /// CIE L*a*b* centroid (D65): the stable key saved picks match by.
    pub lab: [f32; 3],
    /// L* at the 10th and 90th percentile: the shading range inside the zone.
    pub lightness: [f32; 2],
    /// Share of the texture's used texels.
    pub share: f32,
    /// Where on the body the zone sits, largest first.
    pub areas: Vec<AreaShare>,
    /// Reads as skin by color and placement. A UI starts it locked.
    pub skin: bool,
    /// Mean clustering feature of the zone's texels: what a bake measures each
    /// texel's membership against.
    #[serde(skip)]
    pub(crate) center: [f32; 3],
}

/// One paint of the hero, linked across the textures that carry it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Swatch {
    pub id: usize,
    /// The name of its largest zone.
    pub name: String,
    /// The mean color of its largest zone, `#rrggbb`.
    pub hex: String,
    /// Weighted Lab centroid of its zones.
    pub lab: [f32; 3],
    /// Share of all sampled texels across the hero's textures.
    pub share: f32,
    pub skin: bool,
    pub members: Vec<ZoneRef>,
}

/// A zone by position: index into [`SkinZones::textures`] and [`Zone::id`].
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ZoneRef {
    pub texture: usize,
    pub zone: u8,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct AreaShare {
    pub area: BodyArea,
    pub share: f32,
}

/// Coarse body area of a skin bone, from its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum BodyArea {
    Hair,
    Hands,
    Feet,
    Head,
    /// Simulated or jiggle cloth: skirts, capes, coat tails, scarves.
    Cloth,
    Arms,
    Legs,
    Torso,
    Other,
}

/// Checked in order; a bone name token matches when it starts with a keyword
/// (`fingers`, `eyelid`). Hands come before arms so `hand_R` is not an arm,
/// and nothing short like `ear` is tested against tokens like `forearm`.
const AREA_KEYWORDS: [(BodyArea, &[&str]); 8] = [
    (
        BodyArea::Hair,
        &["hair", "ponytail", "braid", "bun", "bang", "pigtail"],
    ),
    (
        BodyArea::Hands,
        &[
            "hand", "finger", "thumb", "wrist", "index", "middle", "ring", "pinky", "palm",
        ],
    ),
    (BodyArea::Feet, &["foot", "feet", "toe", "ankle", "heel"]),
    (
        BodyArea::Head,
        &[
            "head", "jaw", "eye", "brow", "lip", "cheek", "nose", "ear", "neck", "mouth", "tongue",
            "teeth", "face",
        ],
    ),
    (
        BodyArea::Cloth,
        &[
            "skirt", "cape", "cloak", "coat", "tail", "scarf", "tassel", "jiggle", "cloth",
            "sleeve", "dress", "shawl", "flap", "ribbon",
        ],
    ),
    (
        BodyArea::Arms,
        &[
            "arm", "forearm", "upperarm", "elbow", "shoulder", "clavicle", "scapula", "bicep",
        ],
    ),
    (BodyArea::Legs, &["leg", "knee", "thigh", "calf", "shin"]),
    (
        BodyArea::Torso,
        &[
            "spine", "chest", "pelvis", "hip", "breast", "belly", "stomach", "waist", "root",
            "torso", "abdomen",
        ],
    ),
];

pub(crate) const AREA_COUNT: usize = 9;

impl BodyArea {
    pub(crate) const ALL: [Self; AREA_COUNT] = [
        Self::Hair,
        Self::Hands,
        Self::Feet,
        Self::Head,
        Self::Cloth,
        Self::Arms,
        Self::Legs,
        Self::Torso,
        Self::Other,
    ];

    /// The area a bone (or, for unskinned meshes, a mesh part) name belongs to.
    #[must_use]
    pub fn from_label(label: &str) -> Self {
        let lower = label.to_ascii_lowercase();
        let tokens: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphabetic())
            .filter(|t| !t.is_empty())
            .collect();
        AREA_KEYWORDS
            .iter()
            .find(|(_, words)| {
                tokens
                    .iter()
                    .any(|t| words.iter().any(|w| t.starts_with(w)))
            })
            .map_or(Self::Other, |(area, _)| *area)
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hair => "hair",
            Self::Hands => "hands",
            Self::Feet => "feet",
            Self::Head => "head",
            Self::Cloth => "cloth",
            Self::Arms => "arms",
            Self::Legs => "legs",
            Self::Torso => "torso",
            Self::Other => "other",
        }
    }

    fn sheet_color(self) -> [u8; 3] {
        match self {
            Self::Hair => [230, 205, 50],
            Self::Hands => [230, 130, 50],
            Self::Feet => [75, 205, 75],
            Self::Head => [230, 155, 180],
            Self::Cloth => [100, 155, 240],
            Self::Arms => [155, 100, 230],
            Self::Legs => [50, 205, 205],
            Self::Torso => [205, 75, 75],
            Self::Other => [128, 128, 128],
        }
    }
}

/// Finds the outfit zones of every albedo `codename`'s live model samples.
/// `vpk` may be a skin mod; `base` is the pak it falls back to.
pub fn hero_skin_zones(
    vpk: impl AsRef<Path>,
    base: Option<&Path>,
    codename: &str,
) -> Result<SkinZones> {
    let live = live_hero_materials(vpk.as_ref(), base, codename)?;
    let Some(model_entry) = live.first().map(|m| m.model_entry.clone()) else {
        bail!("{codename}'s live model draws no materials");
    };
    let vpks = open_vpks(vpk.as_ref(), base)?;
    let model = decode_model(&vpks, &model_entry)?;

    let mut by_albedo: BTreeMap<String, Vec<ZoneMaterial>> = BTreeMap::new();
    for m in &live {
        let painted = |slot: &str| {
            m.textures
                .iter()
                .find(|t| t.slot == slot && !t.compiled_path.starts_with(ENGINE_DEFAULTS))
                .map(|t| t.compiled_path.clone())
        };
        let Some(albedo) = painted(ALBEDO_SLOT) else {
            continue;
        };
        let shadow_color = painted(SHADOW_SLOT).filter(|entry| {
            read_entry(&vpks, entry)
                .and_then(|b| morphic::inspect(&b).ok())
                .is_some_and(|i| i.actual_width.max(i.actual_height) > 4)
        });
        by_albedo.entry(albedo).or_default().push(ZoneMaterial {
            material: compiled_resource_path(&m.material),
            meshes: m.mesh_names.clone(),
            weapon: m.weapon && !m.body,
            additive: m
                .feature_flags
                .iter()
                .any(|(name, v)| name == "F_ADDITIVE_BLEND" && *v != 0),
            vertex_color: has_vertex_color(&model, &m.material),
            shadow_color,
        });
    }

    let mut textures = Vec::new();
    let mut missing = Vec::new();
    let mut unsampled = Vec::new();
    for (entry, materials) in by_albedo {
        let Some(bytes) = read_entry(&vpks, &entry) else {
            missing.push(entry);
            continue;
        };
        let texture = zone_texture(&model, entry.clone(), materials, &bytes)
            .with_context(|| format!("zoning {entry}"))?;
        if texture.zones.is_empty() {
            unsampled.push(entry);
        } else {
            textures.push(texture);
        }
    }
    textures.sort_by(|a, b| {
        a.weapon
            .cmp(&b.weapon)
            .then(sampled(b).total_cmp(&sampled(a)))
    });

    Ok(SkinZones {
        codename: codename.to_owned(),
        model_entry,
        palette: link_palette(&textures),
        textures,
        missing,
        unsampled,
        area_order: BodyArea::ALL,
    })
}

/// Texels of `t` at full size that a triangle samples.
#[allow(clippy::cast_precision_loss)]
fn sampled(t: &ZoneTexture) -> f32 {
    t.used * t.width as f32 * t.height as f32
}

/// Groups zones across textures into one swatch per paint: the closest pair of
/// swatches merges first while they are nearer than [`LINK_DISTANCE`], and skin
/// only links with skin. A near-neutral zone (black, grey, white) only links
/// with zones on the same body area: those colors sit everywhere (stockings,
/// pupils, hair shadow), so linking them by color alone made one pick repaint
/// Mina's eyes along with her stockings. A real paint links across pieces.
fn link_palette(textures: &[ZoneTexture]) -> Vec<Swatch> {
    struct Link {
        center: [f32; 3],
        lab: [f64; 3],
        weight: f32,
        skin: bool,
        neutral: bool,
        area: BodyArea,
        members: Vec<ZoneRef>,
    }
    let mut links: Vec<Link> = Vec::new();
    for (ti, t) in textures.iter().enumerate() {
        for z in &t.zones {
            let weight = z.share * sampled(t);
            links.push(Link {
                center: feature(z.lab),
                lab: z.lab.map(|v| f64::from(v * weight)),
                weight,
                skin: z.skin,
                neutral: chroma_hue(z.lab).0 < NEUTRAL_CHROMA,
                area: z.areas.first().map_or(BodyArea::Other, |a| a.area),
                members: vec![ZoneRef {
                    texture: ti,
                    zone: z.id,
                }],
            });
        }
    }
    loop {
        let mut best = (0, 0, LINK_DISTANCE * LINK_DISTANCE);
        for i in 0..links.len() {
            for j in i + 1..links.len() {
                let (a, b) = (&links[i], &links[j]);
                let compatible =
                    a.skin == b.skin && (!(a.neutral || b.neutral) || a.area == b.area);
                let d = distance2(a.center, b.center);
                if compatible && d < best.2 {
                    best = (i, j, d);
                }
            }
        }
        if best.0 == best.1 {
            break;
        }
        let other = links.remove(best.1);
        let keep = &mut links[best.0];
        let total = (keep.weight + other.weight).max(f32::MIN_POSITIVE);
        for c in 0..3 {
            keep.center[c] =
                (keep.center[c] * keep.weight + other.center[c] * other.weight) / total;
            keep.lab[c] += other.lab[c];
        }
        keep.weight += other.weight;
        keep.neutral |= other.neutral;
        keep.members.extend(other.members);
    }

    let total: f32 = links
        .iter()
        .map(|l| l.weight)
        .sum::<f32>()
        .max(f32::MIN_POSITIVE);
    links.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    links
        .into_iter()
        .enumerate()
        .map(|(id, l)| {
            #[allow(clippy::cast_possible_truncation)]
            let lab = l
                .lab
                .map(|v| (v / f64::from(l.weight.max(f32::MIN_POSITIVE))) as f32);
            let largest = l
                .members
                .iter()
                .max_by(|a, b| {
                    let share = |r: &ZoneRef| textures[r.texture].zones[usize::from(r.zone)].share;
                    share(a).total_cmp(&share(b))
                })
                .map(|r| &textures[r.texture].zones[usize::from(r.zone)]);
            Swatch {
                id,
                name: largest.map_or_else(|| color_name(lab), |z| z.name.clone()),
                hex: largest.map_or_else(String::new, |z| z.hex.clone()),
                lab,
                share: l.weight / total,
                skin: l.skin,
                members: l.members,
            }
        })
        .collect()
}

fn zone_texture(
    model: &Model,
    entry: String,
    materials: Vec<ZoneMaterial>,
    bytes: &[u8],
) -> Result<ZoneTexture> {
    let albedo = decode_albedo(bytes)?;
    let (w, h) = (albedo.map_width, albedo.map_height);
    let keys: BTreeSet<String> = materials
        .iter()
        .map(|m| m.material.to_ascii_lowercase())
        .collect();
    let area_map = area_raster(model, &keys, w, h);
    let used: Vec<usize> = (0..area_map.len())
        .filter(|&i| area_map[i] != UNUSED)
        .collect();

    let rgb_at = |i: usize| {
        [
            albedo.rgb[i * 3],
            albedo.rgb[i * 3 + 1],
            albedo.rgb[i * 3 + 2],
        ]
    };
    let first = used.first().map(|&i| rgb_at(i));
    let flat = first.is_some_and(|c| {
        used.iter()
            .all(|&i| rgb_at(i).iter().zip(c).all(|(a, b)| a.abs_diff(b) <= 2))
    });

    let features: Vec<[f32; 3]> = used.iter().map(|&i| feature(lab(rgb_at(i)))).collect();
    let labels = if flat || used.is_empty() {
        vec![0; used.len()]
    } else {
        cluster(&features)
    };

    let zone_count = labels.iter().max().map_or(0, |&m| m + 1);
    let mut stats = vec![ZoneStats::default(); zone_count];
    for (k, &i) in used.iter().enumerate() {
        stats[labels[k]].add(rgb_at(i), features[k], area_map[i]);
    }
    let mut zone_map = vec![UNUSED; area_map.len()];
    for (k, &i) in used.iter().enumerate() {
        zone_map[i] = u8::try_from(labels[k]).unwrap_or(UNUSED - 1);
    }

    #[allow(clippy::cast_precision_loss)]
    let total = used.len().max(1) as f32;
    let zones = stats
        .iter()
        .enumerate()
        .map(|(id, s)| s.zone(u8::try_from(id).unwrap_or(UNUSED - 1), total))
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let used_share = used.len() as f32 / area_map.len().max(1) as f32;

    Ok(ZoneTexture {
        weapon: materials.iter().all(|m| m.weapon),
        entry,
        materials,
        width: albedo.width,
        height: albedo.height,
        map_width: w,
        map_height: h,
        used: used_share,
        flat,
        zones,
        zone_map,
        area_map,
        albedo: albedo.rgb,
        zone_map_png: None,
        area_map_png: None,
        albedo_png: None,
        sheet_png: None,
    })
}

struct Albedo {
    width: u32,
    height: u32,
    map_width: u32,
    map_height: u32,
    /// RGB at map size.
    rgb: Vec<u8>,
}

/// Decodes the smallest mip still at least map size and resizes it to the map.
fn decode_albedo(bytes: &[u8]) -> Result<Albedo> {
    let info = morphic::inspect(bytes).context("reading texture header")?;
    let (width, height) = (u32::from(info.actual_width), u32::from(info.actual_height));
    let (map_width, map_height) = map_dims(width, height);
    let mut mip = 0u8;
    while mip + 1 < info.mip_count {
        let (w, h) = info.actual_mip_dims(mip + 1);
        if w < map_width || h < map_height {
            break;
        }
        mip += 1;
    }
    let image = morphic::decode_at(
        bytes,
        &DecodeOptions {
            mip,
            slice: 0,
            face: 0,
        },
    )
    .context("decoding texture")?;
    let (mw, mh) = info.actual_mip_dims(mip);
    let rgba = image::RgbaImage::from_raw(mw, mh, rgba8(&morphic::crop_to_actual(&image, mw, mh)))
        .context("texture buffer size mismatch")?;
    let rgba = if (mw, mh) == (map_width, map_height) {
        rgba
    } else {
        image::imageops::resize(
            &rgba,
            map_width,
            map_height,
            image::imageops::FilterType::Triangle,
        )
    };
    let rgb = rgba
        .pixels()
        .flat_map(|p| [p.0[0], p.0[1], p.0[2]])
        .collect();
    Ok(Albedo {
        width,
        height,
        map_width,
        map_height,
        rgb,
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn map_dims(width: u32, height: u32) -> (u32, u32) {
    let long = width.max(height).max(1);
    let scale = f64::from(long.clamp(MIN_MAP_EDGE, MAP_EDGE)) / f64::from(long);
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

/// [`BodyArea`] per texel of the draw calls whose material is in `materials`.
/// Bone regions come largest first, so smaller ones win where UVs overlap.
pub(crate) fn area_raster(model: &Model, materials: &BTreeSet<String>, w: u32, h: u32) -> Vec<u8> {
    let segs = morphic::model::segments_where(model, SegmentBy::Bone, &|_, p| {
        materials.contains(&compiled_resource_path(&p.material).to_ascii_lowercase())
    });
    let mut out = vec![UNUSED; w as usize * h as usize];
    for s in &segs {
        let area = BodyArea::from_label(&s.label) as u8;
        s.for_each_texel(w, h, |t| out[t] = area);
    }
    out
}

// ------------------------------------------------------------------ color

/// sRGB to CIE L*a*b* (D65).
pub(crate) fn lab(rgb: [u8; 3]) -> [f32; 3] {
    let lin = rgb.map(|c| {
        let c = f32::from(c) / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    let xyz = [
        (0.412_4 * lin[0] + 0.357_6 * lin[1] + 0.180_5 * lin[2]) / 0.950_47,
        0.212_6 * lin[0] + 0.715_2 * lin[1] + 0.072_2 * lin[2],
        (0.019_3 * lin[0] + 0.119_2 * lin[1] + 0.950_5 * lin[2]) / 1.088_83,
    ];
    let [fx, fy, fz] = xyz.map(|t| {
        if t > 0.008_856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    });
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// The clustering point for a Lab color: lightness weighted down, and a*, b*
/// divided by L*+16. Shading a paint multiplies its linear RGB, which scales
/// L*+16, a* and b* by the same factor, so the ratios hold still and a dark
/// shade lands on its paint instead of on a duller color of its own.
pub(crate) fn feature(lab: [f32; 3]) -> [f32; 3] {
    let scale = CHROMA_SCALE / (lab[0] + 16.0);
    [lab[0] * LIGHTNESS_WEIGHT, lab[1] * scale, lab[2] * scale]
}

pub(crate) fn distance2(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

fn chroma_hue(lab: [f32; 3]) -> (f32, f32) {
    (
        lab[1].hypot(lab[2]),
        lab[2].atan2(lab[1]).to_degrees().rem_euclid(360.0),
    )
}

/// A plain color word for a Lab color, coarse on purpose: it names a zone in
/// a list next to its swatch, it does not have to identify it.
fn color_name(lab: [f32; 3]) -> String {
    let (l, (c, h)) = (lab[0], chroma_hue(lab));
    if c < NEUTRAL_CHROMA {
        return match l {
            l if l < 20.0 => "black",
            l if l < 45.0 => "dark grey",
            l if l < 70.0 => "grey",
            l if l < 88.0 => "light grey",
            _ => "white",
        }
        .to_owned();
    }
    let hue = match h {
        h if !(10.0..340.0).contains(&h) => "pink",
        h if h < 45.0 => "red",
        h if h < 100.0 && c < 35.0 && l < 45.0 => "brown",
        h if h < 100.0 && c < 35.0 => "tan",
        h if h < 70.0 => "orange",
        h if h < 100.0 && l < 80.0 => "gold",
        h if h < 100.0 => "yellow",
        h if h < 170.0 => "green",
        h if h < 230.0 => "teal",
        h if h < 300.0 && l < 30.0 => "navy",
        h if h < 300.0 => "blue",
        _ => "purple",
    };
    let shade = if l < 30.0 && hue != "navy" && hue != "brown" {
        "dark "
    } else if l > 75.0 {
        "light "
    } else {
        ""
    };
    format!("{shade}{hue}")
}

// ------------------------------------------------------------- clustering

/// Labels each feature with a zone, zones numbered largest first.
fn cluster(features: &[[f32; 3]]) -> Vec<usize> {
    let mut rng = SplitMix(0x5EED_2016);
    let sample: Vec<[f32; 3]> = if features.len() <= SAMPLE_TEXELS {
        features.to_vec()
    } else {
        (0..SAMPLE_TEXELS)
            .map(|_| features[rng.below(features.len())])
            .collect()
    };
    let centers = kmeans(&sample, INITIAL_CLUSTERS, &mut rng);
    let nearest = |f: [f32; 3]| {
        (0..centers.len())
            .min_by(|&a, &b| distance2(f, centers[a]).total_cmp(&distance2(f, centers[b])))
            .unwrap_or(0)
    };
    let labels: Vec<usize> = features.iter().map(|&f| nearest(f)).collect();

    // Merge groups of clusters: tiny ones into their nearest neighbor, then
    // any pair closer than MERGE_DISTANCE, each time the closest pair first.
    let mut groups: Vec<Group> = (0..centers.len())
        .map(|c| Group::of(c, features, &labels))
        .filter(|g| g.count > 0)
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let min_count = (features.len() as f32 * MIN_ZONE_SHARE).ceil();
    loop {
        if groups.len() < 2 {
            break;
        }
        #[allow(clippy::cast_precision_loss)]
        let smallest = (0..groups.len())
            .min_by_key(|&i| groups[i].count)
            .filter(|&i| (groups[i].count as f32) < min_count);
        let pair = if let Some(i) = smallest {
            let j = (0..groups.len())
                .filter(|&j| j != i)
                .min_by(|&a, &b| {
                    distance2(groups[i].center, groups[a].center)
                        .total_cmp(&distance2(groups[i].center, groups[b].center))
                })
                .unwrap_or(i);
            (i, j)
        } else {
            let mut best = (0, 0, f32::INFINITY);
            for i in 0..groups.len() {
                for j in i + 1..groups.len() {
                    let d = distance2(groups[i].center, groups[j].center);
                    if d < best.2 {
                        best = (i, j, d);
                    }
                }
            }
            if best.2 >= MERGE_DISTANCE * MERGE_DISTANCE {
                break;
            }
            (best.0, best.1)
        };
        let (keep, gone) = (pair.0.min(pair.1), pair.0.max(pair.1));
        let other = groups.remove(gone);
        groups[keep].absorb(other);
    }

    groups.sort_by_key(|g| std::cmp::Reverse(g.count));
    let mut zone_of = vec![0usize; centers.len()];
    for (zone, g) in groups.iter().enumerate() {
        for &c in &g.members {
            zone_of[c] = zone;
        }
    }
    labels.into_iter().map(|c| zone_of[c]).collect()
}

struct Group {
    members: Vec<usize>,
    center: [f32; 3],
    count: usize,
}

impl Group {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn of(cluster: usize, features: &[[f32; 3]], labels: &[usize]) -> Self {
        let mut sum = [0f64; 3];
        let mut count = 0usize;
        for (f, _) in features.iter().zip(labels).filter(|(_, &l)| l == cluster) {
            for c in 0..3 {
                sum[c] += f64::from(f[c]);
            }
            count += 1;
        }
        let n = count.max(1) as f64;
        Self {
            members: vec![cluster],
            center: sum.map(|s| (s / n) as f32),
            count,
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn absorb(&mut self, other: Self) {
        let (a, b) = (self.count as f32, other.count as f32);
        let total = (a + b).max(1.0);
        for c in 0..3 {
            self.center[c] = (self.center[c] * a + other.center[c] * b) / total;
        }
        self.count += other.count;
        self.members.extend(other.members);
    }
}

/// k-means++ seeding then Lloyd rounds. Stops seeding early when every point
/// already sits on a center (fewer distinct colors than `k`).
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn kmeans(points: &[[f32; 3]], k: usize, rng: &mut SplitMix) -> Vec<[f32; 3]> {
    let mut centers = vec![points[rng.below(points.len())]];
    let mut nearest: Vec<f32> = points.iter().map(|&p| distance2(p, centers[0])).collect();
    while centers.len() < k {
        let total: f64 = nearest.iter().map(|&d| f64::from(d)).sum();
        if total <= 0.0 {
            break;
        }
        let mut pick = rng.unit() * total;
        let mut chosen = points.len() - 1;
        for (i, &d) in nearest.iter().enumerate() {
            pick -= f64::from(d);
            if pick <= 0.0 {
                chosen = i;
                break;
            }
        }
        let c = points[chosen];
        centers.push(c);
        for (n, &p) in nearest.iter_mut().zip(points) {
            *n = n.min(distance2(p, c));
        }
    }
    for _ in 0..KMEANS_ROUNDS {
        let mut sums = vec![([0f64; 3], 0usize); centers.len()];
        for &p in points {
            let best = (0..centers.len())
                .min_by(|&a, &b| distance2(p, centers[a]).total_cmp(&distance2(p, centers[b])))
                .unwrap_or(0);
            for (sum, v) in sums[best].0.iter_mut().zip(p) {
                *sum += f64::from(v);
            }
            sums[best].1 += 1;
        }
        for (center, (sum, n)) in centers.iter_mut().zip(sums) {
            if n > 0 {
                *center = sum.map(|s| (s / n as f64) as f32);
            }
        }
    }
    centers
}

/// Deterministic, so the same build always yields the same zones.
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[allow(clippy::cast_possible_truncation)]
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    #[allow(clippy::cast_precision_loss)]
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

// ------------------------------------------------------------- zone stats

#[derive(Clone)]
struct ZoneStats {
    rgb: [u64; 3],
    feature: [f64; 3],
    lightness: [u32; 101],
    areas: [usize; AREA_COUNT],
    count: usize,
}

impl Default for ZoneStats {
    fn default() -> Self {
        Self {
            rgb: [0; 3],
            feature: [0.0; 3],
            lightness: [0; 101],
            areas: [0; AREA_COUNT],
            count: 0,
        }
    }
}

impl ZoneStats {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn add(&mut self, rgb: [u8; 3], feature: [f32; 3], area: u8) {
        for (sum, v) in self.rgb.iter_mut().zip(rgb) {
            *sum += u64::from(v);
        }
        for (sum, v) in self.feature.iter_mut().zip(feature) {
            *sum += f64::from(v);
        }
        self.lightness[lab(rgb)[0].round().clamp(0.0, 100.0) as usize] += 1;
        self.areas[usize::from(area).min(AREA_COUNT - 1)] += 1;
        self.count += 1;
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn zone(&self, id: u8, total: f32) -> Zone {
        let n = self.count.max(1);
        let mean = self.rgb.map(|s| (s / n as u64) as u8);
        let lab = lab(mean);
        let percentile = |p: f32| {
            let target = (n as f32 * p).ceil() as u32;
            let mut seen = 0u32;
            for (l, &c) in self.lightness.iter().enumerate() {
                seen += c;
                if seen >= target {
                    return l as f32;
                }
            }
            100.0
        };
        let mut areas: Vec<AreaShare> = BodyArea::ALL
            .iter()
            .zip(self.areas)
            .map(|(&area, c)| AreaShare {
                area,
                share: c as f32 / n as f32,
            })
            .filter(|a| a.share >= MIN_AREA_SHARE)
            .collect();
        areas.sort_by(|a, b| b.share.total_cmp(&a.share));

        let (c, h) = chroma_hue(lab);
        let fleshy: f32 = areas
            .iter()
            .filter(|a| {
                matches!(
                    a.area,
                    BodyArea::Head
                        | BodyArea::Hands
                        | BodyArea::Arms
                        | BodyArea::Torso
                        | BodyArea::Legs
                        | BodyArea::Feet
                )
            })
            .map(|a| a.share)
            .sum();
        // Pale pink skin (Mina's face) sits near 15 degrees, tan skin near 60.
        let skin = (5.0..75.0).contains(&h)
            && (5.0..40.0).contains(&c)
            && (35.0..90.0).contains(&lab[0])
            && fleshy >= 0.5;

        let color = if skin {
            "skin tone".to_owned()
        } else {
            color_name(lab)
        };
        // Props and unskinned parts read as "other": the material heading a UI
        // lists the zone under already names them.
        let placed: Vec<&str> = areas
            .iter()
            .filter(|a| a.share >= 0.25 && a.area != BodyArea::Other)
            .take(2)
            .map(|a| a.area.as_str())
            .collect();
        let name = if placed.is_empty() {
            color
        } else {
            format!("{color} · {}", placed.join(" + "))
        };

        Zone {
            id,
            name,
            hex: format!("#{:02x}{:02x}{:02x}", mean[0], mean[1], mean[2]),
            lab,
            lightness: [percentile(0.1), percentile(0.9)],
            share: self.count as f32 / total,
            areas,
            skin,
            center: self.feature.map(|s| (s / n as f64) as f32),
        }
    }
}

// ----------------------------------------------------------------- output

/// Writes, per texture, `<stem>.zones.png` (8-bit zone id per texel, 255 where
/// unused), `<stem>.areas.png` (index into [`SkinZones::area_order`] per texel,
/// 255 where unused), `<stem>.albedo.png` (the albedo's RGB at map size) and
/// `<stem>.sheet.png` (albedo | zones in their mean colors | body areas) into
/// `out_dir`, and records the paths on `zones`.
pub fn write_zone_maps(zones: &mut SkinZones, out_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    for t in &mut zones.textures {
        let stem = t
            .entry
            .rsplit('/')
            .next()
            .unwrap_or(&t.entry)
            .trim_end_matches(".vtex_c")
            .to_owned();
        let (w, h) = (t.map_width, t.map_height);

        let map_png = out_dir.join(format!("{stem}.zones.png"));
        image::GrayImage::from_raw(w, h, t.zone_map.clone())
            .context("zone map size mismatch")?
            .save(&map_png)
            .with_context(|| format!("writing {}", map_png.display()))?;
        let area_png = out_dir.join(format!("{stem}.areas.png"));
        image::GrayImage::from_raw(w, h, t.area_map.clone())
            .context("area map size mismatch")?
            .save(&area_png)
            .with_context(|| format!("writing {}", area_png.display()))?;
        let albedo_png = out_dir.join(format!("{stem}.albedo.png"));
        image::RgbImage::from_raw(w, h, t.albedo.clone())
            .context("albedo size mismatch")?
            .save(&albedo_png)
            .with_context(|| format!("writing {}", albedo_png.display()))?;

        let swatches: Vec<[u8; 3]> = t.zones.iter().map(|z| hex_rgb(&z.hex)).collect();
        let mut sheet = image::RgbImage::new(w * 3, h);
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                let albedo = [t.albedo[i * 3], t.albedo[i * 3 + 1], t.albedo[i * 3 + 2]];
                let zone = swatches
                    .get(usize::from(t.zone_map[i]))
                    .copied()
                    .unwrap_or([0; 3]);
                let area = BodyArea::ALL
                    .get(usize::from(t.area_map[i]))
                    .map_or([0; 3], |a| a.sheet_color());
                sheet.put_pixel(x, y, image::Rgb(albedo));
                sheet.put_pixel(w + x, y, image::Rgb(zone));
                sheet.put_pixel(2 * w + x, y, image::Rgb(area));
            }
        }
        let sheet_png = out_dir.join(format!("{stem}.sheet.png"));
        sheet
            .save(&sheet_png)
            .with_context(|| format!("writing {}", sheet_png.display()))?;

        t.zone_map_png = Some(map_png);
        t.area_map_png = Some(area_png);
        t.albedo_png = Some(albedo_png);
        t.sheet_png = Some(sheet_png);
    }
    Ok(())
}

fn hex_rgb(hex: &str) -> [u8; 3] {
    let byte = |i: usize| {
        hex.get(1 + i * 2..3 + i * 2)
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .unwrap_or(0)
    };
    [byte(0), byte(1), byte(2)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bone_names_map_to_areas() {
        for (bone, area) in [
            ("hand_R", BodyArea::Hands),
            ("finger_index_0_L", BodyArea::Hands),
            ("arm_lower_R_TWIST1", BodyArea::Arms),
            ("forearm_L", BodyArea::Arms),
            ("skirt_b_1_L", BodyArea::Cloth),
            ("spine_1", BodyArea::Torso),
            ("neck_0", BodyArea::Head),
            ("leg_upper_L", BodyArea::Legs),
            ("ankle_R", BodyArea::Feet),
            ("hair_front_0", BodyArea::Hair),
            ("umbrella", BodyArea::Other),
        ] {
            assert_eq!(BodyArea::from_label(bone), area, "{bone}");
        }
    }

    #[test]
    fn lab_matches_reference_values() {
        let white = lab([255, 255, 255]);
        assert!((white[0] - 100.0).abs() < 0.1 && white[1].abs() < 0.1 && white[2].abs() < 0.1);
        let red = lab([255, 0, 0]);
        assert!((red[0] - 53.2).abs() < 0.3 && (red[1] - 80.1).abs() < 0.5);
    }

    #[test]
    fn shading_stays_in_one_zone_and_colors_split() {
        // Two garments: a navy coat in three shades and a red lining in two.
        let mut features = Vec::new();
        for (rgb, n) in [
            ([20, 22, 45], 400),
            ([35, 38, 70], 400),
            ([50, 55, 95], 400),
            ([130, 10, 10], 300),
            ([90, 5, 8], 300),
        ] {
            features.extend(std::iter::repeat_n(feature(lab(rgb)), n));
        }
        let labels = cluster(&features);
        let coat = labels[0];
        assert!(labels[..1200].iter().all(|&l| l == coat));
        let lining = labels[1200];
        assert_ne!(coat, lining);
        assert!(labels[1200..].iter().all(|&l| l == lining));
    }

    #[test]
    fn color_names_are_plain() {
        assert_eq!(color_name(lab([130, 7, 7])), "dark red");
        assert_eq!(color_name(lab([200, 40, 40])), "red");
        assert_eq!(color_name(lab([20, 20, 22])), "black");
        assert_eq!(color_name(lab([40, 45, 90])), "navy");
        assert_eq!(color_name(lab([200, 170, 130])), "tan");
        assert_eq!(color_name(lab([214, 165, 109])), "gold");
    }
}
