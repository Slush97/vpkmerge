#!/usr/bin/env python3
"""Build both capture maps with CSDK 13 and Pillow, or pass gray or dark.

The world mesh handles collision. The curved static model only affects rendering.
A single open room needs no visibility solve. Keep lightmaps small for fast loads.
"""
import argparse
import contextlib
import fcntl
import math
import os
import re
import shutil
import signal
import struct
import subprocess
import tempfile
import uuid
import zlib
from pathlib import Path


CACHE_DIR = Path(os.getenv("XDG_CACHE_HOME") or Path.home() / ".cache") / "vpkmerge"
DEFAULT_OUT = CACHE_DIR / "deadlock-capture/studios"
SDK = Path(os.getenv("CSDK_ROOT") or Path.home() / "sdk/Reduced_CSDK_13").expanduser()
STEAM = Path(os.getenv("STEAM_ROOT", Path.home() / ".local/share/Steam")).expanduser()
PROTON = Path(os.getenv("PROTON") or STEAM / "steamapps/common/Proton - Experimental/proton").expanduser()
COMPAT_DATA_PATH = Path(
    os.getenv("RC_COMPAT_DATA_PATH")
    or os.getenv("STEAM_COMPAT_DATA_PATH")
    or CACHE_DIR / "rc-csdk13"
).expanduser().absolute()
ENV = dict(os.environ, STEAM_COMPAT_CLIENT_INSTALL_PATH=str(STEAM),
           STEAM_COMPAT_DATA_PATH=str(COMPAT_DATA_PATH), WINEDEBUG="-all")

def win(path):
    return "Z:" + str(path).replace("/", "\\")

@contextlib.contextmanager
def prefix_lock(prefix):
    prefix.mkdir(parents=True, exist_ok=True)
    path = prefix / ".vpkmerge-rc.lock"
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def run(out_dir, tool, *args):
    with prefix_lock(COMPAT_DATA_PATH):
        cmd = [PROTON, "run", win(SDK/f"game/bin/win64/{tool}.exe"), *args]
        proc = subprocess.Popen(cmd, env=ENV, cwd=out_dir, start_new_session=True)
        try:
            status = proc.wait(timeout=150)
        except subprocess.TimeoutExpired:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGTERM)
            with contextlib.suppress(subprocess.TimeoutExpired):
                proc.wait(timeout=3)
            # The launcher can exit before its compiler children.
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
            raise
        if status:
            raise subprocess.CalledProcessError(status, cmd)


def required_replace(text, old, new):
    if old not in text:
        raise RuntimeError(f"volumetric_test.vmap missing expected {old}")
    return text.replace(old, new)


