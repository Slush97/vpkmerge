#!/usr/bin/env python3
"""Particle stress benchmark on the current-build stage.

  particle_bench.py build [--counts 0,16,64,256,1024]
  particle_bench.py run   [--counts ...] [--warmup S] [--seconds S] [--runs N]
                          [--size WxH] [--attach] [--keep-engine] [--out FILE.json]

build: write one Hammer map per tier (CSDK 12's volumetric_test box room, saved as
keyvalues2 text, plus a grid of info_particle_system emitters cycling through the
looping effects Valve places in dl_midtown), compile them with rc.sh (log in
game/citadel/logs/particle_bench_<time>.log) and copy the map VPKs into
game/citadel/maps.

run: start the tools engine in a headless gamescope (or --attach to one already
running), then per tier load the map, park the spectator camera, let the emitters
reach steady state and measure windows with the engine's stats service:
stats_print (frame time, its spread, FPS, per-event CPU and per-pass GPU times;
each call clears the history) and stats_print_gpu (GPU frame time CSV). Their
output only reaches VConsole, so everything goes over one VConsole connection,
on port VCON_PORT (default 29000; tools.sh passes it to an engine it launches).
"""

import argparse
import json
import math
import os
import random
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

STAGE = Path(os.environ.get("CSDK_NATIVE_ROOT", "/mnt/storage/csdk-native"))
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import vconsole

ADDON = "particle_bench"
CONTENT = STAGE / "content/citadel_addons" / ADDON
TEMPLATE = CONTENT / "template/volumetric_test.vmap"
LOG = STAGE / "game/citadel/console.log"
VCON_PORT = int(os.environ.get("VCON_PORT", "29000"))

EFFECTS = [
    "particles/environment/plaza_fog_01_.vpcf",
    "particles/environment/street_steam_02.vpcf",
    "particles/environment/industrial_smoke_stack_thin.vpcf",
    "particles/environment/candle_flame.vpcf",
    "particles/endgame/endgame_amber_barrel_fire.vpcf",
    "particles/hideout/hideout_fireplace_fire_noshadows.vpcf",
    "particles/environmental/campus_fireflies_01.vpcf",
    "particles/environmental/street_light_glow_01.vpcf",
    "particles/environment/fan_wind.vpcf",
    "particles/environmental/storm_glow_01.vpcf",
]

# Floor area the emitters cover, inside the template room (x -448..448,
# y -384..576, z 0..448), and the camera that looks down it from the near wall.
GRID_X = (-400.0, 400.0)
GRID_Y = (-200.0, 540.0)
GRID_Z = 16.0
CAMERA = "0 -380 170 18 90"  # spec_goto x y z pitch yaw

STAT = re.compile(r"^(.+?)\s*:\s+([\d.]+) ms \(\+/-\s*([\d.]+)\) ms(?: \(([\d.]+) ave fps\))?")

ENTITY = """\
"CMapEntity"
{{
    "id" "elementid" "{id}"
    "nodeID" "int" "{node}"
    "referenceID" "uint64" "0x{ref:016x}"
    "children" "element_array" [ ]
    "variableTargetKeys" "string_array" [ ]
    "variableNames" "string_array" [ ]
    "relayPlugData" "DmePlugList"
    {{
        "id" "elementid" "{plug_id}"
        "names" "string_array" [ ]
        "dataTypes" "int_array" [ ]
        "plugTypes" "int_array" [ ]
        "descriptions" "string_array" [ ]
    }}
    "connectionsData" "element_array" [ ]
    "entity_properties" "EditGameClassProps"
    {{
        "id" "elementid" "{props_id}"
        "classname" "string" "info_particle_system"
        "vscripts" "string" ""
        "targetname" "string" "pb_emitter"
        "effect_name" "string" "{effect}"
        "start_active" "string" "1"
    }}
    "hitNormal" "vector3" "0 0 1"
    "isProceduralEntity" "bool" "0"
    "origin" "vector3" "{x:g} {y:g} {z:g}"
    "angles" "qangle" "0 0 0"
    "scales" "vector3" "1 1 1"
    "transformLocked" "bool" "0"
    "force_hidden" "bool" "0"
    "editorOnly" "bool" "0"
}}"""


def map_name(count: int) -> str:
    return f"{ADDON}_{count}"


