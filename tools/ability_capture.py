#!/usr/bin/env python3
"""Capture an in-engine Deadlock hero ability clip to MP4 and GIF (100% headless).

Mounts optional mod VPKs into an isolated symlinked retail Deadlock stage,
boots a local map inside headless gamescope, attaches GStreamer (pipewiresrc +
H.264) to gamescope's PipeWire video stream, drives hero selection, camera,
and ability casting over VConsole2, then produces crisp MP4 and GIF outputs.
"""
import argparse
import contextlib
import fcntl
import glob
import json
import math
import os
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import time
from pathlib import Path


def steam_root():
    if root := os.getenv("STEAM_ROOT"):
        return Path(root).expanduser()
    local = Path.home() / ".local/share/Steam"
    legacy = Path.home() / ".steam/steam"
    return legacy if not local.is_dir() and legacy.is_dir() else local


def steam_app(steam, relative):
    libraries = [steam]
    manifest = steam / "steamapps/libraryfolders.vdf"
    if manifest.is_file():
        libraries.extend(Path(path) for path in re.findall(
            r'"path"\s+"([^"]+)"', manifest.read_text(errors="replace")))
    paths = [lib / "steamapps/common" / relative for lib in libraries]
    return next((path for path in paths if path.exists()), paths[0])


def capture_paths(storage=Path("/mnt/storage")):
    cache = Path(os.getenv("XDG_CACHE_HOME") or Path.home() / ".cache") / "vpkmerge/deadlock-capture"

    def choose(key, preferred, fallback):
        if override := os.getenv(key):
            return Path(override).expanduser()
        if storage.is_dir():
            for parent in (preferred, *preferred.parents):
                if parent.exists():
                    if parent.is_dir() and os.access(parent, os.W_OK | os.X_OK):
                        return preferred
                    break
        return cache / fallback

    return (choose("DEADLOCK_CAPTURE_STAGE", storage / "deadlock-capture/game", "game"),
            choose("DEADLOCK_CAPTURE_PREFIX", storage / "proton-deadlock-capture", "prefix"))