def room(src, name, factor):
    # Keep Hammer's inward-facing six-sided mesh, including its solid floor.
    start = src.index('\n\t\t\t"CMapEntity"')
    end = src.index('\n\t\t]', start)
    template = src[start:src.index('\n\t\t\t},', start)+5]
    head = required_replace(src[:start], 'materials/dev/reflectivity_30.vmat', f'materials/{name}/matte.vmat')
    head = required_replace(head, 'materials/tools/toolsskybox.vmat', f'materials/{name}/matte.vmat')
    head, count = re.subn(r'"(-?)448 (-?)480 (-?)224"', r'"\g<1>1152 \g<2>1152 \g<3>384"', head)
    if not count:
        raise RuntimeError("volumetric_test.vmap missing expected room bounds")
    head = required_replace(head, '"0 96 224"', '"0 0 384"')
    entities = []
    def entity(cls, pos, **props):
        i = 100 + len(entities)
        node = re.sub(r'"elementid" "[^"]+"', lambda _: f'"elementid" "{uuid.uuid4()}"', template)
        node = re.sub(r'"nodeID" "int" "\d+"', f'"nodeID" "int" "{i}"', node)
        node = re.sub(r'"referenceID" "uint64" "[^"]+"', f'"referenceID" "uint64" "0x{i:016x}"', node)
        node = re.sub(r'"origin" "vector3" "[^"]+"', f'"origin" "vector3" "{pos}"', node)
        kv = '\n\t\t\t\t\t'.join(f'"{k}" "string" "{v}"' for k,v in dict(classname=cls, **props).items())
        updated = re.sub(r'"classname".*?(?=\n\t\t\t\t})', kv, node, flags=re.S)
        if updated == node:
            raise RuntimeError("volumetric_test.vmap missing expected classname substitution")
        entities.append(updated)
    for team, x in [(2,0),(3,320)]:
        for initial in (0,1):
            entity("info_team_spawn", f"{x} {initial*160} 4", teamnumber=team, initialspawn=initial, lanenum=0)
    entity("prop_static", "0 0 0", model=f"models/{name}/sweep.vmdl", solid=0)
    entity("hero_testing_controller", "0 0 128")
    entity("point_nav_walkable", "0 0 8")
    for pos, power, shadow in [("220 -175 295", 18500, 1), ("-190 120 225", 12500, 0), ("90 250 180", 9000, 0)]:
        entity("light_omni2", pos, enabled=1, brightness_units=1, brightness_lumens=int(power*factor),
               color="255 255 255", directlight=3, range=1800, castshadows=shadow, luminaire_size=70)
    entity("env_combined_light_probe_volume", "0 0 320", box_mins="-1152 -1152 -336",
           box_maxs="1152 1152 448", voxel_size=96, flood_fill=1, voxelize=1)
    tail = required_replace(src[end:], '"max_lightmap_resolution" "string" "0"', '"max_lightmap_resolution" "string" "512"')
    tail = required_replace(tail, '"pvstype" "string" "10"', '"pvstype" "string" "0"')
    return head + ','.join(entities) + tail

def pack_vpk_v1(entries: dict[str, bytes], out_vpk: Path):
    grouped = {}
    for entry, data in sorted(entries.items()):
        p = Path(entry)
        ext = p.suffix.lstrip(".")
        stem = p.stem
        parent = p.parent.as_posix()
        dir_str = " " if parent in ("", ".") else parent
        grouped.setdefault(ext, {}).setdefault(dir_str, []).append((stem, data))

    tree = bytearray()
    payload = bytearray()
    for ext in sorted(grouped):
        tree.extend(ext.encode() + b"\x00")
        for dir_str in sorted(grouped[ext]):
            tree.extend(dir_str.encode() + b"\x00")
            for stem, data in grouped[ext][dir_str]:
                tree.extend(stem.encode() + b"\x00")
                crc = zlib.crc32(data) & 0xFFFFFFFF
                off = len(payload)
                payload.extend(data)
                tree.extend(struct.pack("<IHHIIH", crc, 0, 0x7FFF, off, len(data), 0xFFFF))
            tree.extend(b"\x00")
        tree.extend(b"\x00")
    tree.extend(b"\x00")

    header = struct.pack("<III", 0x55AA1234, 1, len(tree))
    out_vpk.parent.mkdir(parents=True, exist_ok=True)
    out_vpk.write_bytes(header + bytes(tree) + bytes(payload))

