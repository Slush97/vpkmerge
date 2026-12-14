# vpkmerge

Combine multiple Valve Pak (`.vpk`) files into one. Built for **Deadlock** modding: pre-merging several mods into one addon VPK consolidates them into a single load slot so a mod manager can resolve order and overrides up front.

Published at https://github.com/Slush97/vpkmerge (MIT).

## Layout

Rust Cargo workspace:

```
vpkmerge-core/        pure-Rust merge engine (lib, v0.6.0)
  src/lib.rs          public API: inspect / detect_conflicts / merge / split
vpkmerge-cli/         CLI binary `vpkmerge` on top of core (v0.5.0)
  sdk status|sync|rc|build  modular SDK discovery, CSDK 13 sync, compilation and VPK build
vpkmerge-mcp/         local MCP server `vpkmerge-mcp` on top of core (stdio, rmcp)
gui/
  src/                Vue 3 + Vite + Tailwind 4 frontend
  src-tauri/          Tauri v2 desktop app wrapping the same engine
workbench/            LLM agent desktop app driving vpkmerge-mcp (Tauri v2 + React 19)
  crates/core/        workbench-core: providers, agent loop, MCP + ACP clients, skills, sqlite store
  src-tauri/          Tauri shell; bundles vpkmerge-mcp as a sidecar
  src/                React frontend
morphic/              pure-Rust Source 2 decoder: .vtex_c + KV3 + .vmdl_c->.glb (lib, v0.2.0)
  src/                resource / kv3 / texture / model modules
  src/kv3/            binary KeyValues3 codec (reader v1..=5 + LZ4, writer v4 uncompressed, lossless v5 writer)
  fixtures/           committed canonical corpus (.vtex_c + .png + .meta.json; kv3/ holds .vsndevts_c)
  tests/golden.rs     diffs morphic's decode against oracle PNGs
  tests/kv3.rs        decode + uncompressed-v4 round-trip against gigawatt.vsndevts_c

tools/morphic-oracle/   dev-time C# harness that generates the goldens
  Program.cs            wraps ValveResourceFormat; subcommands: generate/extract/survey
  global.json           pins .NET SDK 10.0.x
tools/bootstrap-fixtures.sh   pulls a curated set out of local Deadlock
tools/format-counts.csv       M0 survey output (regenerate with `just survey`)
vendor/valve_pak/       valve_pak 0.1.0 (crates.io, MIT) patched in via [patch.crates-io]
Justfile                workspace task runner
```

## Public API (core)

```rust
use vpkmerge_core::{merge, MergeOptions, CollisionPolicy};

// Inspect a VPK's contents
vpkmerge_core::inspect("mod_dir.vpk")?;

// Preview path collisions without writing
vpkmerge_core::detect_conflicts(&["a_dir.vpk", "b_dir.vpk"])?;

// Merge. Default policy: LastWins.
merge(
    &["a_dir.vpk", "b_dir.vpk"],
    "combined_dir.vpk",
    &MergeOptions::default(),
)?;
```

`MergeOptions.collision_policy`:
- `LastWins` (default): later inputs override earlier ones at the path level
- `FirstWins`: first input wins
- `Error`: refuse to merge if any path appears in more than one input (CLI `--strict`)

Merge strategy: extract winners to a tempdir, then `valve_pak::from_directory` and `save`.

## CLI

`model export --include-outline-shells` opts into authored outline/jitter
geometry, with versioned `morphic_shell` primitive extras. It defaults off.
Materials retain their Source 2 parameters and mask bindings. The marker is
not a request to apply an inverted-hull pass to every shell. A consumer must
choose the material's supported draw path or hide it. See README.md.

```bash
cargo build --release -p vpkmerge-cli   # → target/release/vpkmerge

vpkmerge <output_dir.vpk> <in1_dir.vpk> <in2_dir.vpk> [more...] [flags]
```

| Flag | Meaning |
|---|---|
| `--strict` | Maps to `CollisionPolicy::Error`. Refuse to merge on any collision. |
| `-v`, `--verbose` | Print each path overridden by a later input. |
| `-h`, `--help` | Show usage. |
| `-V`, `--version` | Show version. |

Chunked inputs (`*_dir.vpk` + `*_000.vpk`, `*_001.vpk`, ...): pass only the `_dir.vpk`. Chunk files are read automatically when they sit alongside.

SDK compilation uses the modular `vpkmerge_core::sdk` crate (`config`, `inspect`,
`sync`, `preflight`, `process`, `compile`, `build`); Python builders call the same
CLI via `tools/sdk_compile.py`. Subcommands:

```bash
vpkmerge sdk status [--cohort NAME] [--json]
vpkmerge sdk sync [--cohort NAME] [--json]
vpkmerge sdk rc my_addon /absolute/sdk/content/citadel_addons/my_addon/models/probe.vmdl --json
vpkmerge sdk build SOURCE_DIR --out OUT_dir.vpk [--source REL_PATH...] [--addon NAME] [--keep-addon] [--json]
```

- `status`: read-only discovery, layout/freshness check and Proton/RC readiness.
- `sync`: refreshes an isolated CSDK 13 stage against retail (links current retail
  VPKs, prunes obsolete links and enables asset info).
- `rc` (core `sdk::compile`): compiles already-staged Linux source paths with
  `resourcecompiler.exe` via Proton.
- `build`: stages a regular-file source tree into a fresh addon, compiles selected
  (or discovered) sources and packs fresh compiled outputs into `--out`.

Named SDK cohorts live in `~/.config/vpkmerge/sdk.toml` (override path with
`--sdk-config` / `VPKMERGE_SDK_CONFIG`) using `[cohorts.<name>]` sections and an
optional top-level `default = "<name>"`, selected via `--cohort` /
`VPKMERGE_SDK_COHORT`. Precedence for every setting is CLI flags > env vars >
selected cohort / top-level `sdk.toml` > built-in defaults. Root env precedence:
`--csdk-root` (`--root`) > `CSDK_ROOT` > `CSDK_NATIVE_ROOT` > `sdk.toml` >
`/mnt/storage/csdk-native`. Native `game/bin/win64` (including CSDK 13) and legacy
`game/bin_tools/win64` layouts are recognized; legacy is `legacy_unverified`.
Panorama and soul builders share that default. Hero builders retain
`~/csdk12/Reduced_CSDK_12` until retail DMX acceptance; explicit root overrides
also support particle experiments without changing the hero default. Host RC
recompiled the preserved vanilla particle source with matching DATA/RERL payloads.
The legacy particle relabel remains until its explicit-retail wrapper migration
is verified; the decompiler labels the preserved source format `vrfunknown`.
`--proton`, `--steam-root`, `--retail-game-dir` and `--proton-prefix` override
`PROTON`, `STEAM_ROOT`, `DEADLOCK_GAME_DIR` and prefix resolution
(`RC_COMPAT_DATA_PATH` > `STEAM_COMPAT_DATA_PATH` > `sdk.toml` >
`/tmp/proton-csdk-rc`). Proton/Steam defaults are relative to the caller's home.

Native stages check `.stage-stamp` against retail build/revision and pak links;
unstamped stages fall back to copied `steam.inf`. Missing, unknown or stale native
data blocks compilation; same-build pak stat drift warns. Restaging is explicit.
`--skip-stamp-check` / `CSDK_SKIP_STAMP_CHECK=1` warns when bypassing the gate;
MCP never permits this bypass. Each run retains its log and filelist under
`game/citadel/logs`, or beside `--log` / `RC_LOG`; it never uses `console.log`.
Logs are not pruned. `--filelist` accepts Linux source paths, `--extra-arg=-flag`
is repeatable, and `--clean` / `RC_CLEAN=1` removes expected outputs first.
JSON reports include process status, summary, diagnostics and fresh compiled paths.
Exit 0 requires a successful process, zero failed assets and fresh expected output;
exit 1 reports failure, exit 2 a missing summary. Failed runs must never be packed.

## GUI

Tauri v2 desktop app: drag-and-drop file input, visual conflict resolver, reorderable mod priority, custom title bar (`decorations: false`).

GUI default is **top of the list wins** (highest priority overrides), which maps to core `FirstWins` since the list is sent top-to-bottom. This intentionally differs from the core/CLI default (`LastWins`); the GUI exposes both as "Top wins" / "Bottom wins" plus "Refuse" (strict).

```bash
cd gui
pnpm install
pnpm tauri dev   # dev
pnpm tauri build # release bundle
```

