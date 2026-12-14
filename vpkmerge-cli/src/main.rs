use anyhow::{Context, Result};
mod workshop;
use clap::{Args, Parser, Subcommand};
use std::path::{Path, PathBuf};
use vpkmerge_core::{
    bake_uv_atlas, bake_uv_mask, edit_model_geometry, embed_metadata, export_femodel_json,
    export_hero_model, export_model, extract_portraits, hero_model_entry, import_clone,
    import_soul_container_clone, inspect_models, live_hero_entries, live_hero_materials, merge,
    model_draw_call_targets, model_uv_segments, model_vertex_targets, split, urn_target,
    AddonMetadata, AnimOptions, CollisionPolicy, EmbedReport, GeometryEdit, GlbOptions,
    MergeOptions, ModelPartSelector, NormalSynthesis, OverlapPolicy, PanoramaBuildOptions,
    PanoramaDumpOptions, PathPredicate, PortraitInfo, PoseSelection, SegmentBy, SoulGlow,
    SoulImportCloneOptions, SoulOrient, SoundEvents, SplitOptions, SplitOutput,
};

#[derive(Parser)]
#[command(
    name = "vpkmerge",
    version,
    about = "Combine multiple VPK files into one (or split one into many).",
    long_about = "Combine multiple Valve Pak (VPK) files into one. Built for Deadlock \
                  modding so players can consolidate several mods into a single addon VPK.\n\
                  \n\
                  By default, later inputs win on path collision. Use --strict to refuse to \
                  merge when paths collide.\n\
                  \n\
                  See `vpkmerge split --help` for the inverse operation (one VPK to many).",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Command>,

    /// Output VPK path. Parent directory is created if missing.
    output: Option<PathBuf>,

    /// Input VPK paths. At least 2 required (validated by the engine).
    #[arg(num_args = 0..)]
    inputs: Vec<PathBuf>,

    /// Error out on any path collision instead of letting later inputs win.
    #[arg(long)]
    strict: bool,

    /// Print each path that gets overridden by a later input.
    #[arg(short, long)]
    verbose: bool,

    /// Embed an extra arbitrary file into the merged VPK: `--extra-file
    /// ENTRY=LOCALPATH` (repeatable). LOCALPATH is read from disk and written at
    /// the VPK entry path ENTRY (subdirectories allowed). Extras behave as one
    /// final, highest-priority input: on a collision with a merged entry the
    /// extra file wins, the override is counted and printed by `--verbose`, and
    /// `--strict` refuses it like any other conflict. Lets a caller stamp its
    /// own files (e.g. `addoninfo.txt`, `grimoire_meta.json`) without the tool
    /// understanding them.
    #[arg(long = "extra-file", value_name = "ENTRY=PATH")]
    extra_file: Vec<String>,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Targeted material and movement effect editing for the workshop.
    Workshop(workshop::WorkshopArgs),
    /// Inspect an SDK or compile staged addon sources through Proton.
    Sdk(SdkCmd),
    /// Check compiled KV3 resources against the game schema, or describe a
    /// schema class for editors.
    Schema(SchemaCmd),
    /// Keep a mod as replayable edits (JSON Lines): decompile game sources into
    /// a content tree, change schema-checked values, and replay recipes onto a
    /// new game build, reporting values the game changed since.
    Recipe(RecipeCmd),
    /// Route entries from one VPK into N output VPKs by path predicate.
    Split(SplitCmd),

    /// Extract and decode hero portrait/card art from a VPK to PNG.
    Portrait(PortraitCmd),

    /// Inspect compiled models (`.vmdl_c`) in a VPK: block structure,
    /// mesh-part count, embedded geometry, and skeleton/physics presence.
    Model(ModelCmd),

    /// Decode a soundevents (`.vsndevts_c`) file to JSON, optionally edit clip
    /// paths / params and re-emit an uncompressed (loadable) file.
    Soundevents(SoundeventsCmd),

    /// Recolor a texture (`.vtex_c`) by shifting every pixel's hue to a target
    /// (keeping saturation + value), then re-encode in the texture's own
    /// format. Built for the Deadlock ability-VFX recolor: pack the result at
    /// the base entry path and it overrides in place, no `.vmat_c` edit needed.
    Texture(TextureCmd),

    /// Read a compiled texture's original dimensions without decoding its pixels.
    TextureInfo(TextureInfoCmd),

    /// Export a Source 2 cubemap texture (`.vtex_c`) to six Radiance `.hdr`
    /// face files (px/nx/py/ny/pz/nz.hdr, in `[+X, -X, +Y, -Y, +Z, -Z]` order).
    /// Decode-only: ships a real Deadlock IBL probe to the grimoire three.js
    /// viewer, e.g. `vpkmerge cubemap
    /// materials/skybox/sky_dl_dusk_ibl_exr_3dabb6cd.vtex_c --from-vpk
    /// pak01_dir.vpk --out-dir dusk-ibl`.
    Cubemap(CubemapCmd),

    /// Print a compiled KV3 resource (`.vpcf_c`, `.vsndevts_c`, ...) as the KV3
    /// text resourcecompiler takes as input, value flags and format GUID kept.
    /// For particles and soundevents that text is the editable source.
    Decompile(DecompileCmd),

    /// Decode a 2D texture to linear Radiance HDR without clipping bright pixels.
    TextureHdr(TextureHdrCmd),

    /// Export all volume slices to a VTV1 RGBA pixel buffer, preserving data channels.
    TextureVolume(TextureVolumeCmd),

    /// Recolor a hero's full ability VFX (particles + color textures + baked
    /// vertex colors) to one hue and pack it into a single addon VPK. The
    /// one-call bridge for a mod manager: composes all three recolor mechanisms
    /// over a built-in per-hero recipe. Run with an unknown codename to list the
    /// pinned set.
    RecolorHero(RecolorHeroCmd),

    /// Recolor a hero's full ability VFX as a static prism/rainbow and pack it
    /// into a single addon VPK. Same composition as `recolor-hero`, but instead
    /// of one target hue it spreads each effect's existing color/tint scalars
    /// across a spectrum (gradient stops become spectral ramps, themed by effect
    /// type) so the VFX reads as a moving rainbow in game. Same pinned heroes as
    /// `recolor-hero`; run `rainbow-scan` first to see which carry the richest
    /// spectrum.
    Prism(PrismCmd),

    /// Paint a hero skin with procedural trippy patterns and VMAT scroll, including
    /// hero-specific weapons when requested.
    TrippySkin(TrippySkinCmd),

    /// Paint and animate a hero's ability/weapon VFX with procedural trippy color
    /// themes, using the same pinned recipes as prism/recolor.
    TrippyVfx(TrippyVfxCmd),

    /// Render the procedural trippy pattern as a sprite-sheet PNG (frames left
    /// to right) for a live UI preview. Pure pattern generation from the same
    /// function the skin/VFX bakes use: reads no VPK, runs in milliseconds.
    TrippyPreview(TrippyPreviewCmd),

    /// Find a hero's outfit zones for recoloring: every albedo the live model
    /// samples, clustered by painted color (a garment and its shading stay one
    /// zone) and named by color and body area. `--out-dir` writes each texture's
    /// zone-id map and a review sheet (albedo | zones | body areas).
    SkinZones(SkinZonesCmd),

    /// Recolor a hero's outfit by zone, paint, material or body area (any mix,
    /// all must hold) and pack the changed albedos, their painted shadow colors
    /// and outline tints into one addon VPK. Shading is kept; skin is left alone
    /// unless a pick names it. Selectors use the ids `skin-zones` prints;
    /// `--picks` takes the JSON form keyed by Lab centroids, which survives
    /// game updates.
    SkinRecolor(SkinRecolorCmd),

    /// Scan pinned hero recipes for rainbow / animated-rainbow VFX support.
    RainbowScan(RainbowScanCmd),

    /// QA every pinned hero recolor recipe against a live pak: stale paths,
    /// entries that don't patch or decode, pinned assets that bleed into other
    /// heroes or hit data channels / skin / UI cues, and color carriers the
    /// recipe misses. Exits non-zero when any hero fails (or warns, with
    /// `--strict`). `--json` is the machine report for agents and CI.
    RecolorQa(RecolorQaCmd),

    /// Detect mods that ship a stale `.vdata_c` (`scripts/heroes.vdata_c`,
    /// `abilities.vdata_c`, ...). A shipped copy overrides the whole file in
    /// game, so fields Valve added since the mod was built are deleted. Compares
    /// each mod's copies against the game's pak and reports missing fields.
    VdataCheck(VdataCheckCmd),

    /// Detect and heal model swaps built before Deadlock re-framed the
    /// `root_motion` attachments (camera pivots, aim, zipline, lean). Such a
    /// model breaks the hero's camera in game. `check` compares each mod's
    /// models against the game's; `heal` copies the game's attachment offsets
    /// and rotations onto the stale ones in place and repacks the VPK.
    Attachments(AttachmentsCmd),

    /// Restore missing game data, localization, sound bindings and verified animation interfaces.
    Compatibility(CompatibilityCmd),

    /// Style hero material shader parameters (`.vmat_c`): gemstone sheen, glass,
    /// solid-ink NPR outlines, unlit, or full-PBR flips, via presets or raw
    /// `--set-*` edits packed into an addon VPK. `--list` surveys the targeted
    /// materials (shader, feature flags, bound texture channels) first.
    Vmat(VmatCmd),

    /// Build a custom icon/hero-card addon from user PNGs. Each `--set
    /// ENTRY=PNG` replaces the image of the base game's texture at ENTRY (read
    /// from `--template-vpk`, e.g. `pak01_dir.vpk`) with the PNG, resized to
    /// that texture's own dimensions, then packs every result at its entry path
    /// into one addon VPK so it overrides the base art in place. Built for the
    /// Locker custom hero-card upload: pass one `--set` per card variant.
    Icon(IconCmd),

    /// Swap one Deadlock sound clip with your own MP3. Reads the clip's `.vsnd_c`
    /// from `--from-vpk` as a donor template, mints a new container around your
    /// `--audio` MP3 (rate/channels/duration parsed from the MP3, no ffmpeg), and
    /// packs it at the clip's entry path so it overrides in place. The Foundry
    /// sound-swap backbone: drop audio -> mint -> addon VPK -> install.
    Soundswap(SoundswapCmd),

    /// Build a custom soul-container override VPK from a user `.glb`. `import`
    /// clones the model's mesh into the stock soul container, atlases its
    /// materials into one albedo, fits it to the orb's bounds, and (by default)
    /// recolors the soul-glow particles to the model's dominant hue. `import-urn`
    /// retargets the same clone pipeline at the carryable Idol/urn objective. The
    /// one-call bridge for Grimoire's drag-and-drop soul-container / urn import.
    SoulContainer(SoulContainerCmd),

    /// Build the Foundry asset catalog from a Deadlock VPK. `voiceline` emits the
    /// searchable VO-sound index (one row per `soundevents/vo` event), the
    /// browse-and-swap backbone for a sound picker.
    Catalog(CatalogCmd),

    /// Dump HUD/Panorama-heavy VPKs into a readable workspace. Extracts
    /// `.vjs_c` / `.vcss_c` / `.vxml_c` source where possible, decodes readable
    /// PNG/MP3/WAV/JSON asset sidecars, copies raw compiled entries under `_raw`,
    /// and writes `_manifest.json` for rebuild tooling.
    Panorama(PanoramaCmd),

    /// Patch an identity file (`addoninfo.txt`) into an already-built VPK that
    /// has no way to trace it back to its source, e.g. a `GameBanana` download
    /// or one of this project's own older releases with no embedded metadata.
    /// Mirrors the classic Source engine "`AddonInfo`" `KeyValues` block,
    /// extended with a few `GameBanana` fields. Every original entry is
    /// preserved unchanged; only `addoninfo.txt` is added or replaced.
    Metadata(MetadataCmd),
}

#[derive(Args)]
struct PanoramaCmd {
    #[command(subcommand)]
    action: PanoramaAction,
}

#[derive(Subcommand)]
enum PanoramaAction {
    /// Dump a HUD/Panorama mod VPK to a readable directory. By default this dumps
    /// every entry, because HUD mods often include non-`panorama/` assets
    /// referenced by the UI. Use `--panorama-only` or `--prefix` to narrow it.
    Dump(PanoramaDumpArgs),

    /// Rebuild a dumped Panorama workspace into an override VPK. Recompiles
    /// edited `.vjs` / `.vcss` / `.vsvg` sources into their compiled resource
    /// containers and preserves unchanged raw compiled resources for sidecars
    /// that are decode-only today.
    Build(PanoramaBuildArgs),
}

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)]
struct PanoramaDumpArgs {
    /// VPK to dump, e.g. a HUD mod `pak02_dir.vpk`.
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Output directory for the readable workspace.
    #[arg(long, value_name = "DIR")]
    out_dir: PathBuf,

    /// Only dump entries under `panorama/`.
    #[arg(long)]
    panorama_only: bool,

    /// Only dump entries matching this prefix. Repeatable. Prefixes are
    /// Combined with `--panorama-only` when both are present.
    #[arg(long, value_name = "PREFIX")]
    prefix: Vec<String>,

    /// Do not write `_raw/<entry>` compiled/raw copies.
    #[arg(long)]
    no_raw: bool,

    /// Also export every stored texture mip as RGBA PNG with a .mips.json sidecar.
    #[arg(long)]
    mips: bool,

    /// Emit the full report JSON to stdout instead of the short summary.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PanoramaBuildArgs {
    /// Readable workspace produced by `vpkmerge panorama dump`.
    #[arg(long, value_name = "DIR")]
    workspace: PathBuf,

    /// Output addon VPK path.
    #[arg(long, value_name = "VPK")]
    output: PathBuf,

    /// Permit changed decode-only sidecars (XML/PNG/audio/soundevents JSON) and
    /// pack their previous compiled raw resource unchanged.
    #[arg(long)]
    allow_stale_raw: bool,

    /// Emit the full report JSON to stdout instead of the short summary.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct MetadataCmd {
    /// VPK to patch. Every existing entry is preserved unchanged; only
    /// `addoninfo.txt` is added or replaced.
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Addon title (`addontitle`). Required (with `--author`) whenever any
    /// typed addoninfo field is given, so a generated `addoninfo.txt` can
    /// never carry empty identity fields. Omit every typed field when
    /// bringing your own `addoninfo.txt` via `--extra-file`.
    #[arg(long, value_name = "TITLE", requires = "author")]
    title: Option<String>,

    /// Addon author (`addonauthor`). Required together with `--title`.
    #[arg(long, value_name = "AUTHOR", requires = "title")]
    author: Option<String>,

    /// Addon version (`addonversion`). Defaults to "1.0" if not given.
    /// Requires `--title`/`--author`.
    #[arg(long, value_name = "VERSION", requires = "title")]
    version: Option<String>,

    /// Short description (`addonDescription`). Requires `--title`/`--author`.
    #[arg(long, value_name = "TEXT", requires = "title")]
    description: Option<String>,

    /// Numeric `GameBanana` submission id this VPK was downloaded from, kept
    /// as a string so it round-trips verbatim. Requires `--title`/`--author`.
    #[arg(long = "gamebanana-id", value_name = "ID", requires = "title")]
    gamebanana_id: Option<String>,

    /// Source page URL, e.g. the `GameBanana` listing this VPK came from.
    /// Requires `--title`/`--author`.
    #[arg(long = "source-url", value_name = "URL", requires = "title")]
    source_url: Option<String>,

    /// Build timestamp, e.g. an ISO 8601 string from the caller's own clock.
    /// Not generated by this tool. Requires `--title`/`--author`.
    #[arg(long = "build-date", value_name = "DATE", requires = "title")]
    build_date: Option<String>,

    /// Embed an extra arbitrary file alongside `addoninfo.txt`: `--extra-file
    /// ENTRY=LOCALPATH` (repeatable). LOCALPATH is read from disk and written at
    /// the VPK entry path ENTRY (subdirectories allowed). On a collision with an
    /// existing entry the extra file wins. Lets a caller embed its own files
    /// (e.g. `grimoire_meta.json`) without this tool understanding them.
    #[arg(long = "extra-file", value_name = "ENTRY=PATH")]
    extra_file: Vec<String>,

    /// Omit an existing entry from the output: `--drop-entry ENTRY`
    /// (repeatable). ENTRY is a VPK entry path (subdirectories allowed);
    /// dropping a path the input does not have is a no-op, not an error. Lets
    /// a caller retire a superseded sidecar (e.g. a legacy
    /// `grimoire_meta.json`) in the same repack that adds its replacement.
    /// Applies only to the ORIGINAL input entry: an `--extra-file` at the
    /// same ENTRY still lands, since extras are written after the drop.
    #[arg(long = "drop-entry", value_name = "ENTRY")]
    drop_entry: Vec<String>,

    /// Output VPK path. Parent directory is created if missing. Must differ
    /// from `--vpk`; to replace the original, write elsewhere then move the
    /// result over it.
    #[arg(long, value_name = "OUTPUT")]
    output: PathBuf,
}

#[derive(Args)]
struct CatalogCmd {
    #[command(subcommand)]
    action: CatalogAction,
}

#[derive(Subcommand)]
enum CatalogAction {
    /// List VO sound events as a searchable index: event, hero, a human-readable
    /// label (the event name as prose, e.g. "ally atlas killed in lane"), clip
    /// path(s), and duration. The label is the search key; Deadlock ships no
    /// English subtitles for hero VO, so `caption` is almost always empty. Filter
    /// with `--hero` / `--search`; `--json` emits a machine-readable array.
    Voiceline(VoicelineArgs),

    /// List a hero's gameplay sounds (the non-VO surface): weapon, ability,
    /// movement, and melee events read from `soundevents/hero/<code>.vsndevts_c`.
    /// Each row carries the event, hero codename, a category (weapon / ability /
    /// movement / melee / other), the ability name + slot where it resolves, a
    /// human-readable label, and the clip path(s). Filter with `--hero` /
    /// `--category` / `--search`; `--json` emits a machine-readable array. The
    /// clips audition through `catalog voiceclip`, same as voice lines.
    #[command(name = "herosounds")]
    HeroSounds(HeroSoundsArgs),

    /// Extract a single VO/ability clip (`.vsnd_c`) to a playable MP3. Deadlock
    /// stores these clips as a plain MP3 appended after the resource structure, so
    /// this slices it out (no decode) and writes it to `--out`: the audition path
    /// for the Foundry Sound tab (pick a voice line, play the clip).
    Voiceclip(VoiceclipArgs),

    /// Browse the texture / icon index: one row per `.vtex_c`, classified from
    /// its path (ability icon, item icon, hero portrait, hero skin, ability VFX)
    /// with a searchable label and hero codename. Filter with `--category` /
    /// `--hero` / `--search`. `--thumbs DIR` also decodes a small PNG thumbnail
    /// for each matching entry into DIR (plus a `manifest.json`), the grid
    /// backbone for the Texture / Item Foundry tabs.
    Texture(TextureCatalogArgs),

    /// Warm (or refresh) the on-disk catalog cache. Builds the voice-line and
    /// texture indexes and stores them keyed by the pak's build fingerprint
    /// (`_dir.vpk` size + mtime), so a later run loads them instantly instead of
    /// rescanning. Reports per-index hit/miss. `--clear` forces a rebuild.
    Cache(CatalogCacheArgs),

    /// The hero roster with display names: codename -> in-game name (e.g.
    /// `hornet` -> `Vindicta`), read from `scripts/heroes.vdata_c` plus the loose
    /// `resource/localization/citadel_gc_hero_names` file next to the pak. This is
    /// the lookup table that turns the catalog's codenames into labels. Lists
    /// selectable heroes by default; `--all` includes in-development / disabled.
    Heroes(HeroesArgs),
}

#[derive(Args)]
struct VoicelineArgs {
    /// VPK carrying the VO tree (and, for English captions, the base
    /// `citadel/pak01_dir.vpk`).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Keep only events for this hero codename (e.g. `bebop`, `astro`).
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Keep only events whose label or name contains this text (case-insensitive).
    #[arg(long, value_name = "TEXT")]
    search: Option<String>,

    /// Cap the number of rows printed (0 = no cap). A truncation note is logged.
    #[arg(long, value_name = "N", default_value_t = 0)]
    limit: usize,

    /// Emit a machine-readable JSON array instead of the human-readable table.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct HeroSoundsArgs {
    /// VPK carrying the hero-sound tree (the base `citadel/pak01_dir.vpk`).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Keep only events for this hero sound-codename (e.g. `abrams`, `gigawatt`,
    /// `vampirebat` -- the `soundevents/hero/<code>` filename stem).
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Keep only this category: `weapon`, `ability`, `movement`, `melee`, or
    /// `other`.
    #[arg(long, value_name = "CATEGORY")]
    category: Option<String>,

    /// Keep only events whose label, ability, or name contains this text
    /// (case-insensitive).
    #[arg(long, value_name = "TEXT")]
    search: Option<String>,

    /// Cap the number of rows printed (0 = no cap). A truncation note is logged.
    #[arg(long, value_name = "N", default_value_t = 0)]
    limit: usize,

    /// Emit a machine-readable JSON array instead of the human-readable table.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct VoiceclipArgs {
    /// VPK carrying the clip (the base `citadel/pak01_dir.vpk`).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Entry path of the `.vsnd_c` clip inside the VPK (a `vsnd` path from the
    /// voice-line index, e.g. `sounds/vo/hero/.../clip.vsnd_c`).
    #[arg(long, value_name = "ENTRY")]
    entry: String,

    /// Write the extracted MP3 here. Parent directory is created if missing.
    #[arg(long, value_name = "FILE")]
    out: PathBuf,
}

#[derive(Args)]
struct TextureCatalogArgs {
    /// VPK to index (the base `citadel/pak01_dir.vpk`, or a mod VPK).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Keep only this category: `ability-icon`, `item-icon`, `hero-image`,
    /// `hero-model`, `ability-vfx`, or `other`.
    #[arg(long, value_name = "CATEGORY")]
    category: Option<String>,

    /// Keep only entries for this hero codename (e.g. `astro`, `archer`).
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Keep only entries whose label or path contains this text (case-insensitive).
    #[arg(long, value_name = "TEXT")]
    search: Option<String>,

    /// Keep only the single entry at this exact path. Combined with `--thumbs`
    /// (and a larger `--thumb-size`), this decodes one texture on demand: the
    /// backbone for the Foundry lightbox (enlarge-on-click). AND-combined with
    /// the other filters.
    #[arg(long, value_name = "ENTRY")]
    path: Option<String>,

    /// Cap the number of rows printed (0 = no cap). A truncation note is logged.
    /// Does not limit thumbnail generation.
    #[arg(long, value_name = "N", default_value_t = 0)]
    limit: usize,

    /// Emit a machine-readable JSON array instead of the human-readable table.
    #[arg(long)]
    json: bool,

    /// Also decode a PNG thumbnail for every matching entry into this directory,
    /// writing a `manifest.json` alongside. Honors `--category` / `--hero` /
    /// `--search` but ignores `--limit`.
    #[arg(long, value_name = "DIR")]
    thumbs: Option<PathBuf>,

    /// Longest-edge pixel size for thumbnails (aspect preserved, never upscaled).
    #[arg(long, value_name = "N", default_value_t = 128)]
    thumb_size: u32,
}

#[derive(Args)]
struct CatalogCacheArgs {
    /// VPK to index (the base `citadel/pak01_dir.vpk`).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Directory to store the cache files in (`voiceline.json`, `texture.json`).
    #[arg(long, value_name = "DIR", default_value = "catalog-cache")]
    dir: PathBuf,

    /// Clear the cache first, forcing a rebuild of both indexes.
    #[arg(long)]
    clear: bool,

    /// Emit a machine-readable JSON status object instead of the human summary.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct HeroesArgs {
    /// VPK carrying `scripts/heroes.vdata_c` (the base `citadel/pak01_dir.vpk`).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Localization directory to resolve display names from. Defaults to
    /// `resource/localization` next to the pak.
    #[arg(long, value_name = "DIR")]
    loc_dir: Option<PathBuf>,

    /// Localization language suffix (file `citadel_gc_hero_names_<lang>.txt`).
    #[arg(long, value_name = "LANG", default_value = "english")]
    lang: String,

    /// Include in-development and disabled heroes (default: selectable only).
    #[arg(long)]
    all: bool,

    /// Emit a machine-readable JSON array instead of the human-readable table.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct IconCmd {
    /// VPK to read each template texture from (the base `pak01_dir.vpk`, or any
    /// VPK that ships the entries you target). Each `--set ENTRY=PNG` reads the
    /// `.vtex_c` at ENTRY here for its format and dimensions.
    #[arg(long, value_name = "VPK")]
    template_vpk: PathBuf,

    /// Replace one texture: `--set ENTRY=PNG` (repeatable), where ENTRY is the
    /// VPK entry path of the template `.vtex_c` and PNG is a file on disk. The
    /// PNG is resized to the template's dimensions and packed back at ENTRY.
    #[arg(long = "set", value_name = "ENTRY=PNG", required = true)]
    set: Vec<String>,

    /// Pack every built texture into this one addon VPK, each at its ENTRY path
    /// so it overrides the base art in place.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: PathBuf,
}

#[derive(Args)]
struct SoundswapCmd {
    /// VPK to read the donor clip from (the base `pak01_dir.vpk`, or any VPK that
    /// ships the clip you target). The `.vsnd_c` at `--clip` is reused as the
    /// container template (its format GUID, envelope, and loop info are kept).
    #[arg(long = "from-vpk", value_name = "VPK")]
    from_vpk: PathBuf,

    /// Single-clip mode: entry path of the clip `.vsnd_c` to swap, inside
    /// `--from-vpk` (e.g. `sounds/abilities/abrams/...vsnd_c`). Also the pack
    /// target unless `--vpk-entry` overrides it, so the result overrides this clip
    /// in place. Mutually exclusive with `--event`.
    #[arg(long, value_name = "ENTRY")]
    clip: Option<String>,

    /// Event mode: swap a soundevent by name (the swap target the catalog
    /// surfaces, e.g. `Gigawatt.Ability.PowerCycle.Cast`). Its clip pool is read
    /// from the `.vsndevts_c` (`--hero` or `--soundevents`) and `--pool` decides
    /// how a randomizer pool is handled. Mutually exclusive with `--clip`.
    #[arg(long, value_name = "NAME", conflicts_with = "clip")]
    event: Option<String>,

    /// Event mode: hero sound-codename whose gameplay soundevents file carries
    /// `--event` (resolves to `soundevents/hero/<code>.vsndevts_c`). For VO or
    /// other trees pass `--soundevents` instead.
    #[arg(long, value_name = "CODENAME", requires = "event")]
    hero: Option<String>,

    /// Event mode: explicit `.vsndevts_c` entry inside `--from-vpk` carrying
    /// `--event` (e.g. `soundevents/vo/hero/gigawatt.vsndevts_c`). Overrides
    /// `--hero`.
    #[arg(long, value_name = "ENTRY", requires = "event")]
    soundevents: Option<String>,

    /// Event mode: how to handle a randomizer pool (event with several clips).
    /// `all` (default) mints your audio into every clip so it always plays;
    /// `collapse` rewrites the event to a single clip (no randomization).
    #[arg(long = "pool", value_enum, default_value_t = PoolMode::All, requires = "event")]
    pool: PoolMode,

    /// The replacement audio: an **MP3** file on disk. Its sample rate, channel
    /// count, and duration are read from the MP3 frame headers (no ffmpeg).
    #[arg(long, value_name = "FILE.mp3")]
    audio: PathBuf,

    /// Trim the audio to start at this offset (milliseconds) before minting. The
    /// cut snaps to the nearest MP3 frame (~26 ms). Requires `--trim-end`.
    #[arg(long = "trim-start", value_name = "MS", requires = "trim_end")]
    trim_start: Option<u32>,

    /// Trim the audio to end at this offset (milliseconds) before minting. The
    /// cut snaps to the nearest MP3 frame (~26 ms). Requires `--trim-start`.
    #[arg(long = "trim-end", value_name = "MS", requires = "trim_start")]
    trim_end: Option<u32>,

    /// Apply a loudness gain in decibels before minting (positive boosts, negative
    /// attenuates). Lossless: shifts the MP3 `global_gain` (mp3gain technique), so
    /// no transcode. Used by the GUI's "match volume" normalizer.
    #[arg(long = "gain-db", value_name = "DB", allow_negative_numbers = true)]
    gain_db: Option<f64>,

    /// Loop the minted clip: `auto` (default) inherits the donor clip's own loop
    /// flag (so a `..._loop`/music clip stays looping and a one-shot VO line stays
    /// one-shot); `on`/`off` force it.
    #[arg(long = "loop", value_enum, default_value_t = LoopMode::Auto)]
    loop_mode: LoopMode,

    /// Pack the minted clip into this one addon VPK so it overrides in place.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: PathBuf,

