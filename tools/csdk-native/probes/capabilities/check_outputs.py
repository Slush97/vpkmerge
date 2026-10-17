"""Require successful current-run reports and decoded capability assertions."""

import argparse
import json
import subprocess
from pathlib import Path

from inspect_resource import inspect

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
GAME = Path("/mnt/storage/csdk-native-wf/game/citadel_addons/s2_capabilities")
CONTENT = Path("/mnt/storage/csdk-native-wf/content/citadel_addons/s2_capabilities")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", type=Path)
    args = parser.parse_args()
    decoded = {}
    for name in ("control", "animgraph", "nmskeleton", "keep_bones", "attachment", "vanilla"):
        relative = f"particles/{name}.vpcf" if name == "vanilla" else f"models/{name}.vmdl"
        report = json.loads((args.logs / f"{Path(relative).name}.report.json").read_text())
        assert report["exit_code"] == 0 and report["summary"]["failed"] == 0, report
        output = GAME / f"{relative}_c"
        assert str(output) in report["compiled_paths"], report
        assert (CONTENT / relative).read_bytes() == (HERE / "sources" / relative).read_bytes()
        metadata = inspect(output)
        (args.logs / f"{name}.resource.json").write_text(json.dumps(metadata, indent=2) + "\n")
        fields = [("DATA", "")] if name == "vanilla" else [
            ("DATA", "m_animGraph2Refs"), ("DATA", "m_vecNmSkeletonRefs"),
            ("DATA", "m_modelSkeleton"), ("MDAT", "m_attachments"),
        ]
        values = {}
        for block, field in fields:
            command = [str(REPO / "target/debug/examples/dump_block_kv3"), str(output), block]
            if field:
                command.append(field)
            value = subprocess.check_output(command, text=True)
            assert "<absent>" not in value, (name, field, value)
            (args.logs / f"{name}.{block}.{field or 'keys'}.txt").write_text(value)
            values[field] = value
        decoded[name] = (metadata, values)

    graph = "animgraphs/animgraph2/hero/hero.vnmgraph+fencer.vnmgraph"
    skel = "models/heroes_wip/fencer/fencer.vnmskel"
    assert graph in decoded["animgraph"][0]["references"]
    assert graph in decoded["animgraph"][1]["m_animGraph2Refs"]
    assert skel in decoded["nmskeleton"][0]["references"]
    assert skel in decoded["nmskeleton"][1]["m_vecNmSkeletonRefs"]
    assert '"weaponPivot"' not in decoded["nmskeleton"][1]["m_modelSkeleton"]
    assert '"weaponPivot"' in decoded["keep_bones"][1]["m_modelSkeleton"]
    before = decoded["nmskeleton"][1]["m_attachments"]
    after = decoded["attachment"][1]["m_attachments"]
    assert "probe_attachment" in before and "probe_attachment" in after
    assert before != after, "attachment correction produced no measurable difference"
    original = inspect(HERE / "evidence/bookworm_ultimate_model.vpcf_c")
    particle = decoded["vanilla"][0]
    assert particle["version"] == original["version"] == 1
    assert particle["data_guid"] == original["data_guid"]
    assert particle["references"] == original["references"]
    source = HERE / "sources/particles/vanilla.vpcf"
    assert source.read_bytes() == (HERE / "evidence/loose.vpcf").read_bytes()
    print("PASS: compiler reports, DATA/RERL, paired bones/attachments and unchanged vanilla particle")


if __name__ == "__main__":
    main()