Requires: Rust toolchain, Node 18+, pnpm, and the [Linux system deps Tauri lists for your distro](https://v2.tauri.app/start/prerequisites/#linux).

Frontend stack:
- Vue 3 + Vite 8
- Tailwind 4 via `@tailwindcss/vite`
- `@tauri-apps/api` for IPC, `@tauri-apps/plugin-dialog` for the native file picker

**Visual identity is ferry's paper/sepia palette**, not Grimoire's dark-orange. Tokens copied from `/home/esoc/ferry/app/main/src/vue_lib/`. Intentional aesthetic split.

## MCP server (`vpkmerge-mcp`)

Local stdio MCP server (rmcp) that exposes the engine as intent-shaped tools for an
LLM host (the workbench app, Claude Code, Claude Desktop). Design:
[docs/mcp-server-design.md](./docs/mcp-server-design.md); usage + host config:
[vpkmerge-mcp/README.md](./vpkmerge-mcp/README.md).

```
vpkmerge-mcp/src/
  config.rs    game discovery (DEADLOCK_PAK, DEADLOCK_GAME_DIR, Steam libraryfolders.vdf) + staging dir
  heroes.rs    hero alias join: display name / roster codename / asset namespaces
  docs.rs      knowledge base: embedded guides + VPKMERGE_DOCS_DIRS, heading-split, BM25
  tools.rs     Engine: typed params/results, all tool logic, sync and transport-free
  server.rs    rmcp glue: tool names, model-facing descriptions, spawn_blocking
```

23 tools. Read-only: `sdk_status`, `game_status`, `list_heroes`, `browse_sounds`, `browse_textures`,
`inspect_mod`, `search_docs`, `read_doc`, the painting pair `list_hero_textures` and
`map_texture_regions` (see "Hero texture painting" below), and the preview trio: `preview_hero` (skinned,
textured `.glb` opening in the menu pose, in `<staging>/.previews`, newest 5 kept),
`list_hero_animations` and `preview_hero_animation` (skeleton-only `.glb` per clip,
newest 40 kept). Clips come from the model plus the loose `clips/*.vnmclip_c` beside it
(`vpkmerge_core::model::{hero_preview_clips, export_hero_preview, export_hero_clip}`);
additive clips are not listed. Build to staging: `swap_hero_sound`,
`swap_sound_clip`, `make_sound_louder`, `replace_textures`, `recolor_hero_vfx`,
`merge_mods`, `compile_assets`. SDK maintenance: `sdk_sync` refreshes a CSDK 13
stage's retail VPK links and prunes obsolete links (call `sdk_status` first).
Headless capture: `capture_ability` runs headless Deadlock in an isolated Linux
capture stage via `tools/ability_capture.py` (with optional `gray`/`dark` studio,
turntable orbit and `hotload` session reuse) and writes MP4, GIF and an optional
3x2 contact sheet under `<staging>/<new-name>/`. Install: `open_in_grimoire` launches
Grimoire (`GRIMOIRE_BIN`, PATH, or the platform install dir) with the VPK as an
argument; Grimoire's import dialog does the rest after the user confirms.

- **Staging only.** Build tools write `<VPKMERGE_STAGING_DIR>/<slug>_dir.vpk` and
  return the path. Nothing writes to `citadel/addons`; installing goes through Grimoire.
  Compilation additionally writes dedicated SDK `content/citadel_addons/mcp_*`
  and `game/citadel_addons/mcp_*` directories. `compile_assets` copies a regular-file
  source tree and compiles selected relative paths; its VPK, log and report live in
  `<staging>/<new-name>/`. After successful compilation, all regular outputs from
  the unique, initially empty game addon are packed, including generated dependencies.
  Source/destination symlinks, traversal, existing output names and raw compiler
  options are refused. Call `sdk_status`, `compile_assets`, then `inspect_mod`.
- **Tool logic lives in `tools.rs` on `Engine`**, not in `server.rs`. Add a tool by
  adding a method + param/result types there, then a thin `#[tool]` wrapper. The doc
  comments on those types are the JSON-schema descriptions the model reads.
- **Failures are tool errors, not protocol errors**, and the text says what to call
  next (unknown hero lists the roster, unknown event points at `browse_sounds`,
  missing game says which env var to set).
- **Hero names:** every tool takes a display name. `Roster::resolve` maps it to a
  hero, and `Hero::owns(key)` matches that hero against whatever key an index uses
  (`atlas` in VO, `abrams` in sound stems, `archer` in recipes, `hornet_v3` in
  textures). Asset namespaces that are neither the codename nor the display name go
  in `EXTRA_ALIASES` in `heroes.rs`.
- **`browse_sounds` covers three indexes:** per-hero gameplay
  (`build_hero_sound_index`), shared/world (`build_shared_sound_index`: every
  soundevents file outside `vo/` and the per-hero files), and voice lines. Events
  whose clips are all absent from the pak (unreleased content, ~5% of VO) are
  hidden because a swap has no donor to mint from.
- **Indexes are memoized per game build** (`BuildFingerprint`), so a Steam update
  invalidates them without a restart.
- Tests: `tests/stdio.rs` drives the real binary over JSON-RPC (runs in CI);
  `tests/live.rs` builds real mods, gated on `DEADLOCK_PAK`.
- **The workbench app bundles this binary** (`workbench/`): `workbench/scripts/sidecar.mjs`
  builds `-p vpkmerge-mcp --release` from this workspace into
  `workbench/src-tauri/binaries/vpkmerge-mcp-<triple>` (Tauri `externalBin`), and the app
  registers it as the built-in MCP server `vpkmerge`. Renaming the crate's binary
  breaks that script. `workbench/src-tauri` won't compile until the binary exists, so
  run `pnpm sidecar` in `workbench/` first (CI touches an empty placeholder instead).

## Game schema (`schema`)

`vpkmerge_core::schema::Schema` loads the per-build schema JSON that
`tools/csdk-native/schema/parse_schemas.py` writes from GameTracking's DumpSource2
headers (a directory, or `VPKMERGE_SCHEMA_DIR`). `validate` checks a decoded KV3
tree: `_class` names a known class of the declared type, every key is a field of
the class or an ancestor, values fit the field type (enums by name, value or
numeric string; particle inputs also as their bare literal: number, vector,
control point). `set(root, path, json)` edits one value under the same checks and
returns a `Change {path, old, new}` (one JSON line, a recipe step); paths select
list items by `[N]`, `[Class]` or `[Class#N]` and are reported in class form.
`describe(class)` merges inherited fields with kind, default, friendly name,
group, hide condition and enum members: the input for generated panels and MCP
tool descriptions. Types the dumps reference but never define (`CPiecewiseCurve`,
`CColorGradient`, `CParticleNamedValueRef`, `ParticleParamID_t`,
`CPulseValueFullType`) are filled in from the shipped files' KV3 layout
(`SUPPLEMENT`). CLI: `vpkmerge schema [--schema DIR] check (--vpk V --entry E |
--file F) [--json]` (exit 1 on findings) and `vpkmerge schema describe CLASS
[--json]`. Live test `tests/schema_live.rs` (gated on `DEADLOCK_PAK` and
`VPKMERGE_SCHEMA_DIR`): all 17,670 pak01 particles validate except a pinned list
of real findings (stale fields the current classes dropped, two empty-string float
inputs).

## KV3 text, decompile and recipes (`decompile`, `recipe`)

`morphic::kv3::text` writes a lossless `Node` as KV3 text and parses it back,
value flags included (`resource:"..."` is what puts a reference in RERL).
`vpkmerge decompile (--vpk P --entry E | --file F)` prints any KV3 `DATA` resource
as resourcecompiler input. All 17,670 pak01 particles round-trip; current-format
ones recompile through retail RC to byte-identical DATA and RERL, older ones come
back upgraded to the current GUID. RC keys on the header's format GUID, not its
name.

`vpkmerge_core::recipe` keeps a mod as JSON Lines of steps: `source` decompiles a
game entry into a content tree, `set` makes one schema-checked edit
(`Schema::set` on the `Value` view, written back through `morphic::kv3::node_like`
so untouched nodes keep their flags and widths) and records the value it
replaced. `replay` rebuilds the tree from a pak: a file is decompiled once, later
recipes edit on top of earlier ones, a value two recipes set goes to the later one
(`overrides`), and a recorded old value the game no longer has is reported as
`drift`, the signal that Valve changed it since. CLI: `vpkmerge recipe source
--recipe R --root DIR --vpk P --entry E [--as PATH]`, `vpkmerge recipe set
[--recipe R] --root DIR FILE PATH VALUE`, `vpkmerge recipe replay --root DIR --vpk
P RECIPE...`, and `vpkmerge recipe show --root DIR FILE` (the source as JSON, for
editors; `schema describe --json` gives the fields). Pointed at an addon's content dir while the tools engine runs, every
`set` recompiles live (`tools/csdk-native`). A `set` that adds a resource-typed
field the file lacks writes a plain string, not `resource:`.

## Outdated vdata check (`vdata-check`)

A mod that ships a game `.vdata_c` (`scripts/heroes.vdata_c`, `scripts/abilities.vdata_c`)
overrides the whole file, so anything Valve added after the mod was built is deleted
in game. `vpkmerge_core::check_vdata(mod, pak01)` decodes each `.vdata_c` the mod
ships and the game's copy as KV3 and diffs the trees. It returns one `VdataReport`
per entry: `missing` (paths the game has and the mod lacks: what the mod deletes,
shallowest first so a whole missing hero comes before its fields), `extra` (paths the
game dropped), and `changed` (leaf values that differ). Status: `outdated` (any missing
or extra), `modified` (values only), `current` (identical), `not-in-game`, `undecodable`.

Arrays count as structure too. Equal-length arrays diff by index. When lengths differ,
arrays of plain values are matched by value (Valve inserts mid-array: the 2026 hero
batch added `EHeroSpiritLifestealEffectiveness` inside every hero's
`m_vecDisplayStats`), reported as `path[=value]`; arrays of objects report the tail
as `path[i]`. `VdataChecker` checks many mods against one pak: it opens the pak only
once a mod actually ships a `.vdata_c`, and reads and decodes each game file once.

`changed` cannot separate the mod's intended edits from values Valve rebalanced since:
that needs the build the mod was made against (GameTracking-Deadlock history), which
is also what a future auto-rebase would need. So `modified` is not proof the mod is
current. Most mods with vdata only ship `panorama/image_compiler.vdata_c`, a compiler
leftover the game does not have (`not-in-game`, harmless).

CLI: `vpkmerge vdata-check --base <pak01_dir.vpk> <MOD_dir.vpk>... [--limit N] [--json]`.
With `--json`, a mod that fails to open gets an `error` field and the exit code stays 0,
so one bad file never hides the rest of a batch (Grimoire relies on this). Text mode
exits non-zero if any mod failed to open. MCP: `inspect_mod` runs the check whenever
the mod ships a `.vdata_c` (path lists cut at `limit`, `changed` as a count only).
Live test: `tests/vdata_check_live.rs`, gated on `DEADLOCK_PAK`.

## Stale model attachments (`attachments`)

A Deadlock update re-framed every attachment parented to `root_motion` (camera pivots,
`aim`, `root_aim`, `zipline`, `lean`, `far_01`, ...). On werewolf, `standing_pivot` went
from offset `[0, 94, 0]` at angles `(-90, -90, 0)` to `[0, 0, 94]` at `(0, 0, 0)`. The
skeleton's `root_motion` bind pose is unchanged; attachments on other bones are
unchanged. A hero model swap compiled before that carries the old values in every mesh
`MDAT` block and breaks the hero's camera.

`AttachmentHealer::check(mod)` (in `attachment_heal.rs`) compares each `.vmdl_c` the
mod ships with the game's model at the same path: `stale` when any attachment both
sides parent to `root_motion` is rotated more than `STALE_DEGREES` (30) from the
game's (the re-frame is 90 to 120 degrees), else `current`; `not-in-game`,
`unaffected` (the game's model has no `root_motion` attachments: props, abilities),
`undecodable`. `heal(mod, out)` copies the game's offsets and rotations onto every
shared `root_motion` attachment of each stale model with `kv3::set_reals` (in place,
MDAT rewrapped uncompressed, nothing re-encoded), then repacks through
`embed_metadata` so every other entry is untouched. It writes nothing when no model is
stale. It cannot add attachments the mod lacks, and a mod-only model with no
same-path game model is skipped. `set_reals` writes each component at the width the
mod stores it: the game's models use `FLOAT`, some community builds `DOUBLE`
(After School Mina), and a tagless `DOUBLE_ZERO`/`DOUBLE_ONE` is flipped between the
two. A tagless component that needs any other value fails the heal, naming the
attachment: giving it stored bytes is a structural edit, and main has no lossless
KV3 encoder to fall back on.

CLI: `vpkmerge attachments check --base <pak01_dir.vpk> <MOD_dir.vpk>... [--json]`
(same JSON shape and error contract as `vdata-check`) and
`vpkmerge attachments heal --base <pak01_dir.vpk> <MOD_dir.vpk> --output <OUT_dir.vpk> [--json]`.
Live test: `tests/attachment_heal_live.rs`, gated on `DEADLOCK_PAK`; set
`ATTACHMENT_HEAL_MOD` to a real stale mod to also heal it and check that only its
`root_motion` vectors changed.

## Compatibility repairs (`compatibility`)

`vpkmerge compatibility check --base <pak01_dir.vpk> [--json] <MOD_VPK>...` and
`vpkmerge compatibility heal --base <pak01_dir.vpk> --output <NEW_VPK> [--json] <MOD_VPK>`
detect and repair common post-update mod breaks (`vpkmerge_core::compatibility`):
missing ability/hero `.vdata_c` fields, missing localization tokens, equivalent
sampling skeleton layout refreshes, and absent modern model animation/sound bindings
(skipping models whose game metadata is empty). Unsupported changes are reported
and left untouched. Full contract: [docs/compatibility-repairs.md](docs/compatibility-repairs.md).

## Workshop and skin editing (`workshop`, `trippy-skin`)

`vpkmerge workshop` (`vpkmerge_core::workshop`, `vpkmerge_core::workshop_motion`)
builds small override VPKs for Grimoire's Door Stuck editors without mutating base
archives: material finishes (`finish`), translucent surface edits (`surface`),
self-illumination (`glow`), UV-projected decals (`decal`), material flipbooks
(`flipbook`), movement/mechanics VFX (`movement --kind dash|heavy-melee|parry` with
per-part colors and custom glyph PNGs), and animation motion swaps (`motions`).
`--mask PNG` scopes `trippy-skin --material`, `workshop finish`, `workshop surface`
and `workshop glow` to a UV region. See [docs/workshop.md](docs/workshop.md) and
[docs/skin-editing.md](docs/skin-editing.md).

## CI

GitHub Actions on push and PRs to `main` and `open-sdk`:

- `cargo fmt --all --check`
- `workbench` sidecar placeholder, then `cargo clippy --workspace --lib --bins --tests -- -D warnings` (workspace `[lints]` sets clippy pedantic with a few allows: `missing_errors_doc`, `missing_panics_doc`, `module_name_repetitions`)
- `cargo test --workspace --lib --bins --tests`
- Python tool unit tests (`python3 -m unittest tools.test_ability_capture tools.test_build_studios tools.test_sdk_compile`)
- Cross-OS sanity (Windows + macOS) for `core` + `cli`
- Linux release binary (`cargo zigbuild` targeting `x86_64-unknown-linux-gnu.2.35`, verified with `tools/check-glibc-floor.sh` and an Ubuntu 22.04 container smoke test)
- Vite frontend build for the GUI

## Conventions

- **Default collision policy is "last input wins".** Match the order from a mod manager's priority list.
- **Chunked VPKs are transparent.** Always pass the `_dir.vpk`; never enumerate chunks yourself.
- **No folder/glob input yet.** Positional args are individual file paths.
- **No em-dashes** in code, comments, commit messages, UI strings. Workspace-wide rule.
- **The C# CLI was retired** in favor of `vpkmerge-cli`. Don't reintroduce a .NET dependency to the shipped tool. The dev-time `tools/morphic-oracle/` C# project is exempt: it only generates committed golden artifacts that the pure-Rust tests then read. CI never runs `dotnet`.
- **morphic golden harness has three outcomes:** `pass`, `PENDING` (decoder not yet landed; visible but non-blocking), `FAIL` (regression in a working decoder; fails the build). Adding a new fixture for a not-yet-implemented format is safe; it appears as PENDING until that milestone lands.

## Known limitations

- `valve_pak::from_directory` walks the filesystem in OS-dependent order, so byte-exact output is not reproducible across runs. Same set of files, same content, different VPK hash. Fix needs an upstream patch.
- No streaming or progress callbacks yet; large merges block.
- `valve_pak` is vendored (`vendor/valve_pak`, copied from crates.io 0.1.0) with three fixes: `VPK::open` only reads the v2 MD5 section when the header declares it (>= 48 bytes). Upstream required it, so valid paks that omit it (common on GameBanana) failed to open with "failed to fill whole buffer". Regression tests: `vpkmerge-core/tests/optional_checksums.rs`. And the directory tree is read with `read_until` instead of one `read_exact` per byte (pak01 opens in ~33 ms instead of ~51). And an extension's first directory may be an empty string: some packers write a root-level file that way instead of `" "` (seen on a community hero skin), and upstream read it as the end of the extension's directory list, then failed with "Invalid UTF-8 in cstring". Regression test: `vpkmerge-core/tests/empty_root_dir.rs`. Keep any further vendored edits minimal and marked `vpkmerge patch`.

## morphic (Source 2 texture decoder)

Sibling crate, pure Rust. Targets the GUI's conflict-modal texture preview so two mods that touch the same `.vtex_c` can be compared visually without a .NET runtime. See [morphic/README.md](./morphic/README.md) for the API + milestone status. Names match VRF's `VTexFormat` (DXT1, ATI1N, BGRA8888, etc.).

Daily loop (requires [just](https://just.systems/) and .NET 10 SDK in `~/.dotnet/`):

```bash
just            # regenerate goldens via oracle, then run cargo test -p morphic
just survey     # resurvey Deadlock pak01; writes tools/format-counts.csv
just fixture materials/foo.vtex_c bc7   # add one fixture from local Deadlock
```

## Soundevents / KV3 (`.vsndevts_c`)

`morphic::kv3` is a generic binary KeyValues3 codec ported from ValveResourceFormat:
reads v1..=5 (incl. v5 two-buffer/LZ4), writes **v4 uncompressed** (no LZ4 *encoder*
needed; the engine reads either). `morphic::{decode_kv3_resource, encode_kv3_resource}`
wrap the resource envelope, preserving the format GUID and `RED2` on re-encode.

The v4 path goes through the folded `Value` tree, which drops typed-array framing,
narrow numeric tags and value flags (fine for soundevents, fatal for models: untyped
arrays load as an error model). `kv3::decode_lossless` -> `kv3::Document` keeps all of
it, and `kv3::encode_v5` writes it back as LZ4 **v5** (`src/kv3/wire.rs`).
`kv3::encode_v5_like(value, template)` / `morphic::encode_kv3_resource_like` encode an
edited `Value` borrowing each node's wire shape from the original by path, so
`Value`-based editors keep Valve's framing. Gate: `examples/kv3_v5_roundtrip.rs` over
all of pak01 (285K KV3 blocks, 252K v5): decompressed buffers and every
compressor-independent header field byte-identical to Valve's. The four v5 header
fields VRF leaves unnamed are fitted: @104 = typed nodes, @46 = arrays (u16
saturated), @112/@116 = main-buffer arrays / their slots (an empty array takes one
slot; an auxiliary-buffer array counts only at >= 32 elements). `examples/kv3_arrays.rs`
prints any entry's array framing.

`vpkmerge-core::soundevents::SoundEvents` is the soundevents-aware layer (load from
file/VPK, JSON projection, `swap_vsnd`, `set_event_field`, re-encode). Exposed as
`vpkmerge soundevents <file> [--from-vpk <vpk>] [--swap-vsnd OLD=NEW] [--set EVENT/FIELD=N] [--encode OUT] [--encode-vpk OUT_dir.vpk [--vpk-entry PATH]]`.

`--encode-vpk` re-encodes the edited file and packs it into a standalone addon VPK at its
entry path (defaults to INPUT under `--from-vpk`; `--vpk-entry` overrides, required for a
loose-file input). Built on `vpkmerge_core::pack`, which is the general primitive for
getting loose/generated files into a VPK so they can enter the merge pipeline.

Built for a Grimoire per-ability sound picker (control `volume`/`pitch`/clip choice, not
just swap the audio). Full writeup + the pending in-game verification step:
[docs/spike-vsndevts-kv3.md](./docs/spike-vsndevts-kv3.md).

`soundevents --with-format` wraps the JSON projection in `{ "format":
{ "name": ..., "guid": ... }, "data": ... }`, exposing the stored schema
without upgrading it. Unknown GUIDs have a null name. Default output stays
unchanged; the flag conflicts with `--encode` and `--encode-vpk`.
`morphic::kv3::Format::{name, guid}` and `SoundEvents::format()` expose this
metadata to library callers.

## Sound swap (drop your own audio: `soundswap`)

`vpkmerge soundswap --from-vpk <pak> --clip <ENTRY.vsnd_c> --audio <FILE.mp3>
--encode-vpk <OUT_dir.vpk> [--loop auto|on|off] [--vpk-entry PATH]` replaces one clip's
audio with a user file. It reads the clip at `--clip` from the pak as its own **donor
template** (the same reuse-an-existing-asset model as `icon`), mints a new `.vsnd_c`
around the supplied MP3 via `morphic::encode_vsnd_c`, and packs it at the clip's entry
path so it overrides in place (the soundevent keeps pointing at the same path; the bytes
there are now yours). This is the Foundry sound-swap backbone: drop audio -> mint -> addon
VPK -> install as a managed local mod.

- **Loop is auto-detected, not guessed.** `--loop auto` (default) inherits the donor
  clip's own `m_vSound.m_nLoopStart` (`-1` = one-shot, `>= 0` = looping), so a `..._loop`
  / music clip stays looping and a VO line stays one-shot; `on`/`off` force it. The loop
  *points* don't survive a different-length substitution, so a swapped loop loops the
  whole new clip (handled by the minter). Reader: `morphic::sound::vsnd_looped`.
- **MP3 input, no ffmpeg.** v1 takes an MP3; the rate / channels / duration are parsed
  from the MP3 frame headers in pure Rust (`vpkmerge_core::parse_mp3_params`), so the tool
  stays a dependency-free standalone binary. Transcoding other formats to MP3 is a caller
  concern (a later enhancement can add it).
- **Trim + loudness gain, pure Rust, no decode.** `vpkmerge_core::{trim_mp3, apply_mp3_gain}`
  (`src/mp3.rs`) edit the raw MPEG frames: `trim_mp3(bytes, start_ms, end_ms)` byte-copies
  the frames in the window (frame-snapped, ~26 ms; kept audio bit-identical), and
  `apply_mp3_gain(bytes, gain_db)` shifts every Layer III granule's `global_gain` (the
  lossless mp3gain technique, ~1.505 dB/step, CRC recomputed) so a swap can match the
  volume of the sound it replaces with no transcode. Both feed the existing mint path.
  CLI: `soundswap --trim-start <MS> --trim-end <MS> --gain-db <DB>` (apply before mint, in
  both clip and event mode). The GUI's import editor (Foundry SwapPanel) authors these:
  a Web Audio waveform with draggable in/out handles, a play-selection preview, and a
  "match volume" normalizer that measures the import's vs. the donor clip's RMS in the
  renderer and passes the resulting `gainDb` through `foundry:swapSound`. A `--gain-db`-only
  CLI normalizer (auto-measuring loudness) is deferred since it would need an MP3 decoder
  in core; the GUI does the measurement. Verified: trim 200..700 ms -> 0.522 s frame-snap,
  gain +6/-6 dB byte-identical round-trip on a live LAME clip. In-game reconfirm pending.
- Core API: `vpkmerge_core::{mint_swapped_clip, parse_mp3_params, donor_is_looped}`
  (`src/soundswap.rs`). Verified on the live pak: loop auto-detect correct, the minted MP3
  round-trips byte-identical (re-extract via `catalog voiceclip`), substitution works.
  In-game rendering inherits the proven custom-`.vsnd_c` mint path; an independent in-game
  reconfirm of a `soundswap`-built addon is still pending.

**Event mode (swap by soundevent, not by clip).** The catalog surfaces *events*
(`catalog herosounds` / `catalog voiceline`), and most hero gameplay events are
**randomizer pools** (10-35 clips), so a single `--clip` swap only replaces 1 of N.
`vpkmerge soundswap --from-vpk <pak> --event <NAME> (--hero <CODE> | --soundevents
<ENTRY>) --audio <FILE.mp3> --encode-vpk <OUT_dir.vpk> [--pool all|collapse]
[--loop auto|on|off]` joins catalog -> swap: it resolves the event's clip pool from the
`.vsndevts_c` itself and handles the whole pool. `--hero <code>` resolves to
`soundevents/hero/<code>.vsndevts_c` (gameplay); pass `--soundevents <entry>` for VO or
any other tree.
- `--pool all` (default): mint your audio into **every** clip in the pool, each
  overridden in place. The event still randomizes but every option is your sound, so it
  always plays. The `.vsndevts_c` is untouched. Robust; pool clips that live in another
  pak are left unchanged and reported (`EventSwap.skipped`), never a hard failure.
- `--pool collapse`: mint **once** and rewrite the event's `vsnd_files` to that single
  clip (no randomization). Packs the edited `.vsndevts_c` + the one clip. Smaller. With
  `--vpk-entry <PATH>` it mints at a **new** clip path and repoints the event there
  instead of overriding the first pool clip in place. This is how you swap a sound whose
  clips are **shared** between heroes (e.g. `sounds/player/melee/shared/...` swing, used
  by all 39 heroes) for **one** hero only: the event (`Seven.Melee.Swing`) lives in that
  hero's `.vsndevts_c`, so repointing it to a fresh path leaves every other hero alone.
- Core API: `vpkmerge_core::swap_event_audio(vpk, sndevts_entry, event, mp3,
  looped_override, PoolPolicy, collapse_target)` -> `EventSwap`. Verified on the
  live pak (`tests/soundswap_event_live.rs`, gated on `DEADLOCK_PAK`): replace-all mints
  every present pool clip byte-identical to the input MP3, collapse rewrites the pool to
  one clip; both via `catalog voiceclip` re-extract. Single-`--clip` mode is unchanged.
  First real swap built + installed (Grimoire local mod "Seven Vine Boom Melee",
  `sound-swaps/seven-vineboom-melee/`): collapse + custom path puts a downloaded vine-boom
  MP3 on `Seven.Melee.Swing` only; in-game reconfirm pending. One event per invocation
  (multi-event-per-hero in one addon would need chained soundevents edits, a follow-up).
- **Build 2026-09-29 removed the per-hero melee events.** The swing is now one shared
  event, `Hero.Default.Melee.Swing` in `soundevents/hero/_shared.vsndevts_c`, so a
  melee swap changes every hero and the per-hero `Seven.Melee.Swing` recipe above no
  longer applies. Collapse + custom path still isolates the 204 clips that one hero's
  event borrows from another's (e.g. `Wraith.Telekenisis.Slam` plays Lash's slam clips).
- Clip refs resolve case-insensitively (`compiled_clip_entry` lowercases): `vsnd_files`
  can say `..._groupA-001.vsnd` while the pak stores `..._groupa-001.vsnd_c`.
- One-call forms shared by the CLI and the MCP server: `swap_event_to_addon`,
  `swap_clip_to_addon`, `prepare_swap_audio`, `build_icon_addon`.

**Ability music map (which ult fits a music swap):** `examples/ult_sound_map.rs`
generates, from `scripts/heroes.vdata_c` (`ESlot_Signature_4` = ult) +
`scripts/abilities.vdata_c` (sound fields + `AbilityDuration`/`AbilityChannelTime`),
a per-hero catalog of each ultimate's swap-target **loop event** + intro/outro
bookends, tiered CHANNELED / SUSTAINED / TRANSIENT by music fit (40 ults: 21/9/10).
The loop event lives in the hero's `soundevents/hero/<code>.vsndevts_c`, so the
`SoundEvents` swap path above puts music straight onto an ult. Map + Grimoire
feature design: [docs/ability-music-mapping.md](./docs/ability-music-mapping.md)
(committed exports in `exports/ult-sound-map.{txt,json}`). `--json` for the machine
map. Extends to slots 1-3 via the other `ESlot_Signature_*` keys.

## Foundry catalog / voice-line index (`catalog`)

`vpkmerge_core::catalog` builds the Foundry sound-browse index from a Deadlock VPK:
`build_voiceline_index(vpk)` returns one `VoiceLine { event, hero, label, vsnd[],
duration, caption }` per VO sound event under `soundevents/vo/*.vsndevts_c` (against
live `citadel/pak01`: ~76K events / 56 speakers). `label` is the **searchable text**:
the event name spelled as prose (`bebop_ally_atlas_killed_in_lane_01_hero_3d` ->
`"ally atlas killed in lane"`); `event` is the verbatim swap target for the
soundevents layer; `vsnd` >1 entry == a randomizer pool. `hero` from each event's
`context_name`.

`CaptionDb` reads the compiled caption DB (`resource/localization/
citadel_generated_vo/citadel_generated_vo_<lang>.dat`, **VCCD v2**, keyed by
**CRC-32/ISO-HDLC** of the token via `caption_hash`; English+schinese in base
`citadel/pak01`, other langs in `citadel_<lang>/pak01`). **Caveat (scanned, corrected):**
Deadlock ships **no English subtitles for hero VO** (0/76K events resolve to caption
text); the ~5.7K non-empty captions are UI/store + authored NPC/story dialogue under a
separate token namespace, not joinable to swappable sound events. So `caption` is a
best-effort field, essentially always `None` for hero VO, and the descriptive name is
the search key. Exposed as `vpkmerge catalog voiceline --vpk <VPK> [--hero CODENAME]
[--search TEXT] [--limit N] [--json]` (table or machine array; logs a truncation note,
never a silent cap). Example: `examples/voiceline_index.rs`. Full design + findings:
[../grimoire/docs/foundry-tab-design.md](../grimoire/docs/foundry-tab-design.md).

Build 2026-09-29 no longer ships the compiled `.dat` in pak01 (captions are loose
`.txt` only), so `build_voiceline_index` treats a missing caption DB as empty instead
of failing (a present but malformed one still errors). Each row (`VoiceLine`, `HeroSound`, and the new `SharedSound` from
`build_shared_sound_index`) carries `source`: the `.vsndevts_c` entry that defines the
event, which is what an event swap needs. `hero` on a voice line is the event's
`context_name` with its `hero_` prefix stripped (the game now writes `hero_atlas`), so
it is the bare roster codename and `--hero atlas` matches.

## Foundry texture / icon index (`catalog texture`)

`vpkmerge_core::texture_catalog` is the visual counterpart to the voice-line
index: the browse backbone for the Texture and Item Foundry tabs.
`build_texture_index(vpk)` returns one `TextureEntry { path, category, hero,
label }` per `.vtex_c` (12,540 on live `citadel/pak01`), classified **purely from
the path** so the full index builds instantly with no byte reads.
`TextureCategory` (grounded in the live pak): `ability-icon`
(`panorama/images/hud/abilities/<hero?>/`, 232), `item-icon`
(`panorama/images/items|upgrades/mods_*|shop/`, 447), `hero-image`
(`panorama/images/heroes/`, 410), `hero-model`
(`models/heroes_staging|heroes_wip|heroes/<hero>/`, 2193 -- the skin/reskin/recolor
targets), `ability-vfx` (`materials/particle/abilities/<hero>/`, 456), and `other`
(8802). `hero` is the codename read from the path segment that encodes it; `label`
is the filename as prose (content hash + format token + hero prefix stripped:
`archer_bow_color_png_<hash>` -> `"bow color"`), the search key. `path` is the
verbatim icon-swap / recolor target.

Thumbnails decode on demand via morphic (the recolor-preview decode path):
`thumbnail_png(vtex_bytes, max_edge) -> Thumbnail { png, width, height,
source_*, format }` decodes the smallest mip whose longer edge is still >=
`max_edge` (the mip chain does the bulk of the downscale for free) then
box-filters to the exact target, so a 4K BC7 thumbnails in tens of ms.
`cache_texture_thumbnails(vpk, entries, out_dir, max_edge)` batches it to an
on-disk PNG set (filename = entry path with `/` -> `__`), returning a per-entry
`ThumbnailOutcome` (a texture that fails to decode is `Skipped`, never sinks the
batch). HDR (f16) sources are clamped to `[0,1]` as linear; the browse icons are
all LDR.

Exposed as `vpkmerge catalog texture --vpk <VPK> [--category <CAT>] [--hero
CODENAME] [--search TEXT] [--limit N] [--json] [--thumbs DIR [--thumb-size N]]`.
`--thumbs DIR` writes the PNG set + a `manifest.json` for every matching entry
(honors the filters, ignores `--limit`). Example: `examples/texture_index.rs`.
Full design: [../grimoire/docs/foundry-tab-design.md](../grimoire/docs/foundry-tab-design.md).

## Catalog on-disk cache (`catalog cache`)

`vpkmerge_core::catalog_cache` persists the built indexes so a UI does not rescan
on every launch (the voice-line scan alone touches ~76K events; cold build of both
indexes ~1.2s, warm load ~0.25s). `CatalogCache::new(dir)` then
`voicelines_cached(vpk)` / `textures_cached(vpk)` (-> `(items, was_hit)`) or the
flag-dropping `voicelines(vpk)` / `textures(vpk)` are load-or-build-and-store in one
call. Each index is one JSON file per kind (`voiceline.json`, `texture.json`),
written atomically (temp + rename) and wrapped in an envelope carrying the schema
version + the source build's [`BuildFingerprint`].

**Invalidation is by game build.** The fingerprint is the `_dir.vpk` file's byte
length + mtime: Steam rewrites that file whenever an update touches the pak (same
property the chunk-mtime update-diff tooling relies on), so the check is a single
`stat` (no VPK open) and never serves stale data after a real update. valve_pak does
not expose the V2 `tree_checksum`, so the file stat stands in; the only cost is a
needless rebuild if something bumps the mtime without changing bytes (a "verify game
files" pass). A corrupt / wrong-schema / stale-fingerprint cache is a **miss, not an
error** (the UI silently rebuilds). `CACHE_SCHEMA_VERSION` bump invalidates all
caches when the on-disk shape changes; `clear()` forces a rebuild.

Exposed as `vpkmerge catalog cache --vpk <VPK> [--dir DIR] [--clear] [--json]`:
warms both indexes, prints the fingerprint + per-index hit/miss. Example:
`examples/catalog_cache.rs`. Still open: a single combined catalog file (today it is
one-per-kind) and tying the texture-thumbnail dir to the same fingerprint.

## Hero display names (`catalog heroes`)

The catalog indexes key everything by engine **codename** (`hornet`, `vampirebat`);
a UI wants the **display name** (`Vindicta`, `Mina`). `vpkmerge_core::localization`
resolves them. The names are **not in pak01**: they live in loose Valve-KeyValues
`.txt` under `<game>/citadel/resource/localization/`. `build_hero_roster(vpk,
loc_dir, lang)` reads the codenames + availability flags from `scripts/heroes.vdata_c`
(inside the pak) and resolves each `hero_<codename>` token against
`citadel_gc_hero_names/citadel_gc_hero_names_<lang>.txt` (loose, located via
`localization_dir_for_pak`), returning `HeroInfo { codename, name, selectable,
in_development, disabled }`. On the live build (25841406, 2026-10-09) that is 41 selectable / 63
total. Current builds replaced `m_bPlayerSelectable` with `m_eHeroDevelopmentState`:
`selectable` is `EHeroDevState_Release` (PreRelease heroes such as Violet, Deadman
Danny and Nurse Harrow are not), `DebugOnly` nodes are skipped, and nodes with no
state need a positive `m_HeroID`. Legacy data still reads `m_bPlayerSelectable`. The non-obvious mappings are
correct (`atlas`->Abrams, `forge`->McGinnis,
`familiar`->Rem, `orion`->Grey Talon, `synth`->Pocket, `frank`->Victor). A missing
localization tree degrades names to the codename (still returns the roster + flags).

`parse_kv_tokens(text)` is the generic reader (depth-2 quoted-string pairs, strips
the `:hint` type marker, handles BOM / `//` comments / `\"` escapes); `hero_name_tokens`
and `load_token_file` expose it. Exposed as `vpkmerge catalog heroes --vpk <VPK>
[--loc-dir DIR] [--lang L] [--all] [--json]` (selectable only by default; `--all`
includes in-dev / disabled). Example: `examples/hero_roster.rs`. This supersedes the
hardcoded 14-hero map in `examples/ult_sound_map.rs`. **Ability / item display names**
are the remaining piece: the strings are in the same localization tree but join to
their icons only through a fuzzy filename / vdata-node mapping (a later pass); the
catalog's filename-derived `label` already reads fine for those.

## Face video (flipbook screen material)

`tools/make-face-video.sh <video> <mod_dir.vpk> <out_dir.vpk> [fps=24] [grid=32]
[maps=shop]` puts an arbitrary video onto a flipbook-screen material (the RUINER
Billy mechanism: an NxN frame atlas played back by a dynamic expression stepping
`g_vAlbedoTexcoordOffset1`, mesh UVs parked in the first cell). ffmpeg extracts
frames, `vpkmerge-core/examples/face_video.rs` tiles them into the donor sheet
(RGB only; donor alpha kept; unused cells blacked), re-encodes the mip chain in
the sheet's own format, retimes the expression to the real frame count/fps
(local-free form, compiled by `morphic::vfx_expr`), rebuilds the mod's nested
`maps/ui/*` VPKs so shop/postgame scenes match (`maps` = `shop`/`all`/`none`),
and packs one addon VPK that installs at higher priority than the base mod.
Frame budget is `grid^2` (32 -> 1024 frames = 42.7 s at 24 fps; fewer, larger
cells via smaller grids). Defaults target RUINER Billy's entries; `--sheet-entry`
/ `--vmat-entry` retarget any mod with the same contract. Verified offline
(VRF strict load + expression decompile + true-color frame dump); in-game
verification pending.

`--whole-material` is the stock-hero mode (no parked screen UVs needed): it
additionally sets `g_vAlbedoTexcoordScale1 = 1/grid` so the hero's normal UV
layout compresses into one cell per frame, i.e. each cell is a full albedo
variant and the whole skin plays the flipbook. Only clean when the material's
UVs stay inside [0,1]: check with `examples/uv_range.rs` (prints per-material
UV bounds + a FLIPBOOK-CLEAN verdict). The sheet keeps the donor albedo's size
(`replace_mip_chain` is dimension-locked), so a 4096 skin gives 8x8 = 64 frames
at 512px. Whole-material mode writes opaque alpha (the donor's albedo-alpha
mask layout is spatially wrong once cells are frames). First target: Paradox
(`chrono_v2` measured flipbook-clean; content generators
`tools/gen-time-vortex.py`, `tools/gen-matrix-rain.py`).

## Texture recolor (`.vtex_c`)

`vpkmerge_core::recolor` hue-shifts a Source 2 texture in place: `morphic::decode` the top
mip, set every pixel's hue to a target (keeping each pixel's saturation and value), then
`morphic::replace_mip_chain` re-encodes the full mip chain in the texture's own format.
Packing the result at the source entry path overrides the base texture, no `.vmat_c` edit.
Hue is **set** (absolute), not rotated, so the same hue value matches the particle recolor;
neutral pixels (saturation 0) stay neutral. **LDR (8-bit) only** (HDR f16 is refused).

API: `recolor_texture_hue(bytes, hue) -> Vec<u8>` (full re-encode), `recolor_texture_image`
(fast, no re-encode, for a live UI preview), `recolor_texture_preview_png`, `inspect_texture`,
and `read_vpk_entry(vpk, entry)`.

Exposed as `vpkmerge texture <file|entry> [--from-vpk <vpk>] --hue <DEG> [--preview <PNG>]
[--encode OUT] [--encode-vpk OUT_dir.vpk [--vpk-entry PATH]]`. Built for the Deadlock
ability-VFX recolor (ult dragon, projectile self-illum), the texture half of the particle
recolor. Full writeup: [../grimoire/docs/ability-vfx-recolor.md](../grimoire/docs/ability-vfx-recolor.md).

## Cubemap export (`.vtex_c` to `.hdr`)

`vpkmerge cubemap <file|entry> [--from-vpk <vpk>] --out-dir <DIR>` decodes a Source 2
cube texture at mip 0 and writes six Radiance `.hdr` faces (flat RGBE, no RLE) named
`px/nx/py/ny/pz/nz.hdr`, in morphic's cubemap storage order `[+X, -X, +Y, -Y, +Z, -Z]`,
which is also the order three.js `CubeTextureLoader` expects. Decode-only (nothing is
re-encoded or packed): built to ship real Deadlock IBL probes (the BC6H cube textures
under `materials/skybox/`, e.g. `sky_dl_dusk_ibl_exr_3dabb6cd.vtex_c`) to the grimoire
viewer's image-based lighting. f16 sources pass through as linear light; 8-bit sources
are treated as sRGB and linearized. Refuses non-cubemap textures (no `CUBE_TEXTURE`
flag). API: `vpkmerge_core::export_cubemap_hdr`, returning per-face mean luminance so
a caller can sanity-check orientation (`py` should be the brightest sky face).

## Viewer model and texture exports

`model export` retains 0.28.0's `--mesh-group`, `--material-group` and
`--material-override` selections alongside `--include-outline-shells`.
Rigged and posed GLBs share schema-4 `extras.morphic` material data: packed
opaque color-alpha metalness, normal-B roughness, constant AO and VTEX
reflectivity. Opacity materials keep alpha as opacity. The full contract and
prior source-channel verification are in [docs/hero-glb-material-data.md](docs/hero-glb-material-data.md).

Mesh indices use the stored draw range plus `m_nBaseVertex` exactly once.
`m_nAppliedIndexOffset` is compiler metadata, not an additional offset.

`panorama dump --mips` exports the stored LDR mip chain plus PNG paths and
metadata in a sidecar, preserving partial and NO_LOD chains. It selects face 0
and slice 0. See [docs/vtex-stored-mips.md](docs/vtex-stored-mips.md).
`cubemap --slice N` selects a cube from a cubemap array.
`morphic::decode_at` selects array and volume slices; mip byte ranges include
all stored faces and slices.

## Model vertex-color recolor (`.vmdl_c`)

The **third** VFX recolor mechanism (after particle params + texture hue): some effects
bake their color into the mesh's per-vertex `COLOR` attribute (Paige's ult horse/knight),
which a material tint can only multiply, not replace. `vpkmerge_core::recolor_model_vertex_colors`
decodes each mesh vertex buffer, sets every `COLOR` vertex's hue to a target (keeping S+V,
the **same `set_hue` as the texture/particle recolor** so one hue lands all three), and writes
it back. Positions/normals/UVs/skin weights are byte-preserved. **In-game confirmed** (Paige
ult horse/knight read purple).