def sweep(content, name):
    # Circular cyclorama. Leave the original world floor exposed for collision.
    folder = content/"models"/name
    folder.mkdir(parents=True)
    rows = [(620, -0.5, 0)]
    for i in range(21):
        a = math.pi*i/40
        rows.append((650+330*math.sin(a),330*(1-math.cos(a))-0.1,a))
    rows.append((980,740,math.pi/2))
    lines = ["usemtl matte", "s 1"]
    faces = []
    count = 128
    for j,(r,z,a) in enumerate(rows):
        for i in range(count):
            t = 2*math.pi*i/count
            x,y = math.cos(t),math.sin(t)
            lines.extend([f"v {r*x} {z} {-r*y}", f"vn {-math.sin(a)*x} {math.cos(a)} {math.sin(a)*y}", f"vt {i/count} {j/len(rows)}"])
            if j:
                k = (j-1)*count+1
                b,c = k+i,k+(i+1)%count
                for tri in [(b,b+count,c),(c,b+count,c+count)]:
                    faces.append("f "+" ".join(f"{v}/{v}/{v}" for v in tri))
    (folder/"sweep.obj").write_text("\n".join(lines+faces)+"\n")
    vmdl = folder/"sweep.vmdl"
    vmdl.write_text(f"""<!-- kv3 encoding:text:version{{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d}} format:modeldoc36:version{{972dada4-b828-45a4-bb93-7795cf0585da}} -->
{{
  rootNode = {{
    _class = "RootNode"
    children = [
      {{ _class = "MaterialGroupList" children = [
        {{ _class = "DefaultMaterialGroup" remaps = [
          {{ from = "matte.vmat" to = "materials/{name}/matte.vmat" }},
        ] }},
      ] }},
      {{ _class = "RenderMeshList" children = [
        {{ _class = "RenderMeshFile" name = "sweep" filename = "models/{name}/sweep.obj" import_scale = 1.0 }},
      ] }},
    ]
  }}
}}
""")
    return vmdl

def build(preset, out_dir):
    from PIL import Image

    color, factor = {"gray":("#787878",1), "dark":("#16181c",0.55)}[preset]
    name = "capture_studio_" + preset
    with tempfile.TemporaryDirectory(prefix="studio_", dir=SDK/"content/citadel_addons") as tmp:
        content = Path(tmp)
        game = SDK/"game/citadel_addons"/content.name
        game.mkdir()
        try:
            material = content/"materials"/name
            material.mkdir(parents=True)
            for tex, rgb in [("color",color), ("rough","#f8f8f8")]:
                Image.new("RGB",(32,32),rgb).save(material/f"{tex}.png")
            vmat = material/"matte.vmat"
            vmat.write_text(f'''"Layer0"
{{
    "shader" "pbr.vfx"
    "TextureColor1" "materials/{name}/color.png"
    "TextureRoughness1" "materials/{name}/rough.png"
}}
''')
            source = content/f"maps/{name}.vmap"
            source.parent.mkdir()
            text = content/"room.txt"
            run(out_dir, "dmxconvert","-i",win(SDK/"content/citadel/maps/volumetric_test.vmap"),"-o",win(text),"-oe","keyvalues2")
            source.write_text(room(text.read_text(),name,factor))
            shutil.copy(source, out_dir/source.name)
            for asset in (vmat,sweep(content,name),source):
                run(out_dir, "resourcecompiler","-game","citadel","-addon",content.name,"-nop4","-consoleapp",
                    "-danger_mode_ignore_schema_mismatches","-con_logfile",win(out_dir/"logs"/(asset.name+".log")),
                    "-f",win(asset))
            out = out_dir/"maps"
            out.mkdir(exist_ok=True)
            shutil.copy(game/f"maps/{name}.vpk",out/f"{name}.vpk")
            pack_vpk_v1({p.relative_to(game).as_posix():p.read_bytes() for base in ("materials","models") for p in (game/base/name).rglob("*_c")}, out_dir/f"studio_{preset}_dir.vpk")
        finally:
            shutil.rmtree(game)

def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", type=Path,
                        default=os.getenv("DEADLOCK_CAPTURE_STUDIOS") or DEFAULT_OUT)
    parser.add_argument("presets", nargs="*", metavar="PRESET", help="gray or dark (default both)")
    args = parser.parse_args(argv)
    if any(p not in ("gray", "dark") for p in args.presets):
        parser.error("presets must be gray or dark")
    out_dir = args.out_dir.resolve()
    (out_dir / "logs").mkdir(parents=True, exist_ok=True)
    for preset in args.presets or ["gray", "dark"]:
        build(preset, out_dir)


if __name__ == "__main__":
    main()