    /// Single-clip mode: entry path for the minted clip inside `--encode-vpk`.
    /// Defaults to `--clip` (override to pack at a different path than the donor).
    /// Event + `--pool collapse` mode: the **new** clip path to mint at and repoint
    /// the event to, instead of overriding the first pool clip in place (use this to
    /// swap a hero-shared clip, e.g. `sounds/player/melee/shared/...`, for one hero
    /// only).
    #[arg(long = "vpk-entry", value_name = "PATH")]
    vpk_entry: Option<String>,
}

/// How `soundswap` decides whether the minted clip loops.
#[derive(Clone, Copy, clap::ValueEnum)]
enum LoopMode {
    /// Inherit the donor clip's own loop flag (`m_nLoopStart`).
    Auto,
    /// Force the minted clip to loop.
    On,
    /// Force the minted clip to play once.
    Off,
}

/// How `soundswap` handles an event's randomizer clip pool in event mode.
#[derive(Clone, Copy, clap::ValueEnum)]
enum PoolMode {
    /// Mint the audio into every clip in the pool (always plays your sound).
    All,
    /// Rewrite the event to a single clip (removes randomization).
    Collapse,
}

#[derive(Args)]
struct SoulContainerCmd {
    #[command(subcommand)]
    action: SoulContainerAction,
}

#[derive(Subcommand)]
enum SoulContainerAction {
    /// Clone a `.glb` into a soul-container override VPK.
    Import(SoulImportArgs),
    /// Clone a `.glb` into an override VPK for the carryable Idol/urn objective
    /// (`idol_urn.vmdl_c`). Reuses the soul-container envelope (the urn's own
    /// legacy format is not editable) and packs the result at the urn's slot, so
    /// the imported model replaces the urn in-game. Ships no particles and is
    /// sized by `--span` (the urn is bigger than a soul orb).
    ImportUrn(UrnImportArgs),
}

#[derive(Args)]
struct SoulImportArgs {
    /// The model to import (binary glTF `.glb`).
    #[arg(long, value_name = "FILE")]
    glb: PathBuf,

    /// Base `pak01_dir.vpk` to read the stock soul-container model, donor
    /// textures, and soul-glow particles from.
    #[arg(long, value_name = "VPK")]
    pak: PathBuf,

    /// Output addon VPK; overrides the stock soul container in place.
    #[arg(long, value_name = "OUT_dir.vpk")]
    out: PathBuf,

    /// Material/texture basename used inside the VPK.
    #[arg(long, default_value = "custom_soul")]
    name: String,

    /// Coordinate convention applied to the GLB before fitting. `auto` is not
    /// reliable for cube-like props; prefer manual correction.
    #[arg(long, value_enum, default_value_t = OrientArg::YUp)]
    orient: OrientArg,

    /// Extra Euler rotation in degrees as `X,Y,Z`, applied after --orient.
    #[arg(long, value_name = "X,Y,Z")]
    rotate: Option<String>,

    /// Facing yaw in degrees: turn the fitted mesh in place about Source-Z (up).
    /// Unambiguous final-space yaw (unlike --rotate); the knob to dial in which
    /// way the orb faces. Survives the upright orientation pass.
    #[arg(
        long,
        default_value_t = 0.0,
        allow_hyphen_values = true,
        value_name = "DEG"
    )]
    yaw: f32,

    /// Don't apply psyduck's upright-orientation recipe; let the orb tumble/spin
    /// with the control point like the stock gold orb. By default the imported
    /// orb is patched upright so --yaw gives it a stable facing.
    #[arg(long)]
    no_upright: bool,

    /// Lift the fitted mesh so its lowest Source-Z point sits at the model
    /// origin/floor instead of centering it on the stock orb.
    #[arg(long)]
    ground: bool,

    /// What to do with the orb's soul-glow particles.
    #[arg(long, value_enum, default_value_t = GlowArg::Recolor)]
    glow: GlowArg,

    /// Don't synthesize a relief/roughness `g_tNormalRoughness` from the albedo.
    /// By default a relief map is synthesized so a solid prop reads crisp instead
    /// of soft/matte (the flat-default-normal "blurry" look). Pass this for the
    /// literal emissive glow orb, which wants the flat default.
    #[arg(long)]
    no_relief: bool,

    /// Relief bump strength when synthesizing the normal (default 1.0; higher =
    /// steeper). Ignored with --no-relief.
    #[arg(long, value_name = "F")]
    relief_strength: Option<f32>,

    /// Uniform roughness packed into the synthesized normal's B channel, 0.0
    /// (mirror) .. 1.0 (matte). Default 0.4 (crisper than the flat ~0.5). Ignored
    /// with --no-relief.
    #[arg(long, value_name = "F")]
    roughness: Option<f32>,
}

#[derive(Args)]
struct UrnImportArgs {
    /// The model to import (binary glTF `.glb`).
    #[arg(long, value_name = "FILE")]
    glb: PathBuf,

    /// Base `pak01_dir.vpk` to read the soul-container envelope + donor textures from.
    #[arg(long, value_name = "VPK")]
    pak: PathBuf,

    /// Output addon VPK; overrides the stock Idol/urn (`idol_urn.vmdl_c`) in place.
    #[arg(long, value_name = "OUT_dir.vpk")]
    out: PathBuf,

    /// Material/texture basename used inside the VPK.
    #[arg(long, default_value = "custom_urn")]
    name: String,

    /// Largest-axis size in Source units to fit the import to (the urn is bigger
    /// than a soul orb, so the envelope's bounds are not used).
    #[arg(long, default_value_t = 28.0, value_name = "UNITS")]
    span: f32,

    /// Coordinate convention applied to the GLB before fitting. `auto` is not
    /// reliable for cube-like props; prefer manual correction.
    #[arg(long, value_enum, default_value_t = OrientArg::Auto)]
    orient: OrientArg,

    /// Extra Euler rotation in degrees as `X,Y,Z`, applied after --orient.
    #[arg(long, value_name = "X,Y,Z")]
    rotate: Option<String>,

    /// Lift the fitted mesh so its lowest Source-Z point sits at the model
    /// origin/floor instead of centering it.
    #[arg(long)]
    ground: bool,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum OrientArg {
    #[value(name = "y-up")]
    YUp,
    #[value(name = "z-up")]
    ZUp,
    #[value(name = "flip-y")]
    FlipY,
    Auto,
}

impl From<OrientArg> for SoulOrient {
    fn from(v: OrientArg) -> Self {
        match v {
            OrientArg::YUp => SoulOrient::YUp,
            OrientArg::ZUp => SoulOrient::ZUp,
            OrientArg::FlipY => SoulOrient::FlipY,
            OrientArg::Auto => SoulOrient::Auto,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum GlowArg {
    Recolor,
    Base,
    Off,
}

impl From<GlowArg> for SoulGlow {
    fn from(v: GlowArg) -> Self {
        match v {
            GlowArg::Recolor => SoulGlow::Recolor,
            GlowArg::Base => SoulGlow::Base,
            GlowArg::Off => SoulGlow::Off,
        }
    }
}

#[derive(Args)]
struct SoundeventsCmd {
    /// Compiled resource with KV3 DATA, such as `.vsndevts_c` or `.vpcf_c`.
    /// With --from-vpk, INPUT is an entry path inside the VPK.
    input: PathBuf,

    /// Read INPUT as an entry path inside this VPK instead of a file on disk
    /// (e.g. `--from-vpk pak01_dir.vpk soundevents/hero/gigawatt.vsndevts_c`).
    #[arg(long, value_name = "VPK")]
    from_vpk: Option<PathBuf>,

    /// Wrap JSON as {"format":{"name":"vpcf61","guid":"..."},"data":...}.
    /// Name is null for unknown GUIDs. DATA is unchanged; no upgrades are applied.
    #[arg(long, conflicts_with_all = ["encode", "encode_vpk"])]
    with_format: bool,

    /// After applying edits, re-encode (uncompressed v4) to this loose file.
    #[arg(long, value_name = "FILE")]
    encode: Option<PathBuf>,

    /// After applying edits, re-encode and pack into a standalone VPK at this
    /// path. The encoded file lands at its VPK entry path (see --vpk-entry).
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: Option<PathBuf>,

    /// Entry path for the file inside --encode-vpk. Defaults to INPUT when
    /// reading with --from-vpk; required for a loose-file INPUT.
    #[arg(long = "vpk-entry", value_name = "PATH")]
    vpk_entry: Option<String>,

    /// Replace a clip path everywhere in the tree: --swap-vsnd OLD=NEW (repeatable).
    #[arg(long = "swap-vsnd", value_name = "OLD=NEW")]
    swap_vsnd: Vec<String>,

    /// Set a numeric field on one event: --set EVENT/FIELD=NUMBER (repeatable),
    /// e.g. --set "Seven.Wpn.Fire/volume=0.25".
    #[arg(long = "set", value_name = "EVENT/FIELD=NUMBER")]
    set: Vec<String>,
}

#[derive(Args)]
struct TextureCmd {
    /// One or more `.vtex_c` files, or (with --from-vpk) entry paths inside a
    /// VPK. Pass several to recolor a whole set into one addon (--encode-vpk).
    #[arg(required = true, num_args = 1..)]
    inputs: Vec<PathBuf>,

    /// Read INPUTS as entry paths inside this VPK instead of files on disk
    /// (e.g. `--from-vpk pak01_dir.vpk models/.../bookworm_dragon_color.vtex_c`).
    #[arg(long, value_name = "VPK")]
    from_vpk: Option<PathBuf>,

    /// Target hue in degrees (0..360). Every pixel is set to this hue while
    /// keeping its original saturation and value, so neutral highlights and
    /// shadows stay neutral. Matches the particle recolor, so the same hue
    /// lands the dragon, the projectile, and the particle params together.
    #[arg(long, value_name = "DEG", allow_hyphen_values = true)]
    hue: f64,

    /// Saturation scale (default 1.0 = keep source). > 1 lifts pale, washed-out
    /// areas toward the picked color; < 1 mutes them toward a pastel.
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    saturation: f64,

    /// Brightness (HSV value) scale (default 1.0 = keep source). > 1 lightens
    /// (e.g. a light/pastel color), < 1 darkens (a deep/ink color).
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    brightness: f64,

    /// Write a PNG preview of the recolored top mip here (the design-intent
    /// color, before the lossy `BCn` re-encode) for an eyeball before committing.
    /// Single input only.
    #[arg(long, value_name = "PNG")]
    preview: Option<PathBuf>,

    /// Write the recolored `.vtex_c` to this loose file. Single input only.
    #[arg(long, value_name = "FILE")]
    encode: Option<PathBuf>,

    /// After recoloring, pack into a standalone addon VPK at this path. With
    /// several INPUTS, all recolored textures land in this one addon, each at
    /// its VPK entry path (see --vpk-entry for the single loose-file case).
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: Option<PathBuf>,

    /// Entry path for the file inside --encode-vpk. Defaults to INPUT when
    /// reading with --from-vpk; required for a loose-file INPUT. Single input only.
    #[arg(long = "vpk-entry", value_name = "PATH")]
    vpk_entry: Option<String>,
}

#[derive(Args)]
struct CubemapCmd {
    /// A cubemap `.vtex_c` file, or (with --from-vpk) an entry path inside a
    /// VPK. Must carry the `CUBE_TEXTURE` flag (e.g. the BC6H IBL probes under
    /// `materials/skybox/`).
    input: PathBuf,

    /// Read INPUT as an entry path inside this VPK instead of a file on disk
    /// (e.g. `--from-vpk pak01_dir.vpk materials/skybox/sky_dl_dusk_ibl_exr_3dabb6cd.vtex_c`).
    #[arg(long, value_name = "VPK")]
    from_vpk: Option<PathBuf>,

    /// Directory to write the six face files into (created if missing).
    #[arg(long = "out-dir", value_name = "DIR")]
    out_dir: PathBuf,
    /// Cube index in a cubemap array, defaults to the first cube.
    #[arg(long, default_value_t = 0)]
    slice: u16,
}

#[derive(Args)]
struct TextureVolumeCmd {
    input: PathBuf,
    #[arg(long)]
    from_vpk: Option<PathBuf>,
    #[arg(long)]
    out: PathBuf,
}

#[derive(Args)]
struct TextureHdrCmd {
    input: PathBuf,
    #[arg(long, value_name = "VPK")]
    from_vpk: Option<PathBuf>,
    #[arg(long, value_name = "HDR")]
    out: PathBuf,
    #[arg(long, default_value_t = 2048)]
    max_size: u32,
}

#[derive(Args)]
struct DecompileCmd {
    /// VPK to read `--entry` from (e.g. `pak01_dir.vpk`).
    #[arg(long, value_name = "VPK", requires = "entry", conflicts_with = "file")]
    vpk: Option<PathBuf>,

    /// Entry path inside `--vpk` (e.g. `particles/abilities/bookworm/bookworm_ultimate_model.vpcf_c`).
    #[arg(long, value_name = "PATH", requires = "vpk")]
    entry: Option<String>,

    /// A compiled resource file on disk.
    #[arg(long, value_name = "FILE", required_unless_present = "vpk")]
    file: Option<PathBuf>,

    /// Write the text here instead of stdout.
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
}

#[derive(Args)]
struct RecolorHeroCmd {
    /// Hero model/particle codename to recolor (e.g. `bookworm` for Paige,
    /// `vampirebat` for Mina). Only heroes with a pinned recipe are supported;
    /// an unknown codename lists the pinned set.
    #[arg(long, value_name = "CODENAME")]
    hero: String,

    /// VPK to read the hero's VFX from (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for any entry `--vpk` does not ship
    /// (so a texture-only skin still recolors the base mesh/particles).
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Target hue in degrees (0..360). Every color is set to this hue while
    /// keeping its saturation and value, so one value lands particles, textures,
    /// and vertex colors on the same color.
    #[arg(long, value_name = "DEG", allow_hyphen_values = true)]
    hue: f64,

    /// Saturation scale (default 1.0 = keep source). > 1 lifts pale, washed-out
    /// areas toward the picked color; < 1 mutes them toward a pastel. Applied to
    /// particles, textures, and vertex colors alike.
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    saturation: f64,

    /// Brightness (HSV value) scale (default 1.0 = keep source). > 1 lightens
    /// (e.g. a light/pastel color), < 1 darkens (a deep/ink color).
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    brightness: f64,

    /// Pack the whole recolored VFX set into this one addon VPK, each entry at
    /// its base path so it overrides the base game in place. Required unless
    /// `--preview-png` is given.
    #[arg(
        long = "encode-vpk",
        value_name = "OUT_dir.vpk",
        required_unless_present = "preview_png"
    )]
    encode_vpk: Option<PathBuf>,

    /// Skip the (slow) full bake and instead write a fast PNG swatch of the
    /// recipe's representative ability texture recolored to this target, for a
    /// live UI preview. Mutually exclusive use with `--encode-vpk` is allowed
    /// (preview wins and the bake is skipped).
    #[arg(long = "preview-png", value_name = "PNG")]
    preview_png: Option<PathBuf>,
}

#[derive(Args)]
struct PrismCmd {
    /// Hero model/particle codename to prism-recolor (e.g. `unicorn` for Celeste,
    /// `yamato` for Yamato). Only heroes with a pinned recipe are supported; an
    /// unknown codename lists the pinned set.
    #[arg(long, value_name = "CODENAME")]
    hero: String,

    /// VPK to read the hero's VFX from (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for any entry `--vpk` does not ship
    /// (so a texture-only skin still recolors the base mesh/particles).
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Pack the whole prism-recolored VFX set into this one addon VPK, each entry
    /// at its base path so it overrides the base game in place.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: PathBuf,

    /// Also animate high-visibility effects (glow/beam/trail/arc/slash/...):
    /// repoint their texture scroll at particle age, boost the scroll, and retime
    /// gradient stops so the spectrum sweeps over each particle's lifetime. Without
    /// this the prism is color-only (still reads as moving on heroes whose
    /// gradients already loop). Byte-faithful and best-effort per file.
    #[arg(long)]
    animated: bool,

    /// Strength of the animated pass (1.0 = default, 2.0 = harder/faster,
    /// 0.5 = softer). Has no effect unless --animated is set.
    #[arg(
        long = "animation-intensity",
        value_name = "SCALE",
        default_value_t = 1.0
    )]
    animation_intensity: f64,

    /// Animated pass depth: sweep = texture-scroll and timing edits, loop = also
    /// loop age-driven color gradients, cycle = also insert color-cycle operators
    /// for simple constant-color particles.
    #[arg(
        long = "animation-style",
        value_name = "STYLE",
        default_value = "sweep"
    )]
    animation_style: String,

    /// Rotate the whole rainbow's start hue by this many degrees. The per-effect
    /// spectrum spread is unchanged; this just shifts where it begins, so the same
    /// effect reads (say) blue->violet instead of red->orange. Default 0 (no shift).
    #[arg(
        long = "hue-offset",
        value_name = "DEG",
        default_value_t = 0.0,
        allow_hyphen_values = true
    )]
    hue_offset: f64,

    /// Saturation scale on the spectrum (1.0 = engine default; <1 pastels it, >1 is
    /// capped at full saturation).
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    saturation: f64,

    /// Brightness (HSV value) scale on the spectrum (1.0 = engine default; >1
    /// lightens, <1 darkens).
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    brightness: f64,

    /// Spread each effect across a custom gradient instead of the full rainbow.
    /// Either a preset name (fire, ice, toxic, sunset, ocean, neon, gold, void) or
    /// a stop list `pos:hue[:sat],...` (pos 0..1, hue degrees, sat 0..1). The
    /// rotation / saturation / brightness above still apply on top.
    #[arg(long, value_name = "SPEC")]
    gradient: Option<String>,
}

#[derive(Args)]
struct TrippySkinCmd {
    /// Moo patch density multiplier (0.25..8). Other styles keep their original density.
    #[arg(long, value_name = "DENSITY", default_value_t = 1.0)]
    scale: f32,
    /// Optional comma-separated RGB color stops. Requires --material.
    #[arg(long, value_delimiter = ',', value_parser = parse_pattern_color, requires = "material", num_args = 1..=4)]
    palette: Vec<[u8; 3]>,
    /// Hero model/material codename to repaint (e.g. `chrono` for Paradox).
    #[arg(long, value_name = "CODENAME")]
    hero: String,

    /// VPK to read the hero skin/materials from (a skin VPK, or the base pak).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for materials/textures not in `--vpk`.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Pack the generated skin into this addon VPK.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: PathBuf,

    /// Procedural style: confetti, liquid, moire, kaleido, holo, glitch, thermal,
    /// gradient, camo, carbon, galaxy, halftone, lava, vaporwave, or moo.
    #[arg(long, value_name = "STYLE", default_value = "confetti")]
    style: String,

    /// Texture blend strength (0 = original texture, 1 = full generated pattern).
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    intensity: f32,

    /// Runtime VMAT UV-scroll speed scale (1 = Paradox prototype speed).
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    scroll: f64,

    /// Pattern phase / hue offset, normalized 0..1.
    #[arg(long, value_name = "T", default_value_t = 0.0)]
    phase: f32,

    /// Target set: all, body, or weapons.
    #[arg(long, value_name = "TARGETS", default_value = "all")]
    targets: String,

    /// Paint only this material and isolate its texture from other parts.
    #[arg(long, value_name = "VMAT")]
    material: Option<String>,

    /// Rotate source colors, in degrees. Requires --material.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    hue_shift: f64,

    /// Source saturation multiplier. Requires --material.
    #[arg(long, default_value_t = 1.0)]
    saturation: f64,

    /// Source HSV value multiplier. Requires --material.
    #[arg(long, default_value_t = 1.0)]
    brightness: f64,

    /// Paint the selected material in this RGB color, retaining luminance detail.
    #[arg(long, value_parser = parse_pattern_color, requires = "material")]
    repaint: Option<[u8; 3]>,

    /// Limit the edit to the white area of this UV mask PNG (any size; resized to the
    /// texture). The rest of the texture and every material parameter stay unchanged.
    #[arg(long, value_name = "PNG", requires = "material")]
    mask: Option<PathBuf>,
}

#[derive(Args)]
struct TextureInfoCmd {
    #[arg(long)]
    vpk: PathBuf,
    #[arg(long)]
    base: Option<PathBuf>,
    #[arg(long)]
    entry: String,
}

#[derive(Args)]
struct TrippyVfxCmd {
    /// Hero particle/VFX codename to repaint (e.g. `chrono` for Paradox).
    #[arg(long, value_name = "CODENAME")]
    hero: String,

    /// VPK to read the hero's VFX from (a skin VPK, or the base pak).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for entries not in `--vpk`.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Pack the generated ability/weapon VFX into this addon VPK.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: PathBuf,

    /// Procedural style: confetti, liquid, moire, kaleido, holo, glitch, thermal,
    /// gradient, camo, carbon, galaxy, halftone, lava, vaporwave, or moo.
    #[arg(long, value_name = "STYLE", default_value = "confetti")]
    style: String,

    /// Texture blend / particle emphasis strength.
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    intensity: f32,

    /// Pattern phase / hue offset, normalized 0..1.
    #[arg(long, value_name = "T", default_value_t = 0.0)]
    phase: f32,

    /// Particle animation strength (1.0 = default, 2.0 = harder/faster,
    /// 0.5 = softer). Use 0 or --animation-style off for static color-only VFX.
    #[arg(
        long = "animation-intensity",
        value_name = "SCALE",
        default_value_t = 1.0
    )]
    animation_intensity: f64,

    /// Animation depth: off, sweep, loop, or cycle. sweep retimes safe texture
    /// scroll/gradient fields; loop also loops color gradients; cycle also inserts
    /// runtime color-cycle operators where safe.
    #[arg(
        long = "animation-style",
        value_name = "STYLE",
        default_value = "cycle"
    )]
    animation_style: String,

    /// Target set: all, abilities, or weapons.
    #[arg(long, value_name = "TARGETS", default_value = "all")]
    targets: String,
}

#[derive(Args)]
struct SkinZonesCmd {
    /// Hero codename (e.g. `vampirebat` for Mina).
    #[arg(long, value_name = "CODENAME")]
    hero: String,

    /// VPK to read the hero from (a skin mod, or the base pak).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for entries not in `--vpk`.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Write `<texture>.zones.png` and `<texture>.sheet.png` per texture here.
    #[arg(long, value_name = "DIR")]
    out_dir: Option<PathBuf>,

    /// Print the zones as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)]
struct SkinRecolorCmd {
    /// Hero codename (e.g. `vampirebat` for Mina).
    #[arg(long, value_name = "CODENAME")]
    hero: String,

    /// VPK to read the hero from (a skin mod, or the base pak).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for entries not in `--vpk`.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// `SELECTOR=#rrggbb`, repeatable; later picks paint over earlier ones
    /// where both reach. SELECTOR joins filters with `+`:
    /// `swatch:ID`, `zone:TEXTURE:ID`, `material:STEM[,STEM]`,
    /// `area:NAME[,NAME]` (hair, hands, feet, head, cloth, arms, legs, torso,
    /// other). E.g. `zone:mina_upper_color_tga_1cf2c09c:4+area:hands=#88aaff`.
    #[arg(long = "set", value_name = "SELECTOR=#RRGGBB")]
    sets: Vec<String>,

    /// JSON picks: `{"picks": [{"swatch"|"zone"|"materials"|"areas", "color",
    /// "keepLightness", "includeSkin"}]}` or the bare array.
    #[arg(long, value_name = "FILE")]
    picks: Option<PathBuf>,

    /// For `--set` picks: move hue and saturation only, keep every texel's L*.
    #[arg(long)]
    keep_lightness: bool,

    /// For `--set` material/area picks: paint zones flagged as skin too.
    #[arg(long)]
    include_skin: bool,

    /// Leave `g_vSolidOutlineTint` alone.
    #[arg(long)]
    keep_outline: bool,

    /// Pack the recolor into this addon VPK.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: Option<PathBuf>,

    /// Write `<texture>.after.png` per recolored albedo here.
    #[arg(long, value_name = "DIR")]
    preview_dir: Option<PathBuf>,

    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct TrippyPreviewCmd {
    /// Moo patch density multiplier (0.25..8), matching trippy-skin.
    #[arg(long, value_name = "DENSITY", default_value_t = 1.0)]
    scale: f32,
    /// Optional comma-separated RGB color stops.
    #[arg(long, value_delimiter = ',', value_parser = parse_pattern_color, num_args = 1..=4)]
    palette: Vec<[u8; 3]>,
    /// Procedural style: confetti, liquid, moire, kaleido, holo, glitch, thermal,
    /// gradient, camo, carbon, galaxy, halftone, lava, vaporwave, or moo.
    #[arg(long, value_name = "STYLE", default_value = "confetti")]
    style: String,

    /// Pattern phase / hue offset, normalized 0..1.
    #[arg(long, value_name = "T", default_value_t = 0.0)]
    phase: f32,

    /// UV-scroll speed scale; advances the phase across the frame loop, so the
    /// loop speed mirrors the runtime scroll the bake would apply.
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    scroll: f32,

    /// Texture blend strength (0 = checkerboard base, 1 = full generated pattern).
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    intensity: f32,

    /// Number of frames in the loop (clamped to 1..=48).
    #[arg(long, value_name = "N", default_value_t = 24)]
    frames: usize,

    /// Tile size in pixels per frame (clamped to 16..=512).
    #[arg(long, value_name = "PX", default_value_t = 256)]
    size: u32,

    /// Write the sprite-sheet PNG here (width = frames x size, height = size).
    #[arg(long, value_name = "PNG")]
    out: PathBuf,
}

#[derive(Args)]
struct RainbowScanCmd {
    /// VPK to scan the hero's VFX from (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for entries `--vpk` does not ship.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Hero codename(s) to scan. Defaults to every pinned hero recipe.
    #[arg(long = "hero", value_name = "CODENAME")]
    heroes: Vec<String>,
}

#[derive(Args)]
struct RecolorQaCmd {
    /// VPK to audit against (the base pak, or a skin VPK with `--base`).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for entries `--vpk` does not ship.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Hero codename(s) to audit. Defaults to every pinned hero recipe.
    #[arg(long = "hero", value_name = "CODENAME")]
    heroes: Vec<String>,

    /// Hue the bake checks recolor to.
    #[arg(long, value_name = "DEG", default_value_t = vpkmerge_core::recolor_qa::DEFAULT_PROBE_HUE)]
    hue: f64,

    /// Emit the full report as JSON instead of the table.
    #[arg(long)]
    json: bool,

    /// Also exit non-zero when any hero warns (unreviewed gaps, no-op pins).
    #[arg(long)]
    strict: bool,

    /// Print each hero's minimal `shared_entries` as Rust string literals
    /// instead of the table, ready to paste into its recipe.
    #[arg(long, conflicts_with_all = ["json", "strict"])]
    suggest_shared: bool,
}

#[derive(Args)]
struct VdataCheckCmd {
    /// The game's `citadel/pak01_dir.vpk`.
    #[arg(long, value_name = "VPK")]
    base: PathBuf,

    /// Mod VPKs to check (`*_dir.vpk`).
    #[arg(required = true)]
    mods: Vec<PathBuf>,

    /// Cap the number of missing/extra paths printed per entry (0 = no cap).
    /// Text mode only.
    #[arg(long, value_name = "N", default_value_t = 10)]
    limit: usize,

