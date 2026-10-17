# vpkmerge-mcp

An MCP server that lets an AI client build Deadlock mods with the vpkmerge engine. It runs on your machine, reads your own Deadlock install, and writes every mod it builds to a staging folder. SDK compilation also writes dedicated stage addon directories; it never installs into retail `citadel/addons`.

You ask for "make Wraith's gun sound like this mp3" or "recolor Paige's ult purple", the model looks up the real event or texture names, builds an addon VPK, and tells you where it put it. Installing it is still your move.

## Run it

```bash
cargo build --release -p vpkmerge-mcp   # target/release/vpkmerge-mcp
```

Point any MCP host at the binary. It speaks stdio.

```json
{
  "mcpServers": {
    "vpkmerge": {
      "command": "/path/to/vpkmerge/target/release/vpkmerge-mcp",
      "env": {
        "VPKMERGE_DOCS_DIRS": "/path/to/vpkmerge/docs:/path/to/deadlock-modding-knowledge-base/guides"
      }
    }
  }
}
```

For Claude Code: `claude mcp add vpkmerge /path/to/vpkmerge/target/release/vpkmerge-mcp`.

The Workbench app needs none of this. It ships the binary as a Tauri sidecar and registers it as the built-in server `vpkmerge`. In the workbench repo, `pnpm sidecar` builds it from this checkout (`../vpkmerge`, or `VPKMERGE_DIR`), and `pnpm tauri dev` / `pnpm tauri build` run that for you. To pass it env vars from the app, add `"vpkmerge": { "env": { ... } }` to the app's `mcp.json`.

It finds Deadlock by itself by reading Steam's `libraryfolders.vdf`, so extra library drives work. If it can't, set one of these.

| Env | What |
|---|---|
| `DEADLOCK_GAME_DIR` | The Deadlock install folder (the one with `game/citadel/pak01_dir.vpk` in it). |
| `DEADLOCK_PAK` | Or the `pak01_dir.vpk` itself. |
| `VPKMERGE_STAGING_DIR` | Where built mods go. Default `~/.local/share/vpkmerge/staging`. |
| `VPKMERGE_DOCS_DIRS` | Extra markdown folders for the docs tools, separated like `PATH`. |
| `CSDK_ROOT`, `CSDK_NATIVE_ROOT` | SDK root, in that priority order; default `/mnt/storage/csdk-native`. |
| `PROTON`, `STEAM_ROOT` | Proton executable and Steam root; defaults under `~/.local/share/Steam`. |
| `RC_COMPAT_DATA_PATH`, `STEAM_COMPAT_DATA_PATH` | Compiler prefix, in that priority order; default `/tmp/proton-csdk-rc`. |

SDK configuration belongs in the server environment. Native `game/bin/win64`
and legacy `game/bin_tools/win64` layouts are recognized; legacy is reported as
unverified. Native freshness is checked against retail. MCP ignores stamp bypass
configuration and requires a current stage. `DEADLOCK_GAME_DIR` also supplies the
retail freshness reference; the shared SDK normalizes install/game/citadel paths.

## Tools

21 tools in total. Look things up (read-only):

- `game_status`: was the game found, where is staging, which `pakNN` addon slots are taken, which is free.
- `sdk_status`: resolved SDK root, layout, profile, stamp, freshness, compiler and Proton readiness. Requires no game pak and creates nothing.
- `list_heroes`: display name to codename, and who `recolor_hero_vfx` supports.
- `browse_sounds`: search hero sounds, shared sounds (melee, parry, items, UI) and voice lines. Gives the exact event name.
- `browse_textures`: search icons, hero cards, skin and effect textures. Gives the exact entry path, optionally PNG thumbnails.
- `list_hero_textures`: every texture the hero's in-game body model samples, per material: slot, size, format, alpha range, uniform placeholders (1x1 constants), vertex-color materials, textures shared between materials, and what each pbr.vfx slot's channels hold.
- `map_texture_regions`: split one of those textures into regions by bone (body areas), UV island or mesh part. Returns the largest regions with coverage, texel bounds, patch count, skin bones, and how much of each is shared with another region (mirrored left/right halves). Writes `texture.png` (RGB), `texture-alpha.png` when alpha is not opaque, and an overlay with region ids drawn on; `select` bakes a full-size white-on-black mask. Files land in `<staging>/textures/<codename>/<texture>/`.
- `inspect_mod`: what is in a VPK, what it collides with, and whether each `.vdata_c` it ships is outdated versus the game.
- `preview_hero`: the hero as a `.glb` with a mod VPK applied, opening in the menu pose, for the host app to show.
- `list_hero_animations` / `preview_hero_animation`: the hero's in-game animations (idles, movement, abilities, emotes), each exported as a small skeleton-only `.glb` to play on the preview.
- `search_docs` / `read_doc`: the modding knowledge base.