@contextlib.contextmanager
def capture_lock(stage):
    stage.mkdir(parents=True, exist_ok=True)
    with (stage / ".capture.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


VCON_HEADER = struct.Struct(">4sHIH")
VCON_VERSION = 0xD4


class VConsoleClient:
    def __init__(self, host: str, port: int):
        self.sock = socket.create_connection((host, port), timeout=5)
        self.sock.settimeout(0.25)
        self.buf = bytearray()

    def send_cmd(self, cmd: str):
        payload = cmd.encode("utf-8") + b"\0"
        frame = VCON_HEADER.pack(b"CMND", VCON_VERSION, VCON_HEADER.size + len(payload), 0) + payload
        self.sock.sendall(frame)

    def drain(self, duration: float = 0.5) -> list[str]:
        lines = []
        end = time.monotonic() + duration
        while time.monotonic() < end:
            try:
                chunk = self.sock.recv(65536)
                if not chunk:
                    break
                self.buf.extend(chunk)
            except socket.timeout:
                pass
            while len(self.buf) >= VCON_HEADER.size:
                kind, _ver, total_len, _handle = VCON_HEADER.unpack_from(self.buf, 0)
                if total_len < VCON_HEADER.size or len(self.buf) < total_len:
                    break
                payload = bytes(self.buf[VCON_HEADER.size : total_len])
                del self.buf[:total_len]
                if kind == b"PRNT" and len(payload) > 28:
                    text = payload[28:].split(b"\0", 1)[0].decode("utf-8", errors="replace").strip()
                    if text:
                        lines.append(text)
        return lines

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


def validate_stage(retail, stage):
    if stage == retail or retail in stage.parents or stage in retail.parents:
        raise ValueError("Retail and stage directories must be separate")


STAGE_LOCAL = {"addons", "screenshots", "logs", "console.log", "capture_mod", "gameinfo.gi"}


def ensure_symlink(dst: Path, target: Path):
    if dst.is_symlink():
        if dst.resolve() == target.resolve():
            return
        dst.unlink()
    elif dst.is_dir():
        shutil.rmtree(dst)
    else:
        dst.unlink(missing_ok=True)
    dst.symlink_to(target)


def stage_directory(dst):
    if dst.is_symlink():
        dst.unlink()
    dst.mkdir(exist_ok=True)


def prune_links(dst, source):
    for entry in dst.iterdir():
        if entry.name not in STAGE_LOCAL and entry.is_symlink() and not (source / entry.name).exists():
            entry.unlink()


def stage_capture_tree(retail: Path, stage: Path, mods: list[Path]):
    retail = retail.resolve(strict=True)
    stage = stage.resolve()
    validate_stage(retail, stage)

    stage.mkdir(parents=True, exist_ok=True)
    for item in retail.iterdir():
        dst = stage / item.name
        if item.name == "bin":
            # bin/win64 must be a real dir with deadlock.exe copied (1 MB) so
            # Source 2 resolves GAMEROOT to `stage`, not `retail`.
            stage_directory(dst)
            for bitem in item.iterdir():
                folder = dst / bitem.name
                if bitem.name != "win64":
                    ensure_symlink(folder, bitem)
                    continue
                stage_directory(folder)
                prune_links(folder, bitem)
                for f in bitem.iterdir():
                    fdst = folder / f.name
                    if f.name == "deadlock.exe":
                        if fdst.is_symlink():
                            fdst.unlink()
                        if not fdst.exists() or fdst.stat().st_size != f.stat().st_size:
                            shutil.copyfile(f, fdst)
                    else:
                        ensure_symlink(fdst, f)
        elif item.name in ("citadel", "core"):
            stage_directory(dst)
            prune_links(dst, item)
            for child in item.iterdir():
                if child.name not in STAGE_LOCAL:
                    ensure_symlink(dst / child.name, child)
        else:
            ensure_symlink(dst, item)

    (stage / "citadel/screenshots").mkdir(parents=True, exist_ok=True)
    (stage / "citadel/logs").mkdir(parents=True, exist_ok=True)
    cap_mod = stage / "citadel/capture_mod"
    if cap_mod.exists():
        shutil.rmtree(cap_mod)
    cap_mod.mkdir(parents=True, exist_ok=True)

    raw = (retail / "citadel/gameinfo.gi").read_bytes()
    eol = "\r\n" if b"\r\n" in raw else "\n"
    out = []
    inserted = False
    for line in raw.decode("utf-8", errors="replace").splitlines():
        low = line.lower()
        if "grimoire" in low or "citadel/addons" in low or "deadworks_addons" in low:
            continue
        if not inserted and line.strip().startswith("Game") and line.strip().endswith("citadel") and "/" not in line.strip().split()[-1]:
            indent = line[: len(line) - len(line.lstrip())]
            out.append(f"{indent}Game\t\t\t\tcitadel/capture_mod")
            inserted = True
        out.append(line)
    if not inserted:
        raise RuntimeError("Could not locate 'Game citadel' in retail gameinfo.gi")
    gi_dst = stage / "citadel/gameinfo.gi"
    if gi_dst.is_symlink() or gi_dst.exists():
        gi_dst.unlink()
    gi_dst.write_bytes((eol.join(out) + eol).encode("utf-8"))

    if (retail / "core/gameinfo.gi").is_file():
        dst_core = stage / "core/gameinfo.gi"
        if dst_core.is_symlink() or dst_core.exists():
            dst_core.unlink()
        shutil.copyfile(retail / "core/gameinfo.gi", dst_core)

    for index, mod_vpk in enumerate(mods, 1):
        pak = f"pak{index:02d}"
        mod = mod_vpk.resolve(strict=True)
        shutil.copyfile(mod, cap_mod / f"{pak}_dir.vpk")
        stem = mod.name[: -len("_dir.vpk")] if mod.name.endswith("_dir.vpk") else None
        if stem:
            for chunk in sorted(mod.parent.glob(f"{glob.escape(stem)}_[0-9][0-9][0-9].vpk")):
                suffix = chunk.name[len(stem) :]
                (cap_mod / f"{pak}{suffix}").symlink_to(chunk)


def find_gamescope_pw_node(launch_log: Path) -> int | None:
    if launch_log.is_file():
        m = re.search(r"pipewire: stream available on node ID:\s*(\d+)", launch_log.read_text(errors="replace"))
        if m:
            return int(m.group(1))
    try:
        out = subprocess.check_output(["pw-dump"], text=True, timeout=3)
        for obj in json.loads(out):
            if obj.get("type") == "PipeWire:Interface:Node":
                props = obj.get("info", {}).get("props", {})
                if props.get("node.name") == "gamescope" or props.get("application.name") == "gamescope":
                    return int(obj["id"])
    except Exception:
        pass
    return None


def check_runtime_deps():
    required = ("gamescope", "gst-launch-1.0", "gst-inspect-1.0", "ffmpeg", "ffprobe", "stdbuf")
    missing = [tool for tool in required if not shutil.which(tool)]
    if missing:
        raise RuntimeError("Missing capture tools on PATH: " + ", ".join(missing))


def select_h264_encoder():
    candidates = [
        ["nvh264enc", "bitrate=12000", "rc-mode=cbr"],
        ["vaapih264enc", "bitrate=12000", "rate-control=cbr"],
        ["x264enc", "bitrate=12000", "tune=zerolatency", "speed-preset=veryfast"],
    ]
    for encoder in candidates:
        probe = subprocess.run(["gst-inspect-1.0", encoder[0]], stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, check=False)
        if probe.returncode == 0:
            return encoder
    raise RuntimeError("No GStreamer H.264 encoder found. Install nvh264enc, vaapih264enc or x264enc.")


def start_pipewire_recorder(node_id: int, raw_mkv: Path, encoder: list[str]) -> subprocess.Popen:
    raw_mkv.parent.mkdir(parents=True, exist_ok=True)
    if raw_mkv.exists():
        raw_mkv.unlink()
    gst_cmd = [
        "gst-launch-1.0", "-e",
        "pipewiresrc", f"path={node_id}", "do-timestamp=true", "keepalive-time=100",
        "!", "videoconvert",
        "!", "video/x-raw,format=NV12",
        "!", *encoder,
        "!", "h264parse",
        "!", "matroskamux",
        "!", "filesink", f"location={raw_mkv}",
    ]
    return subprocess.Popen(gst_cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)


def finalize_outputs(raw_mp4: Path, out_mp4: Path, out_gif: Path | None, gif_width: int, gif_fps: int, trim_start: float):
    out_mp4.parent.mkdir(parents=True, exist_ok=True)
    ff_cmd = ["ffmpeg", "-y"]
    if trim_start > 0:
        ff_cmd += ["-ss", f"{trim_start:.2f}"]
    ff_cmd += [
        "-i", str(raw_mp4),
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18", "-preset", "fast",
        "-movflags", "+faststart", str(out_mp4),
    ]
    subprocess.run(ff_cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if out_gif:
        out_gif.parent.mkdir(parents=True, exist_ok=True)
        vf = (
            f"fps={gif_fps},scale={gif_width}:-1:flags=lanczos,"
            "split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=diff[p];"
            "[s1][p]paletteuse=dither=bayer:bayer_scale=3"
        )
        subprocess.run(
            ["ffmpeg", "-y", "-i", str(out_mp4), "-vf", vf, "-loop", "0", str(out_gif)],
            check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        )


def contact_sheet(mp4, output):
    output.parent.mkdir(parents=True, exist_ok=True)
    duration = float(subprocess.check_output([
        "ffprobe", "-v", "error", "-show_entries", "format=duration",
        "-of", "csv=p=0", str(mp4)], text=True))
    if not math.isfinite(duration) or duration <= 0:
        raise RuntimeError(f"Contact sheet requires a positive finite duration, got {duration}")
    filters = f"fps={6 / duration:.12f},scale=480:-2,tile=3x2:padding=3:margin=3"
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(mp4),
                    "-vf", filters, "-frames:v", "1", str(output)], check=True)