    /// Emit a machine-readable JSON array (untruncated) instead of text. A mod
    /// that fails to open gets an `error` field and does not fail the run.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct CompatibilityCmd {
    #[command(subcommand)]
    action: CompatibilityAction,
}

#[derive(Subcommand)]
enum CompatibilityAction {
    /// Preview verified repairs and unsupported differences without writing.
    Check(CompatibilityCheckArgs),
    /// Write verified repairs to a new VPK, retaining every unrelated entry.
    Heal(CompatibilityHealArgs),
}

#[derive(Args)]
struct CompatibilityCheckArgs {
    #[arg(long)]
    base: PathBuf,
    #[arg(required = true)]
    mods: Vec<PathBuf>,
    /// Other enabled mods override animation resources. Decline rig repairs.
    #[arg(long)]
    animation_overrides: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct CompatibilityHealArgs {
    #[arg(long)]
    base: PathBuf,
    input: PathBuf,
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    animation_overrides: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct AttachmentsCmd {
    #[command(subcommand)]
    action: AttachmentsAction,
}

#[derive(Subcommand)]
enum AttachmentsAction {
    /// Report each mod model's `root_motion` attachments against the game's.
    Check(AttachmentsCheckArgs),

    /// Rewrite the stale models' `root_motion` attachments with the game's and
    /// write the patched VPK to `--output`, every other entry unchanged. Writes
    /// nothing when no model is stale.
    Heal(AttachmentsHealArgs),
}

#[derive(Args)]
struct AttachmentsCheckArgs {
    /// The game's `citadel/pak01_dir.vpk`.
    #[arg(long, value_name = "VPK")]
    base: PathBuf,

    /// Mod VPKs to check (`*_dir.vpk`).
    #[arg(required = true)]
    mods: Vec<PathBuf>,

    /// Emit a machine-readable JSON array instead of text. A mod that fails to
    /// open gets an `error` field and does not fail the run.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct AttachmentsHealArgs {
    /// The game's `citadel/pak01_dir.vpk`.
    #[arg(long, value_name = "VPK")]
    base: PathBuf,

    /// Mod VPK to heal (`*_dir.vpk`).
    input: PathBuf,

    /// Patched VPK path. Must differ from the input.
    #[arg(long, value_name = "VPK")]
    output: PathBuf,

    /// Print the healed models as JSON instead of text.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct VmatCmd {
    /// VPK to read materials from (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to for entries `--vpk` does not ship.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Hero codename whose `models/heroes*` materials to target (e.g. `vindicta`;
    /// material paths use display names, not model codenames).
    #[arg(long, value_name = "CODENAME", conflicts_with = "entries")]
    hero: Option<String>,

    /// Explicit `.vmat_c` entry path(s) to target instead of hero discovery.
    #[arg(long = "entry", value_name = "PATH")]
    entries: Vec<String>,

    /// List the targeted materials (shader, active feature flags, bound texture
    /// channels) instead of patching.
    #[arg(long)]
    list: bool,

    /// Curated look: gem (sheen, takes --tint), glass, pbr (NPR lighting off,
    /// real reflections), unlit, or ink (thick solid outline, takes --tint).
    #[arg(long, value_name = "NAME")]
    preset: Option<String>,

    /// Preset color as `R,G,B` (0..1 floats) or `#RRGGBB`.
    #[arg(long, value_name = "COLOR")]
    tint: Option<String>,

    /// Raw int/flag param edit `NAME=VALUE` (e.g. `F_SHEEN=1`). Repeatable.
    #[arg(long = "set-int", value_name = "NAME=V")]
    set_int: Vec<String>,

    /// Raw float param edit `NAME=VALUE`. Repeatable.
    #[arg(long = "set-float", value_name = "NAME=V")]
    set_float: Vec<String>,

    /// Raw vector param edit `NAME=X,Y,Z[,W]` (W defaults to 0). Repeatable.
    #[arg(long = "set-vec", value_name = "NAME=X,Y,Z[,W]")]
    set_vec: Vec<String>,

    /// Raw int material attribute edit `NAME=VALUE`. Probe path for shader
    /// variables declared as `__Attribute__` in the VCS. Repeatable.
    #[arg(long = "set-int-attr", value_name = "NAME=V")]
    set_int_attr: Vec<String>,

    /// Raw float material attribute edit `NAME=VALUE`. Probe path for shader
    /// variables declared as `__Attribute__` in the VCS. Repeatable.
    #[arg(long = "set-float-attr", value_name = "NAME=V")]
    set_float_attr: Vec<String>,

    /// Raw vector material attribute edit `NAME=X,Y,Z[,W]` (W defaults to 0).
    /// Probe path for shader variables declared as `__Attribute__` in the VCS.
    /// Repeatable.
    #[arg(long = "set-vec-attr", value_name = "NAME=X,Y,Z[,W]")]
    set_vec_attr: Vec<String>,

    /// Dynamic-expression param edit `NAME=EXPR`, compiled to engine bytecode
    /// (e.g. `g_vColorTint1=$ent_health<.4?float3(1,.1,.1):float3(1,1,1)`).
    /// Attributes the expression reads are auto-registered. Repeatable.
    #[arg(long = "set-expr", value_name = "NAME=EXPR")]
    set_expr: Vec<String>,

    /// Edit an *existing* dynamic expression in place via a sed-style
    /// substitution `NAME=s<D>FIND<D>REPLACE<D>` (pick any delimiter `<D>` so
    /// it avoids `/` in the expression), e.g.
    /// `g_flSelfIllumScale1=s|10 * time()|20 * time()|`. The current expression
    /// is decompiled (see `--list`), `FIND` replaced with `REPLACE` everywhere,
    /// and recompiled. Fails if the material has no such expression or `FIND` is
    /// absent. Repeatable.
    #[arg(long = "edit-expr", value_name = "NAME=s/FIND/REPLACE/")]
    edit_expr: Vec<String>,

    /// Target set for hero discovery: all, body, or weapons.
    #[arg(long, value_name = "TARGETS", default_value = "all")]
    targets: String,

    /// Pack the patched materials into this addon VPK.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: Option<PathBuf>,
}

#[derive(Args)]
struct PortraitCmd {
    /// Input VPK to read portraits from.
    input: PathBuf,

    /// Directory to write decoded PNGs into (created if missing).
    #[arg(long, value_name = "DIR")]
    out: PathBuf,

    /// Only extract portraits for this hero codename (e.g. "hornet").
    /// Omit to extract every hero in the VPK.
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Write the JSON manifest to this file instead of stdout.
    #[arg(long, value_name = "FILE")]
    manifest: Option<PathBuf>,
}

#[derive(Args)]
struct ModelCmd {
    /// VPK to inspect (block structure, mesh/skeleton presence). Omit when
    /// using a subcommand such as `export`.
    input: Option<PathBuf>,

    #[command(subcommand)]
    action: Option<ModelAction>,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum ModelAction {
    /// Export a model entry to a textured binary glTF (`.glb`).
    Export(ModelExportArgs),

    /// Export a JSON array of static scene models, sharing open VPK directories.
    ExportScene(ModelExportSceneArgs),

    /// Edit a model and pack the result into an addon VPK. Reshape existing
    /// geometry (vertex displacement via `--scale`/`--translate` or a Blender
    /// `--from-glb`), remove a part by material (`--remove-material`), or replace a
    /// part's geometry wholesale with a new mesh of any vertex/index count
    /// (`--replace-part <MESH> --from-glb <FILE>`, Tier 1d).
    Edit(ModelEditArgs),

    /// Recolor a model's baked per-vertex `COLOR` to a target hue (keeping
    /// saturation + value), re-encode the affected vertex buffers, and pack the
    /// result into an addon VPK. The model half of the Deadlock ability-VFX
    /// recolor: some effects (Paige's ult horse/knight) bake their color into
    /// mesh vertex colors, which the particle/texture recolors don't reach. Pass
    /// several ENTRIES to recolor a whole set into one addon, each overriding its
    /// base entry in place. Mirrors `vpkmerge texture`.
    Recolor(ModelRecolorArgs),

    /// Segment a model's texture space into regions and bake UV masks, the
    /// headless replacement for Blender's per-part face-picker. `--list` prints
    /// the regions; `--atlas <PNG>` renders a distinct-color-per-region picking
    /// atlas; `--select <ID>... --mask <PNG>` bakes a white-on-black mask the
    /// reskin builders consume as a region selector (in place of the AO
    /// heuristic). Segment by UV island (default), mesh part, material, or bone.
    Mask(ModelMaskArgs),

    /// List the animation clips a model carries (name, frame count, length), the
    /// read-only discovery companion to `export --pose`/`--clip`. Each printed
    /// name is usable verbatim as `--pose <name>` / `--clip <name>`; the frame
    /// count bounds `--pose name@N`. A clipless mesh skin falls back to the
    /// base-pak clips; WIP heroes (no embedded clips) print an empty list and
    /// exit 0. `--json` emits a machine-readable array.
    Clips(ModelClipsArgs),

    /// Dump a model's cloth finite-element model (`PHYS.m_pFeModel`) as JSON to
    /// stdout: node set, distance-constraint rods, per-node integrator
    /// (gravity/damping/animation-attraction), and the collision capsules and
    /// spheres. This is the sidecar a renderer-side verlet preview reads to drive
    /// the cloth bones with the engine's own parameters (so the preview matches
    /// and the real colliders stop cloth-through-body clipping).
    Femodel(ModelFemodelArgs),

    /// Resolve a hero through `scripts/heroes.vdata_c` and list the materials
    /// the live model actually renders, including shader flags and texture slots.
    /// Use this before shader/material experiments so edits hit live draw calls
    /// instead of stale `heroes_staging` assets.
    LiveMaterials(ModelLiveMaterialsArgs),
}

#[derive(Args)]
struct ModelLiveMaterialsArgs {
    /// VPK containing `scripts/heroes.vdata_c` and/or the live model.
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to when `--vpk` is a skin/mod VPK.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Hero codename from `scripts/heroes.vdata_c` (e.g. `viscous`, `astro`).
    #[arg(
        long,
        value_name = "CODENAME",
        required_unless_present = "all",
        conflicts_with = "all"
    )]
    hero: Option<String>,

    /// Scan every selectable hero from `scripts/heroes.vdata_c`.
    #[arg(long)]
    all: bool,

    /// Print a compact ranked shader-surface table. This is the default for
    /// `--all` without `--json`.
    #[arg(long)]
    summary: bool,

    /// Emit machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ModelClipsArgs {
    /// VPK containing the `.vmdl_c` (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// VPK-internal model path, e.g.
    /// `models/heroes_staging/hornet_v3/hornet.vmdl_c`. Mutually exclusive with
    /// `--hero`.
    #[arg(
        long,
        value_name = "PATH",
        required_unless_present = "hero",
        conflicts_with = "hero"
    )]
    entry: Option<String>,

    /// Hero codename (e.g. `hornet`, `haze`) whose body model is auto-discovered.
    /// Mutually exclusive with `--entry`.
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Base `pak01_dir.vpk` to source clips from when `--vpk` is a clipless mesh
    /// skin (ships the rig but no animation clips).
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Emit a machine-readable JSON array instead of the human-readable table.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ModelFemodelArgs {
    /// VPK containing the `.vmdl_c` (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// VPK-internal model path. Mutually exclusive with `--hero`.
    #[arg(
        long,
        value_name = "PATH",
        required_unless_present = "hero",
        conflicts_with = "hero"
    )]
    entry: Option<String>,

    /// Hero codename whose body model is auto-discovered. Mutually exclusive with
    /// `--entry`.
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Base `pak01_dir.vpk` to fall back to when `--vpk` does not ship the mesh.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,
}

#[derive(Args)]
struct ModelMaskArgs {
    /// VPK containing the `.vmdl_c` (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// VPK-internal model path, e.g.
    /// `models/heroes_staging/hornet_v3/hornet.vmdl_c`. Mutually exclusive with
    /// `--hero`.
    #[arg(
        long,
        value_name = "PATH",
        required_unless_present = "hero",
        conflicts_with = "hero"
    )]
    entry: Option<String>,

    /// Hero codename (e.g. `hornet`, `bookworm`) whose body model is
    /// auto-discovered. Mutually exclusive with `--entry`.
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Base `pak01_dir.vpk` to fall back to when `--vpk` does not ship the mesh.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// How to partition texture space into regions: `island` (connected UV
    /// components, the default), `part` (one per mesh part), `material`, or
    /// `bone` (one per dominant skin bone, small bones folded into parents).
    #[arg(long, value_name = "MODE", default_value = "island")]
    by: MaskByArg,

    /// Restrict to mesh parts whose name contains this (case-insensitive), e.g.
    /// `--part body` to drop weapon meshes. Hero bodies carry many small weapon
    /// islands; this is the usual way to focus island mode on the body.
    #[arg(long, value_name = "NAME")]
    part: Option<String>,

    /// List the regions (id, label, triangles, UV area, swatch color) and exit.
    /// Run this first to find the id(s) you want to `--select`.
    #[arg(long)]
    list: bool,

    /// Render a distinct-color-per-region picking atlas PNG to this path (pair it
    /// with the printed legend to read off region ids by eye).
    #[arg(long, value_name = "PNG")]
    atlas: Option<PathBuf>,

    /// Region id(s) to bake into the mask (from `--list`/`--atlas`). Repeatable.
    #[arg(long, value_name = "ID", num_args = 1..)]
    select: Vec<usize>,

    /// Bake the `--select`ed regions to a white-on-black mask PNG at this path.
    #[arg(long, value_name = "PNG", requires = "select")]
    mask: Option<PathBuf>,

    /// Atlas/mask resolution in pixels (square). Match the texture you will paint.
    #[arg(long, value_name = "N", default_value_t = 1024)]
    resolution: u32,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum MaskByArg {
    Island,
    Part,
    Material,
    Bone,
}

impl From<MaskByArg> for SegmentBy {
    fn from(v: MaskByArg) -> Self {
        match v {
            MaskByArg::Island => SegmentBy::Island,
            MaskByArg::Part => SegmentBy::Part,
            MaskByArg::Material => SegmentBy::Material,
            MaskByArg::Bone => SegmentBy::Bone,
        }
    }
}

#[derive(Args)]
struct ModelRecolorArgs {
    /// One or more VPK-internal model paths (`.vmdl_c`) to recolor, read from
    /// `--vpk`. Several ENTRIES pack into one addon, each at its own path, e.g.
    /// `models/heroes_wip/bookworm/bookworm_horse.vmdl_c`.
    #[arg(required = true, num_args = 1.., value_name = "ENTRY")]
    entries: Vec<String>,

    /// VPK to read the model(s) from (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Base `pak01_dir.vpk` to fall back to when `--vpk` does not ship a model.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Target hue in degrees (0..360). Every vertex's color is set to this hue
    /// while keeping its saturation and value, so neutral vertices stay neutral.
    /// Matches the particle/texture recolor: the same hue lands all three.
    #[arg(long, value_name = "DEG", allow_hyphen_values = true)]
    hue: f64,

    /// Saturation scale (default 1.0 = keep source). > 1 boosts, < 1 mutes.
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    saturation: f64,

    /// Brightness (HSV value) scale (default 1.0 = keep source). > 1 lightens,
    /// < 1 darkens.
    #[arg(long, value_name = "SCALE", default_value_t = 1.0)]
    brightness: f64,

    /// List each model's color-bearing vertex buffers (mesh part, block, vertex
    /// count) and exit without recoloring.
    #[arg(long)]
    list: bool,

    /// Pack the recolored model(s) into a standalone addon VPK at this path,
    /// each at its base entry path so it overrides in place.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: Option<PathBuf>,
}

#[derive(Args)]
struct ModelExportSceneArgs {
    #[arg(long)]
    vpk: PathBuf,
    #[arg(long)]
    base: Option<PathBuf>,
    /// JSON requests: entry, out, optional pose, materialGroup and materialOverrides.
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long, default_value_t = 256, value_parser = clap::value_parser!(u32).range(16..))]
    max_texture: u32,
}

#[derive(Args)]
struct ModelExportArgs {
    /// Authored body group to preview (for example `inflated`). Does not modify the VPK.
    #[arg(long, value_name = "NAME")]
    mesh_group: Option<String>,

    /// Authored material group to preview (for example `shadow` or `ultimate`).
    #[arg(long, value_name = "NAME")]
    material_group: Option<String>,

    /// Preview a model particle's authored material override on every surface.
    #[arg(long, value_name = "VMAT")]
    material_override: Option<String>,
    /// VPK containing the `.vmdl_c` (a skin VPK, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// VPK-internal model path, e.g.
    /// `models/heroes_staging/hornet_v3/hornet.vmdl_c`. Mutually exclusive with
    /// `--hero`.
    #[arg(
        long,
        value_name = "PATH",
        required_unless_present = "hero",
        conflicts_with = "hero"
    )]
    entry: Option<String>,

    /// Hero codename (e.g. `hornet`, `bookworm`) whose body model
    /// (`<dir>/<codename>.vmdl_c`) is auto-discovered. Mutually exclusive with
    /// `--entry`.
    #[arg(long, value_name = "CODENAME")]
    hero: Option<String>,

    /// Base `pak01_dir.vpk` that referenced materials/textures resolve against
    /// when the skin VPK does not ship them.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// Exclude all animation clips (export the static mesh + skeleton only).
    #[arg(long, conflicts_with = "clip")]
    no_anim: bool,

    /// Only export the named clip(s) (e.g. `--clip primary_stand_idle`).
    /// Repeatable. Omit to export every clip the model carries.
    #[arg(long, value_name = "NAME")]
    clip: Vec<String>,

    /// Bake a single frame into the mesh as a static posed `.glb` (no skeleton,
    /// skin, or clips). Optional value `CLIP[@FRAME]`: omit the clip to try the
    /// default menu/idle poses, append `@N` to pick a frame (default 0). E.g.
    /// `--pose`, `--pose ui_hero_pose`, `--pose idle_loadout@5`.
    #[arg(
        long,
        value_name = "CLIP[@FRAME]",
        num_args = 0..=1,
        default_missing_value = "",
        conflicts_with_all = ["no_anim", "clip"]
    )]
    pose: Option<String>,

    /// With `--pose`, error out instead of emitting a static bind/T-pose when the
    /// model carries no menu/idle pose clip (WIP heroes ship the rig but no baked
    /// clips). Lets a caller fall back to a 2D portrait rather than show an
    /// unposed hero.
    #[arg(long, requires = "pose")]
    require_pose: bool,

    /// Embed each texture at its largest mip that fits within N pixels on its
    /// longer edge instead of full size (e.g. `--max-texture 1024` for a small
    /// preview: smaller `.glb`, faster export and load).
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(16..))]
    max_texture: Option<u32>,

    /// Preserve authored outline/jitter meshes, marked with `morphic_shell` extras.
    /// Requires a Source 2-aware renderer; ordinary glTF viewers may show opaque hulls.
    #[arg(long)]
    include_outline_shells: bool,

    /// Output `.glb` path.
    #[arg(long, value_name = "FILE")]
    out: PathBuf,
}

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)]
struct ModelEditArgs {
    /// VPK containing the `.vmdl_c` to edit (a mesh skin, or the base pak itself).
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// VPK-internal model path, e.g.
    /// `models/heroes_staging/hornet_v3/hornet.vmdl_c`.
    #[arg(long, value_name = "PATH")]
    entry: String,

    /// Base `pak01_dir.vpk` to read the model from when `--vpk` is a texture-only
    /// skin that does not ship the mesh. Rarely needed for a geometry edit.
    #[arg(long, value_name = "VPK")]
    base: Option<PathBuf>,

    /// List the model's editable vertex buffers (mesh part, block index, vertex
    /// count) and exit without editing.
    #[arg(long)]
    list: bool,

    /// List the model's renderable draw calls (mesh part, material, vertex/index
    /// count) and exit. Use it to find the material for `--remove-material`.
    #[arg(long = "list-drawcalls")]
    list_drawcalls: bool,

    /// Emit machine-readable JSON for `--list-drawcalls`.
    #[arg(long)]
    json: bool,

    /// Remove every draw call whose material contains this string
    /// (case-insensitive), so that part stops rendering, then pack an addon VPK
    /// (needs `--encode-vpk`). E.g. `--remove-material vindicta_dress`. This is a
    /// draw-call-only edit: no vertices change.
    #[arg(long = "remove-material", value_name = "MATERIAL")]
    remove_material: Option<String>,

    /// Diagnostic: re-encode every MDAT block unchanged and pack an addon VPK
    /// (needs `--encode-vpk`). Probes whether the engine accepts our re-encoded
    /// model KV3 blocks at all, independent of any edit.
    #[arg(long = "reencode-mdat")]
    reencode_mdat: bool,

    /// Edit only the mesh part with this name (see `--list`). For the transform
    /// edit, omit to edit every editable part. For `--export-glb` / `--from-glb`
    /// the part must resolve to a single buffer (else pass `--block`).
    #[arg(long, value_name = "NAME")]
    part: Option<String>,

    /// Select draw calls whose material path contains this substring. Repeat for
    /// grouped GLB export/replacement.
    #[arg(long = "material", value_name = "SUBSTRING")]
    material: Vec<String>,

    /// Select a suggested semantic group, e.g. gun, hair, dress, body, hands, legs.
    #[arg(long = "group", value_name = "NAME")]
    group: Option<String>,

    /// Target a specific vertex buffer by its block index (see `--list`).
    /// Disambiguates a multi-buffer part for `--export-glb` / `--from-glb`.
    #[arg(long, value_name = "INDEX")]
    block: Option<usize>,

    /// Export the chosen buffer to a `.glb` (with a `_ORIGID` carrier) for
    /// reshaping in Blender, then re-import with `--from-glb`. Needs `--part`
    /// (single-buffer) or `--block`.
    #[arg(long = "export-glb", value_name = "FILE", conflicts_with_all = ["from_glb", "list"])]
    export_glb: Option<PathBuf>,

    /// Export selected draw calls/materials as one isolated `.glb`.
    #[arg(
        long = "export-group-glb",
        value_name = "FILE",
        conflicts_with_all = ["from_glb", "export_glb", "list"]
    )]
    export_group_glb: Option<PathBuf>,

    /// Apply a Blender-reshaped `.glb` (from `--export-glb`) back onto the buffer
    /// and pack an addon VPK (needs `--encode-vpk`). Topology must be preserved.
    #[arg(long = "from-glb", value_name = "FILE", conflicts_with_all = ["export_glb", "list"])]
    from_glb: Option<PathBuf>,

    /// Replace the named mesh part's geometry with a new mesh from `--from-glb`
    /// (Tier 1d), then pack an addon VPK (needs `--encode-vpk`). The new mesh may
    /// have any vertex/index count but must be skinned to bones the target part
    /// already uses; the part must be single-buffer/single-drawcall (e.g. `gun`).
    #[arg(
        long = "replace-part",
        value_name = "MESH",
        conflicts_with_all = ["export_glb", "list", "list_drawcalls", "remove_material", "reencode_mdat"]
    )]
    replace_part: Option<String>,

    /// Replace a semantic/multi-draw-call group from `--from-glb`, then pack an
    /// addon VPK. The value is interpreted as a suggested group name first, then
    /// as a material/mesh substring fallback.
    #[arg(
        long = "replace-group",
        value_name = "GROUP",
        conflicts_with_all = ["export_glb", "export_group_glb", "list", "list_drawcalls", "remove_material", "reencode_mdat", "replace_part"]
    )]
    replace_group: Option<String>,

    /// Disambiguates which primitive `--from-glb` provides when replacing a part
    /// from a multi-mesh `.glb` (defaults to the only primitive).
    #[arg(long = "glb-mesh", value_name = "NAME")]
    glb_mesh: Option<String>,

    /// Uniform scale about each edited part's centroid (1.0 = unchanged).
    #[arg(long, default_value_t = 1.0, value_name = "S")]
    scale: f32,

    /// Translate edited geometry by `x,y,z` in model space (applied after scale).
    #[arg(long, value_name = "x,y,z")]
    translate: Option<String>,

    /// Output addon VPK. Packs the edited model at `--entry` (or `--vpk-entry`)
    /// so it overrides the base pak.
    #[arg(long = "encode-vpk", value_name = "OUT_dir.vpk")]
    encode_vpk: Option<PathBuf>,

    /// Entry path for the edited model inside `--encode-vpk` (defaults to `--entry`).
    #[arg(long, value_name = "PATH")]
    vpk_entry: Option<String>,
}

#[derive(Args)]
struct SplitCmd {
    /// Input VPK to split.
    input: PathBuf,

    /// JSON plan describing outputs and prefix predicates.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,

    /// Refuse to split if any path matches more than one output.
    #[arg(long, conflicts_with = "all_matches")]
    strict: bool,

    /// Route each path to EVERY matching output (entries can land in multiple outputs).
    #[arg(long)]
    all_matches: bool,

    /// Optional residual VPK path. Overrides "residual" in the plan if both are set.
    #[arg(long, value_name = "FILE")]
    residual: Option<PathBuf>,

    /// Log each path routed to each output.
    #[arg(short, long)]
    verbose: bool,
}

#[derive(serde::Deserialize)]
struct PlanFile {
    outputs: Vec<PlanOutput>,
    #[serde(default)]
    residual: Option<PathBuf>,
}

#[derive(serde::Deserialize)]
struct PlanOutput {
    path: PathBuf,
    prefixes: Vec<String>,
}

#[derive(serde::Serialize)]
struct Manifest {
    input: String,
    portraits: Vec<ManifestEntry>,
}

#[derive(serde::Serialize)]
struct ManifestEntry {
    source_path: String,
    hero_codename: String,
    variant: String,
    width: u32,
    height: u32,
    format_name: String,
    /// Absolute path to the decoded PNG, or null if not decoded.
    output_path: Option<String>,
    /// Why the texture was skipped (null when decoded).
    skipped_reason: Option<String>,
}

impl From<PortraitInfo> for ManifestEntry {
    fn from(p: PortraitInfo) -> Self {
        Self {
            source_path: p.source_path,
            hero_codename: p.hero_codename,
            variant: p.variant.as_str().to_string(),
            width: p.width,
            height: p.height,
            format_name: p.format_name.to_string(),
            output_path: p.output_path.map(|p| p.display().to_string()),
            skipped_reason: p.skipped_reason,
        }
    }
}

#[derive(Args)]
struct SchemaCmd {
    /// Parsed schema directory (`tools/csdk-native/schema/parse_schemas.py`
    /// output). Defaults to `VPKMERGE_SCHEMA_DIR`.
    #[arg(long, value_name = "DIR", global = true)]
    schema: Option<PathBuf>,

    #[command(subcommand)]
    command: SchemaCommand,
}

#[derive(Subcommand)]
enum SchemaCommand {
    /// Validate a compiled KV3 resource (a `.vpcf_c`, ...) against the schema:
    /// unknown classes and fields, wrong value types, unknown enum values.
    /// Exits 1 when there are findings.
    Check(SchemaCheckArgs),
    /// Print a class's fields, inherited ones first, with type, default and the
    /// editor metadata (friendly name, group, hide condition).
    Describe(SchemaDescribeArgs),
}

#[derive(Args)]
struct SchemaCheckArgs {
    /// VPK to read `--entry` from.
    #[arg(long, value_name = "VPK", requires = "entry", conflicts_with = "file")]
    vpk: Option<PathBuf>,

    /// Entry inside `--vpk` (e.g. `particles/generic/foo.vpcf_c`).
    #[arg(long, value_name = "PATH", requires = "vpk")]
    entry: Option<String>,

    /// A compiled resource on disk.
    #[arg(long, value_name = "FILE", required_unless_present = "vpk")]
    file: Option<PathBuf>,

    /// Emit `{resource, build, findings}` as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct SchemaDescribeArgs {
    /// Class name, e.g. `C_OP_FadeAndKill`.
    class: String,

    /// Emit the full description as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct RecipeCmd {
    /// Parsed schema directory. Defaults to `VPKMERGE_SCHEMA_DIR`.
    #[arg(long, value_name = "DIR", global = true)]
    schema: Option<PathBuf>,

    #[command(subcommand)]
    command: RecipeCommand,
}

#[derive(Subcommand)]
enum RecipeCommand {
    /// Decompile a game entry into the content tree and record it.
    Source(RecipeSourceArgs),
    /// Change one schema-checked value in a source file, in place, and record
    /// it. Prints the change as one JSON line.
    Set(RecipeSetArgs),
    /// Replay recipes in order into a content tree, decompiling sources from
    /// `--vpk`. Later recipes win where two set the same value.
    Replay(RecipeReplayArgs),
    /// Print a source file as JSON (classes, fields, values) for editors.
    Show(RecipeShowArgs),
}

#[derive(Args)]
struct RecipeShowArgs {
    /// Content root `FILE` is relative to.
    #[arg(long, value_name = "DIR")]
    root: PathBuf,

    /// Source file under `--root`.
    file: String,
}

#[derive(Args)]
struct RecipeSourceArgs {
    /// Recipe to append to.
    #[arg(long, value_name = "FILE")]
    recipe: PathBuf,

    /// Content root the source paths are relative to (an addon's content dir).
    #[arg(long, value_name = "DIR")]
    root: PathBuf,

    /// Game pak to read `--entry` from.
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Compiled entry, e.g. `particles/generic/foo.vpcf_c`.
    #[arg(long, value_name = "PATH")]
    entry: String,

    /// Source path under `--root`. Defaults to the entry without `_c`.
    #[arg(long = "as", value_name = "PATH")]
    file: Option<String>,
}

#[derive(Args)]
struct RecipeSetArgs {
    /// Recipe to append to. Without it the file is edited and nothing recorded.
    #[arg(long, value_name = "FILE")]
    recipe: Option<PathBuf>,

    /// Content root `FILE` is relative to.
    #[arg(long, value_name = "DIR")]
    root: PathBuf,

    /// Source file under `--root`, e.g. `particles/livetest/test_fx.vpcf`.
    file: String,

    /// Value path: fields joined by `.`, list items as `[N]`, `[Class]` or
    /// `[Class#N]`, e.g. `m_Renderers[C_OP_RenderModels].m_nColorBlendType`.
    path: String,

    /// New value as JSON (`0.5`, `[255, 40, 200]`, `"PARTICLE_COLOR_BLEND_ADD"`).
    /// Text that is not JSON is taken as a string.
    value: String,
}

#[derive(Args)]
struct RecipeReplayArgs {
    /// Content root to replay into.
    #[arg(long, value_name = "DIR")]
    root: PathBuf,

    /// Game pak that `source` steps decompile from.
    #[arg(long, value_name = "VPK")]
    vpk: PathBuf,

    /// Recipes, applied in order.
    #[arg(required = true)]
    recipes: Vec<PathBuf>,

    /// Emit the replay report as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct SdkCmd {
    #[command(subcommand)]
    command: SdkCommand,
}

#[derive(Subcommand)]
enum SdkCommand {
    /// Resolve paths and check freshness without creating files.
    Status(SdkOptions),
    /// Link current retail VPKs and enable asset info in an isolated CSDK13 stage.
    Sync(SdkOptions),
    /// Compile Linux source paths already staged in an SDK addon.
    Rc(SdkRcCmd),
    /// Stage a source tree, compile its resources, and pack compiled assets into a VPK.
    Build(SdkBuildCmd),
}

