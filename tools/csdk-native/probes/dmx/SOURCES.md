# Clothprobe provenance and S2-b results

Copied without modification from
`/home/esoc/csdk12/Reduced_CSDK_12/content/citadel_addons/clothprobe/models/clothprobe/`:

| File | SHA-256 |
| --- | --- |
| proxy.dmx | 786e44cea786fd609ed864e00a85a8e4757d6375e1729912d257913b8c70a812 |
| clothprobe.vmdl | b1e16966e1364610020144b646c5a093a9673bc63a0fef45465288c705535d08 |

The DMX header is `keyvalues2 1 format model 22`. VMDL lines 6 and 7 reference
the same DMX through RenderMeshFile and ClothProxyMeshFile. The historical output
is `/home/esoc/csdk12/Reduced_CSDK_12/game/citadel_addons/clothprobe/models/clothprobe/clothprobe.vmdl_c`,
SHA-256 `a2143488bb43e037841e278ad952a1adea90cc5859a3410eb2c5ec277e74a0fb`.
It was only read, never recompiled. `target/release/examples/dump_block_kv3 FILE DATA`
parsed its resource and DATA block successfully; see `evidence/historical-data.txt`.
This historical parse is not proof of a successful retail compile.

## Reproduction

From the repository root, run `tools/csdk-native/probes/dmx/run.sh LOG_DIRECTORY`.
The driver opens the existing lock read-only, holds `flock -x 9`, copies only the
probe inputs into the test addon, and runs RC through `timeout 900`. Both root
variables select `/mnt/storage/csdk-native-wf`; both prefix variables select
`/mnt/storage/proton-csdk-wf`. It records the process status, stderr, stdout and
RC_LOG, with RC_CLEAN enabled. It never launches a Windows utility directly.

The two recorded attempts used the driver's RC command and environment:

| Attempt | Additional environment | Outcome |
| --- | --- | --- |
| baseline | none | No RC_LOG, summary or fresh output; interrupted own exec session, status 130 |
| restaged | `RC_EXTRA='-noassert -threads 2' PROTON_USE_WINED3D=1 LIBGL_ALWAYS_SOFTWARE=1` | Same startup failure; interrupted own exec session, status 130 |

Both used `WINEDEBUG=+process,+loaddll,err+module,fixme-all`. Full traces are
`evidence/baseline.stderr` and `evidence/restaged.stderr`. After loading retail
resourcecompiler.dll, Wine reports virtual-memory allocation failures for sizes
`80000000` through `00100000` (hex). There are also GLX/Vulkan initialization
errors. No converter child appears in either trace. These are startup failures,
not evidence of a DMX parser failure. The software-rendering override did not
resolve them. No foreign Wine process was stopped.

Both restages succeeded with this command, holding the same read-only lock fd:

```sh
(
  flock -x 9
  timeout 900 env PROFILE=retail \
    CSDK_ROOT=/mnt/storage/csdk-native-wf \
    CSDK_NATIVE_ROOT=/mnt/storage/csdk-native-wf \
    RC_COMPAT_DATA_PATH=/mnt/storage/proton-csdk-wf \
    STEAM_COMPAT_DATA_PATH=/mnt/storage/proton-csdk-wf \
    CSDK_TOOLS_CACHE=/tmp/s2b-csdk-cache tools/csdk-native/stage.sh
) 9</mnt/storage/.csdk-wf-rc.lock
```

The first rebuilt four shader packs in `/tmp`; the repeat reused them. Logs:
`evidence/restage.log`, `evidence/restage-repeat.log`.

## Static findings and remaining tests

`python3 tools/csdk-native/probes/dmx/inspect_static.py` reproduces `evidence/static.json`
using objdump, without executing Windows programs. Raw converter PE reports are
retained as gzip files. `check_imports.sh -v dmxconvert.exe modeldoc_utils.dll`
also reports no missing retail imports (`evidence/imports.txt`).

* CS2 dmxconvert.exe imports tier0.dll (265 symbols), KERNEL32.dll and USER32.dll.
  Its delay-import directory is zero. All 265 tier0 imports exist in retail.
  Retail has no dmxconvert.exe; the staged converter is the CS2 donor.
