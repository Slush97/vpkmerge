# Outfit zones: per-garment hero recoloring

Goal: in Grimoire's Foundry (hero → Appearance → Body + Gun → Colors), the user picks a
new color for "the coat", "the gloves", "everything on the arms" and gets a baked skin,
without masks, Blender, or knowing which texture holds what. Before this, every such
recolor (Bebop porcelain, Venator frostblue, Rat King cloak, Graves frostbite, Celeste
clown) was a hand-written script.

Status (2026-10-11): analysis, bake, CLI and the Grimoire panel with live 3D preview are
built and verified offline and in the app (headless run against a fake install). Not yet
confirmed in game. Grimoire needs a vpkmerge release carrying `skin-zones` and
`skin-recolor` before it can ship (`scripts/fetch-vpkmerge.mjs` pin).

## What the data looks like (measured on live pak01)

- **Materials already split most outfits.** 36 of 41 heroes draw their body with 2 to 17
  named materials (`mina_upper`, `mina_bag`, `abrams_coat`, `ratking_cloak`). One-atlas
  heroes: Paradox (`chrono_v2`), Yamato, Warden, Holliday.
- **Inside a texture, the painted palette separates garments.** UV islands do not follow
  garments (Calico's head is one island, Yamato's atlas thousands of fragments).
- **Shading is a multiplication.** Darkening a paint scales linear RGB, which scales
  L*+16, a* and b* by the same factor, so `(a*, b*) / (L*+16)` stays constant across a
  garment's shading. That is the clustering axis; raw Lab splits every dark garment from
  its own shadows (a unit test caught this).
- **Shadows carry color too.** 17 heroes have a painted `g_tNprTransmissiveColor` (37
  textures; Mina has 4), others a 1x1 constant. Rat King's cloak also needed
  `g_vSolidOutlineTint`. 8 heroes have vertex-colored materials.

## Analysis: `skin-zones` (`vpkmerge_core::skin_zones`)

`hero_skin_zones(vpk, base, codename)`, CLI `vpkmerge skin-zones --hero <CODENAME> --vpk
<VPK> [--base <VPK>] [--json] [--out-dir DIR]`. About 1 s per hero, 44 s for the roster.

Per albedo the live model samples (grouped by texture):

1. Decode the smallest mip at least map size, resize to the map (long edge 256..1024).
2. Rasterize the draw calls that sample it by skin bone into a per-texel `BodyArea`
   (hair, hands, feet, head, cloth, arms, legs, torso, other) from bone-name tokens.
3. k-means++ (12 clusters, fixed seed) on `[0.4 L*, 50 a*/(L*+16), 50 b*/(L*+16)]`, then
   merge: clusters under 0.4% fold into their nearest neighbor, then the closest pair
   merges while nearer than 9.
4. Per zone: mean color, Lab centroid (the key saved picks match by), L* p10/p90, share,
   body-area split, a skin flag, a name (`"dark red · hands"` is Mina's gloves).
5. `palette`: zones on different textures within distance 6 link into one swatch (Bebop's
   red over his pieces). Skin links only with skin, and a near-neutral zone (chroma under
   8: black, grey, white) links only with zones on the same body area; linking neutrals by
   color alone made Mina's stockings pick repaint her pupils.

`--out-dir` writes per texture `<stem>.zones.png` (zone id per texel, 255 unused),
`<stem>.areas.png` (index into `areaOrder`), `<stem>.albedo.png` (RGB only: albedo alpha
is a data mask, often 0, which premultiplying viewers erase) and `<stem>.sheet.png`
(albedo | zones | areas) for review.

## Bake: `skin-recolor` (`vpkmerge_core::skin_recolor`)

`recolor_skin(vpk, base, &zones, &picks, &opts)`, CLI `vpkmerge skin-recolor --hero
<CODENAME> --vpk <VPK> (--set SELECTOR=#rrggbb | --picks FILE) [--keep-lightness]
[--include-skin] [--keep-outline] (--encode-vpk OUT | --preview-dir DIR)`. Mina's
whole outfit bakes in about 5 s.

- **A pick** is any mix of `swatch` (Lab), `zone` (texture + Lab), `materials` and `areas`;
  every filter given must hold. Skin zones are left alone unless named or `includeSkin`.
  Picks resolve by nearest Lab centroid within 10, so they survive a game update's
  re-zoning; one that matches nothing is reported stale, never applied elsewhere.
- **Picks layer in order:** each paints over the result so far by its membership, so a
  later, more specific pick wins where they overlap (the UI sends areas, then pieces, then
  paints, then zones).
- **Membership** is fuzzy c-means (`1 / d^4` over the zone centroids), so a texel halfway
  between two garments splits evenly however far apart their colors are; the result is
  blended, never the parameters (blending hue parameters greys out edges).
- **Recolor:** set chromaticity to the target's (keeping the texel's offset from its zone
  centroid where the target is saturated enough to carry it), and scale L*+16 so the
  pick's dominant zone lands on the target lightness (`relight`): shading ratios hold, a
  pure hue change keeps lightness exactly, big lifts are softened and highlights roll off
  above L* 90. `keepLightness` leaves L* alone. Out-of-gamut colors desaturate at equal L*.