#[derive(Args)]
struct SdkOptions {
    /// Named cohort from ~/.config/vpkmerge/sdk.toml (also `VPKMERGE_SDK_COHORT`).
    #[arg(long)]
    cohort: Option<String>,
    /// Override SDK config file path (also `VPKMERGE_SDK_CONFIG`).
    #[arg(long)]
    sdk_config: Option<PathBuf>,
    #[arg(long, visible_alias = "root")]
    csdk_root: Option<PathBuf>,
    #[arg(long)]
    proton: Option<PathBuf>,
    #[arg(long, alias = "compat-data-path")]
    proton_prefix: Option<PathBuf>,
    #[arg(long)]
    steam_root: Option<PathBuf>,
    #[arg(long)]
    retail_game_dir: Option<PathBuf>,
    #[arg(long, alias = "log-path")]
    log: Option<PathBuf>,
    #[arg(long)]
    skip_stamp_check: bool,
    #[arg(long)]
    json: bool,
}

impl SdkOptions {
    fn config(&self) -> vpkmerge_core::sdk::SdkConfig {
        vpkmerge_core::sdk::SdkConfig {
            root: self.csdk_root.clone(),
            proton: self.proton.clone(),
            steam_root: self.steam_root.clone(),
            compat_data_path: self.proton_prefix.clone(),
            retail_game_dir: self.retail_game_dir.clone(),
            log_path: self.log.clone(),
            skip_stamp_check: self.skip_stamp_check.then_some(true),
            cohort: self.cohort.clone(),
            config_path: self.sdk_config.clone(),
        }
    }
}

#[derive(Args)]
struct SdkRcCmd {
    #[command(flatten)]
    options: SdkOptions,
    addon: String,
    #[arg(conflicts_with = "filelist")]
    sources: Vec<PathBuf>,
    /// UTF-8 file with one Linux source path per line (LF or CRLF).
    #[arg(long)]
    filelist: Option<PathBuf>,
    /// One extra RC argument per occurrence; use --extra-arg=-flag.
    #[arg(long, allow_hyphen_values = true)]
    extra_arg: Vec<String>,
    /// Remove expected outputs before compiling (also `RC_CLEAN=1`).
    #[arg(long)]
    clean: bool,
}

#[derive(Args)]
struct SdkBuildCmd {
    #[command(flatten)]
    options: SdkOptions,
    source_dir: PathBuf,
    #[arg(long, value_name = "VPK_PATH")]
    out: PathBuf,
    /// Relative entry point (repeatable). Defaults to discovering resource sources.
    #[arg(long, value_name = "REL_PATH")]
    source: Vec<PathBuf>,
    /// Fresh addon name (defaults to a unique build name).
    #[arg(long, value_name = "NAME")]
    addon: Option<String>,
    /// Preserve both SDK addon directories, including on failure.
    #[arg(long)]
    keep_addon: bool,
}

fn run_sdk_build(args: &SdkBuildCmd) -> Result<i32> {
    use vpkmerge_core::sdk;
    let report = sdk::build_source_tree(
        &args.options.config(),
        &sdk::BuildRequest {
            source_dir: args.source_dir.clone(),
            out: args.out.clone(),
            sources: args.source.clone(),
            addon: args.addon.clone(),
            keep_addon: args.keep_addon,
            report_path: None,
        },
    )?;
    if args.options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Packed {} compiled assets into {}",
            report.compiled_count,
            report.vpk.display()
        );
        if report.addon_kept {
            println!("Kept SDK addon {}", report.addon_name);
        }
    }
    Ok(0)
}

fn run_sdk_sync(options: &SdkOptions) -> Result<i32> {
    let report = vpkmerge_core::sdk::sync(&options.config())?;
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Synced CSDK13 {} against {}: {} linked, {} pruned, {} preserved (asset_info_enabled: {}, ready: {})",
            report.stage.display(),
            report.retail_game_dir.display(),
            report.linked.len(),
            report.pruned.len(),
            report.preserved,
            report.asset_info_enabled,
            report.status.ready
        );
        for diagnostic in &report.status.diagnostics {
            eprintln!("{:?}: {}", diagnostic.level, diagnostic.message);
        }
    }
    Ok(i32::from(!report.status.ready))
}

fn run_sdk(args: &SdkCmd) -> Result<()> {
    use vpkmerge_core::sdk;
    let (json, result): (bool, Result<i32>) = match &args.command {
        SdkCommand::Status(options) => (
            options.json,
            (|| {
                let status = sdk::status(&options.config())?;
                if options.json {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    println!(
                        "SDK: {} ({:?}, {:?}); ready: {}",
                        status.config.root.display(),
                        status.layout,
                        status.freshness,
                        status.ready
                    );
                    for diagnostic in &status.diagnostics {
                        eprintln!("{:?}: {}", diagnostic.level, diagnostic.message);
                    }
                }
                Ok(0)
            })(),
        ),
        SdkCommand::Sync(options) => (options.json, run_sdk_sync(options)),
        SdkCommand::Build(args) => (args.options.json, run_sdk_build(args)),
        SdkCommand::Rc(args) => (
            args.options.json,
            (|| {
                let sources = args
                    .filelist
                    .as_ref()
                    .map_or_else(|| Ok(args.sources.clone()), |p| sdk::read_filelist(p))?;
                let config = args.options.config().resolve()?;
                if let (Some(filelist), Some(log)) = (&args.filelist, &config.log_path) {
                    anyhow::ensure!(
                        std::fs::canonicalize(log).ok() != Some(std::fs::canonicalize(filelist)?),
                        "RC log conflicts with input filelist"
                    );
                }
                let report = sdk::compile_resolved(
                    &config,
                    &sdk::CompileRequest {
                        addon: args.addon.clone(),
                        sources,
                        extra_args: args.extra_arg.clone(),
                        clean: args.clean || std::env::var("RC_CLEAN").is_ok_and(|v| v == "1"),
                        timeout_secs: None,
                    },
                )?;
                if args.options.json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    for diagnostic in &report.diagnostics {
                        eprintln!("{:?}: {}", diagnostic.level, diagnostic.message);
                    }
                    if let Some(summary) = report.summary {
                        eprintln!(
                            "rc: {} compiled, {} failed (log: {})",
                            summary.compiled,
                            summary.failed,
                            report.log_path.display()
                        );
                    } else {
                        eprintln!("rc: no summary (log: {})", report.log_path.display());
                    }
                }
                Ok(report.exit_code)
            })(),
        ),
    };
    match result {
        Ok(0) => Ok(()),
        Ok(code) => std::process::exit(code),
        Err(error) if json => {
            println!(
                "{}",
                serde_json::json!({"error": format!("{error:#}"), "exit_code": 1})
            );
            std::process::exit(1)
        }
        Err(error) => Err(error),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Some(Command::Workshop(args)) => workshop::run(args),
        Some(Command::Sdk(args)) => run_sdk(&args),
        Some(Command::Schema(args)) => run_schema(&args),
        Some(Command::Recipe(args)) => run_recipe(&args),
        Some(Command::Split(args)) => run_split(args),
        Some(Command::Portrait(args)) => run_portrait(args),
        Some(Command::Model(args)) => run_model(args),
        Some(Command::Soundevents(args)) => run_soundevents(args),
        Some(Command::Texture(args)) => run_texture(args),
        Some(Command::TextureInfo(args)) => {
            let info =
                vpkmerge_core::trippy::texture_info(&args.vpk, args.base.as_deref(), &args.entry)?;
            println!(
                "{{\"width\":{},\"height\":{},\"depth\":{},\"format\":\"{}\"}}",
                info.width,
                info.height,
                info.depth,
                info.format.name()
            );
            Ok(())
        }
        Some(Command::Cubemap(args)) => run_cubemap(&args),
        Some(Command::Decompile(args)) => run_decompile(&args),
        Some(Command::TextureVolume(args)) => vpkmerge_core::cubemap::export_texture_volume(
            &args.input,
            args.from_vpk.as_deref(),
            &args.out,
        ),
        Some(Command::TextureHdr(args)) => vpkmerge_core::cubemap::export_texture_hdr(
            &args.input,
            args.from_vpk.as_deref(),
            &args.out,
            args.max_size,
        ),
        Some(Command::RecolorHero(args)) => run_recolor_hero(&args),
        Some(Command::Prism(args)) => run_prism(&args),
        Some(Command::TrippySkin(args)) => run_trippy_skin(&args),
        Some(Command::TrippyVfx(args)) => run_trippy_vfx(&args),
        Some(Command::TrippyPreview(args)) => run_trippy_preview(&args),
        Some(Command::SkinZones(args)) => run_skin_zones(&args),
        Some(Command::SkinRecolor(args)) => run_skin_recolor(&args),
        Some(Command::RainbowScan(args)) => run_rainbow_scan(&args),
        Some(Command::RecolorQa(args)) => run_recolor_qa(&args),
        Some(Command::VdataCheck(args)) => run_vdata_check(&args),
        Some(Command::Compatibility(args)) => run_compatibility(args),
        Some(Command::Attachments(args)) => match &args.action {
            AttachmentsAction::Check(a) => run_attachments_check(a),
            AttachmentsAction::Heal(a) => run_attachments_heal(a),
        },
        Some(Command::Vmat(args)) => run_vmat(&args),
        Some(Command::Icon(args)) => run_icon(&args),
        Some(Command::Soundswap(args)) => run_soundswap(&args),
        Some(Command::SoulContainer(args)) => run_soul_container(&args),
        Some(Command::Catalog(args)) => run_catalog(&args),
        Some(Command::Panorama(args)) => run_panorama(&args),
        Some(Command::Metadata(args)) => run_metadata(&args),
        None => run_merge(cli),
    }
}

/// Parses a `--pose` value `CLIP[@FRAME]` into a [`PoseSelection`]. An empty clip
/// part means "use the default candidate poses"; the frame defaults to 0.
fn parse_pose(spec: &str) -> Result<PoseSelection> {
    let (clip, frame) = match spec.split_once('@') {
        Some((c, f)) => (
            c,
            f.parse::<usize>()
                .with_context(|| format!("--pose frame `{f}` is not a non-negative integer"))?,
        ),
        None => (spec, 0),
    };
    let clips = if clip.is_empty() {
        Vec::new()
    } else {
        vec![clip.to_string()]
    };
    Ok(PoseSelection {
        clips,
        frame,
        require: false,
    })
}

fn run_model(args: ModelCmd) -> Result<()> {
    match args.action {
        Some(ModelAction::Export(e)) => return run_model_export(&e),
        Some(ModelAction::ExportScene(e)) => {
            let requests: Vec<vpkmerge_core::model::SceneModelRequest> =
                serde_json::from_slice(&std::fs::read(&e.manifest)?)?;
            let failures = vpkmerge_core::model::export_scene_models(
                &e.vpk,
                e.base.as_deref(),
                &requests,
                GlbOptions {
                    max_texture_edge: Some(e.max_texture),
                    include_outline_shells: false,
                },
            )?;
            println!("{}", serde_json::to_string(&failures)?);
            return Ok(());
        }

        Some(ModelAction::Edit(e)) => return run_model_edit(e),
        Some(ModelAction::Recolor(e)) => return run_model_recolor(&e),
        Some(ModelAction::Mask(m)) => return run_model_mask(&m),
        Some(ModelAction::Clips(c)) => return run_model_clips(&c),
        Some(ModelAction::Femodel(f)) => return run_model_femodel(&f),
        Some(ModelAction::LiveMaterials(m)) => return run_model_live_materials(&m),
        None => {}
    }

    let input = args.input.context(
        "model: provide a VPK to inspect, or use `model export --vpk <vpk> --entry <path> --out <file.glb>`",
    )?;
    let models = inspect_models(&input)
        .with_context(|| format!("inspecting models in {}", input.display()))?;

    if models.is_empty() {
        println!("{}: no .vmdl_c entries found", input.display());
        return Ok(());
    }

    for m in &models {
        let i = &m.info;
        println!("\n{}", m.path);
        println!(
            "  mesh parts: {}   index buffers: {}   vertex bytes: {}",
            i.mesh_parts, i.index_buffers, i.vertex_bytes
        );
        println!(
            "  embedded geometry: {}   skeleton/anim: {}   physics: {}",
            i.has_embedded_geometry, i.has_skeleton_anim, i.has_physics
        );

        // Collapse the block table into a "KINDxCOUNT (bytes)" histogram so a
        // model with 8 MVTX/MIDX pairs reads at a glance instead of 29 lines.
        let mut counts: std::collections::BTreeMap<&str, (usize, u64)> =
            std::collections::BTreeMap::new();
        for b in &i.blocks {
            let e = counts.entry(b.kind.as_str()).or_insert((0, 0));
            e.0 += 1;
            e.1 += u64::from(b.size);
        }
        let histogram: Vec<String> = counts
            .iter()
            .map(|(k, (n, sz))| format!("{k}x{n} ({sz}B)"))
            .collect();
        println!("  blocks: {}", histogram.join("  "));
    }

    Ok(())
}

fn run_model_femodel(f: &ModelFemodelArgs) -> Result<()> {
    use std::io::Write as _;
    let entry = match (&f.entry, &f.hero) {
        (Some(entry), _) => entry.clone(),
        (None, Some(hero)) => hero_model_entry(&f.vpk, f.base.as_deref(), hero)?,
        (None, None) => anyhow::bail!("model femodel: provide --entry or --hero"),
    };
    let json = export_femodel_json(&f.vpk, f.base.as_deref(), &entry)?;
    std::io::stdout().write_all(&json)?;
    Ok(())
}