* CSDK12 dmxconvert.exe has the same three import DLLs and no delay imports, but
  six tier0 imports are missing from retail: CThreadMutex constructor/destructor,
  Lock, TryLock, Plat_SetGameDirectories and g_bUpdateStringTokenDatabase. A blind
  converter replacement would introduce import incompatibility.
* Staged modeldoc_utils.dll imports libfbxsdk_2020_3_1.dll and tier0.dll; all named
  imports resolve in the stage. Converter and modeldoc_utils both contain
  CDataModel/DMX serializer strings, consistent with an embedded implementation.
  No separate datamodel DLL is named by their import tables. This does not rule
  out dynamic-load or ABI problems.
* `evidence/modeldoc-strings.txt` records the constructed command prefix
  `dmxconvert -allowdebug -i "`, temporary DMX name patterns, and start/output-file
  failure messages. `evidence/converter-strings.txt` records the VMOD/-game
  requirement and missing-interface diagnostic. Child startup, inherited search
  paths and complete runtime argv remain unobserved because RC never reached them.
* Staged assettypes_common.txt already declares dmx_asset with m_Ext `dmx`, as
  does CSDK12. No missing DMX asset registration was demonstrated. Config changes
  were not applied speculatively; an asset-config A/B compile remains pending.
* CRenderMesh offset mismatches are documented in the earlier successful
  `game/citadel/logs/rc_20261016-230653_1031470.log` (lines 19-47), alongside a
  two-asset successful summary. This does not establish whether they cause DMX
  failure. A schema-isolation compile remains pending. Retail resourcecompiler.dll
  remains the original symlink and its hash is unchanged.
* Staged citadel/gameinfo.gi names models_gamedata.fgd; core/gameinfo.gi names
  models_base.fgd. models_gamedata.fgd includes models_base.fgd and
  models_base_breakables.fgd, both present under staged game/core. Earlier
  successful RC logs still report the FGD warning. Addon MOD lookup and include
  resolution remain separate hypotheses; neither has been tested dynamically in
  this run. No FGD lookup change or new Rust-runner requirement is justified yet.

## Landed fix and validation

stage.sh fingerprints the directory VPK plus `_000` only when the chunk exists.
`python3 tools/csdk-native/probes/dmx/check_setup.py` executes that exact shell
fragment on synthetic absent/present/changed/removed chunks and verifies tool
config patch idempotence on copies. All passed (`evidence/setup-checks.txt`).

`bash -n` and `UV_TOOL_DIR=/tmp/s2b-uv-tools uvx --from shellcheck-py shellcheck -S warning`
passed on stage.sh, rc.sh and run.sh. `UV_TOOL_DIR=/tmp/s2b-uv-tools uvx ruff check`
and `python3 -m py_compile` passed on both probe Python scripts. rc.sh was not
changed, preserving its Stage 1 arguments, overrides, logging and exit contract.
`sha256sum -c evidence/donors.sha256` passed for both source inputs, the historical
output, retail compiler and CS2 converter/modeldoc DLLs.

Verdict: partial. No fresh retail vmdl_c, no DMX success claim, no hero-default
change. Restore RC startup in the permitted execution environment, then rerun
the independent asset-config, dependency, schema and FGD lookup experiments.
Independent FBX/OBJ/particle probes should not depend on a DMX fix, but this
session's pre-log RC startup failure may affect them too.

## Host evidence reviewed in the final pass

The host orchestrator ran this driver at 2026-10-17 00:03:51. Evidence is in
`evidence/host-20261017-000351/`. RC reached asset diagnostics, exited 1 with
zero compiled and one failed, and emitted no clothprobe.vmdl_c. Both RenderMeshFile
and ClothProxyMeshFile report `LoadDMXModel(...): Couldn't load DMX file`.
No dmxconvert child appears in the retained process trace. This rules out a
converter child startup failure in this run, but does not isolate the loader,
schema or FGD cause. The FGD warning remains. Keep the CSDK12 hero default and
cloth verdict blocked. The earlier sandbox startup results remain historical.