def grid(count: int) -> list[tuple[float, float]]:
    if count == 0:
        return []
    w = GRID_X[1] - GRID_X[0]
    h = GRID_Y[1] - GRID_Y[0]
    cols = max(1, round(math.sqrt(count * w / h)))
    rows = math.ceil(count / cols)
    pts = []
    for i in range(count):
        r, c = divmod(i, cols)
        x = GRID_X[0] + w * (c + 0.5) / cols
        y = GRID_Y[0] + h * (r + 0.5) / rows
        pts.append((round(x, 2), round(y, 2)))
    return pts


def build_vmap(template: str, count: int) -> str:
    world = re.search(r'"world" "CMapWorld"\s*\{[^{]*?"children" "element_array"\s*\n\s*\[\n', template)
    if not world:
        sys.exit(f"{TEMPLATE}: no CMapWorld children array")
    node = max(int(n) for n in re.findall(r'"nodeID" "int" "(\d+)"', template))
    rng = random.Random(count)
    blocks = []
    for i, (x, y) in enumerate(grid(count)):
        node += 1
        blocks.append(ENTITY.format(
            id=uuid.UUID(int=rng.getrandbits(128), version=4),
            plug_id=uuid.UUID(int=rng.getrandbits(128), version=4),
            props_id=uuid.UUID(int=rng.getrandbits(128), version=4),
            node=node,
            ref=rng.getrandbits(64),
            effect=EFFECTS[i % len(EFFECTS)],
            x=x, y=y, z=GRID_Z,
        ) + ",\n")
    at = world.end()
    return template[:at] + "".join(blocks) + template[at:]


def compile_maps(vmaps: list[Path]) -> None:
    log = STAGE / "game/citadel/logs" / f"particle_bench_{time.strftime('%Y%m%d-%H%M%S')}.log"
    env = dict(os.environ, RC_EXTRA="-world -phys -nolightmaps -threads 8", RC_LOG=str(log))
    with tempfile.TemporaryDirectory() as tmp:
        # gamescope exits 0 whatever its child returns, so the child ($0 = tmp) keeps
        # rc.sh's exit code and stderr (a stale-stage refusal never reaches the log).
        subprocess.run(
            ["gamescope", "--backend", "headless", "-w", "640", "-h", "480", "--",
             "sh", "-c", '"$@" 2>"$0/stderr"; echo $? >"$0/status"', tmp,
             str(HERE / "rc.sh"), ADDON, *map(str, vmaps)],
            env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=1800, check=False,
        )
        status, err = Path(tmp, "status"), Path(tmp, "stderr")
        code = int(status.read_text()) if status.exists() else None
        stderr = err.read_text(errors="replace") if err.exists() else ""
    if log.exists():
        text = log.read_bytes().decode("utf-8", "replace").replace("\r", "")
        summary = re.findall(r"\d+ compiled, \d+ failed", text)
        errors = [l for l in text.splitlines()
                  if re.search(r"ERROR|Failed to", l) and not re.search(r'Failed loading resource|Look for "', l)]
        notes = [l for l in stderr.splitlines() if l.startswith(("warning:", "rc: resourcecompiler"))]
        print("\n".join(errors[-20:] + notes + [f"rc: {summary[-1] if summary else 'no summary'} (log: {log})"]))
    else:
        print("\n".join(stderr.splitlines()[-20:] + [f"rc: wrote no log ({log})"]))
    if code != 0:
        sys.exit(f"compile failed (rc.sh exit {code})" if code is not None else "compile failed (rc.sh did not run)")


def cmd_build(args) -> None:
    template = TEMPLATE.read_text()
    out = CONTENT / "maps"
    out.mkdir(parents=True, exist_ok=True)
    vmaps = []
    for count in args.counts:
        path = out / f"{map_name(count)}.vmap"
        path.write_text(build_vmap(template, count))
        vmaps.append(path)
    compile_maps(vmaps)
    dest = STAGE / "game/citadel/maps"
    for count in args.counts:
        vpk = STAGE / "game/citadel_addons" / ADDON / "maps" / f"{map_name(count)}.vpk"
        # maps/ mirrors retail as file symlinks; copying onto one writes into retail.
        (dest / vpk.name).unlink(missing_ok=True)
        shutil.copy2(vpk, dest / vpk.name)
        print(f"{dest / vpk.name}  ({count} emitters, {vpk.stat().st_size} bytes)")