fn run_model_live_materials(m: &ModelLiveMaterialsArgs) -> Result<()> {
    if m.all {
        return run_model_live_materials_all(m);
    }
    let hero = m
        .hero
        .as_deref()
        .context("model live-materials: provide --hero or --all")?;
    let materials = live_hero_materials(&m.vpk, m.base.as_deref(), hero)
        .with_context(|| format!("resolving live materials for {hero}"))?;
    if m.json {
        let json = serde_json::to_string_pretty(&live_materials_json(&materials))
            .context("serializing JSON")?;
        println!("{json}");
        return Ok(());
    }
    if m.summary {
        if let Some(first) = materials.first() {
            let entry = vpkmerge_core::LiveHeroEntry {
                codename: first.codename.clone(),
                localized_name: first.localized_name.clone(),
                model_entry: first.model_entry.clone(),
            };
            print_live_materials_summary(&[(entry, materials)]);
        } else {
            println!("{hero}: no rendered materials found");
        }
        return Ok(());
    }

    let Some(first) = materials.first() else {
        println!("{hero}: no rendered materials found");
        return Ok(());
    };
    println!(
        "{}{} -> {}: {} rendered material(s)",
        first.codename,
        first
            .localized_name
            .as_deref()
            .map_or_default(|s| format!(" ({s})")),
        first.model_entry,
        materials.len()
    );
    for mat in &materials {
        let flags = if mat.feature_flags.is_empty() {
            "-".to_string()
        } else {
            mat.feature_flags
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        println!(
            "\n  {:>7} verts  {:<7} {}",
            mat.vertex_count,
            match (mat.body, mat.weapon) {
                (true, true) => "shared",
                (false, true) => "weapon",
                _ => "body",
            },
            mat.material
        );
        println!(
            "          shader={} source={} flags={}",
            mat.shader_name.as_deref().unwrap_or("-"),
            mat.material_source.as_deref().unwrap_or("-"),
            flags
        );
        println!("          meshes={}", mat.mesh_names.join(", "));
        for slot in [
            "g_tColor",
            "g_tNormalRoughness",
            "g_tRoughness",
            "g_tMetalness",
            "g_tTintMaskRimLightMask",
            "g_tSelfIllumMask",
            "g_tNprOutlineMask",
        ] {
            if let Some(tex) = mat.textures.iter().find(|t| t.slot == slot) {
                println!(
                    "          {:<24} {} ({})",
                    slot,
                    tex.compiled_path,
                    tex.source.as_deref().unwrap_or("missing")
                );
            }
        }
    }
    Ok(())
}

fn run_model_live_materials_all(m: &ModelLiveMaterialsArgs) -> Result<()> {
    let entries = live_hero_entries(&m.vpk, m.base.as_deref()).context("listing live heroes")?;
    let mut scans = Vec::with_capacity(entries.len());
    let mut errors = Vec::new();
    for entry in entries {
        match live_hero_materials(&m.vpk, m.base.as_deref(), &entry.codename) {
            Ok(materials) => scans.push((entry, materials)),
            Err(err) => errors.push((entry.codename, err.to_string())),
        }
    }

    if m.json {
        let json = serde_json::to_string_pretty(&live_materials_all_json(&scans, &errors))
            .context("serializing JSON")?;
        println!("{json}");
        return Ok(());
    }

    print_live_materials_summary(&scans);
    if !errors.is_empty() {
        eprintln!("\n{} hero(s) failed:", errors.len());
        for (codename, err) in errors {
            eprintln!("  {codename}: {err}");
        }
    }
    Ok(())
}

fn live_materials_json(materials: &[vpkmerge_core::LiveHeroMaterial]) -> serde_json::Value {
    use serde_json::json;
    json!(materials
        .iter()
        .map(|m| json!({
            "codename": &m.codename,
            "localized_name": &m.localized_name,
            "model_entry": &m.model_entry,
            "material": &m.material,
            "material_source": &m.material_source,
            "shader_name": &m.shader_name,
            "feature_flags": m.feature_flags.iter().map(|(name, value)| json!({
                "name": name,
                "value": value,
            })).collect::<Vec<_>>(),
            "textures": m.textures.iter().map(|t| json!({
                "slot": &t.slot,
                "path": &t.path,
                "compiled_path": &t.compiled_path,
                "source": &t.source,
            })).collect::<Vec<_>>(),
            "mesh_names": &m.mesh_names,
            "vertex_count": m.vertex_count,
            "body": m.body,
            "weapon": m.weapon,
        }))
        .collect::<Vec<_>>())
}

fn live_materials_all_json(
    scans: &[(
        vpkmerge_core::LiveHeroEntry,
        Vec<vpkmerge_core::LiveHeroMaterial>,
    )],
    errors: &[(String, String)],
) -> serde_json::Value {
    use serde_json::json;
    json!({
        "heroes": scans.iter().map(|(entry, materials)| json!({
            "codename": &entry.codename,
            "localized_name": &entry.localized_name,
            "model_entry": &entry.model_entry,
            "score": live_materials_shader_score(materials),
            "materials": live_materials_json(materials),
        })).collect::<Vec<_>>(),
        "errors": errors.iter().map(|(codename, error)| json!({
            "codename": codename,
            "error": error,
        })).collect::<Vec<_>>(),
    })
}

fn print_live_materials_summary(
    scans: &[(
        vpkmerge_core::LiveHeroEntry,
        Vec<vpkmerge_core::LiveHeroMaterial>,
    )],
) {
    let mut rows: Vec<_> = scans
        .iter()
        .map(|(entry, materials)| {
            let flags = live_materials_flags(materials);
            let slots = live_materials_slots(materials);
            let vertices: usize = materials.iter().map(|m| m.vertex_count).sum();
            let shared = materials.iter().filter(|m| m.body && m.weapon).count();
            (
                live_materials_shader_score(materials),
                vertices,
                entry,
                materials,
                flags,
                slots,
                shared,
            )
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    println!(
        "{:<13} {:>5} {:>4} {:>7} {:>6} {:<58} texture slots",
        "hero", "score", "mats", "verts", "shared", "shader flags"
    );
    for (score, vertices, entry, materials, flags, slots, shared) in rows {
        println!(
            "{:<13} {:>5} {:>4} {:>7} {:>6} {:<58} {}",
            entry.codename,
            score,
            materials.len(),
            vertices,
            shared,
            summarize_names(&flags, 7),
            summarize_names(&slots, 7)
        );
    }
}

fn live_materials_flags(materials: &[vpkmerge_core::LiveHeroMaterial]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for mat in materials {
        for (name, _) in &mat.feature_flags {
            set.insert(name.clone());
        }
    }
    set.into_iter().collect()
}

fn live_materials_slots(materials: &[vpkmerge_core::LiveHeroMaterial]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for mat in materials {
        for texture in &mat.textures {
            set.insert(texture.slot.clone());
        }
    }
    set.into_iter().collect()
}

fn live_materials_shader_score(materials: &[vpkmerge_core::LiveHeroMaterial]) -> i32 {
    let flags = live_materials_flags(materials);
    let slots = live_materials_slots(materials);
    let flag_score: i32 = flags
        .iter()
        .map(|flag| match flag.as_str() {
            "F_GLASS" | "F_ADVANCED_TRANSLUCENCY" | "F_JITTER_VERTICES" => 4,
            "F_TRANSLUCENT" | "F_ADDITIVE_BLEND" => 3,
            "F_SELF_ILLUM" | "F_SOLID_COLOR_OUTLINE" | "F_UNLIT" | "F_SHEEN" => 2,
            "F_USE_NPR_LIGHTING" => 1,
            _ => 0,
        })
        .sum();
    let slot_score: i32 = slots
        .iter()
        .map(|slot| match slot.as_str() {
            "g_tGlass" | "g_tAltTranslucency" | "g_tJitterMask" => 3,
            "g_tSelfIllumMask"
            | "g_tNprTransmissiveColor"
            | "g_tNprOutlineMask"
            | "g_tTintMaskRimLightMask"
            | "g_tSheen" => 1,
            _ => 0,
        })
        .sum();
    flag_score + slot_score
}

fn summarize_names(names: &[String], limit: usize) -> String {
    if names.is_empty() {
        return "-".to_string();
    }
    let mut out = names.iter().take(limit).cloned().collect::<Vec<_>>();
    if names.len() > limit {
        out.push(format!("+{}", names.len() - limit));
    }
    out.join(",")
}

fn run_model_mask(m: &ModelMaskArgs) -> Result<()> {
    let by: SegmentBy = m.by.into();
    let entry = match (&m.entry, &m.hero) {
        (Some(entry), _) => entry.clone(),
        (None, Some(hero)) => hero_model_entry(&m.vpk, m.base.as_deref(), hero)?,
        (None, None) => anyhow::bail!("model mask: provide --entry or --hero"),
    };

    let part = m.part.as_deref();

    // No output requested: list the regions so the caller can pick ids.
    if m.atlas.is_none() && m.mask.is_none() {
        let segs = model_uv_segments(&m.vpk, &entry, m.base.as_deref(), by, part, m.resolution)?;
        print_uv_segments(&segs, by);
        if !m.list {
            eprintln!(
                "\n(no --atlas/--mask given. Add --atlas <PNG> for a picker, or --select <ID>... --mask <PNG> to bake a mask.)"
            );
        }
        return Ok(());
    }

    if let Some(atlas) = &m.atlas {
        let segs = bake_uv_atlas(
            &m.vpk,
            &entry,
            m.base.as_deref(),
            by,
            part,
            m.resolution,
            atlas,
        )?;
        print_uv_segments(&segs, by);
        println!(
            "wrote {} ({}x{}, {} region(s))",
            atlas.display(),
            m.resolution,
            m.resolution,
            segs.len()
        );
    }

    if let Some(mask) = &m.mask {
        let labels = bake_uv_mask(
            &m.vpk,
            &entry,
            m.base.as_deref(),
            by,
            part,
            &m.select,
            m.resolution,
            mask,
        )?;
        println!(
            "wrote {} ({}x{}): mask of {} region(s): {}",
            mask.display(),
            m.resolution,
            m.resolution,
            labels.len(),
            labels.join(", ")
        );
    }

    Ok(())
}

fn print_uv_segments(segs: &[vpkmerge_core::UvSegmentInfo], by: SegmentBy) {
    let mode = match by {
        SegmentBy::Island => "UV island",
        SegmentBy::Part => "mesh part",
        SegmentBy::Material => "material",
        SegmentBy::Bone => "bone",
    };
    eprintln!(
        "{} region(s) by {mode} (sorted by texture coverage):",
        segs.len()
    );
    eprintln!(
        "  {:>4}  {:>8}  {:>7}  {:<8}  label",
        "id", "tris", "cover%", "color"
    );
    for s in segs {
        let [r, g, b] = s.color;
        eprintln!(
            "  {:>4}  {:>8}  {:>7.2}  #{r:02x}{g:02x}{b:02x}  {}",
            s.id,
            s.triangles,
            f64::from(s.coverage) * 100.0,
            s.label,
        );
    }
}

fn run_model_export(e: &ModelExportArgs) -> Result<()> {
    let variant = vpkmerge_core::ModelVariant {
        mesh_group: e.mesh_group.clone(),
        material_group: e.material_group.clone(),
        material_override: e.material_override.clone(),
        ..Default::default()
    };
    let pose = e.pose.as_deref().map(parse_pose).transpose()?.map(|mut p| {
        p.require = e.require_pose;
        p
    });
    let anim = AnimOptions {
        no_anim: e.no_anim,
        clips: e.clip.clone(),
        pose,
    };
    let glb = GlbOptions {
        max_texture_edge: e.max_texture,
        include_outline_shells: e.include_outline_shells,
    };
    match (&e.entry, &e.hero) {
        (Some(entry), _) => export_model(
            &e.vpk,
            entry,
            e.base.as_deref(),
            &anim,
            &variant,
            glb,
            &e.out,
        )
        .with_context(|| format!("exporting {entry} from {}", e.vpk.display()))?,
        (None, Some(hero)) => {
            export_hero_model(
                &e.vpk,
                hero,
                e.base.as_deref(),
                &anim,
                &variant,
                glb,
                &e.out,
            )
            .with_context(|| format!("exporting hero {hero} from {}", e.vpk.display()))?;
        }
        (None, None) => anyhow::bail!("model export: provide --entry or --hero"),
    }
    println!("wrote {}", e.out.display());
    Ok(())
}

fn run_model_clips(c: &ModelClipsArgs) -> Result<()> {
    let clips = match (&c.entry, &c.hero) {
        (Some(entry), _) => vpkmerge_core::model_clips(&c.vpk, entry, c.base.as_deref())
            .with_context(|| format!("listing clips for {entry} in {}", c.vpk.display()))?,
        (None, Some(hero)) => vpkmerge_core::hero_model_clips(&c.vpk, hero, c.base.as_deref())
            .with_context(|| format!("listing clips for hero {hero} in {}", c.vpk.display()))?,
        (None, None) => anyhow::bail!("model clips: provide --entry or --hero"),
    };

    if c.json {
        use serde_json::json;
        let arr: Vec<serde_json::Value> = clips
            .iter()
            .map(|c| {
                json!({
                    "name": &c.name,
                    "frameCount": c.frame_count,
                    "fps": c.fps,
                    "durationSeconds": c.duration_seconds,
                    "looping": c.looping,
                    "default": c.default,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&arr).context("serializing JSON")?
        );
        return Ok(());
    }

    if clips.is_empty() {
        println!("no animation clips (the model embeds none and no base clips were found)");
        return Ok(());
    }
    println!("{} clip(s):", clips.len());
    println!(
        "  {:<32} {:>7}  {:>6}  {:>8}  {:<5}  default",
        "name", "frames", "fps", "seconds", "loop"
    );
    for clip in &clips {
        println!(
            "  {:<32} {:>7}  {:>6.1}  {:>8.2}  {:<5}  {}",
            clip.name,
            clip.frame_count,
            clip.fps,
            clip.duration_seconds,
            if clip.looping { "yes" } else { "no" },
            if clip.default { "<-" } else { "" },
        );
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn run_model_edit(e: ModelEditArgs) -> Result<()> {
    // --list: enumerate vertex buffers and exit.
    if e.list {
        return run_model_list_targets(&e);
    }

    // --list-drawcalls: enumerate renderable draw calls and exit.
    if e.list_drawcalls {
        return run_model_list_drawcalls(&e);
    }

    // --remove-material: drop matching draw calls and pack an addon VPK.
    if e.remove_material.is_some() {
        return run_model_remove_material(&e);
    }

    // --reencode-mdat: diagnostic identity re-encode of every MDAT block.
    if e.reencode_mdat {
        return run_model_reencode_mdat(&e);
    }

    // --export-group-glb: write selected draw calls/materials to an isolated glb.
    if let Some(out_glb) = &e.export_group_glb {
        let selector = group_selector(&e, e.group.as_deref());
        let count = vpkmerge_core::export_model_group_glb(
            &e.vpk,
            &e.entry,
            e.base.as_deref(),
            &selector,
            out_glb,
        )
        .with_context(|| format!("exporting selected group of {}", e.entry))?;
        println!(
            "wrote {} ({} draw call(s) from {})",
            out_glb.display(),
            count,
            e.entry
        );
        return Ok(());
    }

    // --export-glb: write the chosen buffer to a glb for Blender editing.
    if let Some(out_glb) = &e.export_glb {
        let block = resolve_edit_block(&e)?;
        vpkmerge_core::export_model_buffer_glb(&e.vpk, &e.entry, e.base.as_deref(), block, out_glb)
            .with_context(|| format!("exporting buffer {block} of {}", e.entry))?;
        println!("wrote {} (block {block} of {})", out_glb.display(), e.entry);
        return Ok(());
    }

    // --replace-part: splice a new mesh (from --from-glb) over a part and pack.
    if let Some(mesh_name) = &e.replace_part {
        return run_model_replace_part(&e, mesh_name);
    }

    // --replace-group: splice donor primitives over selected draw calls.
    if let Some(group) = &e.replace_group {
        return run_model_replace_group(&e, group);
    }

    // --from-glb: apply a Blender-reshaped glb back and pack an addon VPK.
    if let Some(in_glb) = &e.from_glb {
        let block = resolve_edit_block(&e)?;
        let out = e.encode_vpk.as_ref().context(
            "model edit --from-glb: provide --encode-vpk <OUT_dir.vpk> for the edited model",
        )?;
        let glb_bytes =
            std::fs::read(in_glb).with_context(|| format!("reading {}", in_glb.display()))?;
        let vpk_entry = vpkmerge_core::apply_model_edit_glb(
            &e.vpk,
            &e.entry,
            e.base.as_deref(),
            block,
            &glb_bytes,
            out,
            e.vpk_entry.as_deref(),
        )
        .with_context(|| format!("applying {} to {}", in_glb.display(), e.entry))?;
        println!(
            "wrote {}: 1 entry ({vpk_entry}) reshaped from {}",
            out.display(),
            in_glb.display()
        );
        return Ok(());
    }

    // Guard against a no-op (which would just repack the model unchanged): no
    // scale change and no translate given.
    if (e.scale - 1.0).abs() < f32::EPSILON && e.translate.is_none() {
        anyhow::bail!("model edit: nothing to do (set --scale and/or --translate, or use --list)");
    }

    let translate = e
        .translate
        .as_deref()
        .map(parse_translate)
        .transpose()?
        .unwrap_or([0.0; 3]);

    let out = e.encode_vpk.context(
        "model edit: provide --encode-vpk <OUT_dir.vpk> to write the edited model (or --list)",
    )?;

    let edit = GeometryEdit {
        part: e.part.clone(),
        scale: e.scale,
        translate,
    };
    let report = edit_model_geometry(
        &e.vpk,
        &e.entry,
        e.base.as_deref(),
        &edit,
        &out,
        e.vpk_entry.as_deref(),
    )
    .with_context(|| format!("editing {} from {}", e.entry, e.vpk.display()))?;

    eprintln!(
        "edited {} buffer(s) across part(s) [{}], {} vertices moved",
        report.edited_buffers,
        report.edited_parts.join(", "),
        report.edited_vertices,
    );
    println!(
        "wrote {}: 1 entry ({}) edited model",
        out.display(),
        report.vpk_entry,
    );
    Ok(())
}

/// `model edit --list`: print the model's vertex buffers (mesh part, block index,
/// vertex count, stride, editability) so a user can pick a `--block`/`--part`.
fn run_model_list_targets(e: &ModelEditArgs) -> Result<()> {
    let targets = model_vertex_targets(&e.vpk, &e.entry, e.base.as_deref())
        .with_context(|| format!("listing targets for {}", e.entry))?;
    println!("{}: {} vertex buffer(s)", e.entry, targets.len());
    for t in &targets {
        println!(
            "  {:<16} block {:<3} {:>7} verts  stride {:<3} {}",
            t.mesh_name,
            t.block_index,
            t.vertex_count,
            t.stride,
            if t.editable {
                "editable"
            } else {
                "not editable"
            },
        );
    }
    Ok(())
}

/// `model edit --list-drawcalls`: print the renderable draw calls (mesh part,
/// material, vertex/index counts) so a user can find a `--remove-material` target.
fn run_model_list_drawcalls(e: &ModelEditArgs) -> Result<()> {
    if e.json {
        let inspection = vpkmerge_core::inspect_model_parts(&e.vpk, &e.entry, e.base.as_deref())
            .with_context(|| format!("listing draw calls for {}", e.entry))?;
        let json = serde_json::to_string_pretty(&inspection_json(&inspection))
            .context("serializing JSON")?;
        println!("{json}");
        return Ok(());
    }

    let calls = model_draw_call_targets(&e.vpk, &e.entry, e.base.as_deref())
        .with_context(|| format!("listing draw calls for {}", e.entry))?;
    println!("{}: {} renderable draw call(s)", e.entry, calls.len());
    for c in &calls {
        println!(
            "  {:<16} {:>7} verts {:>8} idx  {}",
            c.mesh_name, c.vertex_count, c.index_count, c.material
        );
    }
    Ok(())
}

fn inspection_json(i: &vpkmerge_core::ModelPartInspection) -> serde_json::Value {
    use serde_json::json;
    json!({
        "entry": &i.entry,
        "model_source": {
            "path": &i.model_source.path,
            "compiled_path": &i.model_source.compiled_path,
            "source": &i.model_source.source,
        },
        "draw_calls": i.draw_calls.iter().map(|c| json!({
            "id": &c.id,
            "mesh_part_name": &c.mesh_name,
            "mesh_index": c.mesh_index,
            "primitive_index": c.primitive_index,
            "data_block": c.data_block,
            "scene_object": c.scene_object,
            "draw_call": c.draw_call,
            "vertex_buffers": &c.vertex_buffers,
            "vertex_buffer": c.vertex_buffer,
            "index_buffer": c.index_buffer,
            "vertex_blocks": &c.vertex_blocks,
            "vertex_block": c.vertex_block,
            "index_block": c.index_block,
            "material": &c.material,
            "material_source": &c.material_source,
            "textures": c.textures.iter().map(|t| json!({
                "slot": &t.slot,
                "path": &t.path,
                "compiled_path": &t.compiled_path,
                "source": &t.source,
            })).collect::<Vec<_>>(),
            "vertex_count": c.vertex_count,
            "index_count": c.index_count,
            "start_index": c.start_index,
            "base_vertex": c.base_vertex,
            "primitive_type": &c.primitive_type,
            "primitive_identifier": &c.id,
            "geometry_source": &c.geometry_source,
            "skin": {
                "skinned": c.skin.skinned,
                "bone_weight_count": c.skin.bone_weight_count,
                "used_bone_count": c.skin.used_bone_count,
                "used_bones": &c.skin.used_bones,
            },
        })).collect::<Vec<_>>(),
        "suggested_groups": i.suggested_groups.iter().map(|g| json!({
            "name": &g.name,
            "label": &g.label,
            "aliases": &g.aliases,
            "draw_call_ids": &g.draw_call_ids,
            "mesh_part_names": &g.mesh_names,
            "materials": &g.materials,
            "vertex_count": g.vertex_count,
            "index_count": g.index_count,
            "confidence": g.confidence,
            "selector": {
                "group": &g.name,
                "materials": &g.materials,
                "mesh_parts": &g.mesh_names,
            },
        })).collect::<Vec<_>>(),
    })
}

/// `model edit --remove-material`: drop every draw call whose material matches,
/// then pack the edited model into the `--encode-vpk` addon VPK.
fn run_model_remove_material(e: &ModelEditArgs) -> Result<()> {
    let material = e
        .remove_material
        .as_deref()
        .expect("caller checks remove_material is set");
    let out = e.encode_vpk.as_ref().context(
        "model edit --remove-material: provide --encode-vpk <OUT_dir.vpk> for the edited model",
    )?;
    let report = vpkmerge_core::remove_model_material(
        &e.vpk,
        &e.entry,
        e.base.as_deref(),
        material,
        out,
        e.vpk_entry.as_deref(),
    )
    .with_context(|| format!("removing {material:?} from {}", e.entry))?;

    eprintln!("removed {} draw call(s):", report.removed.len());
    for r in &report.removed {
        eprintln!(
            "  {:<16} {:>8} idx  {}",
            r.mesh_name, r.index_count, r.material
        );
    }
    println!(
        "wrote {}: 1 entry ({}) with {} draw call(s) removed",
        out.display(),
        report.vpk_entry,
        report.removed.len(),
    );
    Ok(())
}

/// `model edit --replace-part`: splice a new mesh (from `--from-glb`) over the
/// named part and pack the edited model into the `--encode-vpk` addon VPK.
fn run_model_replace_part(e: &ModelEditArgs, mesh_name: &str) -> Result<()> {
    let in_glb = e
        .from_glb
        .as_ref()
        .context("model edit --replace-part: provide --from-glb <FILE.glb> with the new mesh")?;
    let out = e.encode_vpk.as_ref().context(
        "model edit --replace-part: provide --encode-vpk <OUT_dir.vpk> for the edited model",
    )?;
    let glb_bytes =
        std::fs::read(in_glb).with_context(|| format!("reading {}", in_glb.display()))?;

    let report = vpkmerge_core::replace_model_part(
        &e.vpk,
        &e.entry,
        e.base.as_deref(),
        mesh_name,
        &glb_bytes,
        e.glb_mesh.as_deref(),
        out,
        e.vpk_entry.as_deref(),
    )
    .with_context(|| format!("replacing part {mesh_name:?} in {}", e.entry))?;

    let r = &report.replaced;
    eprintln!(
        "replaced part {:?} ({}): {} -> {} verts, {} -> {} idx (stride {}, idx width {})",
        r.mesh_name,
        r.material,
        r.old_vertex_count,
        r.new_vertex_count,
        r.old_index_count,
        r.new_index_count,
        r.stride,
        r.index_size,
    );
    println!(
        "wrote {}: 1 entry ({}) with part {:?} replaced",
        out.display(),
        report.vpk_entry,
        r.mesh_name,
    );
    Ok(())
}

/// `model edit --replace-group`: splice donor primitives over a semantic group
/// and pack the edited model into the `--encode-vpk` addon VPK.
fn run_model_replace_group(e: &ModelEditArgs, group: &str) -> Result<()> {
    let in_glb = e
        .from_glb
        .as_ref()
        .context("model edit --replace-group: provide --from-glb <FILE.glb> with donor geometry")?;
    let out = e.encode_vpk.as_ref().context(
        "model edit --replace-group: provide --encode-vpk <OUT_dir.vpk> for the edited model",
    )?;
    let glb_bytes =
        std::fs::read(in_glb).with_context(|| format!("reading {}", in_glb.display()))?;
    let selector = group_selector(e, Some(group));

    let (vpk_entry, report) = vpkmerge_core::replace_model_group(
        &e.vpk,
        &e.entry,
        e.base.as_deref(),
        &selector,
        &glb_bytes,
        out,
        e.vpk_entry.as_deref(),
    )
    .with_context(|| format!("replacing group {group:?} in {}", e.entry))?;

    eprintln!(
        "replaced {} draw call(s) across {} mesh part(s):",
        report.replaced_draw_calls,
        report.replaced_parts.len()
    );
    for r in &report.replaced_parts {
        eprintln!(
            "  {:<16} {} -> {} verts, {} -> {} idx (stride {}, idx width {})",
            r.mesh_name,
            r.old_vertex_count,
            r.new_vertex_count,
            r.old_index_count,
            r.new_index_count,
            r.stride,
            r.index_size,
        );
    }
    println!(
        "wrote {}: 1 entry ({}) with group {:?} replaced",
        out.display(),
        vpk_entry,
        group,
    );
    Ok(())
}

fn group_selector(e: &ModelEditArgs, group: Option<&str>) -> ModelPartSelector {
    let mut mesh_parts = Vec::new();
    if let Some(part) = &e.part {
        mesh_parts.push(part.clone());
    }
    ModelPartSelector {
        group: group.map(str::to_string),
        materials: e.material.clone(),
        mesh_parts,
    }
}

/// `model edit --reencode-mdat`: diagnostic identity re-encode of every MDAT block
/// (re-emit uncompressed, byte-faithful, no edit), packed to `--encode-vpk`.
fn run_model_reencode_mdat(e: &ModelEditArgs) -> Result<()> {
    let out = e.encode_vpk.as_ref().context(
        "model edit --reencode-mdat: provide --encode-vpk <OUT_dir.vpk> for the re-encoded model",
    )?;
    let count = vpkmerge_core::reencode_model_mdat(
        &e.vpk,
        &e.entry,
        e.base.as_deref(),
        out,
        e.vpk_entry.as_deref(),
    )
    .with_context(|| format!("re-encoding MDAT of {}", e.entry))?;
    println!(
        "wrote {}: {count} MDAT block(s) re-encoded unchanged (identity diagnostic)",
        out.display()
    );
    Ok(())
}

/// Resolves the single vertex buffer (block index) a glb export/import targets,
/// from `--block` (exact) or `--part` (must name a single-buffer editable part).
fn resolve_edit_block(e: &ModelEditArgs) -> Result<usize> {
    let targets = model_vertex_targets(&e.vpk, &e.entry, e.base.as_deref())
        .with_context(|| format!("reading buffers of {}", e.entry))?;

    if let Some(b) = e.block {
        let t = targets
            .iter()
            .find(|t| t.block_index == b)
            .with_context(|| format!("no vertex buffer at block {b} (see --list)"))?;
        if !t.editable {
            anyhow::bail!("block {b} ({}) is not displacement-editable", t.mesh_name);
        }
        return Ok(b);
    }

    let part = e.part.as_deref().context(
        "specify --part <name> or --block <index> to choose the buffer to edit (see --list)",
    )?;
    let hits: Vec<&vpkmerge_core::VertexTarget> = targets
        .iter()
        .filter(|t| t.mesh_name == part && t.editable)
        .collect();
    match hits.len() {
        0 => anyhow::bail!("no editable buffer in part {part:?} (see --list)"),
        1 => Ok(hits[0].block_index),
        _ => {
            let blocks: Vec<String> = hits.iter().map(|t| t.block_index.to_string()).collect();
            anyhow::bail!(
                "part {part:?} has {} buffers (blocks {}); pass --block <index>",
                hits.len(),
                blocks.join(", ")
            )
        }
    }
}

/// Parses a `--translate` value `x,y,z` into a 3-float vector.
fn parse_translate(spec: &str) -> Result<[f32; 3]> {
    let parts: Vec<&str> = spec.split(',').collect();
    if parts.len() != 3 {
        anyhow::bail!("--translate expects x,y,z (three comma-separated numbers), got {spec:?}");
    }
    let mut out = [0.0f32; 3];
    for (i, p) in parts.iter().enumerate() {
        out[i] = p
            .trim()
            .parse()
            .with_context(|| format!("--translate component {:?} is not a number", p.trim()))?;
    }
    Ok(out)
}

/// Recolor one or more models' baked per-vertex colors to a hue and pack them
/// into one addon VPK (`--list` to just see each model's color buffers).
fn run_model_recolor(e: &ModelRecolorArgs) -> Result<()> {
    let base = e.base.as_deref();

    if e.list {
        for entry in &e.entries {
            let targets = model_vertex_targets(&e.vpk, entry, base)
                .with_context(|| format!("listing vertex buffers for {entry}"))?;
            let color: Vec<_> = targets.iter().filter(|t| t.has_color).collect();
            println!("{entry}: {} color-bearing vertex buffer(s)", color.len());
            for t in color {
                println!(
                    "  mesh {:<20} block {:>3}  {} verts",
                    t.mesh_name, t.block_index, t.vertex_count
                );
            }
        }
        return Ok(());
    }

    let out = e.encode_vpk.as_ref().context(
        "model recolor: provide --encode-vpk <OUT_dir.vpk> to write the recolored model(s) \
         (or --list to inspect)",
    )?;

    let recolor = vpkmerge_core::Recolor::new(e.hue, e.saturation, e.brightness);
    let report = vpkmerge_core::recolor_models_to_addon(&e.vpk, &e.entries, base, recolor, out)?;
    let total_verts: usize = report.iter().map(|r| r.stats.vertices).sum();
    for r in &report {
        eprintln!(
            "  {} buffer(s), {} color lane(s), {} verts  {}",
            r.stats.buffers_recolored, r.stats.color_lanes, r.stats.vertices, r.entry
        );
    }
    eprintln!(
        "wrote {}: {} model(s) recolored to hue {} deg ({} verts), each overriding its base entry in place",
        out.display(),
        report.len(),
        e.hue,
        total_verts
    );
    Ok(())
}

/// Parse repeatable `--extra-file ENTRY=LOCALPATH` flags, reading each
/// LOCALPATH from disk into bytes. Mirrors the `--set ENTRY=PNG` house style:
/// split on the first `=`, both sides required. Returns `(entry_path, bytes)`
/// pairs ready to hand to the engine, which embeds them opaquely.
fn read_extra_files(specs: &[String]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::with_capacity(specs.len());
    for spec in specs {
        let (entry, local) = parse_name_eq(spec, "--extra-file")?;
        if entry.is_empty() || local.is_empty() {
            anyhow::bail!(
                "--extra-file must be ENTRY=PATH with both sides non-empty (got {spec:?})"
            );
        }
        let bytes = std::fs::read(local).with_context(|| format!("reading extra file {local}"))?;
        out.push((entry.to_string(), bytes));
    }
    Ok(out)
}

/// Print a one-line confirmation of the embedded extra entries, if any.
fn report_extra_files(entries: &[String]) {
    if !entries.is_empty() {
        println!(
            "  embedded {} extra file{}: {}",
            entries.len(),
            if entries.len() == 1 { "" } else { "s" },
            entries.join(", ")
        );
    }
}

/// Render the `metadata` subcommand's outcome from the [`EmbedReport`], so
/// every line states what actually happened to the output VPK rather than
/// echoing the request: drops that matched nothing are surfaced separately,
/// and "originals preserved" is only claimed when no original entry was
/// dropped or replaced.
fn metadata_summary(report: &EmbedReport, metadata: Option<&AddonMetadata>) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "wrote {}: {} entries",
        report.output_path.display(),
        report.total_entries
    );
    if let Some(m) = metadata {
        let _ = writeln!(
            out,
            "  addoninfo.txt embedded (title {:?}, author {:?})",
            m.title, m.author
        );
    }
    if !report.embedded_paths.is_empty() {
        let n = report.embedded_paths.len();
        let _ = writeln!(
            out,
            "  embedded {} extra file{}: {}",
            n,
            if n == 1 { "" } else { "s" },
            report.embedded_paths.join(", ")
        );
    }
    if !report.replaced_paths.is_empty() {
        let n = report.replaced_paths.len();
        let _ = writeln!(
            out,
            "  replaced {} original entr{}: {}",
            n,
            if n == 1 { "y" } else { "ies" },
            report.replaced_paths.join(", ")
        );
    }
    if !report.dropped_paths.is_empty() {
        let n = report.dropped_paths.len();
        let _ = writeln!(
            out,
            "  dropped {} entr{}: {}",
            n,
            if n == 1 { "y" } else { "ies" },
            report.dropped_paths.join(", ")
        );
    }
    if !report.unmatched_drops.is_empty() {
        let _ = writeln!(
            out,
            "  (drop matched nothing: {})",
            report.unmatched_drops.join(", ")
        );
    }
    if report.dropped_paths.is_empty() && report.replaced_paths.is_empty() {
        let _ = writeln!(out, "  originals preserved");
    }
    out
}

fn run_merge(cli: Cli) -> Result<()> {
    let Some(output) = cli.output else {
        anyhow::bail!("missing OUTPUT. Run `vpkmerge --help` for usage.");
    };

    if cli.verbose && !cli.strict {
        let conflicts = vpkmerge_core::detect_conflicts(&cli.inputs)?;
        for c in &conflicts {
            let winner_idx = *c.owner_indices.last().unwrap();
            let winner = cli.inputs[winner_idx].file_name().map_or_else(
                || cli.inputs[winner_idx].display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            println!("override: {} <- {}", c.path, winner);
        }
    }

    let policy = if cli.strict {
        CollisionPolicy::Error
    } else {
        CollisionPolicy::LastWins
    };

    let extra_files = read_extra_files(&cli.extra_file)?;
    let extra_entries: Vec<String> = extra_files.iter().map(|(entry, _)| entry.clone()).collect();

    let report = merge(
        &cli.inputs,
        &output,
        &MergeOptions {
            collision_policy: policy,
            extra_files,
            ..Default::default()
        },
    )?;

    if cli.verbose {
        for path in &report.extra_replaced_paths {
            println!("override: {path} <- --extra-file");
        }
    }

    println!(
        "wrote {}: {} entries, {} paths overridden from {} inputs",
        report.output_path.display(),
        report.total_entries,
        report.overridden_paths,
        report.inputs,
    );
    report_extra_files(&extra_entries);
    Ok(())
}

fn run_split(args: SplitCmd) -> Result<()> {
    let plan = read_plan(&args.plan)?;
    let residual_path = args.residual.or(plan.residual);

    let outputs: Vec<SplitOutput> = plan
        .outputs
        .into_iter()
        .map(|o| SplitOutput {
            path: o.path,
            predicate: PathPredicate::AnyPrefix(o.prefixes),
        })
        .collect();

    let policy = if args.strict {
        OverlapPolicy::Error
    } else if args.all_matches {
        OverlapPolicy::AllMatches
    } else {
        OverlapPolicy::FirstMatch
    };

    if args.verbose {
        log_routing(&args.input, &outputs, policy, residual_path.as_deref())?;
    }

    let report = split(
        &args.input,
        &outputs,
        &SplitOptions {
            overlap_policy: policy,
            residual_path,
        },
    )?;

    println!(
        "split {}: {} input entries",
        args.input.display(),
        report.input_entries
    );
    for o in &report.outputs {
        println!("  {:<6} {}  {} entries", "out", o.path.display(), o.entries);
    }
    if let Some(r) = &report.residual {
        println!(
            "  {:<6} {}  {} entries",
            "resid",
            r.path.display(),
            r.entries
        );
    } else if report.unmatched > 0 {
        println!(
            "  {:<6} (dropped, no residual configured)  {} entries",
            "drop", report.unmatched
        );
    }
    Ok(())
}

fn run_portrait(args: PortraitCmd) -> Result<()> {
    let PortraitCmd {
        input,
        out,
        hero,
        manifest,
    } = args;
    let portraits = extract_portraits(&input, hero.as_deref(), &out)?;

    let decoded = portraits.iter().filter(|p| p.output_path.is_some()).count();
    let skipped = portraits.len() - decoded;
    eprintln!(
        "{}: {} portrait{} found, {decoded} decoded, {skipped} skipped",
        input.display(),
        portraits.len(),
        if portraits.len() == 1 { "" } else { "s" },
    );
    for p in &portraits {
        match (&p.output_path, &p.skipped_reason) {
            (Some(out), _) => eprintln!(
                "  {:<13} {:>4}x{:<4} {:<12} -> {}",
                p.hero_codename,
                p.width,
                p.height,
                p.variant.as_str(),
                out.display()
            ),
            (None, Some(reason)) => eprintln!(
                "  {:<13} {:<12} skipped: {reason}",
                p.hero_codename,
                p.variant.as_str()
            ),
            (None, None) => {}
        }
    }

    let manifest_data = Manifest {
        input: input.display().to_string(),
        portraits: portraits.into_iter().map(ManifestEntry::from).collect(),
    };
    let json = serde_json::to_string_pretty(&manifest_data).context("serializing manifest")?;
    if let Some(path) = &manifest {
        std::fs::write(path, &json).with_context(|| format!("writing {}", path.display()))?;
        eprintln!("manifest: {}", path.display());
    } else {
        println!("{json}");
    }
    Ok(())
}

fn run_soundevents(args: SoundeventsCmd) -> Result<()> {
    let SoundeventsCmd {
        input,
        from_vpk,
        encode,
        encode_vpk,
        vpk_entry,
        swap_vsnd,
        set,
        with_format,
    } = args;

    let label = match &from_vpk {
        Some(vpk) => format!("{} @ {}", input.display(), vpk.display()),
        None => input.display().to_string(),
    };

    let mut se = match &from_vpk {
        Some(vpk) => SoundEvents::from_vpk(vpk, &input.to_string_lossy())?,
        None => SoundEvents::from_file(&input)?,
    };

    // Apply edits (Phase 2). All edits log to stderr.
    for spec in &swap_vsnd {
        let (from, to) = spec
            .split_once('=')
            .with_context(|| format!("--swap-vsnd expects OLD=NEW, got {spec:?}"))?;
        let n = se.swap_vsnd(from, to);
        eprintln!("swap-vsnd: {n} path(s) rewritten {from} -> {to}");
    }
    for spec in &set {
        let (lhs, num) = spec
            .rsplit_once('=')
            .with_context(|| format!("--set expects EVENT/FIELD=NUMBER, got {spec:?}"))?;
        let (event, field) = lhs
            .rsplit_once('/')
            .with_context(|| format!("--set expects EVENT/FIELD=NUMBER, got {spec:?}"))?;
        let value: f64 = num
            .parse()
            .with_context(|| format!("--set value must be a number, got {num:?}"))?;
        if !se.set_event_field(event, field, value) {
            anyhow::bail!("--set: no event named {event:?} in {label}");
        }
        eprintln!("set: {event}/{field} = {value}");
    }

    // Human-readable summary to stderr.
    let summaries = se.summaries();
    eprintln!(
        "{label}: {} event{}",
        summaries.len(),
        if summaries.len() == 1 { "" } else { "s" }
    );
    for s in &summaries {
        let base = s
            .base
            .as_deref()
            .map_or(String::new(), |b| format!("  base={b}"));
        let vol = s.volume.map_or(String::new(), |v| format!("  volume={v}"));
        eprintln!(
            "  {:<34} {} sound{}{base}{vol}",
            s.name,
            s.vsnd_count,
            if s.vsnd_count == 1 { "" } else { "s" }
        );
    }

    // Outputs: a loose file (--encode), a standalone VPK (--encode-vpk), or
    // (if neither) the decoded JSON on stdout. --encode and --encode-vpk can be
    // combined; encode once and reuse the bytes.
    if encode.is_some() || encode_vpk.is_some() {
        let bytes = se.encode()?;
        if let Some(out) = &encode {
            std::fs::write(out, &bytes).with_context(|| format!("writing {}", out.display()))?;
            eprintln!(
                "wrote {}: {} bytes uncompressed (original was {} bytes)",
                out.display(),
                bytes.len(),
                se.original_len()
            );
        }
        if let Some(out) = &encode_vpk {
            let entry = match (&vpk_entry, &from_vpk) {
                (Some(e), _) => e.clone(),
                (None, Some(_)) => input.to_string_lossy().into_owned(),
                (None, None) => anyhow::bail!(
                    "--encode-vpk needs an entry path for a loose-file input: pass \
                     --vpk-entry <PATH> (or read with --from-vpk, which defaults the \
                     entry to INPUT)"
                ),
            };
            vpkmerge_core::pack(&[(entry.as_str(), bytes.as_slice())], out)?;
            eprintln!(
                "wrote {}: 1 entry ({entry}) {} bytes uncompressed",
                out.display(),
                bytes.len(),
            );
        }
    } else {
        let data = se.to_json();
        let output = if with_format {
            let format = se.format()?;
            serde_json::json!({"format": {"name": format.name(), "guid": format.guid()}, "data": data})
        } else {
            data
        };
        let json = serde_json::to_string_pretty(&output).context("serializing JSON")?;
        println!("{json}");
    }
    Ok(())
}

/// Recolor every entry in `inputs` (read from `vpk`) to `recolor` and pack the
/// whole set into one addon at `out`, each at its own VPK entry path.
fn recolor_textures_to_addon(
    inputs: &[PathBuf],
    vpk: &Path,
    recolor: vpkmerge_core::Recolor,
    out: &Path,
) -> Result<()> {
    let mut packed: Vec<(String, Vec<u8>)> = Vec::new();
    for input in inputs {
        let entry = input.to_string_lossy().into_owned();
        let bytes = vpkmerge_core::read_vpk_entry(vpk, &entry)?;
        let summary = vpkmerge_core::inspect_texture(&bytes)
            .with_context(|| format!("{entry} is not a readable .vtex_c"))?;
        let recolored = vpkmerge_core::recolor_texture_hue(&bytes, recolor)?;
        eprintln!(
            "  {} {}x{} {}mip -> {} bytes  {entry}",
            summary.format,
            summary.width,
            summary.height,
            summary.mip_count,
            recolored.len()
        );
        packed.push((entry, recolored));
    }
    let refs: Vec<(&str, &[u8])> = packed
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    vpkmerge_core::pack(&refs, out)?;
    eprintln!(
        "wrote {}: {} textures recolored to hue {} deg, each overriding its base entry in place",
        out.display(),
        packed.len(),
        recolor.hue,
    );
    Ok(())
}

fn run_texture(args: TextureCmd) -> Result<()> {
    let TextureCmd {
        inputs,
        from_vpk,
        hue,
        saturation,
        brightness,
        preview,
        encode,
        encode_vpk,
        vpk_entry,
    } = args;

    let recolor = vpkmerge_core::Recolor::new(hue, saturation, brightness);

    // Batch: recolor several entries into one addon (each at its own path).
    if inputs.len() > 1 {
        if preview.is_some() || encode.is_some() || vpk_entry.is_some() {
            anyhow::bail!(
                "--preview/--encode/--vpk-entry apply to a single input; with multiple \
                 INPUTS pass only --encode-vpk <OUT_dir.vpk>"
            );
        }
        let out = encode_vpk.as_ref().context(
            "multiple INPUTS need --encode-vpk <OUT_dir.vpk> to pack them into one addon",
        )?;
        let vpk = from_vpk.as_ref().context(
            "multiple INPUTS must be VPK entry paths: pass --from-vpk <VPK> (each entry packs \
             back at its own path)",
        )?;
        return recolor_textures_to_addon(&inputs, vpk, recolor, out);
    }

    let input = &inputs[0];
    let label = match &from_vpk {
        Some(vpk) => format!("{} @ {}", input.display(), vpk.display()),
        None => input.display().to_string(),
    };

    let bytes = match &from_vpk {
        Some(vpk) => vpkmerge_core::read_vpk_entry(vpk, &input.to_string_lossy())?,
        None => std::fs::read(input).with_context(|| format!("reading {}", input.display()))?,
    };

    let summary = vpkmerge_core::inspect_texture(&bytes)
        .with_context(|| format!("{label} is not a readable .vtex_c"))?;
    eprintln!(
        "{label}: {} {}x{}, {} mip{} -> hue {hue} deg",
        summary.format,
        summary.width,
        summary.height,
        summary.mip_count,
        if summary.mip_count == 1 { "" } else { "s" }
    );

    // Preview is the design-intent color (pre re-encode); cheap, so do it first.
    if let Some(out) = &preview {
        let png = vpkmerge_core::recolor_texture_preview_png(&bytes, recolor)?;
        std::fs::write(out, &png).with_context(|| format!("writing preview {}", out.display()))?;
        eprintln!("wrote preview {} ({} bytes PNG)", out.display(), png.len());
    }

    // Outputs: a loose .vtex_c (--encode), a standalone addon VPK (--encode-vpk),
    // or (if neither, and no --preview) a dry run that just confirms it recolors.
    if encode.is_some() || encode_vpk.is_some() {
        let recolored = vpkmerge_core::recolor_texture_hue(&bytes, recolor)?;
        if let Some(out) = &encode {
            std::fs::write(out, &recolored)
                .with_context(|| format!("writing {}", out.display()))?;
            eprintln!(
                "wrote {}: {} bytes (recolored .vtex_c)",
                out.display(),
                recolored.len()
            );
        }
        if let Some(out) = &encode_vpk {
            let entry = match (&vpk_entry, &from_vpk) {
                (Some(e), _) => e.clone(),
                (None, Some(_)) => input.to_string_lossy().into_owned(),
                (None, None) => anyhow::bail!(
                    "--encode-vpk needs an entry path for a loose-file input: pass \
                     --vpk-entry <PATH> (or read with --from-vpk, which defaults the \
                     entry to INPUT)"
                ),
            };
            vpkmerge_core::pack(&[(entry.as_str(), recolored.as_slice())], out)?;
            eprintln!(
                "wrote {}: 1 entry ({entry}) overrides the base texture in place",
                out.display()
            );
        }
    } else if preview.is_none() {
        // Dry run: prove the recolor path works end to end without writing.
        vpkmerge_core::recolor_texture_hue(&bytes, recolor)?;
        eprintln!(
            "dry run OK (recolor succeeds); pass --encode <FILE>, --encode-vpk <OUT_dir.vpk>, \
             or --preview <PNG> to write output"
        );
    }
    Ok(())
}

/// Export a cubemap `.vtex_c` to six Radiance `.hdr` faces and print a
/// per-face orientation table (the `py` face should be the sky).
fn run_cubemap(args: &CubemapCmd) -> Result<()> {
    let label = match &args.from_vpk {
        Some(vpk) => format!("{} @ {}", args.input.display(), vpk.display()),
        None => args.input.display().to_string(),
    };
    let reports = vpkmerge_core::export_cubemap_hdr_at(
        &args.input,
        args.from_vpk.as_deref(),
        &args.out_dir,
        args.slice,
    )?;
    eprintln!("{label}: {} faces decoded at mip 0", reports.len());
    for r in &reports {
        eprintln!(
            "  {}.hdr  {}x{}  mean luminance {:.5}",
            r.face, r.width, r.height, r.mean_luminance
        );
    }
    eprintln!(
        "wrote {} faces to {} (order +X -X +Y -Y +Z -Z; py.hdr should be the sky)",
        reports.len(),
        args.out_dir.display()
    );
    Ok(())
}

fn run_decompile(args: &DecompileCmd) -> Result<()> {
    let (bytes, name) = match (&args.vpk, &args.entry, &args.file) {
        (Some(vpk), Some(entry), _) => (vpkmerge_core::read_vpk_entry(vpk, entry)?, entry.clone()),
        (_, _, Some(file)) => (
            std::fs::read(file).with_context(|| format!("reading {}", file.display()))?,
            file.to_string_lossy().into_owned(),
        ),
        _ => unreachable!("clap requires --vpk with --entry, or --file"),
    };
    let text = vpkmerge_core::decompile(&bytes, vpkmerge_core::format_name_for(&name))
        .with_context(|| format!("decompiling {name}"))?;
    match &args.out {
        Some(out) => {
            std::fs::write(out, &text).with_context(|| format!("writing {}", out.display()))?;
            eprintln!("{name}: wrote {} ({} bytes)", out.display(), text.len());
        }
        None => print!("{text}"),
    }
    Ok(())
}

/// Build a custom icon/hero-card addon: for each `--set ENTRY=PNG`, splice the
/// PNG (resized) into the template `.vtex_c` read from `--template-vpk`, then
/// pack all results at their entry paths into one addon VPK.
fn run_icon(args: &IconCmd) -> Result<()> {
    // Parse each ENTRY=PNG up front so a typo fails before any work.
    let mut jobs: Vec<(String, PathBuf)> = Vec::with_capacity(args.set.len());
    for spec in &args.set {
        let (entry, png) = spec.split_once('=').with_context(|| {
            format!("--set must be ENTRY=PNG (got {spec:?}); ENTRY is a VPK entry path, PNG a file")
        })?;
        if entry.is_empty() || png.is_empty() {
            anyhow::bail!("--set must be ENTRY=PNG with both sides non-empty (got {spec:?})");
        }
        jobs.push((entry.to_string(), PathBuf::from(png)));
    }

    let mut pngs: Vec<Vec<u8>> = Vec::with_capacity(jobs.len());
    for (_, png_path) in &jobs {
        pngs.push(
            std::fs::read(png_path)
                .with_context(|| format!("reading PNG {}", png_path.display()))?,
        );
    }
    let replacements: Vec<(&str, &[u8])> = jobs
        .iter()
        .zip(&pngs)
        .map(|((entry, _), png)| (entry.as_str(), png.as_slice()))
        .collect();
    let written =
        vpkmerge_core::build_icon_addon(&args.template_vpk, &replacements, &args.encode_vpk)?;

    for (icon, ((_, png_path), png)) in written.iter().zip(jobs.iter().zip(&pngs)) {
        eprintln!(
            "{}: {} {}x{} <- {} ({} bytes)",
            icon.entry,
            icon.template.format,
            icon.template.width,
            icon.template.height,
            png_path.display(),
            png.len()
        );
    }
    eprintln!(
        "wrote {}: {} entr{} override the base art in place",
        args.encode_vpk.display(),
        written.len(),
        if written.len() == 1 { "y" } else { "ies" }
    );
    Ok(())
}

/// Patch identity metadata (`addoninfo.txt`) into an already-built VPK.
fn run_metadata(args: &MetadataCmd) -> Result<()> {
    // The typed addoninfo is optional. A caller that brings its own addoninfo.txt
    // via --extra-file (e.g. Grimoire, which serializes its own) passes no typed
    // fields, and we embed only the extra files. CLI users patching a mystery VPK
    // pass --title/--author for a generated addoninfo.txt. A typed block is
    // never generated with empty identity fields: clap's requires-chain forces
    // --title/--author whenever any typed field is present, and the bail below
    // is defense-in-depth for non-clap callers.
    let metadata = match (&args.title, &args.author) {
        (Some(title), Some(author)) => Some(AddonMetadata {
            title: title.clone(),
            author: author.clone(),
            version: args.version.clone(),
            description: args.description.clone(),
            gamebanana_id: args.gamebanana_id.clone(),
            source_url: args.source_url.clone(),
            build_date: args.build_date.clone(),
        }),
        (None, None)
            if args.version.is_none()
                && args.description.is_none()
                && args.gamebanana_id.is_none()
                && args.source_url.is_none()
                && args.build_date.is_none() =>
        {
            None
        }
        _ => anyhow::bail!("--title and --author are required when any addoninfo field is given"),
    };
    let extra_files = read_extra_files(&args.extra_file)?;
    if metadata.is_none() && extra_files.is_empty() && args.drop_entry.is_empty() {
        anyhow::bail!(
            "nothing to do: pass --title/--author for a generated addoninfo.txt, --extra-file, or --drop-entry"
        );
    }
    let extra_refs: Vec<(&str, &[u8])> = extra_files
        .iter()
        .map(|(entry, bytes)| (entry.as_str(), bytes.as_slice()))
        .collect();
    let report = embed_metadata(
        &args.vpk,
        metadata.as_ref(),
        &extra_refs,
        &args.drop_entry,
        &args.output,
    )
    .with_context(|| {
        format!(
            "embedding addoninfo.txt from {} into {}",
            args.vpk.display(),
            args.output.display()
        )
    })?;
    print!("{}", metadata_summary(&report, metadata.as_ref()));
    Ok(())
}

/// Apply the optional pre-mint edits (trim window, then loudness gain) to the raw
/// MP3 in the order a user authors them: cut the clip down, then match its volume.
/// Both are pure-Rust frame-level edits (no decode / re-encode); either absent is
/// a passthrough.
fn prepare_swap_audio(raw: &[u8], args: &SoundswapCmd) -> Result<Vec<u8>> {
    let trim = args.trim_start.zip(args.trim_end);
    let audio = vpkmerge_core::prepare_swap_audio(raw, trim, args.gain_db)?;
    if let Some((start, end)) = trim {
        eprintln!("trimmed audio to {start}..{end} ms ({} bytes)", audio.len());
    }
    if let Some(db) = args.gain_db {
        eprintln!("applied {db:+.1} dB loudness gain");
    }
    Ok(audio)
}

fn run_soundswap(args: &SoundswapCmd) -> Result<()> {
    let raw = std::fs::read(&args.audio)
        .with_context(|| format!("reading audio {}", args.audio.display()))?;
    let audio = prepare_swap_audio(&raw, args)?;

    if let Some(event) = &args.event {
        return run_soundswap_event(args, event, &audio);
    }

    let Some(clip) = &args.clip else {
        anyhow::bail!("pass --clip <ENTRY.vsnd_c> for a single clip, or --event <NAME> (with --hero/--soundevents) for an event");
    };

    // The clip being swapped is its own donor template (container shape, loop
    // flag). Auto inherits the donor's loop flag, keeping a `..._loop`/music clip
    // looping and a VO line one-shot.
    let swap = vpkmerge_core::swap_clip_to_addon(
        &args.from_vpk,
        clip,
        &audio,
        looped_override(args.loop_mode),
        args.vpk_entry.as_deref(),
        &args.encode_vpk,
    )
    .with_context(|| format!("swapping {clip} for {}", args.audio.display()))?;
    eprintln!(
        "wrote {}: {} ({}) <- {} overrides the clip in place",
        args.encode_vpk.display(),
        swap.entry,
        if swap.looped { "looping" } else { "one-shot" },
        args.audio.display(),
    );
    Ok(())
}

fn looped_override(mode: LoopMode) -> Option<bool> {
    match mode {
        LoopMode::Auto => None,
        LoopMode::On => Some(true),
        LoopMode::Off => Some(false),
    }
}

/// Event mode: swap a whole soundevent's clip pool (the catalog-surfaced swap
/// target) rather than one known clip.
fn run_soundswap_event(args: &SoundswapCmd, event: &str, audio: &[u8]) -> Result<()> {
    // Resolve the .vsndevts_c carrying the event: explicit --soundevents wins,
    // else the hero gameplay tree from --hero.
    let soundevents = if let Some(se) = &args.soundevents {
        se.clone()
    } else if let Some(hero) = &args.hero {
        format!("soundevents/hero/{hero}.vsndevts_c")
    } else {
        anyhow::bail!(
            "event mode needs --hero <CODENAME> or --soundevents <ENTRY> to locate the event"
        );
    };

    let policy = match args.pool {
        PoolMode::All => vpkmerge_core::PoolPolicy::ReplaceAll,
        PoolMode::Collapse => vpkmerge_core::PoolPolicy::Collapse,
    };

    // In collapse mode, `--vpk-entry` (when given) is the custom clip path to mint
    // at and repoint the event to, instead of overriding the first pool clip in
    // place. Needed to swap a hero-shared clip (e.g. melee swing) for one hero only.
    let collapse_target = match args.pool {
        PoolMode::Collapse => args.vpk_entry.as_deref(),
        PoolMode::All => None,
    };
    let swap = vpkmerge_core::swap_event_to_addon(
        &args.from_vpk,
        &soundevents,
        event,
        audio,
        looped_override(args.loop_mode),
        policy,
        collapse_target,
        &args.encode_vpk,
    )
    .with_context(|| format!("swapping event {event} from {soundevents}"))?;

    let mode = match args.pool {
        PoolMode::All => "replace-all",
        PoolMode::Collapse => "collapse",
    };
    eprintln!(
        "wrote {}: event {event} ({}, pool {}, {mode}) <- {}",
        args.encode_vpk.display(),
        if swap.looped { "looping" } else { "one-shot" },
        swap.pool_size,
        args.audio.display(),
    );
    eprintln!(
        "  {} clip(s) minted at: {}",
        swap.clips.len(),
        swap.clips.first().map_or("", String::as_str)
    );
    if !swap.skipped.is_empty() {
        eprintln!(
            "  note: {} pool clip(s) not in --from-vpk, left unchanged (e.g. {})",
            swap.skipped.len(),
            swap.skipped.first().map_or("", String::as_str)
        );
    }
    Ok(())
}

fn run_soul_container(cmd: &SoulContainerCmd) -> Result<()> {
    match &cmd.action {
        SoulContainerAction::Import(args) => run_soul_container_import(args),
        SoulContainerAction::ImportUrn(args) => run_soul_container_import_urn(args),
    }
}

fn run_panorama(cmd: &PanoramaCmd) -> Result<()> {
    match &cmd.action {
        PanoramaAction::Dump(args) => run_panorama_dump(args),
        PanoramaAction::Build(args) => run_panorama_build(args),
    }
}

fn run_panorama_dump(args: &PanoramaDumpArgs) -> Result<()> {
    let options = PanoramaDumpOptions {
        include_all: !args.panorama_only,
        include_raw: !args.no_raw,
        mips: args.mips,
        prefixes: args.prefix.clone(),
    };
    let report = vpkmerge_core::dump_panorama_workspace(&args.vpk, &args.out_dir, &options)?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).context("serializing panorama dump report")?
        );
    } else {
        println!(
            "dumped {} / {} entries to {}",
            report.entries_dumped, report.entries_total, report.out_dir
        );
        println!(
            "source: {} DATA source(s), {} text file(s), {} raw-only entry(s)",
            report.data_sources, report.text_files, report.raw_only
        );
        println!(
            "assets: {} XML layout(s), {} PNG preview(s), {} MP3 clip(s), {} WAV clip(s), {} copied asset(s), {} soundevents JSON file(s)",
            report.layout_xml,
            report.texture_pngs,
            report.sound_mp3s,
            report.sound_wavs,
            report.asset_copies,
            report.soundevent_json
        );
        if report.raw_copies > 0 {
            println!("raw copies: {} under _raw/", report.raw_copies);
        }
        println!("manifest: {}", report.manifest_path);
    }
    Ok(())
}

fn run_panorama_build(args: &PanoramaBuildArgs) -> Result<()> {
    let options = PanoramaBuildOptions {
        allow_stale_raw: args.allow_stale_raw,
    };
    let report = vpkmerge_core::build_panorama_workspace(&args.workspace, &args.output, &options)?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).context("serializing panorama build report")?
        );
    } else {
        println!(
            "packed {} entries from {} -> {}",
            report.entries_packed, report.workspace, report.output_vpk
        );
        println!(
            "rebuilt: {} DATA source(s), {} layout(s), {} texture(s), {} sound clip(s), {} soundevents file(s)",
            report.data_rebuilt,
            report.layouts_rebuilt,
            report.textures_rebuilt,
            report.sounds_rebuilt,
            report.soundevents_rebuilt
        );
        println!(
            "preserved: {} raw compiled resource(s), copied: {} direct file(s)",
            report.raw_preserved, report.direct_copies
        );
        if report.stale_raw_allowed > 0 {
            println!(
                "warning: packed stale raw for {} changed decode-only sidecar(s)",
                report.stale_raw_allowed
            );
        }
    }
    Ok(())
}

