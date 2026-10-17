# Stage 2 host acceptance

S2-r3 remains partial: host probe evidence arrived during final review, but actual
Python/Rust/MCP nested acceptance is still missing. The host orchestrator ran the
prepared drivers; no sandbox RC retry or broker submission was made by the reviewer.
No compiler capability is classified as unsupported from startup errors.

| Check | Available evidence | Verdict |
|---|---|---|
| SDK readiness | `evidence/sdk-status.json`: native, current, ready, no diagnostics | Pass for discovery only |
| Donor integrity | `evidence/donor-check.txt`: six hashes match | Pass |
| Capability source integrity | `evidence/source-check.txt`: seven hashes match | Pass |
| Preserved vanilla particle | `../capabilities/evidence/host-20261017-000351/`: fresh successful SDK report, retained output and morphic parse; DATA/RERL byte-identical to donor | Pass for exact unchanged decompiled source; VRF source label is vrfunknown |
| Historical host `rc.sh` smoke | `evidence/host-smoke/`: exit 0, one compiled, zero failed; retained resource envelope parses | Historical shell-wrapper evidence only |
| DMX and FGD experiments | `../dmx/evidence/host-20261017-000351/`: loader failure, zero compiled/one failed, no output or converter child; FGD warning persists | DMX failure reproduced; cause unresolved |
| NM skeleton reference | Fresh parseable host output contains requested reference in DATA/RERL; control has none | Pass for reference emission only; skeleton arrays empty |
| Graph, unused bone, attachment, cloth | Host graph class-allocation failure and compiled-skeleton load errors; cloth blocked by DMX | Unresolved; no unsupported-feature claim |
| Migrated CLI and Panorama | Host SDK CLI compiled particle/control/reference probes and reported three current failures; S2-r1 tests dotted Panorama with fake launcher | CLI probe subset passed; real Panorama and malformed packing acceptance missing |
| Explicit-retail particle wrapper | No current real nested run | Blocked |
| Rust soul generated GLB | Earlier fake-launcher packing tests; no current real nested run | Blocked |
| MCP success and malformed input | S2-r2 fake-launcher dependency and failure tests; no current real nested run | Blocked for real acceptance |

The smoke artifacts were read from the existing orchestrator job
`/mnt/storage/csdk-native-wf/.rc-queue/orch-smoke.job`. Its command invokes
`rc.sh wf_rc_test .../panorama/layout/probe.vxml`, not the migrated SDK CLI.
The retained RC log records a write at 2026-10-16 23:38:17 and the FGD warning.
The copied resource is the file present during this review, not a newly compiled
S2-r3 output. Its envelope inspection does not establish full Panorama decoding.
The worklog describes the host lock and environment contract; the smoke files
do not independently capture the lock descriptor or all four environment values.

Host results must distinguish actual entry-point execution from equivalent RC
commands. A successful equivalent RC job plus fake-launcher wrapper tests leaves
the real nested-launch gap open. Retain command/environment records, current
logs and summaries, source/output hashes and fresh outputs. Independently decode
resources and inspect each packed VPK, including generated dependencies. Real
malformed-input runs must produce no new VPK and preserve prior builds.

Keep the CSDK12 hero default and hero postprocessing gates. The legacy particle
relabel remains until its explicit-retail wrapper migration is verified; the exact
preserved vanilla source now recompiles successfully. No engine verification was
performed. Host evidence arrived in the 00:04 WORKLOG notice during final review.
The driver source records the required read-only lock and four environment values;
the logs do not independently attest the host's live lock descriptor. Actual nested
entry-point and malformed-input packing evidence is still required for full acceptance.
