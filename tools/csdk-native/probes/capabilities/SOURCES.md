# Retail capability probes

Run from the repository root:

```sh
python3 tools/csdk-native/probes/capabilities/generate_models.py
cargo build -p morphic --example dump_block_kv3
bash tools/csdk-native/probes/capabilities/run.sh
```

The driver uses the SDK CLI, the read-only-opened shared flock, timeout 900,
the -wf root and both -wf prefix variables. `--clean` removes only each
selected probe's expected compiled output. Logs and reports are retained per
probe. Full successful runs invoke `check_outputs.py`; failed compilation
cannot pass on an old output. Nothing launches the engine.

The model sources are generated locally. `triangle.obj` has no skinning.
`weaponPivot` is an otherwise unused bone named in the retail Fencer NM
skeleton. `root_motion` has a nonidentity rotation and a nonidentity attachment.
Compare `control` with `animgraph` and `nmskeleton`; compare `nmskeleton` with
`keep_bones` and `attachment`. These fixture semantics still need compiler
validation. Missing bones required by the retail skeleton or an unrecognized
node schema are fixture failures, not proof a feature is unsupported.

Retail build 6793 donors came from
`/mnt/storage/csdk-native-wf/game/citadel/pak01_dir.vpk`:

- `models/heroes_wip/fencer/fencer.vmdl_c`: SHA256
  `ad77148e3c53b61f134644a0cd58ac7228f9e7c79745a2c67acd146886d7ce9c`.
  Morphic decoded DATA references to
  `animgraphs/animgraph2/hero/hero.vnmgraph+fencer.vnmgraph` and
  `models/heroes_wip/fencer/fencer.vnmskel`. VRF's model DATA decode fails on
  KVType 26; the retained morphic dumps provide the reference evidence.
- `models/heroes_wip/fencer/fencer.vnmskel_c`: decoded with oracle `kv3-dump`
  into `evidence/retail-skeleton.json`, including root_motion and weaponPivot.
- `particles/abilities/bookworm/bookworm_ultimate_model.vpcf_c`: SHA256
  `95b8d7652d36bfe14bd8521e295284f0c4dc90669ab3dc04f6cf024cc0a3eb8f`.
  Oracle `decompile --vpk PAK --entry ENTRY --out FILE` and
  `decompile --file FILE --out FILE` produced identical source bytes.
  VRF labels the format `vrfunknown`, with original DATA GUID
  `dd571be4-586e-4f41-8b2d-5bbc969e1c53`. No relabel was applied.
  Its resource-envelope version is 1, distinct from source format revision 66.
  The exact source-revision label is not independently established by this
  older VRF package. DATA parses in morphic and RERL references
  `models/particle/bookworm_horse_knight.vmdl`.

Full source hashes are in `evidence/sources.sha256` (paths relative to repo).
Sources and original donor decode are not compiler acceptance evidence.

Initial direct particle and control attempts, followed by diagnostic attempts,
were interrupted in their own exec sessions after producing no RC log, summary
or fresh output. Empty report files are incomplete reports, not JSON success.
`particle/steam-1422450.log` and `model-diagnostic/steam-1422450.log` retain Wine
startup diagnostics. Allocation errors alone are not a root-cause diagnosis:
the later orchestrator note reports these also occur on successful host runs.
No FGD or asset diagnostics were reached. All capability verdicts remain
blocked; cloth remains conditional on S2-b proving retail DMX compilation.
No engine verification was performed.

## Host evidence reviewed in the final pass

The host orchestrator ran the unchanged driver at 2026-10-17 00:03:51.
Logs/reports are in `evidence/host-20261017-000351/`; `reviewed/` retains the
three successful outputs, resource inspections and morphic DATA/MDAT decodes.
`reviewed.sha256` records their hashes; `review-assertions.txt` records comparisons.

| Probe | Reviewed verdict |
|---|---|
| Preserved vanilla particle | Pass for this exact source: process 0, one compiled, zero failed, fresh output. Source/header unchanged; emitted DATA and RERL payloads byte-identical to the donor, envelope version 1 and original GUID retained. VRF's source label remains vrfunknown, not an independently identified literal vpcf66 header. |
| OBJ control | Fresh parseable model; default.vmat warning remains. |
| NmSkeletonList/Reference | Pass for reference emission: DATA m_vecNmSkeletonRefs and RERL contain the requested path, absent in the control. Both skeleton arrays are empty; loaded-skeleton behavior is unproved. |
| AnimGraph2Reference | Failed class allocation at rootNode.children[3].children[0]; generic KV3 syntax failure is not established. Registration/schema/fixture cause unresolved. |
| Unused bone and attachment correction | Failed compiled-skeleton load. The log does not independently prove the pak path is absent; dependency/format/fixture cause unresolved. |
| Cloth/FeModel | Blocked by the host DMX loader failure. |

The FGD warning persists on successful and failed runs. No engine behavior or
actual Python/Rust/MCP nested launch is established by these SDK CLI probe runs.
The legacy relabel stays until a separately verified explicit-retail wrapper
migration; hero defaults and postprocessing stay unchanged.