fn run_catalog(cmd: &CatalogCmd) -> Result<()> {
    match &cmd.action {
        CatalogAction::Voiceline(args) => run_catalog_voiceline(args),
        CatalogAction::HeroSounds(args) => run_catalog_herosounds(args),
        CatalogAction::Voiceclip(args) => run_catalog_voiceclip(args),
        CatalogAction::Texture(args) => run_catalog_texture(args),
        CatalogAction::Cache(args) => run_catalog_cache(args),
        CatalogAction::Heroes(args) => run_catalog_heroes(args),
    }
}

fn run_catalog_voiceclip(args: &VoiceclipArgs) -> Result<()> {
    let mp3 = vpkmerge_core::extract_voiceclip_mp3(&args.vpk, &args.entry)
        .with_context(|| format!("extracting clip {} from {}", args.entry, args.vpk.display()))?;
    if let Some(parent) = args.out.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(&args.out, &mp3).with_context(|| format!("writing {}", args.out.display()))?;
    eprintln!("wrote {} bytes of MP3 to {}", mp3.len(), args.out.display());
    Ok(())
}

fn run_catalog_heroes(args: &HeroesArgs) -> Result<()> {
    let mut roster =
        vpkmerge_core::build_hero_roster(&args.vpk, args.loc_dir.as_deref(), &args.lang)
            .with_context(|| format!("building hero roster from {}", args.vpk.display()))?;

    if !args.all {
        roster.retain(|h| h.selectable && !h.disabled);
    }

    if args.json {
        let arr: Vec<serde_json::Value> = roster
            .iter()
            .map(|h| {
                serde_json::json!({
                    "codename": h.codename,
                    "name": h.name,
                    "selectable": h.selectable,
                    "inDevelopment": h.in_development,
                    "disabled": h.disabled,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&arr).context("serializing JSON")?
        );
    } else if roster.is_empty() {
        println!("no heroes match");
        return Ok(());
    } else {
        println!("  {:<14} {:<18} flags", "codename", "name");
        for h in &roster {
            let mut flags = Vec::new();
            if h.selectable {
                flags.push("selectable");
            }
            if h.in_development {
                flags.push("in-dev");
            }
            if h.disabled {
                flags.push("disabled");
            }
            println!("  {:<14} {:<18} {}", h.codename, h.name, flags.join(", "));
        }
    }

    eprintln!("{} hero(es)", roster.len());
    Ok(())
}

fn run_catalog_cache(args: &CatalogCacheArgs) -> Result<()> {
    let cache = vpkmerge_core::CatalogCache::new(&args.dir);
    if args.clear {
        cache.clear().context("clearing catalog cache")?;
    }

    let fingerprint = vpkmerge_core::BuildFingerprint::for_vpk(&args.vpk)
        .with_context(|| format!("fingerprinting {}", args.vpk.display()))?;

    let (voicelines, vo_hit) = cache
        .voicelines_cached(&args.vpk)
        .context("loading/building the voice-line index")?;
    let (textures, tex_hit) = cache
        .textures_cached(&args.vpk)
        .context("loading/building the texture index")?;

    if args.json {
        let status = serde_json::json!({
            "dir": args.dir,
            "schema": vpkmerge_core::CACHE_SCHEMA_VERSION,
            "fingerprint": {
                "vpkLen": fingerprint.vpk_len,
                "vpkMtimeSecs": fingerprint.vpk_mtime_secs,
                "vpkMtimeNanos": fingerprint.vpk_mtime_nanos,
            },
            "voiceline": { "count": voicelines.len(), "cacheHit": vo_hit },
            "texture": { "count": textures.len(), "cacheHit": tex_hit },
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&status).context("serializing JSON")?
        );
    } else {
        println!("catalog cache: {}", args.dir.display());
        println!(
            "  build fingerprint: {} bytes, mtime {}.{:09}",
            fingerprint.vpk_len, fingerprint.vpk_mtime_secs, fingerprint.vpk_mtime_nanos
        );
        println!(
            "  voiceline: {} events ({})",
            voicelines.len(),
            if vo_hit { "cache hit" } else { "rebuilt" }
        );
        println!(
            "  texture:   {} entries ({})",
            textures.len(),
            if tex_hit { "cache hit" } else { "rebuilt" }
        );
    }
    Ok(())
}

fn run_catalog_voiceline(args: &VoicelineArgs) -> Result<()> {
    let mut lines = vpkmerge_core::build_voiceline_index(&args.vpk)
        .with_context(|| format!("building voice-line index from {}", args.vpk.display()))?;

    if let Some(hero) = &args.hero {
        lines.retain(|l| l.hero.as_deref() == Some(hero.as_str()));
    }
    if let Some(needle) = &args.search {
        let needle = needle.to_lowercase();
        lines.retain(|l| {
            l.label.to_lowercase().contains(&needle) || l.event.to_lowercase().contains(&needle)
        });
    }

    let total = lines.len();
    let shown = if args.limit == 0 {
        total
    } else {
        args.limit.min(total)
    };

    if args.json {
        use serde_json::json;
        let arr: Vec<serde_json::Value> = lines[..shown]
            .iter()
            .map(|l| {
                json!({
                    "event": l.event,
                    "hero": l.hero,
                    "label": l.label,
                    "vsnd": l.vsnd,
                    "duration": l.duration,
                    "caption": l.caption,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&arr).context("serializing JSON")?
        );
    } else {
        if total == 0 {
            println!("no voice lines match");
            return Ok(());
        }
        println!(
            "  {:<12} {:>5}  {:>7}  {:<46} label",
            "hero", "clips", "seconds", "event"
        );
        for l in &lines[..shown] {
            println!(
                "  {:<12} {:>5}  {:>7}  {:<46} {}",
                l.hero.as_deref().unwrap_or("-"),
                l.vsnd.len(),
                l.duration
                    .map_or_else(|| "-".to_owned(), |d| format!("{d:.2}")),
                l.event,
                l.label,
            );
        }
    }

    if shown < total {
        eprintln!("showing {shown} of {total} (raise or drop --limit to see the rest)");
    } else {
        eprintln!("{total} voice line(s)");
    }
    Ok(())
}

fn run_catalog_herosounds(args: &HeroSoundsArgs) -> Result<()> {
    use vpkmerge_core::HeroSoundCategory;

    let category_label = |c: HeroSoundCategory| match c {
        HeroSoundCategory::Weapon => "weapon",
        HeroSoundCategory::Ability => "ability",
        HeroSoundCategory::Movement => "movement",
        HeroSoundCategory::Melee => "melee",
        HeroSoundCategory::Other => "other",
    };

    let mut sounds = vpkmerge_core::build_hero_sound_index(&args.vpk)
        .with_context(|| format!("building hero-sound index from {}", args.vpk.display()))?;

    if let Some(hero) = &args.hero {
        sounds.retain(|s| s.hero == *hero);
    }
    if let Some(cat) = &args.category {
        let cat = cat.to_lowercase();
        sounds.retain(|s| category_label(s.category) == cat);
    }
    if let Some(needle) = &args.search {
        let needle = needle.to_lowercase();
        sounds.retain(|s| {
            s.label.to_lowercase().contains(&needle)
                || s.event.to_lowercase().contains(&needle)
                || s.ability
                    .as_deref()
                    .is_some_and(|a| a.to_lowercase().contains(&needle))
        });
    }

    let total = sounds.len();
    let shown = if args.limit == 0 {
        total
    } else {
        args.limit.min(total)
    };

    if args.json {
        use serde_json::json;
        let arr: Vec<serde_json::Value> = sounds[..shown]
            .iter()
            .map(|s| {
                json!({
                    "event": s.event,
                    "hero": s.hero,
                    "category": category_label(s.category),
                    "ability": s.ability,
                    "slot": s.slot,
                    "label": s.label,
                    "vsnd": s.vsnd,
                    "duration": s.duration,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&arr).context("serializing JSON")?
        );
    } else {
        if total == 0 {
            println!("no hero sounds match");
            return Ok(());
        }
        println!(
            "  {:<12} {:<9} {:>5}  {:<46} label",
            "hero", "category", "clips", "event"
        );
        for s in &sounds[..shown] {
            println!(
                "  {:<12} {:<9} {:>5}  {:<46} {}",
                s.hero,
                category_label(s.category),
                s.vsnd.len(),
                s.event,
                s.label,
            );
        }
    }

    if shown < total {
        eprintln!("showing {shown} of {total} (raise or drop --limit to see the rest)");
    } else {
        eprintln!("{total} hero sound(s)");
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn run_catalog_texture(args: &TextureCatalogArgs) -> Result<()> {
    use vpkmerge_core::{TextureCategory, ThumbnailOutcome};

    let category = match &args.category {
        Some(c) => Some(
            TextureCategory::from_id(c)
                .with_context(|| format!("unknown --category {c:?} (try ability-icon, item-icon, hero-image, hero-model, ability-vfx, other)"))?,
        ),
        None => None,
    };

    let mut entries = vpkmerge_core::build_texture_index(&args.vpk)
        .with_context(|| format!("building texture index from {}", args.vpk.display()))?;

    if let Some(cat) = category {
        entries.retain(|e| e.category == cat);
    }
    if let Some(hero) = &args.hero {
        entries.retain(|e| e.hero.as_deref() == Some(hero.as_str()));
    }
    if let Some(needle) = &args.search {
        let needle = needle.to_lowercase();
        entries.retain(|e| {
            e.label.to_lowercase().contains(&needle) || e.path.to_lowercase().contains(&needle)
        });
    }
    if let Some(exact) = &args.path {
        entries.retain(|e| e.path == *exact);
    }

    // Thumbnail generation runs over the full filtered set, before the --limit
    // applies to the printed listing.
    if let Some(dir) = &args.thumbs {
        let outcomes =
            vpkmerge_core::cache_texture_thumbnails(&args.vpk, &entries, dir, args.thumb_size)
                .with_context(|| format!("caching thumbnails to {}", dir.display()))?;

        let mut manifest = Vec::new();
        let mut skipped = 0usize;
        for outcome in &outcomes {
            match outcome {
                ThumbnailOutcome::Cached(c) => manifest.push(serde_json::json!({
                    "entry": c.entry,
                    "file": c.file,
                    "width": c.width,
                    "height": c.height,
                    "sourceWidth": c.source_width,
                    "sourceHeight": c.source_height,
                    "format": c.format,
                })),
                ThumbnailOutcome::Skipped { entry, reason } => {
                    skipped += 1;
                    eprintln!("  skipped {entry}: {reason}");
                }
            }
        }
        let manifest_path = dir.join("manifest.json");
        std::fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).context("serializing thumbnail manifest")?,
        )
        .with_context(|| format!("writing {}", manifest_path.display()))?;
        eprintln!(
            "wrote {} thumbnail(s) + manifest.json to {} ({skipped} skipped)",
            manifest.len(),
            dir.display()
        );
    }

    let total = entries.len();
    let shown = if args.limit == 0 {
        total
    } else {
        args.limit.min(total)
    };

    if args.json {
        let arr: Vec<serde_json::Value> = entries[..shown]
            .iter()
            .map(|e| {
                serde_json::json!({
                    "path": e.path,
                    "category": e.category.id(),
                    "hero": e.hero,
                    "label": e.label,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&arr).context("serializing JSON")?
        );
    } else if total == 0 {
        println!("no textures match");
        return Ok(());
    } else {
        println!("  {:<13} {:<12} {:<40} path", "category", "hero", "label");
        for e in &entries[..shown] {
            println!(
                "  {:<13} {:<12} {:<40} {}",
                e.category.id(),
                e.hero.as_deref().unwrap_or("-"),
                truncate(&e.label, 40),
                e.path,
            );
        }
    }

    if shown < total {
        eprintln!("showing {shown} of {total} (raise or drop --limit to see the rest)");
    } else {
        eprintln!("{total} texture(s)");
    }
    Ok(())
}

/// Truncate a string to `max` chars for fixed-width table display.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(3)).collect();
        t.push_str("...");
        t
    }
}

/// Parse a `--rotate X,Y,Z` value into Euler degrees.
fn parse_soul_rotate(spec: &str) -> Result<[f32; 3]> {
    let parts: Vec<f32> = spec
        .split(',')
        .map(|p| p.trim().parse::<f32>())
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("--rotate must be degrees as X,Y,Z, got {spec:?}"))?;
    if parts.len() != 3 {
        anyhow::bail!("--rotate must be degrees as X,Y,Z, got {spec:?}");
    }
    Ok([parts[0], parts[1], parts[2]])
}

/// Build the relief option from the shared `--no-relief / --relief-strength /
/// --roughness` flags, starting from the default synthesis and overriding what the
/// caller set. `None` (=> flat default normal) when `--no-relief` is passed.
fn relief_from_flags(
    no_relief: bool,
    strength: Option<f32>,
    roughness: Option<f32>,
) -> Option<NormalSynthesis> {
    if no_relief {
        return None;
    }
    let default = SoulImportCloneOptions::default()
        .relief
        .unwrap_or(NormalSynthesis {
            strength: 1.0,
            roughness: 0.4,
        });
    Some(NormalSynthesis {
        strength: strength.unwrap_or(default.strength),
        roughness: roughness.unwrap_or(default.roughness),
    })
}

fn run_soul_container_import(args: &SoulImportArgs) -> Result<()> {
    let rotate = args.rotate.as_deref().map(parse_soul_rotate).transpose()?;
    let glb =
        std::fs::read(&args.glb).with_context(|| format!("reading GLB {}", args.glb.display()))?;
    let opts = SoulImportCloneOptions {
        name: args.name.clone(),
        orient: args.orient.into(),
        rotate,
        yaw: args.yaw,
        orient_upright: !args.no_upright,
        ground: args.ground,
        glow: args.glow.into(),
        relief: relief_from_flags(args.no_relief, args.relief_strength, args.roughness),
    };
    let report = import_soul_container_clone(&args.pak, &glb, &args.out, &opts)
        .with_context(|| format!("importing {} into a soul container", args.glb.display()))?;

    // Human-readable progress on stderr.
    eprintln!("orient: {}", report.orient_label);
    eprintln!(
        "mesh:   {} prims -> {} group(s), {} verts, {} tris; atlas {}x{} ({}px); fit x{:.3} (source span {:.2} -> {:.2})",
        report.prim_count,
        report.group_count,
        report.vert_count,
        report.tri_count,
        report.atlas_cols,
        report.atlas_rows,
        report.atlas_px,
        report.fit_scale,
        report.source_span,
        report.target_span,
    );
    eprintln!(
        "glow:   hue {:.0} deg (from dominant group)",
        report.glow_hue
    );
    eprintln!(
        "relief: {}",
        if report.relief {
            "synthesized normal + roughness (anti-blur)"
        } else {
            "flat default normal"
        }
    );
    eprintln!(
        "wrote {} ({} entries)",
        args.out.display(),
        report.entry_count
    );

    // Machine-readable report on stdout (one JSON object) so a caller such as
    // Grimoire can record the transform + fitted bounds without scraping logs.
    let json = serde_json::json!({
        "orient": report.orient_label,
        "version": env!("CARGO_PKG_VERSION"),
        "primCount": report.prim_count,
        "groupCount": report.group_count,
        "vertCount": report.vert_count,
        "triCount": report.tri_count,
        "atlasPx": report.atlas_px,
        "fitScale": report.fit_scale,
        "sourceSpan": report.source_span,
        "targetSpan": report.target_span,
        "yaw": report.yaw,
        "upright": report.upright,
        "glowHue": report.glow_hue,
        "entryCount": report.entry_count,
        "relief": report.relief,
    });
    println!("{json}");
    Ok(())
}

/// Clone a `.glb` into an override VPK for the carryable Idol/urn objective. Reuses
/// the soul-container clone pipeline retargeted at `idol_urn.vmdl_c` (see
/// `urn_target`): no particles, sized by `--span`, flat default normal.
fn run_soul_container_import_urn(args: &UrnImportArgs) -> Result<()> {
    let rotate = args.rotate.as_deref().map(parse_soul_rotate).transpose()?;
    let glb =
        std::fs::read(&args.glb).with_context(|| format!("reading GLB {}", args.glb.display()))?;
    let opts = SoulImportCloneOptions {
        name: args.name.clone(),
        orient: args.orient.into(),
        rotate,
        // The urn is a carried objective, not a spinning orb: no yaw/upright recipe,
        // no soul-glow particles. Relief is driven by urn_target's own synth_normal
        // (flat default), so opts.relief is irrelevant here.
        yaw: 0.0,
        orient_upright: false,
        ground: args.ground,
        glow: SoulGlow::Off,
        relief: None,
    };
    let report = import_clone(&args.pak, &glb, &args.out, &opts, &urn_target(args.span))
        .with_context(|| format!("importing {} into the Idol/urn", args.glb.display()))?;

    // Human-readable progress on stderr.
    eprintln!("orient: {}", report.orient_label);
    eprintln!(
        "mesh:   {} prims -> {} group(s), {} verts, {} tris; atlas {}x{} ({}px)",
        report.prim_count,
        report.group_count,
        report.vert_count,
        report.tri_count,
        report.atlas_cols,
        report.atlas_rows,
        report.atlas_px,
    );
    eprintln!(
        "fit:    source span {:.3} -> target {:.1} (x{:.3})",
        report.source_span, report.target_span, report.fit_scale,
    );
    eprintln!(
        "normal: {}",
        if report.relief {
            "synthesized g_tNormalRoughness (relief + roughness)"
        } else {
            "flat default (one texture)"
        }
    );
    eprintln!(
        "wrote {} ({} entries) -> overrides idol_urn.vmdl_c",
        args.out.display(),
        report.entry_count,
    );

    // Machine-readable report on stdout (one JSON object) so Grimoire can record the
    // transform + fitted bounds without scraping logs. Mirrors the soul-container
    // handler's shape; `targetSpan` is the requested --span.
    let json = serde_json::json!({
        "orient": report.orient_label,
        "version": env!("CARGO_PKG_VERSION"),
        "primCount": report.prim_count,
        "groupCount": report.group_count,
        "vertCount": report.vert_count,
        "triCount": report.tri_count,
        "atlasPx": report.atlas_px,
        "fitScale": report.fit_scale,
        "sourceSpan": report.source_span,
        "targetSpan": report.target_span,
        "yaw": report.yaw,
        "upright": report.upright,
        "glowHue": report.glow_hue,
        "entryCount": report.entry_count,
        "relief": report.relief,
    });
    println!("{json}");
    Ok(())
}

/// Recolor a hero's full ability VFX to one target and pack it into a single
/// addon (or, with `--preview-png`, just render a fast swatch and exit).
fn run_recolor_hero(args: &RecolorHeroCmd) -> Result<()> {
    let recolor = vpkmerge_core::Recolor::new(args.hue, args.saturation, args.brightness);

    // Fast path: render the recipe's representative texture as a PNG swatch (no
    // bake, no re-encode), for a live UI preview.
    if let Some(png_out) = &args.preview_png {
        let png = vpkmerge_core::recolor_hero_preview_png(
            &args.vpk,
            args.base.as_deref(),
            &args.hero,
            recolor,
        )
        .with_context(|| format!("previewing hero {} recolor", args.hero))?;
        std::fs::write(png_out, &png)
            .with_context(|| format!("writing preview {}", png_out.display()))?;
        eprintln!(
            "wrote preview {} ({} bytes PNG) for hero {} at hue {} sat {} val {}",
            png_out.display(),
            png.len(),
            args.hero,
            args.hue,
            args.saturation,
            args.brightness,
        );
        return Ok(());
    }

    let out = args.encode_vpk.as_ref().context(
        "recolor-hero: provide --encode-vpk <OUT_dir.vpk> to bake the addon (or --preview-png \
         <PNG> for a fast swatch)",
    )?;
    let report = vpkmerge_core::recolor_hero_to_addon(
        &args.vpk,
        args.base.as_deref(),
        &args.hero,
        recolor,
        out,
    )
    .with_context(|| format!("recoloring hero {} to hue {}", args.hero, args.hue))?;

    eprintln!(
        "{}: {} particle(s) recolored ({} color-free skipped, {} unpatchable left vanilla), {} texture(s), {} material tint(s) ({} left vanilla), {} model(s) ({} verts)",
        report.codename,
        report.particles_recolored,
        report.particles_no_color,
        report.particles_unpatchable,
        report.textures_recolored,
        report.materials_recolored,
        report.materials_unpatchable,
        report.models_recolored,
        report.model_vertices,
    );
    if report.particles_unpatchable > 0 || report.materials_unpatchable > 0 {
        eprintln!(
            "  warning: {} color-bearing particle(s) and {} material(s) could not be patched in \
             place (a non-v5 KV3 block, or a ZSTD-compressed binary-blob section) and were left \
             vanilla; this hero's recolor is PARTIAL.",
            report.particles_unpatchable, report.materials_unpatchable,
        );
    }
    print_isolation(report.isolation);
    println!(
        "wrote {}: {} entries, hero {} recolored to hue {} deg (overrides the base in place)",
        out.display(),
        report.total_entries,
        report.codename,
        args.hue,
    );
    Ok(())
}

fn run_prism(args: &PrismCmd) -> Result<()> {
    let gradient = match &args.gradient {
        Some(spec) => Some(
            vpkmerge_core::PrismGradient::from_spec(spec)
                .map_err(|e| anyhow::anyhow!("--gradient: {e}"))?,
        ),
        None => None,
    };
    let animation_style = match args.animation_style.to_ascii_lowercase().as_str() {
        "sweep" => vpkmerge_core::PrismAnimationStyle::Sweep,
        "loop" | "loops" => vpkmerge_core::PrismAnimationStyle::Loop,
        "cycle" | "cycles" => vpkmerge_core::PrismAnimationStyle::Cycle,
        other => anyhow::bail!("--animation-style must be sweep, loop, or cycle (got {other:?})"),
    };
    let tuning = vpkmerge_core::PrismTuning {
        hue_offset: args.hue_offset,
        saturation: args.saturation,
        brightness: args.brightness,
        animation_intensity: args.animation_intensity,
        animation_style,
        gradient,
    };
    let report = vpkmerge_core::prism_recolor_hero_to_addon_tuned(
        &args.vpk,
        args.base.as_deref(),
        &args.hero,
        args.animated,
        tuning,
        &args.encode_vpk,
    )
    .with_context(|| format!("prism-recoloring hero {}", args.hero))?;

    eprintln!(
        "{}: {}/{} particle(s) prism-recolored ({} color-free, {} unpatchable left vanilla), {} gradient field(s), {} color field(s) ({} boosted, {} black-lifted, {} random-range), {} texture(s), {} material tint(s) ({} left vanilla), {} model(s) ({} verts)",
        report.codename,
        report.particles_recolored,
        report.particles_total,
        report.particles_no_color,
        report.particles_unpatchable,
        report.gradient_fields,
        report.color_fields,
        report.boosted_fields,
        report.lifted_black_gradient_fields,
        report.random_range_fields,
        report.textures_recolored,
        report.materials_recolored,
        report.materials_unpatchable,
        report.models_recolored,
        report.model_vertices,
    );
    if args.animated {
        eprintln!(
            "  animated: {} high-visibility particle(s) retimed ({} texture-age input(s), {} scroll multiplier(s), {} gradient timing edit(s), {} color-gradient loop(s), {} color-cycle operator(s))",
            report.particles_animated,
            report.texture_age_inputs,
            report.texture_offset_multipliers,
            report.gradient_timing_edits,
            report.color_gradient_loops,
            report.color_cycle_operators,
        );
    }
    if report.particles_unpatchable > 0 || report.materials_unpatchable > 0 {
        eprintln!(
            "  warning: {} color-bearing particle(s) and {} material(s) could not be patched in \
             place (a non-v5 KV3 block, or a ZSTD-compressed binary-blob section) and were left \
             vanilla; this hero's prism is PARTIAL.",
            report.particles_unpatchable, report.materials_unpatchable,
        );
    }
    print_isolation(report.isolation);
    println!(
        "wrote {}: {} entries, hero {} recolored as a prism spectrum (overrides the base in place)",
        args.encode_vpk.display(),
        report.total_entries,
        report.codename,
    );
    Ok(())
}

fn run_skin_zones(args: &SkinZonesCmd) -> Result<()> {
    let mut zones = vpkmerge_core::hero_skin_zones(&args.vpk, args.base.as_deref(), &args.hero)
        .with_context(|| format!("finding outfit zones for {}", args.hero))?;
    if let Some(dir) = &args.out_dir {
        vpkmerge_core::write_zone_maps(&mut zones, dir)?;
    }
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&zones).context("serializing JSON")?
        );
        return Ok(());
    }

    println!("{} ({})", zones.codename, zones.model_entry);
    println!("\n  palette (paints linked across textures):");
    for s in &zones.palette {
        println!(
            "    {:>2}  {}  {:5.1}%  {} zone(s)  {}{}",
            s.id,
            s.hex,
            s.share * 100.0,
            s.members.len(),
            s.name,
            if s.skin { "  (locked: skin)" } else { "" },
        );
    }
    for t in &zones.textures {
        let stem = |path: &str| {
            path.rsplit('/')
                .next()
                .unwrap_or(path)
                .split('.')
                .next()
                .unwrap_or(path)
                .to_owned()
        };
        let materials: Vec<String> = t.materials.iter().map(|m| stem(&m.material)).collect();
        let mut notes = Vec::new();
        if t.weapon {
            notes.push("weapon");
        }
        if t.flat {
            notes.push("flat");
        }
        if t.materials.iter().any(|m| m.vertex_color) {
            notes.push("vertex color");
        }
        if t.materials.iter().any(|m| m.additive) {
            notes.push("additive");
        }
        if t.materials.iter().any(|m| m.shadow_color.is_some()) {
            notes.push("painted shadow color");
        }
        println!(
            "\n  {}  {}x{}  {:.0}% used  [{}]{}",
            stem(&t.entry),
            t.width,
            t.height,
            t.used * 100.0,
            materials.join(", "),
            if notes.is_empty() {
                String::new()
            } else {
                format!("  ({})", notes.join(", "))
            },
        );
        for z in &t.zones {
            println!(
                "    {:>2}  {}  {:5.1}%  L {:>3.0}-{:<3.0}  {}{}",
                z.id,
                z.hex,
                z.share * 100.0,
                z.lightness[0],
                z.lightness[1],
                z.name,
                if z.skin { "  (locked: skin)" } else { "" },
            );
        }
        if let Some(sheet) = &t.sheet_png {
            println!("    sheet: {}", sheet.display());
        }
    }
    for entry in &zones.missing {
        println!("\n  missing from the pak: {entry}");
    }
    for entry in &zones.unsampled {
        println!("\n  sampled by no rendered triangle: {entry}");
    }
    Ok(())
}

fn run_skin_recolor(args: &SkinRecolorCmd) -> Result<()> {
    anyhow::ensure!(
        args.encode_vpk.is_some() || args.preview_dir.is_some(),
        "nothing to write: pass --encode-vpk and/or --preview-dir"
    );
    let zones = vpkmerge_core::hero_skin_zones(&args.vpk, args.base.as_deref(), &args.hero)
        .with_context(|| format!("finding outfit zones for {}", args.hero))?;

    let mut picks = Vec::new();
    if let Some(path) = &args.picks {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let value: serde_json::Value =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let list = value.get("picks").cloned().unwrap_or(value);
        let parsed: Vec<vpkmerge_core::SkinPick> = serde_json::from_value(list)
            .with_context(|| format!("reading picks from {}", path.display()))?;
        picks.extend(parsed);
    }
    for set in &args.sets {
        let mut pick = parse_skin_selector(&zones, set).with_context(|| format!("--set {set}"))?;
        pick.keep_lightness = args.keep_lightness;
        pick.include_skin = args.include_skin;
        picks.push(pick);
    }
    anyhow::ensure!(!picks.is_empty(), "no picks: pass --set or --picks");

    let report = vpkmerge_core::recolor_skin(
        &args.vpk,
        args.base.as_deref(),
        &zones,
        &picks,
        &vpkmerge_core::SkinRecolorOptions {
            encode_vpk: args.encode_vpk.clone(),
            preview_dir: args.preview_dir.clone(),
            keep_outline: args.keep_outline,
        },
    )
    .with_context(|| format!("recoloring {}", args.hero))?;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).context("serializing JSON")?
        );
        return Ok(());
    }
    for t in &report.textures {
        println!("{}: {:.1}% of texels moved", t.entry, t.changed * 100.0);
        if let Some(png) = &t.preview_png {
            println!("  preview: {}", png.display());
        }
    }
    for (label, list) in [
        ("shadow color", &report.shadow_textures),
        ("shadow constant", &report.shadow_constants),
        ("outline tint", &report.outlines),
    ] {
        for entry in list {
            println!("{label}: {entry}");
        }
    }
    for note in &report.stale {
        eprintln!("  warning: {note}");
    }
    for note in &report.skipped {
        eprintln!("  warning: skipped {note}");
    }
    for material in &report.vertex_color {
        eprintln!("  note: {material} also takes color from baked vertex colors, left as is");
    }
    if let Some(out) = &args.encode_vpk {
        println!("wrote {}: {} entries", out.display(), report.entries);
    }
    Ok(())
}