Build to staging:

- `swap_hero_sound`: replace a whole sound event with an MP3. Handles randomizer pools, and `heroOnly` for clips other heroes also play.
- `swap_sound_clip`: replace one clip.
- `make_sound_louder`: shift an MP3 by N dB without re-encoding.
- `replace_textures`: replace textures with PNGs, optionally only inside a mask. Material textures keep their original alpha (a data channel there) unless told otherwise; UI art under `panorama/` takes the PNG's.
- `recolor_hero_vfx`: one hue or a rainbow across a hero's ability effects.
- `merge_mods`: several VPKs into one.
- `compile_assets`: copy a source tree into a new SDK addon, compile selected sources and pack fresh successful outputs into staging.

For compilation, call `sdk_status({})`, then:

```json
{"sourceTree":"/absolute/path/to/probes","sources":["panorama/layout/probe.vxml"],"name":"probe-build-001"}
```

These are `compile_assets` arguments. The name must be unused. All regular files
in `sourceTree` are copied as dependencies into fresh `mcp_*` addon directories
under SDK `content/citadel_addons` and `game/citadel_addons`. Symlinks, traversal,
special files, retail destinations and arbitrary compiler options are refused.
The VPK is `<staging>/<name>/assets_dir.vpk`; logs, filelists and `report.json`
stay beside it. Success returns entries, counts, report/log paths and an
`inspect_mod` next call. After successful compilation, all regular outputs from the
unique, initially empty game addon are packed, including compiler-generated dependencies.
Symlinks and paths escaping that addon are rejected. Failures retain
this run's diagnostics and never pack stale output or overwrite an existing build.

Temporary fake-launcher tests verify this workflow and its packed inventory.
Real RC integration of the migrated MCP path remains pending. Host SDK CLI runs
compiled the preserved vanilla particle and OBJ control, but MCP's actual nested
execution has not run. SDK readiness is not execution proof.
Equivalent host RC commands do not prove MCP's nested launch or packaging with
real compiler outputs. See the [host acceptance record](../tools/csdk-native/probes/integration/RESULTS.md).

Install:

- `open_in_grimoire`: opens the Grimoire mod manager's import dialog with a staged VPK. The user confirms there. Finds Grimoire through `GRIMOIRE_BIN`, then `PATH`, then the default install location.

Heroes go by display name everywhere ("Grey Talon" works, you never type `orion` or `archer`). Audio in is MP3, images are PNG.

## The knowledge base

The nine guides in `docs/deadlock-modding/` and the two harness skills are compiled into the binary, so the docs tools work with no setup. `VPKMERGE_DOCS_DIRS` adds folders from disk on top. Docs are split at headings and ranked with BM25, and the built-in guides outrank the extra folders because those tend to be working notes.

## Not here yet

- No `install_mod`. The model hands you the staged path and the next free slot.
- No automatic volume matching. `make_sound_louder` takes a dB number.
- Stdio only.

## Tests

```bash
cargo test -p vpkmerge-mcp
DEADLOCK_PAK=/path/to/citadel/pak01_dir.vpk cargo test --release -p vpkmerge-mcp --test live
```

The first runs anywhere, including a real stdio handshake against the binary. The second builds real mods from your install into a temp folder.
