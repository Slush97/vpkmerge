"""Generate paired ModelDoc probes using an independent triangle OBJ."""

from pathlib import Path

HERE = Path(__file__).resolve().parent
HEADER = "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} format:modeldoc36:version{972dada4-b828-45a4-bb93-7795cf0585da} -->\n"
BASE = """
{ _class = "RenderMeshList" children = [
    { _class = "RenderMeshFile" name = "triangle" filename = "models/triangle.obj" }
] },
{ _class = "Skeleton" children = [
    { _class = "Bone" name = "root_motion" origin = [ 0, 0, 0 ]
      angles = [ 0, 0, 90 ] do_not_discard = false children = [
        { _class = "Bone" name = "weaponPivot" origin = [ 0, 0, 4 ]
          angles = [ 0, 0, 0 ] do_not_discard = false }
    ] }
] },
{ _class = "AttachmentList" children = [
    { _class = "Attachment" name = "probe_attachment" parent_bone = "root_motion"
      relative_origin = [ 2, 3, 5 ] relative_angles = [ 20, 30, 40 ]
      ignore_rotation = false weight = 1.0 }
] },
"""


def skeleton(keep: bool, correct: bool) -> str:
    return f"""{{ _class = "NmSkeletonList" children = [
    {{ _class = "NmSkeletonReference"
      filename = "models/heroes_wip/fencer/fencer.vnmskel"
      do_not_discard_skeleton_bones = {str(keep).lower()}
      attachment_correction = {str(correct).lower()} }}
] }}
"""


def main() -> None:
    directory = HERE / "sources/models"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "triangle.obj").write_text(
        "o triangle\nv 0 0 0\nv 4 0 0\nv 0 4 0\n"
        "vt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nf 1/1/1 2/2/1 3/3/1\n"
    )
    probes = {
        "control": "",
        "animgraph": """
{ _class = "AnimGraph2List" children = [
    { _class = "AnimGraph2Reference" name = "probe"
      filename = "animgraphs/animgraph2/hero/hero.vnmgraph+fencer.vnmgraph" }
] }
""",
        "nmskeleton": skeleton(False, False),
        "keep_bones": skeleton(True, False),
        "attachment": skeleton(False, True),
    }
    for name, feature in probes.items():
        (directory / f"{name}.vmdl").write_text(
            HEADER + '{ rootNode = { _class = "RootNode" children = [\n'
            + BASE + feature + "\n] } }\n"
        )


if __name__ == "__main__":
    main()