/// `swatch:ID`, `zone:TEXTURE:ID`, `material:A[,B]`, `area:A[,B]` joined by `+`,
/// then `=#rrggbb`. Ids are this run's `skin-zones` ids, turned into the Lab keys
/// the bake matches by.
fn parse_skin_selector(
    zones: &vpkmerge_core::SkinZones,
    text: &str,
) -> Result<vpkmerge_core::SkinPick> {
    let (selector, color) = text.rsplit_once('=').context("expected SELECTOR=#rrggbb")?;
    let mut pick = vpkmerge_core::SkinPick {
        color: color.to_owned(),
        ..Default::default()
    };
    for part in selector.split('+') {
        let (kind, rest) = part
            .split_once(':')
            .with_context(|| format!("{part:?} is not KIND:VALUE"))?;
        match kind {
            "swatch" => {
                let id: usize = rest
                    .parse()
                    .with_context(|| format!("swatch id {rest:?}"))?;
                let swatch = zones.palette.get(id).with_context(|| {
                    format!("no swatch {id} (palette has {})", zones.palette.len())
                })?;
                pick.swatch = Some(swatch.lab);
            }
            "zone" => {
                let (texture, id) = rest.rsplit_once(':').context("zone wants TEXTURE:ID")?;
                let id: usize = id.parse().with_context(|| format!("zone id {id:?}"))?;
                let t = zones
                    .textures
                    .iter()
                    .find(|t| {
                        t.entry.eq_ignore_ascii_case(texture)
                            || t.entry
                                .rsplit('/')
                                .next()
                                .is_some_and(|f| f.split('.').next() == Some(texture))
                    })
                    .with_context(|| format!("{texture} is not one of the hero's textures"))?;
                let zone = t
                    .zones
                    .get(id)
                    .with_context(|| format!("{texture} has {} zones", t.zones.len()))?;
                pick.zone = Some(vpkmerge_core::ZoneKey {
                    texture: t.entry.clone(),
                    lab: zone.lab,
                });
            }
            "material" => pick.materials.extend(rest.split(',').map(str::to_owned)),
            "area" => {
                for name in rest.split(',') {
                    let area: vpkmerge_core::BodyArea =
                        serde_json::from_value(serde_json::Value::String(name.to_owned()))
                            .with_context(|| format!("{name:?} is not a body area"))?;
                    pick.areas.push(area);
                }
            }
            other => anyhow::bail!("unknown selector {other:?}"),
        }
    }
    Ok(pick)
}

fn parse_pattern_color(value: &str) -> std::result::Result<[u8; 3], String> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Expected a six-digit RGB color".into());
    }
    let channel =
        |start| u8::from_str_radix(&hex[start..start + 2], 16).map_err(|error| error.to_string());
    Ok([channel(0)?, channel(2)?, channel(4)?])
}

fn run_trippy_preview(args: &TrippyPreviewCmd) -> Result<()> {
    let style = vpkmerge_core::TrippyStyle::from_name(&args.style)
        .map_err(|e| anyhow::anyhow!("--style: {e:#}"))?;
    let frames = args.frames.clamp(1, 48);
    let size = args.size.clamp(16, 512);
    let sprite = vpkmerge_core::trippy::trippy_preview_sprite_scaled(
        style,
        args.phase,
        args.scroll,
        args.intensity,
        frames,
        size,
        &args.palette,
        args.scale,
    )
    .with_context(|| format!("rendering {} trippy preview sprite", style.as_str()))?;
    std::fs::write(&args.out, &sprite)
        .with_context(|| format!("writing sprite {}", args.out.display()))?;
    println!(
        "wrote {}: {} frame(s) @ {}px ({} bytes PNG, {} style)",
        args.out.display(),
        frames,
        size,
        sprite.len(),
        style.as_str(),
    );
    Ok(())
}

#[allow(clippy::float_cmp)]
fn run_trippy_skin(args: &TrippySkinCmd) -> Result<()> {
    let style = vpkmerge_core::TrippyStyle::from_name(&args.style)
        .map_err(|e| anyhow::anyhow!("--style: {e:#}"))?;
    let targets = args.targets.to_ascii_lowercase();
    let (include_body, include_weapons) = match targets.as_str() {
        "all" | "body,weapons" | "body,weapon" | "weapons,body" | "weapon,body" => (true, true),
        "body" | "skin" => (true, false),
        "weapon" | "weapons" => (false, true),
        other => anyhow::bail!("--targets must be all, body, or weapons (got {other:?})"),
    };
    let options = vpkmerge_core::TrippySkinOptions {
        style,
        palette: args.palette.clone(),
        intensity: args.intensity,
        phase: args.phase,
        scroll: args.scroll,
        scale: args.scale,
        include_body,
        include_weapons,
    };
    if let Some(material) = &args.material {
        let mask = args
            .mask
            .as_ref()
            .map(|path| std::fs::read(path).with_context(|| format!("reading {}", path.display())))
            .transpose()?;
        return vpkmerge_core::trippy::edit_material_region_to_addon(
            &args.vpk,
            args.base.as_deref(),
            material,
            &options,
            &vpkmerge_core::trippy::MaterialColorAdjustments {
                hue: args.hue_shift,
                saturation: args.saturation,
                brightness: args.brightness,
                repaint: args.repaint,
            },
            mask.as_deref(),
            &args.encode_vpk,
        );
    }
    anyhow::ensure!(
        args.hue_shift == 0.0 && args.saturation == 1.0 && args.brightness == 1.0,
        "Color adjustments require --material"
    );
    let report = vpkmerge_core::trippy_skin_to_addon(
        &args.vpk,
        args.base.as_deref(),
        &args.hero,
        &options,
        &args.encode_vpk,
    )
    .with_context(|| format!("building trippy skin for {}", args.hero))?;

    eprintln!(
        "{}: {} body texture(s), {} weapon texture(s), {} material(s) scrolled, {} placeholder texture(s) promoted",
        report.codename,
        report.body_textures,
        report.weapon_textures,
        report.materials_scrolled,
        report.texture_placeholders_promoted,
    );
    if report.skipped_unreadable > 0 || report.skipped_unpatchable_materials > 0 {
        eprintln!(
            "  warning: {} unreadable target(s), {} unpatchable material(s) skipped",
            report.skipped_unreadable, report.skipped_unpatchable_materials,
        );
    }
    println!(
        "wrote {}: {} entries, hero {} painted with {} trippy skin",
        args.encode_vpk.display(),
        report.total_entries,
        report.codename,
        style.as_str(),
    );
    Ok(())
}

fn run_trippy_vfx(args: &TrippyVfxCmd) -> Result<()> {
    let style = vpkmerge_core::TrippyStyle::from_name(&args.style)
        .map_err(|e| anyhow::anyhow!("--style: {e:#}"))?;
    let targets = args.targets.to_ascii_lowercase();
    let (include_abilities, include_weapons) = match targets.as_str() {
        "all" | "abilities,weapons" | "ability,weapon" | "weapons,abilities" | "weapon,ability" => {
            (true, true)
        }
        "ability" | "abilities" | "vfx" => (true, false),
        "weapon" | "weapons" => (false, true),
        other => anyhow::bail!("--targets must be all, abilities, or weapons (got {other:?})"),
    };
    let (animation_style, animation_intensity) =
        parse_trippy_vfx_animation(&args.animation_style, args.animation_intensity)?;
    let options = vpkmerge_core::TrippyAbilityOptions {
        style,
        intensity: args.intensity,
        phase: args.phase,
        animation_intensity,
        animation_style,
        include_abilities,
        include_weapons,
    };
    let report = vpkmerge_core::trippy_ability_vfx_to_addon(
        &args.vpk,
        args.base.as_deref(),
        &args.hero,
        &options,
        &args.encode_vpk,
    )
    .with_context(|| format!("building trippy ability VFX for {}", args.hero))?;

    eprintln!(
        "{}: {}/{} particle(s) trippy-recolored ({} color-free, {} unpatchable), {} texture(s) painted, {} material tint(s), {} material scroll(s), {} model(s) ({} verts)",
        report.codename,
        report.particles_recolored,
        report.particles_total,
        report.particles_no_color,
        report.particles_unpatchable,
        report.textures_painted,
        report.materials_recolored,
        report.materials_scrolled,
        report.models_recolored,
        report.model_vertices,
    );
    if animation_intensity > 0.0 {
        eprintln!(
            "  animated: {} particle(s) ({} texture-age input(s), {} scroll multiplier(s), {} gradient timing edit(s), {} color-gradient loop(s), {} color-cycle operator(s))",
            report.particles_animated,
            report.texture_age_inputs,
            report.texture_offset_multipliers,
            report.gradient_timing_edits,
            report.color_gradient_loops,
            report.color_cycle_operators,
        );
    }
    if report.textures_skipped > 0 || report.materials_unpatchable > 0 {
        eprintln!(
            "  warning: {} texture(s) and {} material(s) could not be patched and were skipped",
            report.textures_skipped, report.materials_unpatchable,
        );
    }
    print_isolation(report.isolation);
    println!(
        "wrote {}: {} entries, hero {} painted with {} trippy ability VFX",
        args.encode_vpk.display(),
        report.total_entries,
        report.codename,
        style.as_str(),
    );
    Ok(())
}

fn print_isolation(iso: vpkmerge_core::IsolationStats) {
    if iso.copies + iso.kept_vanilla > 0 {
        eprintln!(
            "  shared assets: {} recolored as hero-local copies ({} hero file(s) repointed), {} left \
             vanilla (other heroes, items or neutrals render them, and only game data reaches them)",
            iso.copies, iso.repointed, iso.kept_vanilla,
        );
    }
}

fn parse_trippy_vfx_animation(
    style: &str,
    intensity: f64,
) -> Result<(vpkmerge_core::PrismAnimationStyle, f64)> {
    let style = style.to_ascii_lowercase();
    match style.as_str() {
        "off" | "none" | "static" => Ok((vpkmerge_core::PrismAnimationStyle::Sweep, 0.0)),
        "sweep" => Ok((vpkmerge_core::PrismAnimationStyle::Sweep, intensity)),
        "loop" | "loops" => Ok((vpkmerge_core::PrismAnimationStyle::Loop, intensity)),
        "cycle" | "cycles" => Ok((vpkmerge_core::PrismAnimationStyle::Cycle, intensity)),
        other => {
            anyhow::bail!("--animation-style must be off, sweep, loop, or cycle (got {other:?})")
        }
    }
}

/// Parses `NAME=REST`, failing with the flag name on a missing `=`.
fn parse_name_eq<'a>(spec: &'a str, flag: &str) -> Result<(&'a str, &'a str)> {
    spec.split_once('=')
        .ok_or_else(|| anyhow::anyhow!("{flag}: expected NAME=VALUE, got {spec:?}"))
}

/// Parses a preset color: `R,G,B` floats 0..=1, or `#RRGGBB` / `RRGGBB` sRGB.
fn parse_tint(spec: &str) -> Result<[f64; 3]> {
    let hex = spec.strip_prefix('#').unwrap_or(spec);
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let chan = |i: usize| -> Result<f64> {
            Ok(f64::from(u8::from_str_radix(&hex[i..i + 2], 16)?) / 255.0)
        };
        return Ok([chan(0)?, chan(2)?, chan(4)?]);
    }
    let parts: Vec<f64> = spec
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("--tint: expected R,G,B floats or #RRGGBB, got {spec:?}"))?;
    anyhow::ensure!(
        parts.len() == 3,
        "--tint: expected 3 components, got {}",
        parts.len()
    );
    Ok([parts[0], parts[1], parts[2]])
}

fn parse_vec_edit<'a>(spec: &'a str, flag: &str) -> Result<(&'a str, [f64; 4])> {
    let (name, v) = parse_name_eq(spec, flag)?;
    let comps: Vec<f64> = v
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("{flag} {spec:?}"))?;
    anyhow::ensure!(
        comps.len() == 3 || comps.len() == 4,
        "{flag} {spec:?}: expected 3 or 4 components"
    );
    let mut value = [0.0; 4];
    value[..comps.len()].copy_from_slice(&comps);
    Ok((name, value))
}