class Engine:
    def __init__(self) -> None:
        self.proc: subprocess.Popen | None = None
        self.conn: vconsole.Connection | None = None
        self.partial = ""

    def launch(self, size: str) -> None:
        w, h = size.split("x")
        self.proc = subprocess.Popen(
            ["gamescope", "--backend", "headless", "-w", w, "-h", h, "-W", w, "-H", h, "--",
             str(HERE / "tools.sh"), "-vconmax", "4", "-w", w, "-h", h],
            env=dict(os.environ, HOST="1"), cwd=HERE,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
        )
        print(f"engine: gamescope pid {self.proc.pid}", flush=True)

    def connect(self, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        while True:
            try:
                conn = vconsole.Connection("127.0.0.1", VCON_PORT, False)
                if conn.read(vconsole.HANDSHAKE_S) is not None:
                    break
                conn.close()
            except (vconsole.VConsoleError, OSError):
                pass
            if self.proc and self.proc.poll() is not None:
                sys.exit("engine exited during startup")
            if time.monotonic() > deadline:
                sys.exit(f"no VConsole on port {VCON_PORT} after {timeout:g}s (slots taken? relaunch with -vconmax 2)")
            time.sleep(2)
        # The engine replays its buffered log to a new client; skip that burst.
        while conn.read(0.5) is not None:
            pass
        conn.send("USRN", "particle_bench.py")
        self.conn = conn

    def cmd(self, *cmds: str) -> None:
        for c in cmds:
            self.conn.send("CMND", c)

    def pump(self, seconds: float) -> list[str]:
        """Read console output for `seconds`; return the lines completed meanwhile."""
        lines = []
        deadline = time.monotonic() + seconds
        while (left := deadline - time.monotonic()) > 0:
            frame = self.conn.read(left)
            if frame is None:
                break
            if frame.kind != "PRNT":
                continue
            text = self.partial + vconsole.clean(frame.payload[vconsole.PRNT_TEXT:])
            *done, self.partial = text.split("\n")
            lines += done
        return lines

    def wait_for(self, pattern: str, timeout: float) -> list[str]:
        seen = []
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            seen += self.pump(0.5)
            if any(re.search(pattern, l) for l in seen):
                return seen
            if self.proc and self.proc.poll() is not None:
                sys.exit("engine exited")
        sys.exit(f"timed out after {timeout:g}s waiting for /{pattern}/")

    def collect(self, quiet: float = 1.0, limit: float = 15.0) -> list[str]:
        lines = []
        end = time.monotonic() + limit
        while time.monotonic() < end:
            got = self.pump(quiet)
            if not got:
                break
            lines += got
        return lines

    def close(self, keep: bool) -> None:
        if self.proc and not keep:
            if self.conn:
                self.cmd("quit")
            try:
                self.proc.wait(30)
            except subprocess.TimeoutExpired:
                os.killpg(self.proc.pid, 9)
        if self.conn:
            self.conn.close()


def parse_stats(lines: list[str]) -> dict:
    cpu, gpu, total = {}, {}, None
    section = cpu
    for line in lines:
        m = STAT.match(line.strip())
        if not m:
            continue
        name, ms, sd, fps = m.group(1), float(m.group(2)), float(m.group(3)), m.group(4)
        if name == "Total Frame Time":
            total = {"frame_ms": ms, "frame_sd_ms": sd, "fps": float(fps)}
            cpu, gpu = {}, {}
            section = cpu
            continue
        if name == "Frame":
            section = gpu
        section[name] = ms
    if total is None:
        sys.exit("stats_print printed no 'Total Frame Time' line:\n" + "\n".join(lines[-20:]))
    return {**total, "gpu_ms": gpu.get("Frame"), "cpu_events_ms": cpu, "gpu_passes_ms": gpu}


def measure(eng: Engine, count: int, args) -> dict:
    name = map_name(count)
    eng.pump(0.5)
    eng.cmd(f"map {name}")
    eng.wait_for(rf'Loading map "{name}"', 30)
    eng.wait_for(r"OnGameStateChanged: GameInProgress", 180)
    eng.pump(2)
    eng.cmd("spectate", "citadel_hud_visible 0", f"spec_goto {CAMERA}")
    if any("Unknown command" in l for l in eng.pump(1)):
        sys.exit(f"{name}: spectator commands were refused (map not loaded?)")
    eng.pump(args.warmup)
    eng.cmd("stats_print")
    eng.collect()
    windows = []
    for i in range(args.runs):
        eng.pump(args.seconds)
        csv = STAGE / "game/citadel" / f"{name}_gpu{i}.csv"
        csv.unlink(missing_ok=True)
        eng.cmd(f"stats_print_gpu {csv.name}", "stats_print")
        w = parse_stats(eng.collect())
        if csv.exists():
            _, _, lo, hi, rs, width, height, _ = csv.read_text().splitlines()[1].split(",")
            w |= {"gpu_min_ms": float(lo), "gpu_max_ms": float(hi), "render_system": rs, "size": f"{width}x{height}"}
            csv.unlink()
        windows.append(w)
    fps = statistics.median(w["fps"] for w in windows)
    pick = min(windows, key=lambda w: abs(w["fps"] - fps))
    return {"map": name, "emitters": count, "fps": fps, "fps_runs": [w["fps"] for w in windows], **{k: v for k, v in pick.items() if k != "fps"}}


def wait_for_startup(eng: Engine, since: float, timeout: float) -> None:
    """The engine loads the hideout at boot, usually before VConsole is up, so watch
    console.log (cleared at launch by -conclearlog) instead of the console stream."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if LOG.exists() and LOG.stat().st_mtime >= since and b"OnGameStateChanged: GameInProgress" in LOG.read_bytes():
            return
        if eng.proc.poll() is not None:
            sys.exit("engine exited during startup")
        time.sleep(2)
    sys.exit(f"engine did not finish booting in {timeout:g}s")


def cmd_run(args) -> None:
    eng = Engine()
    results = []
    try:
        if not args.attach:
            since = time.time()
            eng.launch(args.size)
            wait_for_startup(eng, since, 300)
        eng.connect(120)
        eng.pump(3)
        eng.cmd("fps_max 0", "fps_max_tools 0", "fps_max_ui 0", "tv_enable 0", "tv_citadel_auto_record 0",
                "sv_cheats 1", "stats_display 1", "stats_collect_gpu 1")
        print(f"{'emitters':>8} {'fps':>8} {'frame ms':>9} {'+/-':>6} {'gpu ms':>7} {'translucent':>11}  runs", flush=True)
        for count in args.counts:
            r = measure(eng, count, args)
            results.append(r)
            print(f"{count:>8} {r['fps']:>8.1f} {r['frame_ms']:>9.3f} {r['frame_sd_ms']:>6.2f} "
                  f"{r['gpu_ms'] or 0:>7.3f} {r['gpu_passes_ms'].get('Translucent', 0):>11.3f}  "
                  + " ".join(f"{f:.0f}" for f in r["fps_runs"]), flush=True)
    finally:
        eng.close(args.keep_engine or args.attach)
    if args.out:
        args.out.write_text(json.dumps({"camera": CAMERA, "effects": EFFECTS, "warmup_s": args.warmup,
                                        "window_s": args.seconds, "results": results}, indent=2))
        print(f"wrote {args.out}")


def counts(text: str) -> list[int]:
    return [int(c) for c in text.split(",")]


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    b = sub.add_parser("build")
    b.add_argument("--counts", type=counts, default=[0, 16, 64, 256, 1024])
    b.set_defaults(func=cmd_build)
    r = sub.add_parser("run")
    r.add_argument("--counts", type=counts, default=[0, 16, 64, 256, 1024])
    r.add_argument("--warmup", type=float, default=10.0, help="seconds after spawn before measuring (10)")
    r.add_argument("--seconds", type=float, default=15.0, help="length of each measured window (15)")
    r.add_argument("--runs", type=int, default=3, help="measured windows per tier; the median is reported (3)")
    r.add_argument("--size", default="1920x1080")
    r.add_argument("--attach", action="store_true", help="drive an engine that is already running")
    r.add_argument("--keep-engine", action="store_true")
    r.add_argument("--out", type=Path)
    r.set_defaults(func=cmd_run)
    args = ap.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