Two buffer encodings, both written **without re-encoding meshopt** (a re-encode is not
byte-compatible with the engine's meshopt decoder and renders garbled):
- **Uncompressed** buffer (Deadlock hero models): the `COLOR` bytes are patched in place in
  the file: output is byte-identical except the color lane (no container rebuild).
- **Meshopt** buffer (Deadlock `models/particle/*`): decoded, color-edited, then stored
  **uncompressed** with `m_bMeshoptCompressed` flipped to false in the `CTRL` registry
  (byte-faithfully, via `morphic::kv3::set_bools`). The engine reads uncompressed natively.

`morphic` primitives: `recolor_vertex_buffer`, `read_vertex_colors`,
`OnDiskBuffer::write_colors`, `VertexTarget::has_color`, `kv3::set_bools`.

Exposed as `vpkmerge model recolor [--list] --vpk <vpk> [--base <vpk>] --hue <DEG>
--encode-vpk <OUT_dir.vpk> <ENTRY>...` (multi-model -> one addon, mirrors `texture`).

**Finding the right model is the hard part:** an ult's rendered body is referenced by its
model particle (`.vpcf_c`), not named obviously. Paige's ult body is
`models/particle/bookworm_horse_knight.vmdl_c` (from `bookworm_ultimate_model.vpcf_c`), not
the `heroes_wip/bookworm/bookworm_horse*` models. Full writeup + workflow:
[docs/handoff-vertex-color-recolor.md](docs/handoff-vertex-color-recolor.md).

## UV region masks (`model mask`)

The headless, Blender-free replacement for per-island skin masking. Blender's role
in per-part masking is purely mechanical (parse mesh -> select faces -> bake the
selection into a UV-space mask); `morphic::model::uvmask` does all three in pure
Rust off the already-decoded mesh. `segments(model, by, part)` partitions a model's
triangles into regions three ways: `island` (connected UV components, default),
`part` (one per mesh part), or `material`. `atlas_png` colors every region a
distinct hue (a picking atlas, the stand-in for Blender's viewport face-picker);
`mask_png` bakes selected region ids to a white-on-black PNG that the reskin
builders consume as a region selector in place of the AO-contrast heuristic.

UV islands are union-find over each vertex buffer's index graph: triangles sharing
a vertex index share that UV exactly, so a connected component is exactly an island
(a seam is where the exporter split a vertex). Region size is reported as true
**texel coverage** (rasterize, count unique texels), not summed UV area, because
hero UVs tile/mirror and inflate area well past 100%.

`vpkmerge model mask --vpk <VPK> [--base <VPK>] (--hero CODENAME | --entry PATH)
[--by island|part|material|bone] [--part NAME] [--list] [--atlas PNG]
[--select ID... --mask PNG] [--resolution N]`. Core API:
`model_uv_segments` / `bake_uv_atlas` / `bake_uv_mask` (+ `hero_model_entry`).

**Stitch triangles (fixed 2026-09-30):** island masks on hero bodies used to be
streaky. The cause was zero-area stitch triangles: a third of Vindicta's dress
triangles have two corners at one 3D position with UVs on opposite sides of a seam.
They never render, but in UV space they span half the sheet, and they also joined
unrelated islands. `uvmask` now skips every triangle with zero 3D area, so island
masks are clean (Vindicta's dress: 1388 islands). `--by bone` gives one region per
dominant skin bone, with bones under 1% of the UV area folded into their parent;
labels are bone names, so regions read as body areas.

### Hero texture painting (`vpkmerge_core::texture_map`, MCP)

`hero_textures(vpk, base, codename)` lists every texture the live model
(`heroes.vdata_c` `m_strModelName`) samples, per material: slot, real size, format,
`ycocg`, `uniform` (every texel one value: the 1x1 compiler constants), alpha range,
vertex-color materials, non-identity `TexCoord` params, and textures shared between
materials. `map_texture_regions(..., texture, RegionMapOptions { by, select, padding,
labels }, out_dir)` segments only the draw calls whose material samples that texture
(`morphic::model::segments_where`) and reports per region: texel coverage, bounds,
patch count, `shared` (texels another region also samples: mirrored L/R parts sit on
the same texels, e.g. Vindicta's arms are 100% shared), `uv_reuse`, mirrored share
and top skin bones. It writes `texture.png` (RGB), `texture-alpha.png` (alpha is a
data channel on material textures: the dress albedo's alpha is ~0 everywhere), an
overlay at <= 1024 px with ids drawn at each region's deepest interior texel, and a
full-size mask that grows `padding` texels into unused space only.
`build_texture_addon` / `build_texture_from_template` (icon.rs) composite a PNG
through an optional mask and keep the template's alpha (`AlphaSource::Original`);
they refuse YCoCg DXT5 (decodes, but no forward transform). MCP: `list_hero_textures`,
`map_texture_regions`, `replace_textures` (renamed from `create_icon_mod`; `alpha:
auto` = PNG alpha under `panorama/`, original elsewhere). Live test:
`hero_texture_paints_through_a_region_mask`. Image generation is not wired in: an
agent paints `texture.png` itself.

**First reskin consumer:** `vpkmerge-core/examples/reskin_chrono_stained_glass.rs`
(Paradox "Stained Glass") drives its region selection off a baked **part** mask
instead of the AO heuristic. chrono's `body` and `headbase` parts share one
material/texture (`chrono_v2`), so the part mask is the *only* way to paint the
face differently from the torso in image space (leaded jewel glass on the body,
pale clear glass on the face); it also lead-blacks the dead texels so UV-edge mip
bleed reads as came. It bakes the masks in-process via the same
`morphic::model::{segments, mask_png}` the CLI uses (`--png` previews, second
positional arg bakes the addon VPK).

### Outfit zones and per-garment recolor (`skin-zones`, `skin-recolor`)

`vpkmerge_core::skin_zones::hero_skin_zones(vpk, base, codename)` splits every albedo the
live model samples into painted color zones, with no masks: k-means on
`[0.4 L*, 50 a*/(L*+16), 50 b*/(L*+16)]` (that chromaticity is constant under shading, so
a garment and its shadows stay one zone), close clusters merged, each zone named by color
and the body area its skin bones say (`"dark red · hands"` = Mina's gloves) with a skin
flag. `palette` links one paint across textures (Bebop's red); near-neutral zones (black,
grey, white) only link on the same body area, or one pick repaints Mina's pupils with her
stockings. Saved picks key on the zone's Lab centroid, not its id, so they survive
re-zoning after an update. `vpkmerge skin-zones --hero CODENAME --vpk <VPK> [--base <VPK>]
[--json] [--out-dir DIR]` (`--out-dir` writes zone/area id maps, an RGB-only albedo and a
review sheet per texture).

`vpkmerge_core::skin_recolor::recolor_skin` bakes picks (any mix of swatch / zone /
materials / areas, all must hold; skin untouched unless named or `include_skin`) into an
addon: per texel, fuzzy membership in the selected zones, chromaticity set to the target,
L*+16 scaled so the dominant zone lands on the target (shading ratios kept), picks
layered in order. The material's painted NPR shadow map, its 1x1 shadow constant and
`g_vSolidOutlineTint` follow as tints (own lightness, new hue). `vpkmerge skin-recolor
--hero CODENAME --vpk <VPK> (--set SELECTOR=#rrggbb | --picks FILE) [--keep-lightness]
[--include-skin] [--keep-outline] (--encode-vpk OUT | --preview-dir DIR)`. Grimoire's
Body + Gun > Colors panel drives both. Live test: `tests/skin_recolor_live.rs`. Design,
behavior and next steps: [docs/skin-zones-design.md](docs/skin-zones-design.md). In-game
check pending.

## Animation clip discovery (`model clips`)

Read-only companion to `model export`'s `--pose`/`--clip`: lists the animation
clips a model carries so a caller can pick a `CLIP[@FRAME]` instead of guessing.
Built for Grimoire's dev-only pose-authoring (hero-card snapshots): the static
pose baker already works, this is the missing discovery half.

`vpkmerge model clips --vpk <VPK> (--entry PATH | --hero CODENAME) [--base <VPK>]
[--json]`. Resolution mirrors `model export` exactly (same `--hero`
auto-discovery, same `--base` fallback), so the list is precisely what `export`
would pose/animate for the same selector. A clipless mesh skin falls back to the
base-pak donor's clips at the same entry; a model that embeds none and has no
clip donor returns an **empty list, exit 0** (not an error) - the same models
`--pose --require-pose` bails on. Default output is a table; `--json` emits an
array of `{name, frameCount, fps, durationSeconds, looping, default}`. `name` is
usable verbatim as `--pose <name>` / `--clip <name>`; `frameCount` bounds
`--pose name@N`; `default: true` flags the clip a bare `--pose` would bake (first
`DEFAULT_POSE_CLIPS` candidate the model carries). Core API:
`model_clips` / `hero_model_clips` (-> `ClipSummary`). Note: `--hero <codename>`
prefers the non-`heroes_wip` body, so WIP heroes still resolve to a clip-bearing
model; pass the explicit `heroes_wip` `--entry` to inspect the clipless rig.

## Hero ability-VFX recolor (compose + prism)

`vpkmerge_core::hero_recolor` is the composition layer over the three mechanisms
above. A built-in per-hero **recipe** (`recipe_for`) pins which entries carry that
hero's ability color (particle prefixes + chromatic textures + tint materials +
vertex-color models), and one call recolors the whole set into a single addon VPK
that overrides the base in place. Pinned codenames (`pinned_hero_codenames`):
`bookworm` (Paige, full particles+textures+models), `necro` (Graves, +tint
materials), `yamato` (Yamato), `chrono` (Paradox), plus particle/texture/material
heroes `abrams`, `archer`, `artist` (Violet), `astro` (Holliday), `baba`, `bebop`, `chessmaster` (Solomon), `digger`, `doorman`,
`drifter`, `dynamo`, `familiar`, `fencer` (Apollo), `frank`, `ghost` (Lady Geist),
`haze`, `kelvin`, `nano` (Calico), `lash`, `mcginnis` (McGinnis), `magician`
(Sinclair), `nurse` (Nurse Harrow, + the vapors icon's vertex color), `pocket`, `priest`, `punkgoat`, `ratking` (Rat King), `tengu`, `unicorn` (Celeste),
`vampirebat` (Mina), `viper`, `viscous`, and `werewolf`. `deadpack` (Deadman Danny)
keeps his kit under the `airheart` dev name (`particles/{abilities,weapon_fx,heroes}/airheart/`;
`recolor_qa::ALIASES` maps it). `gigawatt` (Seven) and
`inferno` (Infernus) are particles plus extra out-of-dir prefixes (Infernus also pins
his two additive body glow layers, `inferno_headglow` and `inferno_armglow`, with
their glow textures); `hornet`,
`mirage`, `shiv`, `warden` and `wraith` are particle-only. Every recipe is gated
by `recolor-qa` (below). An unknown codename lists the pinned set.

Assets another hero, item or neutral also renders are listed in each recipe's
`shared_entries` (the generated `SHARED_ENTRIES` table; regenerate with
`recolor-qa --suggest-shared` after a game update) and are never edited in place:
`recolor_isolate` writes a hero-local copy (`{stem}_{codename}_recolor.{ext}`) and
repoints the hero's own particles and pinned materials at it through
`morphic::repoint_resource_refs` (KV3 string redirect plus the `RERL` entry). One
only game data names stays vanilla for that hero too. In-game confirmed 2026-10-11
(all 41 heroes in one test addon).

Three CLI commands share these recipes:

- `vpkmerge recolor-hero --hero <CODENAME> --vpk <VPK> [--base <VPK>] --hue <DEG>
  [--saturation <SCALE>] [--brightness <SCALE>] (--encode-vpk <OUT_dir.vpk> |
  --preview-png <PNG>)`: recolor the whole VFX set to **one** absolute hue (the same
  `set_color` as the texture/model/particle recolors, so one value lands all three).
  `--preview-png` renders the recipe's representative texture as a fast swatch
  instead of baking.
- `vpkmerge prism --hero <CODENAME> --vpk <VPK> [--base <VPK>] --encode-vpk
  <OUT_dir.vpk> [--animated]`: instead of one hue, spread each effect's existing
  color/tint scalars across a **spectrum** (gradient stops become spectral ramps,
  themed by effect type). `--animated` adds a byte-faithful timing pass on
  high-visibility effects (glow/beam/trail/arc/slash): texture scroll repointed at
  particle age, scroll multiplier boosted, gradient stops retimed, so the spectrum
  sweeps over each particle's lifetime. Without it the prism is color-only (still
  reads as moving on heroes whose gradients already loop). `--animated` off is
  byte-identical to the static prism.
- `vpkmerge rainbow-scan --vpk <VPK> [--base <VPK>] [--hero <CODENAME>...]`: scan
  the pinned recipes (or the given heroes) and print a per-hero table classifying
  how well each suits rainbow treatment (`looped` > `animated` > `strong` >
  `gradient` > `static`). Run this first to pick the best prism candidate; Celeste
  (`unicorn`) is the richest.

Same engine as the GUI's Prism tab (`build_hero_prism_vpk`). In-game confirmed:
single-hue on Paige (purple); static + animated prism on Celeste and Paige. Source
of truth: [../grimoire/docs/ability-vfx-recolor.md](../grimoire/docs/ability-vfx-recolor.md)
and [docs/handoff-vertex-color-recolor.md](docs/handoff-vertex-color-recolor.md).

### Recolor QA (`recolor-qa`)

`vpkmerge recolor-qa --vpk <pak01_dir.vpk> [--hero CODE]... [--json] [--strict | --suggest-shared]`
(`vpkmerge_core::recolor_qa::audit_heroes`) scores every pinned recipe against the
live pak. Run it after every game update and after any recipe edit.
`--suggest-shared` prints each hero's minimal `shared_entries` (below) as Rust
string literals.

- **integrity** (fail): stale pinned paths (with the same-stem successor if one
  exists), empty prefixes, entries that don't patch, outputs that don't decode.
- **violations** (fail): a particle under the prefixes that another hero, item or
  neutral can also spawn and `shared_entries` does not list (`bleed`), a listed
  pinned asset no file the bake repoints reaches (`unreachable-isolation`), a
  pinned asset another hero / neutral / generic effect also uses and the recipe
  does not list (`shared`), a data channel (normal/mask slot, or a sprite sampled as
  alpha only), the live body's solid albedo (`skin`), a UI cue
  (`preview_bad`), and **shape drift**: every texture bake path (recolor, prism,
  prism --animated, trippy-vfx) is run on each pinned texture and diffed against
  the source at mip 0. `squares` = the bake lit the black margin of a shaped
  texture (renders as a square); `alpha` = alpha moved past BC noise (BC7 trades
  alpha precision for busy RGB).
- **gaps** (warn): color carriers the recipe misses, found by walking the hero's
  particles, prop models, vdata-spawned ability models and live body model
  through RERL blocks: live hero-named particles outside the prefixes (with what
  spawns them), chromatic sprite sheets / glow material color maps, additive or
  self-illum materials with a tint constant, additive vertex-color props, and
  additive `body-glow` layers. **noops** (warn): achromatic or orphan pins.
- **limits** (info, `--json`): shared sheets / child particles that need a copy +
  repoint, `shared-candidate` (a carrier something outside the hero also renders,
  so pinning it would bleed), self-illum `body-accent` surfaces, `unreferenced`
  and `not-hero-spawned` hero-named particles, `vanilla-for-hero` (a listed
  shared particle the hero reaches only through roots the bake cannot repoint)
  and `isolated` (a listed pinned asset that is copied and repointed).
  **noops**: `isolation-unneeded` (a `shared_entries` pattern nothing foreign
  uses, or one that also covers particles only the hero spawns).
- **Liveness and ownership.** A particle is live if a vdata string, a clip/model
  RERL or a path hardcoded in `bin/win64/{client,server}.dll` reaches it (closed
  over child systems); a model if a vdata node or a live particle names it.
  Coverage only follows live particles, dead renderers never count as bleed, and
  a material is judged by what renders it, not its name.
- **Spawn graph (bleed).** Every top-level node of `scripts/*.vdata_c` is owned
  by the released heroes, `upgrade_*` items and neutrals that reach it: a hero
  owns its `hero_*` node, its `m_mapBoundAbilities` and, transitively, every node
  whose key appears as a string value in a node it owns (summoned units,
  modifiers, projectiles). Edges into `hero_*` nodes are never followed: items
  list `m_vecDisabledOnHeroes`, a blacklist that would hand them a hero's whole
  kit. A node no closure reaches is spawned by code (the entity classname is its
  key): units in `npc_units.vdata_c` and nodes whose key says neutral are the one
  hero all their hero-named assets sit under (Graves' ghouls, McGinnis' sentry,
  Holliday's bounce pad, Paradox's time wall, Rat King's rats), else neutral (a
  key that says neutral wins over the assets: jungle rats wear Rat King's model),
  and own their closures. Anything else (abilities of heroes in development,
  pickups) is nobody's. Each owner's nodes name root particles, directly or
  through the particles a named model embeds (RERL), and a released hero's body
  model and its `clips/` add theirs; closing over particle children gives what an
  owner can spawn. A particle under a hero's prefixes that anyone else can spawn
  is shared: it must not be recolored in place. The planner mirrors the bake
  (`recolor_isolate`): walked particles (prefixes plus anything matching
  `shared_entries`) and `material_entries` that are not shared are private
  referrers; a shared entry is written only as a copy (`{stem}_{codename}_recolor`)
  and only when the bake changed it or it leads through shared links to one it
  changed, repointed from a private file or another copy (only particles and
  materials are ever repointed, never models). A shared particle that carries no
  color and leads to none is not bleed. One only a vdata node, a clip or a DLL
  string names stays vanilla for the hero (`vanilla-for-hero`). `isolation` in
  `--json` lists each entry with its kind (`copy`, `vanilla`, `pinned`) and the
  referrers the bake repoints; `suggested_shared` is the minimal list, with runs
  of files collapsed to a path prefix only when nothing else lives under it. A
  pinned texture or material that something outside the hero uses (an in-prefix
  particle someone else spawns too counts) is legal when listed and reached
  through a private file or a copy.
- **Inert self-illum** (noop `inert-selfillum`): a pinned texture whose only live
  use is a `g_tSelfIllum*` slot of materials whose `g_flSelfIllumScale*` is a
  static 0 with no dynamic expression never renders. A decal that drives the
  scale through `$SELFILLUM` does render.

A deliberate exclusion goes in `recolor_qa::REVIEWED` with a reason; rows that
match nothing are reported so the table can't rot. The run also lists selectable
heroes with no recipe (`--strict` fails on those too). Live test:
`tests/recolor_qa_live.rs` (gated on `DEADLOCK_PAK`, ~2 min): zero integrity
findings roster-wide, and every hero must `pass` except those in its
`KNOWN_WARN` list (empty).

## Material shader-param styling (`.vmat_c`)

Deadlock heroes render through an NPR path built into `pbr.vfx`
(`F_USE_NPR_LIGHTING=1` on 502/605 hero materials), and the toon controls
(solid outlines, unlit) plus the specular side (sheen, glass) are all plain
per-material params. `vpkmerge_core::vmat_style` sets or inserts them
byte-faithfully and packs an addon VPK. It never re-encodes a material: the game
renders a re-encoded `.vmat_c` as a red wireframe. A tagless 0/1 float or vector
(nothing to patch in place) rides a constant dynamic expression instead, and an
int that cannot change in place fails (see `docs/skin-editing.md`).

`vpkmerge vmat --vpk <VPK> [--base <VPK>] (--hero CODENAME | --entry PATH...)
[--list] [--preset gem|glass|pbr|unlit|ink] [--tint COLOR] [--set-int NAME=V]
[--set-float NAME=V] [--set-vec NAME=X,Y,Z[,W]] [--set-expr NAME=EXPR]
[--edit-expr NAME=s/FIND/REPLACE/] [--targets all|body|weapons]
[--encode-vpk OUT_dir.vpk]`. `--list` surveys
shader/flags/texture channels **and decompiles every dynamic expression** (an
`expr NAME = SRC` line per `m_dynamicParams`/`m_dynamicTextureParams` entry).
Presets are modeled on shipped Valve materials
(gem sheen = `xmas_vindicta_dress`, glass = `viscous_body`); `pbr` turns NPR
lighting OFF for real reflections. Material paths use hero display names
(`vindicta`), not model codenames (`hornet`). Survey + probe plan:
[docs/spike-npr-toon-shading.md](docs/spike-npr-toon-shading.md); survey tool
`vpkmerge-core/examples/npr_vmat_survey.rs`.

`--set-expr` injects a **dynamic expression**: a per-frame snippet compiled by
`morphic::vfx_expr` to the engine's stack bytecode (`m_dynamicParams`), e.g.
`--set-expr 'g_vColorTint1=$ent_health<.4?float3(1,.1,.1):float3(1,1,1)'`.
Grammar: floats, `$attribute` reads (auto-registered in
`m_renderAttributesUsed`), the fixed builtin table (`sin`..`RemapValClamped`,
incl. `time()`, `lerp`, `float2/3/4`), arithmetic/comparisons, `?:`, `&&`/`||`,
swizzles, `exists()`. Verified byte-identical to Valve's compiler on shipped
blobs (incl. negative literals: Valve emits `FLOAT; NEGATE`, never a folded
negative float, so neither does morphic). `morphic::vfx_expr::decompile` is the
in-Rust inverse (no .NET needed): it reconstructs source from the bytecode,
recovering attribute names from the material's `m_renderAttributesUsed`.
Round-trips on 1027/1044 shipped pak01 expressions (`compile(decompile(b))==b`);
the 17 hold-outs use local variables / multi-statement bytecode (opcodes
`0x08`/`0x09`, outside the grammar) and are reported as `<error>` rather than
guessed. Cross-checked against `tools/morphic-oracle dynexpr decompile` (VRF).

`--edit-expr 'NAME=s<D>FIND<D>REPLACE<D>'` edits an **existing** expression in
place: decompile -> literal substring substitution -> recompile (sed-style, any
delimiter `<D>`). This now works on blob-bearing shipped materials too (not just
adding expressions): an existing dynamic expression's bytecode IS a binary blob,
and `morphic::kv3::set_blob` -> `replace_blob_v5` swaps that blob byte-faithfully
while keeping the block compressed (the engine misreads a blobbed block flipped to
raw). The replace is content-keyed on the current bytecode, so it targets the right
blob even when the material carries several expressions (`countBlocks > 1`, e.g.
`ghost2_arm.vmat_c`'s two), and the new bytecode may differ in length (the whole
blob region is re-chunked into LZ4 frames). A length change moves `unc2`, so
`replace_blob_v5` also rewrites `sizeUncTotal@48` (= `unc1+unc2`) and
`sizeCompTotal@52`; a stale `@48` loads in morphic's lenient reader but crashes
Source 2 ("Bad KV3 data"), which is exactly what the first multi-blob test mod did
in-game (2026-06-16) before the fix. `verify_v5_size_invariants` now guards both
totals at pack time so a drift fails the edit instead of the game. `--set-expr`
overriding an existing param takes the same path. The multi-blob fix is guarded
offline by `verify_v5_size_invariants`; in-game rendering of the fixed path has
not been independently re-confirmed. A tagless
scalar with no data lane rides a constant expression on blobbed materials too, so
nothing is ever re-encoded (an uncompressed re-emit renders red wireframe).
480 shipped pak01 materials use these (430 on
`pbr.vfx`); engine-supplied entity attributes (`$ent_health`, `$ent_age`,
`$ent_origin`, ... + scene-side `$camera_origin`) enumerate from `strings` over
`game/citadel/bin/win64/client.dll`. `oracle dynexpr hash|brute` reverses
attribute tokens (murmur2, seed 0x31415926, lowercased, `$` included).

## NM animation pose codec (`.vnmclip_c`)

The newer Source 2 "NM" (motion-matching) clips store animation as a quantized
`m_compressedPoseData` blob. `morphic::model` decodes and **byte-faithfully
re-encodes** it, a port of VRF `ModelAnimation2/AnimationClip`:

- `decode_nm_clip(bytes) -> NmClip`: per-bone `NmTrack`s. Each track carries the
  static `TrackSettings` (per-channel `QuantRange` + the constant rotation) plus
  a per-frame `Vec` for every *animated* rotation/translation/scale channel
  (`None` when that channel is static, its constant living in the settings).
- `encode_compressed_pose(&NmClip) -> (data, offsets)`: the exact inverse.
- `decode_pose_stream(settings, data, offsets, frames)`: re-decode helper.

Layout: the stream is a flat little-endian `u16` array; `m_compressedPoseOffsets[f]`
is frame `f`'s starting word; within a frame each track emits, in
`m_trackCompressionSettings` order, 3 words for an animated rotation (the
"smallest three" packed quaternion), 3 for a translation, 1 for a scale.
Translation/scale dequantize as `start + (u16/65535)*length`. This is distinct
from the older `.vmdl_c`-embedded `ANIM`/`AGRP` clip decoder
(`morphic::model::animation`, the glb-export path); the static menu-pose reader
(`decode_nm_pose`/`bake_nm_pose`) is the constants-only subset.

Verified pak-wide (`tests/nm_clip_local.rs`, gated on `MORPHIC_MODEL_VPK`): all
9008 animated clips re-encode with translation/scale byte-exact and rotation
within 0.0012 rad; 90.7% are byte-for-byte identical. The rest differ only by the
smallest-three quaternion's inherent largest-component tie (an equivalent
encoding of the same rotation), not a codec error. CI round-trip on committed
`morphic/fixtures/nm/*.vnmclip_c` lives in `tests/nm_clip.rs`. Recon + format
writeup: [docs/handoff-nm-loose-clip-pose.md](docs/handoff-nm-loose-clip-pose.md).

**Editing an animated clip** writes the re-encoded stream back with
`morphic::patch_kv3_resource_blob` (-> `kv3::set_blob`) / `patch_kv3_resource_sole_blob`
(-> `kv3::set_sole_blob`): for a blobbed-LZ4 v5 block (`.vnmclip_c`) it recompresses
the pose blob into LZ4 frames, rewrites the per-frame size table in buf2's tail, and
keeps the block compressed (the engine misreads a blobbed block flipped to raw; same
constraint as the vmat recolor's `reassemble_blobbed_v5`). **Multi-frame blobs are
supported** (`replace_blob_v5` chunks the blob into 16 KB LZ4 frames and grows the
frame table + `unc2`/`sizeBlockCompressed`), so long clips whose pose stream exceeds
one frame -- `reload_idle` (61f), `sleep_idle` (121f), the stand idles -- are editable
in place, not just short single-frame ones. Single-blob only (every pose stream is one
blob). CI: `sole_blob_multi_frame_round_trips`. Examples: `yamato_custom_pose.rs` (static
pose edit via `m_constantRotation` patch) and `yamato_animated_taunt.rs` (animated
"bow" layered onto rotation tracks via the codec + blob splice). **In-game
confirmed (2026-06-13):** an edited animated pose stream loads and plays in the
live engine.

**Animated GLB preview:** `morphic::model::nm_clip_to_clip(clip, nm_skel,
model_skeleton, name)` converts a decoded `NmClip` into a glTF [`Clip`] mapped onto
the mesh skeleton by bone name (animated channels use their samples, static ones
hold their constant); attach it as the model's `animations` and `to_glb` emits a
playable animated GLB. `NmClip::duration` / `fps()` set the rate. This is the
grimoire animated-hero-preview primitive and the offline way to eyeball an edited
clip before installing. Example: `examples/nm_clip_preview_glb.rs`.

**Blender animation import:** `morphic::model::gltf_import` reads a
Blender-authored `.glb` animation back onto a slot's clip, the inverse of the GLB
preview. `read_glb_animation(glb, name)` groups the glTF animation's channels into
per-bone-name TRS keyframes (on the already-present `gltf` reader crate; bones map
by joint-node name, the contract the `.glb` writer upholds by naming each joint
after its bone). `apply_animation(clip, nm_skel, anim)` time-stretches those keys
onto the slot's fixed frame grid and maps them by name; `import_glb_onto_nm_clip`
is the end-to-end `bytes -> reencode_nm_clip` (v5 in-place). It honors the in-place
limits: rotations may be edited or **added** (a static bone becomes animated),
translation/scale edited only where the slot already animates them. CI:
`tests/gltf_anim_roundtrip.rs` (writer<->reader round-trip + map-and-edit against a
fixture). End-to-end pack: `examples/nm_clip_import_glb.rs` (read clip + skeleton
from a VPK, import the glb, pack an addon at the slot path(s), optional preview GLB).
This is the engine side of the SDK-free Blender authoring loop. **In-game confirmed
(2026-06-14):** a torso swivel hand-keyed on Yamato's rig in Blender (driven via
blender-mcp), exported to glTF, imported, and packed at the reload slot played in the
live engine. Blender preserves the per-bone coordinate frame our importer reads (a
null round-trip measured 0.51 deg mean rotation diff). Helper examples:
`gen_obvious_anim_glb.rs` (synthesize an exaggerated `.glb` with no Blender) and
`anim_glb_diff.rs` (the null-round-trip per-bone angle diff tool).

**Full re-encode (v5; in-game confirmed 2026-09-29: rotation rebuild, frame-count change, added translation channels):** `reencode_nm_clip_full` now rebuilds the
clip through `encode_kv3_resource_like` (v5 with Valve's typed framing) instead of the
v4 writer whose output the engine loaded but never animated. On top of it,
`import_glb_onto_nm_clip_full` (+ `resample_clip`) adds translation/scale channels the
slot keeps static and resamples to a new frame count (same duration);
`nm_clip_import_glb --full [--frames N]` drives it, and `gen_obvious_anim_glb --bob
BONE:UNITS` synthesizes a translation test. A frame-count change on a clip with
per-frame root motion is refused. Test addons: `exports/anim-v5-tests/`
(a = full rotation-only, b = 21 -> 42 frames, c2 = neck/clavicle translation added, d =
control on an existing channel; Yamato reload slots). End-state design:
[docs/anim-authoring-pipeline.md](docs/anim-authoring-pipeline.md).

## Related

- `../grimoire/` is the mod manager that uses these VPKs. The user plans to eventually fold the GUI logic into the Grimoire desktop client; treat `gui/` as a prototype for that integration.
- `/home/esoc/ferry` is the source of the GUI's paper-themed tokens.