def parse_args(argv=None):
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--hero", required=True, help="Hero name (e.g. chrono, hero_chrono, haze)")
    ap.add_argument("--ability", type=int, default=1, choices=(1, 2, 3, 4), help="Ability slot 1..4")
    ap.add_argument("--mod", "--mod-vpk", dest="mods", type=Path, action="append",
                    default=[], help="Mount a single-file or *_dir.vpk mod (repeatable)")
    ap.add_argument("--contact-sheet", type=Path, help="Write a 3x2 PNG of keyframes")
    ap.add_argument("--spawn-dummy", action="store_true", help="Try to place a bot at the crosshair")
    ap.add_argument("--json", action="store_true", help="Print only result JSON to stdout")
    ap.add_argument("--out-mp4", required=True, type=Path, help="Output MP4 path")
    ap.add_argument("--out-gif", type=Path, help="Optional output GIF path")
    ap.add_argument("--width", type=int, default=1280)
    ap.add_argument("--height", type=int, default=720)
    ap.add_argument("--fps", type=int, default=60)
    ap.add_argument("--gif-width", type=int, default=720)
    ap.add_argument("--gif-fps", type=int, default=20)
    ap.add_argument("--duration", type=float, default=6.0, help="Capture duration in seconds after cast")
    ap.add_argument("--pitch", type=float, default=14.0, help="Camera pitch down in degrees")
    ap.add_argument("--yaw", type=float, default=12.0, help="Camera yaw in degrees")
    ap.add_argument("--turntable", action="store_true", help="Orbit the hero for six seconds before casting")
    ap.add_argument("--no-ability", action="store_true", help="Record only the turntable orbit")
    ap.add_argument("--no-confirm", action="store_true", help="Skip +attack confirm click after ability press")
    location = ap.add_mutually_exclusive_group()
    location.add_argument("--map", default="new_player_basics")
    location.add_argument("--studio", choices=("gray", "dark"), help="Load a blank capture studio")
    ap.add_argument("--keep-hud", action="store_true")
    ap.add_argument("--extra-cmd", action="append", default=[])
    ap.add_argument("--port", type=int, default=29010)
    for flag in ("stage", "retail", "prefix", "proton", "steam"):
        ap.add_argument("--" + flag, type=Path)
    args = ap.parse_args(argv)
    if args.no_ability and not args.turntable:
        ap.error("--no-ability requires --turntable")
    if not math.isfinite(args.duration) or args.duration <= 0:
        ap.error("duration must be finite and positive")
    stage, prefix = capture_paths()
    args.stage = (args.stage or stage).resolve()
    if args.studio:
        args.map = f"capture_studio_{args.studio}"
    args.prefix = (args.prefix or prefix).resolve()
    args.steam = (args.steam or steam_root()).resolve()
    args.retail = args.retail or steam_app(args.steam, "Deadlock/game")
    args.proton = (args.proton or steam_app(args.steam, "Proton - Experimental/proton")).resolve()
    return args