- **Tints** (the painted shadow-color map per texel, the 1x1 shadow constant and
  `g_vSolidOutlineTint` of a mostly-recolored material) keep their own lightness and turn
  to the albedo's new hue, saturation scaled by the albedo's change, by the edit's
  strength. Treating them as darker albedo copies blew Mina's shadow map out to white.
- Encodes through `replace_mip_chain` keeping alpha; YCoCg DXT5 albedos are skipped and
  reported. Vertex-color materials are reported, not changed.
- Tests: unit tests in the module; `tests/skin_recolor_live.rs` (gated on `DEADLOCK_PAK`):
  Mina's gloves turn green, her coat stays within BC noise, her shadow map follows, and an
  area pick only reaches textures painted there.

## Grimoire

- **Slot:** `pak04` is now the body-paint VPK (`electron/main/services/bodyPaints.ts`):
  per hero a trippy skin or an outfit recolor, never both (both rewrite the albedos).
  Applying one replaces the other. The bakes live in `trippyEffects.ts` and
  `skinColors.ts`; the selection set stays under the `locker:trippyskins` metadata key,
  with recolors in its `colors` list. A recolor whose picks went stale after an update is
  left out of a rebuild with a warning instead of blocking every other hero.
- **Caches** are keyed by the pak01 fingerprint (size + mtime), so an update re-zones and
  re-bakes. Zones: `userData/skin-zones/<codename>_<fingerprint>_v1/`; bakes:
  `userData/skin-colors/`.
- **IPC:** `get-skin-zones`, `apply-skin-colors`, `revert-skin-colors`,
  `get-active-skin-colors`. Local only: no network, nothing for the privacy page.
- **UI:** `src/components/locker/SkinColorsPanel.tsx` under HeroEffectsPanel's Body + Gun
  surface (Colors | Trippy), in both the Locker hero page and the Foundry workshop (which
  gained the same floating 3D viewer). Three views: Paints (palette, small ones folded),
  Pieces (per material, expandable to its zones), Areas. Each row has the original
  swatch, a color picker and reset; hovering a row paints that selection magenta on the
  model. Toggles: keep original brightness, include skin.
- **Live preview:** `src/components/locker/SkinColorsPaint.tsx` repaints each zoned body
  material in the viewer from the zone maps with the same math in JS
  (`src/lib/skinColors.ts`, hard zone membership, so seams can differ slightly from the
  bake). RGB comes from the RGB albedo PNG, alpha from the model's texture, written to a
  raw `DataTexture` so alpha-0 texels keep their color. Materials match by the glTF extras'
  `g_tColor` path, then by material name. The pose GLB has no weapon mesh.

## Next

- In-game check of a baked recolor (Mina's coat/stockings/umbrella set is a good first).
- vpkmerge release, then bump the pin in Grimoire.
- MCP tools `list_skin_zones` / `recolor_skin_zones` for the workbench agent.
- Vertex-color materials (Vindicta's legs) via `recolor_vertex_buffer` keyed by color.
- "Split by area" for a zone that holds two garments (Paradox's grey trousers and black
  boots can merge); the area map already carries what it needs.
- Recoloring on top of an installed skin mod: analysis takes `--vpk <mod> --base pak01`
  already; Grimoire bakes from vanilla today, and the slot must load above the mod.
- "Match abilities": offer `recolor-hero` with the dominant pick's hue next to Apply.