fn vmat_edits(args: &VmatCmd) -> Result<Vec<vpkmerge_core::VmatEdit>> {
    let tint = args.tint.as_deref().map(parse_tint).transpose()?;
    let mut edits = Vec::new();
    if let Some(preset) = &args.preset {
        edits.extend(vpkmerge_core::VmatPreset::from_name(preset)?.edits(tint));
    }
    for spec in &args.set_int {
        let (name, v) = parse_name_eq(spec, "--set-int")?;
        edits.push(vpkmerge_core::VmatEdit::Int {
            name: name.to_string(),
            value: v.parse().with_context(|| format!("--set-int {spec:?}"))?,
        });
    }
    for spec in &args.set_float {
        let (name, v) = parse_name_eq(spec, "--set-float")?;
        edits.push(vpkmerge_core::VmatEdit::Float {
            name: name.to_string(),
            value: v.parse().with_context(|| format!("--set-float {spec:?}"))?,
        });
    }
    for spec in &args.set_vec {
        let (name, value) = parse_vec_edit(spec, "--set-vec")?;
        edits.push(vpkmerge_core::VmatEdit::Vector {
            name: name.to_string(),
            value,
        });
    }
    for spec in &args.set_int_attr {
        let (name, v) = parse_name_eq(spec, "--set-int-attr")?;
        edits.push(vpkmerge_core::VmatEdit::IntAttribute {
            name: name.to_string(),
            value: v
                .parse()
                .with_context(|| format!("--set-int-attr {spec:?}"))?,
        });
    }
    for spec in &args.set_float_attr {
        let (name, v) = parse_name_eq(spec, "--set-float-attr")?;
        edits.push(vpkmerge_core::VmatEdit::FloatAttribute {
            name: name.to_string(),
            value: v
                .parse()
                .with_context(|| format!("--set-float-attr {spec:?}"))?,
        });
    }
    for spec in &args.set_vec_attr {
        let (name, value) = parse_vec_edit(spec, "--set-vec-attr")?;
        edits.push(vpkmerge_core::VmatEdit::VectorAttribute {
            name: name.to_string(),
            value,
        });
    }
    for spec in &args.set_expr {
        let (name, src) = parse_name_eq(spec, "--set-expr")?;
        edits.push(
            vpkmerge_core::VmatEdit::expr(name, src)
                .with_context(|| format!("--set-expr {spec:?}"))?,
        );
    }
    for spec in &args.edit_expr {
        let (name, find, replace) =
            parse_edit_expr(spec).with_context(|| format!("--edit-expr {spec:?}"))?;
        edits.push(vpkmerge_core::VmatEdit::EditExpr {
            name: name.to_string(),
            find,
            replace,
        });
    }
    Ok(edits)
}

/// Parse `NAME=s<D>FIND<D>REPLACE<D>` (sed-style; `<D>` is any single
/// delimiter char). The trailing delimiter is optional.
fn parse_edit_expr(spec: &str) -> Result<(&str, String, String)> {
    let (name, cmd) = parse_name_eq(spec, "--edit-expr")?;
    let mut chars = cmd.chars();
    anyhow::ensure!(
        chars.next() == Some('s'),
        "--edit-expr command must start with 's' (a sed-style substitution)"
    );
    let delim = chars
        .next()
        .context("--edit-expr: substitution needs a delimiter, e.g. s|find|replace|")?;
    let parts: Vec<&str> = chars.as_str().split(delim).collect();
    let (find, replace) = match parts.as_slice() {
        [find, replace] | [find, replace, ""] => (*find, *replace),
        _ => anyhow::bail!(
            "--edit-expr: delimiter {delim:?} must appear exactly twice \
             (s{delim}FIND{delim}REPLACE{delim}); pick a delimiter not used in the text"
        ),
    };
    anyhow::ensure!(!find.is_empty(), "--edit-expr: FIND must not be empty");
    Ok((name, find.to_string(), replace.to_string()))
}

fn run_vmat(args: &VmatCmd) -> Result<()> {
    let targets = if let Some(hero) = &args.hero {
        let t = args.targets.to_ascii_lowercase();
        let (include_body, include_weapons) = match t.as_str() {
            "all" => (true, true),
            "body" | "skin" => (true, false),
            "weapon" | "weapons" => (false, true),
            other => anyhow::bail!("--targets must be all, body, or weapons (got {other:?})"),
        };
        vpkmerge_core::VmatTargets::Hero {
            codename: hero.clone(),
            include_body,
            include_weapons,
        }
    } else if !args.entries.is_empty() {
        vpkmerge_core::VmatTargets::Entries(args.entries.clone())
    } else {
        anyhow::bail!("pass --hero CODENAME or one or more --entry PATH");
    };

    if args.list {
        let infos = vpkmerge_core::list_materials(&args.vpk, args.base.as_deref(), &targets)?;
        anyhow::ensure!(!infos.is_empty(), "no materials matched");
        for info in &infos {
            let tag = if info.dynamic { " [dynamic]" } else { "" };
            println!("{} [{}]{tag}", info.entry, info.shader);
            if !info.flags.is_empty() {
                let flags: Vec<String> = info
                    .flags
                    .iter()
                    .map(|(n, v)| {
                        if *v == 1 {
                            n.clone()
                        } else {
                            format!("{n}={v}")
                        }
                    })
                    .collect();
                println!("  flags: {}", flags.join(" "));
            }
            for (slot, path) in &info.textures {
                println!("  {slot} -> {path}");
            }
            for (name, value) in &info.floats {
                println!("  {name} = {value}");
            }
            for (name, lanes) in &info.vectors {
                let lanes: Vec<String> = lanes.iter().map(ToString::to_string).collect();
                println!("  {name} = [{}]", lanes.join(", "));
            }
            for (name, value) in &info.attributes {
                println!("  attr {name} = {value}");
            }
            for (name, expr) in &info.expressions {
                println!("  expr {name} = {expr}");
            }
        }
        println!("{} material(s)", infos.len());
        return Ok(());
    }

    let edits = vmat_edits(args)?;
    anyhow::ensure!(
        !edits.is_empty(),
        "nothing to do: pass --preset and/or --set-int/--set-float/--set-vec/--set-int-attr/--set-float-attr/--set-vec-attr/--set-expr/--edit-expr (or --list)"
    );
    let Some(out) = &args.encode_vpk else {
        anyhow::bail!("--encode-vpk OUT_dir.vpk is required when patching");
    };

    let report = vpkmerge_core::style_materials_to_addon(
        &args.vpk,
        args.base.as_deref(),
        &targets,
        &edits,
        out,
    )?;
    eprintln!(
        "{} material(s) patched ({} params set, {} inserted); skipped: {} non-pbr, {} unreadable",
        report.materials_patched,
        report.params_set,
        report.params_inserted,
        report.skipped_non_pbr,
        report.skipped_unreadable,
    );
    for (entry, param) in &report.failed_params {
        eprintln!("  warning: could not apply {param} on {entry}");
    }
    println!(
        "wrote {}: {} material(s) styled",
        out.display(),
        report.materials_patched
    );
    Ok(())
}

fn run_schema(args: &SchemaCmd) -> Result<()> {
    use std::fmt::Write as _;

    use vpkmerge_core::schema::{count_by_kind, Schema};

    let schema = match &args.schema {
        Some(dir) => Schema::load(dir)?,
        None => Schema::load_default()?,
    };
    let build = schema.build().unwrap_or("unknown");
    match &args.command {
        SchemaCommand::Check(a) => {
            let (name, bytes) = match (&a.vpk, &a.entry, &a.file) {
                (Some(vpk), Some(entry), _) => {
                    (entry.clone(), vpkmerge_core::read_vpk_entry(vpk, entry)?)
                }
                (_, _, Some(file)) => (
                    file.display().to_string(),
                    std::fs::read(file).with_context(|| format!("reading {}", file.display()))?,
                ),
                _ => unreachable!("clap requires --vpk with --entry, or --file"),
            };
            let findings = schema
                .validate_resource(&bytes)
                .with_context(|| format!("checking {name}"))?;
            if a.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "resource": name,
                        "build": schema.build(),
                        "findings": findings,
                    }))
                    .context("serializing JSON")?
                );
            } else if findings.is_empty() {
                println!("{name}: no findings (schema build {build})");
            } else {
                for f in &findings {
                    println!("{:<18}  {}  {}", f.kind.as_str(), f.path, f.detail);
                }
                let counts: Vec<String> = count_by_kind(&findings)
                    .into_iter()
                    .map(|(kind, n)| format!("{n} {}", kind.as_str()))
                    .collect();
                println!("{name}: {} (schema build {build})", counts.join(", "));
            }
            if !findings.is_empty() {
                std::process::exit(1);
            }
        }
        SchemaCommand::Describe(a) => {
            let info = schema
                .describe(&a.class)
                .with_context(|| format!("no class {} in schema build {build}", a.class))?;
            if a.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&info).context("serializing JSON")?
                );
                return Ok(());
            }
            println!("{}", info.name);
            if !info.ancestors.is_empty() {
                println!("  derives from {}", info.ancestors.join(" > "));
            }
            if !info.subclasses.is_empty() {
                println!("  {} subclasses", info.subclasses.len());
            }
            let mut group = None;
            for f in &info.fields {
                if f.group != group {
                    group.clone_from(&f.group);
                    println!("  [{}]", group.as_deref().unwrap_or("-"));
                }
                let mut line = format!("    {:<40} {:<11}", f.name, f.kind);
                if let Some(label) = &f.friendly_name {
                    let _ = write!(line, " {label:?}");
                }
                if let Some(default) = &f.default {
                    let default = default.to_string();
                    if default.len() <= 40 {
                        let _ = write!(line, " = {default}");
                    }
                }
                if let Some(cond) = &f.hide_if {
                    let _ = write!(line, "  (hidden if {cond})");
                }
                println!("{line}");
            }
        }
    }
    Ok(())
}

fn run_recipe(args: &RecipeCmd) -> Result<()> {
    use vpkmerge_core::recipe;
    use vpkmerge_core::schema::Schema;

    let schema = || match &args.schema {
        Some(dir) => Schema::load(dir),
        None => Schema::load_default(),
    };
    match &args.command {
        RecipeCommand::Source(a) => {
            let file = a
                .file
                .as_deref()
                .unwrap_or_else(|| recipe::source_path(&a.entry));
            let step = recipe::source(&a.vpk, &a.entry, &a.root, file)?;
            recipe::append(&a.recipe, &step)?;
            println!("{}", a.root.join(file).display());
        }
        RecipeCommand::Set(a) => {
            let value = serde_json::from_str(&a.value)
                .unwrap_or_else(|_| serde_json::Value::String(a.value.clone()));
            let (step, change) = recipe::set(&schema()?, &a.root, &a.file, &a.path, &value)?;
            if let Some(r) = &a.recipe {
                recipe::append(r, &step)?;
            }
            println!("{}", serde_json::to_string(&change)?);
        }
        RecipeCommand::Show(a) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&recipe::show(&a.root, &a.file)?)?
            );
        }
        RecipeCommand::Replay(a) => {
            let recipes = a
                .recipes
                .iter()
                .map(|p| recipe::read(p))
                .collect::<Result<Vec<_>>>()?;
            let out = recipe::replay(&schema()?, &recipes, &a.vpk, &a.root)?;
            if a.json {
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            println!(
                "{} sources, {} sets into {}",
                out.sources,
                out.sets,
                a.root.display()
            );
            for d in &out.drift {
                println!(
                    "drift     {}  {}  recorded {}, game now {}",
                    d.file,
                    d.path,
                    json_or_absent(d.recorded.as_ref()),
                    json_or_absent(d.found.as_ref())
                );
            }
            for o in &out.overrides {
                println!(
                    "override  {}  {}  {} replaced by {}",
                    o.file,
                    o.path,
                    a.recipes[o.recipe].display(),
                    a.recipes[o.by].display()
                );
            }
        }
    }
    Ok(())
}

fn json_or_absent(v: Option<&serde_json::Value>) -> String {
    v.map_or_else(|| "absent".to_owned(), ToString::to_string)
}

fn run_vdata_check(args: &VdataCheckCmd) -> Result<()> {
    use vpkmerge_core::{VdataChecker, VdataStatus};

    let mut checker = VdataChecker::new(&args.base);
    let mut json_out = Vec::new();
    let mut failed = 0usize;
    let mut outdated_mods = 0usize;
    for path in &args.mods {
        let name = path.display().to_string();
        if !args.json {
            println!("{name}");
        }
        let reports = match checker.check(path) {
            Ok(r) => r,
            Err(e) => {
                failed += 1;
                if args.json {
                    json_out.push(serde_json::json!({ "mod": name, "error": format!("{e:#}") }));
                } else {
                    println!("  error: {e:#}");
                }
                continue;
            }
        };
        if reports.iter().any(|r| r.status == VdataStatus::Outdated) {
            outdated_mods += 1;
        }
        if args.json {
            json_out.push(serde_json::json!({ "mod": name, "reports": reports }));
            continue;
        }
        if reports.is_empty() {
            println!("  no .vdata_c entries");
        }
        for r in &reports {
            match r.status {
                VdataStatus::Outdated => {
                    println!(
                        "  {}  outdated: {} missing, {} extra, {} changed",
                        r.entry,
                        r.missing.len(),
                        r.extra.len(),
                        r.changed.len()
                    );
                    print_vdata_paths("missing", &r.missing, args.limit);
                    print_vdata_paths("extra", &r.extra, args.limit);
                }
                VdataStatus::Modified => println!(
                    "  {}  modified: {} changed (the mod's edits, or values Valve changed since)",
                    r.entry,
                    r.changed.len()
                ),
                VdataStatus::Current => {
                    println!("  {}  current: identical to the game's copy", r.entry);
                }
                VdataStatus::NotInGame => println!(
                    "  {}  not in game: compiler leftover or custom file, nothing to compare",
                    r.entry
                ),
                VdataStatus::Undecodable => println!(
                    "  {}  undecodable: {}",
                    r.entry,
                    r.error.as_deref().unwrap_or("unknown error")
                ),
            }
        }
    }
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json_out).context("serializing JSON")?
        );
    }
    eprintln!(
        "{outdated_mods} of {} mods ship outdated vdata",
        args.mods.len()
    );
    if failed > 0 {
        if args.json {
            eprintln!("{failed} mod(s) failed to open; see their \"error\" fields");
        } else {
            anyhow::bail!("{failed} mod(s) failed to open");
        }
    }
    Ok(())
}

fn print_vdata_paths(label: &str, paths: &[String], limit: usize) {
    let shown = if limit == 0 {
        paths.len()
    } else {
        limit.min(paths.len())
    };
    for p in &paths[..shown] {
        println!("    {label:<8} {p}");
    }
    if shown < paths.len() {
        println!(
            "    +{} more {label} (raise or drop --limit to see the rest)",
            paths.len() - shown
        );
    }
}

fn run_attachments_check(args: &AttachmentsCheckArgs) -> Result<()> {
    use vpkmerge_core::{AttachmentHealer, AttachmentStatus};

    let mut healer = AttachmentHealer::new(&args.base);
    let mut json_out = Vec::new();
    let mut failed = 0usize;
    let mut stale_mods = 0usize;
    for path in &args.mods {
        let name = path.display().to_string();
        if !args.json {
            println!("{name}");
        }
        let reports = match healer.check(path) {
            Ok(r) => r,
            Err(e) => {
                failed += 1;
                if args.json {
                    json_out.push(serde_json::json!({ "mod": name, "error": format!("{e:#}") }));
                } else {
                    println!("  error: {e:#}");
                }
                continue;
            }
        };
        if reports.iter().any(|r| r.status == AttachmentStatus::Stale) {
            stale_mods += 1;
        }
        if args.json {
            json_out.push(serde_json::json!({ "mod": name, "reports": reports }));
            continue;
        }
        if reports.is_empty() {
            println!("  no .vmdl_c entries");
        }
        for r in &reports {
            match r.status {
                AttachmentStatus::Stale => {
                    println!("  {}  stale: {}", r.entry, r.stale.join(", "));
                }
                AttachmentStatus::Current => println!("  {}  current", r.entry),
                AttachmentStatus::NotInGame => {
                    println!("  {}  not in game: nothing to compare", r.entry);
                }
                AttachmentStatus::Unaffected => {
                    println!("  {}  unaffected: no root_motion attachments", r.entry);
                }
                AttachmentStatus::Undecodable => println!(
                    "  {}  undecodable: {}",
                    r.entry,
                    r.error.as_deref().unwrap_or("unknown error")
                ),
            }
        }
    }
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json_out).context("serializing JSON")?
        );
    }
    eprintln!(
        "{stale_mods} of {} mods ship stale model attachments",
        args.mods.len()
    );
    if failed > 0 {
        if args.json {
            eprintln!("{failed} mod(s) failed to open; see their \"error\" fields");
        } else {
            anyhow::bail!("{failed} mod(s) failed to open");
        }
    }
    Ok(())
}

fn run_attachments_heal(args: &AttachmentsHealArgs) -> Result<()> {
    let healed = vpkmerge_core::AttachmentHealer::new(&args.base)
        .heal(&args.input, &args.output)
        .with_context(|| format!("healing {}", args.input.display()))?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&healed).context("serializing JSON")?
        );
        return Ok(());
    }
    if healed.is_empty() {
        println!("nothing to heal: no stale models, wrote nothing");
        return Ok(());
    }
    for model in &healed {
        println!(
            "  {}  {} attachments across {} MDAT blocks",
            model.entry,
            model.attachments.len(),
            model.blocks
        );
    }
    println!("wrote {}", args.output.display());
    Ok(())
}

fn run_rainbow_scan(args: &RainbowScanCmd) -> Result<()> {
    let heroes: Vec<String> = if args.heroes.is_empty() {
        vpkmerge_core::pinned_hero_codenames()
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        args.heroes.clone()
    };

    println!(
        "{:<12} {:>5} {:>5} {:>5} {:>5} {:>7} {:>6} {:>6} {:>5} {:>5} {:>5} {:>5} {:>3} {:>3} {:>3}  mode",
        "hero",
        "vpcf",
        "patch",
        "none",
        "err",
        "colors",
        "grad",
        "multi",
        "age",
        "loop",
        "rand",
        "fade",
        "tex",
        "mat",
        "mdl",
    );
    for hero in heroes {
        let report =
            vpkmerge_core::scan_hero_rainbow_support(&args.vpk, args.base.as_deref(), &hero)
                .with_context(|| format!("scanning rainbow support for hero {hero}"))?;
        let age_grad = report.collection_age_gradient_fields + report.particle_age_gradient_fields;
        println!(
            "{:<12} {:>5} {:>5} {:>5} {:>5} {:>7} {:>6} {:>6} {:>5} {:>5} {:>5} {:>5} {:>3} {:>3} {:>3}  {}",
            report.codename,
            report.particles_total,
            report.particles_patchable,
            report.particles_color_free,
            report.particles_unpatchable + report.particles_decode_failed,
            report.visible_color_fields,
            report.gradient_fields,
            report.multi_stop_gradient_fields,
            age_grad,
            report.looped_gradient_fields,
            report.random_color_initializers,
            report.color_interpolate_ops,
            report.texture_entries,
            report.material_entries,
            report.model_entries,
            rainbow_scan_mode(&report),
        );
    }
    println!(
        "\nmode: looped = existing looped gradient color inputs; animated = age/lifetime gradients; strong = many static gradients; static = color constants only"
    );
    Ok(())
}

fn run_recolor_qa(args: &RecolorQaCmd) -> Result<()> {
    use vpkmerge_core::QaStatus;
    let run = vpkmerge_core::audit_heroes(&args.vpk, args.base.as_deref(), &args.heroes, args.hue)?;
    if args.suggest_shared {
        for r in run.heroes.iter().filter(|r| !r.suggested_shared.is_empty()) {
            println!("{}", r.codename);
            for entry in &r.suggested_shared {
                println!("    {entry:?},");
            }
        }
        return Ok(());
    }
    if args.json {
        println!("{}", serde_json::to_string_pretty(&run)?);
    } else {
        println!(
            "{:<11} {:<6} {:>6} {:>5} {:>5} {:>4} {:>4} {:>4} {:>5} {:>5} {:>5} {:>5} {:>5} {:>4} {:>6}",
            "hero",
            "status",
            "cover",
            "vpcf",
            "recol",
            "tex",
            "mat",
            "mdl",
            "gaps",
            "fail",
            "noop",
            "bleed",
            "copy",
            "van",
            "limits"
        );
        for r in &run.heroes {
            println!(
                "{:<11} {:<6} {:>5.0}% {:>5} {:>5} {:>4} {:>4} {:>4} {:>5} {:>5} {:>5} {:>5} {:>5} {:>4} {:>6}",
                r.codename,
                format!("{:?}", r.status).to_uppercase(),
                r.coverage * 100.0,
                r.particles,
                r.particles_recolored,
                r.textures_pinned,
                r.materials_pinned,
                r.models_pinned,
                r.gaps.len(),
                r.violations.len() + r.integrity.len(),
                r.noops.len(),
                r.violations.iter().filter(|f| f.kind == "bleed").count(),
                r.isolation.iter().filter(|i| i.kind == "copy").count(),
                r.isolation.iter().filter(|i| i.kind == "vanilla").count(),
                r.limits.len(),
            );
        }
        for r in run.heroes.iter().filter(|r| r.status != QaStatus::Pass) {
            println!("\n{} ({:?})", r.codename, r.status);
            let sections = [
                ("integrity", &r.integrity),
                ("violation", &r.violations),
                ("gap", &r.gaps),
                ("noop", &r.noops),
            ];
            for (label, findings) in sections {
                for f in findings {
                    let suggest = f.suggest.map_or_default(|s| format!(" -> {s}"));
                    println!(
                        "  {label:<9} {:<13} {}{suggest}\n            {}",
                        f.kind, f.entry, f.detail
                    );
                }
            }
            for p in &r.stale_reviews {
                println!("  review    stale         {p} (matches nothing)");
            }
        }
        if !run.unpinned_selectable.is_empty() {
            println!(
                "\nselectable heroes with no recipe: {}",
                run.unpinned_selectable.join(", ")
            );
        }
        println!(
            "\nbleed = in-prefix particles another hero, item or neutral also spawns that shared_entries does not list; \
             copy / van = shared entries the bake copies / leaves vanilla (--suggest-shared prints the list); \
             limits are listed in --json"
        );
    }
    let failed = run
        .heroes
        .iter()
        .any(|r| r.status == QaStatus::Fail || (args.strict && r.status == QaStatus::Warn))
        || (args.strict && !run.unpinned_selectable.is_empty());
    if failed {
        anyhow::bail!("recolor QA failed");
    }
    Ok(())
}

fn rainbow_scan_mode(r: &vpkmerge_core::HeroRainbowSupportReport) -> &'static str {
    if r.particles_patchable == 0 {
        "none"
    } else if r.looped_gradient_fields > 0 {
        "looped"
    } else if r.collection_age_gradient_fields + r.particle_age_gradient_fields > 0 {
        "animated"
    } else if r.multi_stop_gradient_fields >= 12 {
        "strong"
    } else if r.gradient_fields > 0 {
        "gradient"
    } else {
        "static"
    }
}

fn read_plan(path: &Path) -> Result<PlanFile> {
    let bytes = std::fs::read(path).with_context(|| format!("reading plan {}", path.display()))?;
    let plan: PlanFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing plan {}", path.display()))?;
    Ok(plan)
}

fn log_routing(
    input: &Path,
    outputs: &[SplitOutput],
    policy: OverlapPolicy,
    residual: Option<&Path>,
) -> Result<()> {
    let info = vpkmerge_core::inspect(input)?;
    for path in &info.file_paths {
        let mut hits: Vec<&Path> = Vec::new();
        for o in outputs {
            if predicate_matches(&o.predicate, path) {
                hits.push(&o.path);
                if policy == OverlapPolicy::FirstMatch {
                    break;
                }
            }
        }
        if hits.is_empty() {
            if let Some(r) = residual {
                println!("residual: {path}  ->  {}", r.display());
            } else {
                println!("dropped : {path}");
            }
        } else {
            for h in hits {
                println!("route   : {path}  ->  {}", h.display());
            }
        }
    }
    Ok(())
}

fn predicate_matches(pred: &PathPredicate, path: &str) -> bool {
    match pred {
        PathPredicate::AnyPrefix(prefixes) => prefixes.iter().any(|p| path.starts_with(p)),
    }
}

fn run_compatibility(args: CompatibilityCmd) -> Result<()> {
    use vpkmerge_core::CompatibilityRepairer;
    match args.action {
        CompatibilityAction::Check(args) => {
            let mut repairer = CompatibilityRepairer::new(&args.base)?;
            let mut results = Vec::new();
            for input in args.mods {
                let row = match repairer.check(&input, args.animation_overrides) {
                    Ok(reports) => serde_json::json!({"mod": input, "reports": reports}),
                    Err(error) => serde_json::json!({"mod": input, "error": format!("{error:#}")}),
                };
                results.push(row);
            }
            println!("{}", serde_json::to_string(&results)?);
        }
        CompatibilityAction::Heal(args) => {
            let reports = CompatibilityRepairer::new(&args.base)?.heal(
                &args.input,
                &args.output,
                args.animation_overrides,
            )?;
            println!("{}", serde_json::to_string(&reports)?);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_extra_files_missing_equals_names_the_flag() {
        let err = read_extra_files(&["no-equals-here".to_string()]).unwrap_err();
        assert!(
            format!("{err:#}").contains("--extra-file"),
            "error should name the flag: {err:#}"
        );
    }

    #[test]
    fn read_extra_files_rejects_empty_entry_side() {
        let err = read_extra_files(&["=some/path".to_string()]).unwrap_err();
        assert!(
            format!("{err:#}").contains("both sides non-empty"),
            "error should explain the empty side: {err:#}"
        );
    }

    fn empty_report() -> EmbedReport {
        EmbedReport {
            total_entries: 0,
            wrote_addon_info: false,
            embedded_paths: vec![],
            dropped_paths: vec![],
            unmatched_drops: vec![],
            replaced_paths: vec![],
            output_path: PathBuf::from("out_dir.vpk"),
        }
    }

    #[test]
    fn metadata_summary_extras_only_mentions_files_once() {
        let report = EmbedReport {
            total_entries: 4,
            embedded_paths: vec!["x.json".to_string()],
            ..empty_report()
        };
        let summary = metadata_summary(&report, None);
        assert_eq!(
            summary.matches("x.json").count(),
            1,
            "embedded file must be reported exactly once: {summary}"
        );
        assert!(summary.contains("originals preserved"), "got: {summary}");
    }

    #[test]
    fn metadata_summary_drop_only_run_does_not_claim_originals_preserved() {
        let report = EmbedReport {
            total_entries: 3,
            dropped_paths: vec!["grimoire_meta.json".to_string()],
            ..empty_report()
        };
        let summary = metadata_summary(&report, None);
        assert!(
            summary.contains("dropped 1 entry: grimoire_meta.json"),
            "got: {summary}"
        );
        assert!(!summary.contains("originals preserved"), "got: {summary}");
    }

    #[test]
    fn metadata_lone_build_date_is_rejected() {
        // The exact review reproduction: a lone typed flag must not mint an
        // addoninfo.txt with empty title/author over existing provenance.
        let err = Cli::try_parse_from([
            "vpkmerge",
            "metadata",
            "--vpk",
            "in.vpk",
            "--build-date",
            "2026-07-04",
            "--output",
            "out.vpk",
        ])
        .map(|_| ())
        .unwrap_err();
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::MissingRequiredArgument,
            "got: {err}"
        );
    }

    #[test]
    fn metadata_title_without_author_is_rejected() {
        let err = Cli::try_parse_from([
            "vpkmerge", "metadata", "--vpk", "in.vpk", "--title", "T", "--output", "out.vpk",
        ])
        .map(|_| ())
        .unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn metadata_author_without_title_is_rejected() {
        let err = Cli::try_parse_from([
            "vpkmerge", "metadata", "--vpk", "in.vpk", "--author", "A", "--output", "out.vpk",
        ])
        .map(|_| ())
        .unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn metadata_extra_file_only_still_parses() {
        // Extras-only and drop-only invocations carry no typed block and must
        // stay legal (Grimoire's own-addoninfo path).
        let cli = Cli::try_parse_from([
            "vpkmerge",
            "metadata",
            "--vpk",
            "in.vpk",
            "--extra-file",
            "grimoire_meta.json=meta.json",
            "--drop-entry",
            "./stale.json",
            "--output",
            "out.vpk",
        ]);
        assert!(cli.is_ok(), "got: {:?}", cli.err().map(|e| e.to_string()));
    }

    #[test]
    fn metadata_full_typed_block_parses() {
        let cli = Cli::try_parse_from([
            "vpkmerge",
            "metadata",
            "--vpk",
            "in.vpk",
            "--title",
            "T",
            "--author",
            "A",
            "--build-date",
            "2026-07-04",
            "--output",
            "out.vpk",
        ]);
        assert!(cli.is_ok(), "got: {:?}", cli.err().map(|e| e.to_string()));
    }

    #[test]
    fn metadata_summary_reports_actual_not_requested_drops() {
        let report = EmbedReport {
            total_entries: 3,
            unmatched_drops: vec!["gone.json".to_string()],
            ..empty_report()
        };
        let summary = metadata_summary(&report, None);
        assert!(!summary.contains("dropped"), "got: {summary}");
        assert!(
            summary.contains("(drop matched nothing: gone.json)"),
            "got: {summary}"
        );
    }
}