def main(argv=None):
    args = parse_args(argv)
    validate_stage(args.retail.resolve(), args.stage)
    with capture_lock(args.stage), contextlib.redirect_stdout(sys.stderr if args.json else sys.stdout):
        capture(args)
        if args.contact_sheet:
            contact_sheet(args.out_mp4, args.contact_sheet)
    if args.json:
        print(json.dumps(dict(mp4=args.out_mp4, gif=args.out_gif, contact_sheet=args.contact_sheet,
                              hero=args.hero, studio=args.studio, mods=args.mods,
                              ability=None if args.no_ability else args.ability,
                              duration=args.duration, width=args.width, height=args.height,
                              fps=args.fps), default=str))


def spawn_dummy(client):
    client.send_cmd("citadel_bot_brain_disable_movement 1")
    client.send_cmd("citadel_bot_brain_disable_attacks 1")
    client.send_cmd("citadel_create_unit hero_targetdummy enemy")
    client.drain(1.0)


def set_camera(client, distance, lateral, height, fov):
    client.send_cmd("citadel_camera_overrides_enabled 1")
    for key, value in (("x_offset", -distance), ("y_offset", lateral),
                       ("pivot_z_offset", height), ("fov", fov)):
        client.send_cmd(f"citadel_camera_override_{key} {value}")


def record_action(client, args, recording_start):
    client.send_cmd(f"setang {args.pitch} {args.yaw} 0")
    trim_start = 0.5
    if args.turntable:
        client.send_cmd("+forward")
        try:
            time.sleep(0.65)
        finally:
            client.send_cmd("-forward")
        time.sleep(0.3)
        if args.studio:
            set_camera(client, 128, 0, 48, 62)
        else:
            set_camera(client, 95, 0, 58, 62)
        client.send_cmd("citadel_camera_inspect_mode 1")
        front = args.yaw + 180
        client.send_cmd(f"setang {args.pitch} {front} 0")
        time.sleep(0.5)
        # Keep a short front-view lead-in. Use absolute deadlines to avoid drift.
        start = time.monotonic()
        trim_start = max(0, start - recording_start - 0.25)
        degrees = 360 if args.no_ability else 405
        for step in range(1, degrees + 1):
            time.sleep(max(0, start + step / 60 - time.monotonic()))
            client.send_cmd(f"setang {args.pitch} {front + step} 0")
        if args.no_ability:
            time.sleep(0.3)
            return trim_start
        client.send_cmd("citadel_camera_inspect_mode 2")
        time.sleep(0.3)

    print(f"[capture] Casting ability {args.ability} and recording {args.duration:.1f}s...", flush=True)
    client.send_cmd(f"+in_ability{args.ability}")
    time.sleep(0.18)
    client.send_cmd(f"-in_ability{args.ability}")
    if not args.no_confirm:
        time.sleep(0.22)
        client.send_cmd("+attack")
        time.sleep(0.15)
        client.send_cmd("-attack")
    time.sleep(args.duration)
    return trim_start


def stage_capture_assets(args):
    if not args.studio:
        stage_capture_tree(args.retail, args.stage, args.mods)
        return
    root = Path(os.environ.get("DEADLOCK_CAPTURE_STUDIOS") or args.stage.parent / "studios")
    materials = root / f"studio_{args.studio}_dir.vpk"
    room = root / "maps" / f"{args.map}.vpk"
    for path in (room, materials):
        if not path.is_file():
            raise FileNotFoundError(f"Missing studio file {path}. Check DEADLOCK_CAPTURE_STUDIOS.")
    stage_capture_tree(args.retail, args.stage, [*args.mods, materials])
    # Source 2 opens map archives by name. Keep them off the retail maps symlink.
    maps = args.stage / "citadel/capture_mod/maps"
    maps.mkdir()
    shutil.copyfile(room, maps / room.name)


def capture(args):
    check_runtime_deps()
    encoder = select_h264_encoder()
    hero = args.hero if args.hero.startswith("hero_") else f"hero_{args.hero}"
    stage_capture_assets(args)
    args.prefix.mkdir(parents=True, exist_ok=True)

    log_path = args.stage.parent / "capture_engine.log"
    if log_path.exists():
        log_path.unlink()
    launch_log = args.stage.parent / "capture_launch.log"
    if launch_log.exists():
        launch_log.unlink()

    exe = args.stage / "bin/win64/deadlock.exe"
    win_exe = "Z:" + str(exe).replace("/", "\\")
    win_log = "Z:" + str(log_path).replace("/", "\\")

    env = os.environ.copy()
    env.update(
        STEAM_COMPAT_DATA_PATH=str(args.prefix),
        STEAM_COMPAT_CLIENT_INSTALL_PATH=str(args.steam),
        SteamAppId="1422450",
        SteamGameId="1422450",
        VPROJECT="1",
        WINEDEBUG="-all",
    )

    cmd = [
        "stdbuf", "-oL", "-eL",
        "gamescope", "--backend", "headless",
        "-W", str(args.width), "-H", str(args.height),
        "-w", str(args.width), "-h", str(args.height),
        "-r", str(args.fps), "--",
        str(args.proton), "run", win_exe,
        "-insecure", "-novid", "-console", "-dev",
        "-toconsole", "-con_logfile", win_log,
        "-vconport", str(args.port), "-vconmax", "4",
        "-windowed", "-w", str(args.width), "-h", str(args.height),
        "+sv_cheats", "1", "+citadel_hero_testing_enabled", "1",
        "+map", args.map,
    ]

    raw_mp4 = args.stage.parent / "raw_pipewire.mkv"
    gst_proc = None
    client = None
    with launch_log.open("wb") as lfh:
        proc = subprocess.Popen(cmd, cwd=exe.parent, env=env, stdout=lfh, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            # 1. Wait for gamescope PipeWire node ID and map load
            node_id = None
            map_ready = False
            t0 = time.monotonic()
            while time.monotonic() - t0 < 60:
                if proc.poll() is not None:
                    raise RuntimeError(f"deadlock.exe exited early rc={proc.returncode}; see {launch_log}")
                if node_id is None:
                    node_id = find_gamescope_pw_node(launch_log)
                    if node_id is not None:
                        print(f"[capture] Gamescope PipeWire node ID={node_id}", flush=True)
                if not map_ready and log_path.is_file():
                    ltxt = log_path.read_text(errors="replace")
                    if f"Created physics for {args.map}" in ltxt:
                        map_ready = True
                if node_id is not None and map_ready:
                    break
                time.sleep(0.3)
            if node_id is None or not map_ready:
                raise RuntimeError(f"Timed out waiting for gamescope node ({node_id}) and map load ({map_ready})")

            # 2. Connect to VConsole2 and set up hero + camera
            for _ in range(30):
                try:
                    client = VConsoleClient("127.0.0.1", args.port)
                    break
                except OSError:
                    time.sleep(0.3)
            if client is None:
                raise RuntimeError(f"Could not connect to VConsole2 on port {args.port}")

            client.drain(1.5)
            print(f"[capture] Selecting {hero} and unlocking abilities...", flush=True)
            client.send_cmd("sv_cheats 1")
            client.send_cmd("citadel_hero_testing_enabled 1")
            client.send_cmd(f"selecthero {hero}")
            client.drain(3.0)
            client.send_cmd("citadel_hero_testing_give_abilities")
            client.send_cmd("citadel_ability_cooldown_max 1")
            client.send_cmd("citadel_camera_overrides_enabled 0")
            if args.keep_hud:
                client.send_cmd("citadel_hud_visible 1")
                client.send_cmd("cl_drawhud 1")
                client.send_cmd("r_drawpanorama 1")
            else:
                client.send_cmd("citadel_hud_visible 0")
                if args.studio:
                    client.send_cmd("cl_drawhud 0")
                    client.send_cmd("r_drawpanorama 0")
            if args.studio and not args.turntable:
                set_camera(client, 205, -88, 96, 78)
            client.send_cmd(f"setang {args.pitch} {args.yaw} 0")
            if args.spawn_dummy:
                spawn_dummy(client)
            for extra in args.extra_cmd:
                client.send_cmd(extra)
            client.drain(1.0)

            # 3. Start GStreamer H.264 PipeWire recording (unpauses gamescope swapchain!)
            print(f"[capture] Starting PipeWire {encoder[0]} recording (node {node_id})...", flush=True)
            gst_proc = start_pipewire_recorder(node_id, raw_mp4, encoder)
            recording_start = time.monotonic()
            time.sleep(1.5)
            if gst_proc.poll() is not None:
                raise RuntimeError(f"GStreamer exited early: {gst_proc.stdout.read()}")

            # 4. Trim the walk and camera setup from turntable clips.
            trim_start = record_action(client, args, recording_start)

            # 5. Cleanly finalize MP4 via SIGINT (GStreamer -e sends EOS)
            gst_proc.send_signal(signal.SIGINT)
            gst_out, _ = gst_proc.communicate(timeout=15)
            if gst_proc.returncode not in (0, -2, 2):
                print("GStreamer output:", gst_out, file=sys.stderr)
            gst_proc = None

            if args.studio or args.turntable:
                # Camera overrides are archived across launches.
                client.send_cmd("citadel_camera_overrides_enabled 0")
            client.send_cmd("quit")
            time.sleep(1.0)
        finally:
            if client:
                if args.studio or args.turntable:
                    with contextlib.suppress(OSError):
                        client.send_cmd("citadel_camera_overrides_enabled 0")
                client.close()
            # Stop the separate gamescope session before any potentially slow recorder wait.
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGTERM)
            if gst_proc and gst_proc.poll() is None:
                gst_proc.send_signal(signal.SIGINT)
                try:
                    gst_proc.wait(timeout=5)
                except Exception:
                    gst_proc.kill()
            try:
                proc.wait(timeout=6)
            except Exception:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except Exception:
                    pass
            wineserver = args.proton.parent / "files/bin/wineserver"
            if wineserver.is_file() and (args.prefix / "pfx").is_dir():
                wenv = env.copy()
                wenv["WINEPREFIX"] = str(args.prefix / "pfx")
                subprocess.run([str(wineserver), "-k"], env=wenv, stdout=subprocess.DEVNULL, timeout=10, check=False)

    if not raw_mp4.is_file() or raw_mp4.stat().st_size < 10_000:
        raise RuntimeError(f"PipeWire capture produced empty/missing {raw_mp4}")

    print(f"[capture] Raw H.264 capture: {raw_mp4.stat().st_size} bytes; finalizing MP4 & GIF...", flush=True)
    finalize_outputs(raw_mp4, args.out_mp4, args.out_gif, args.gif_width, args.gif_fps, trim_start=trim_start)
    print(f"[capture] Wrote MP4: {args.out_mp4} ({args.out_mp4.stat().st_size} bytes)")
    if args.out_gif:
        print(f"[capture] Wrote GIF: {args.out_gif} ({args.out_gif.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
