#!/usr/bin/env python3
"""Capture an in-engine Deadlock hero ability clip to MP4 and GIF (100% headless).

Mounts an optional mod VPK into an isolated symlinked retail Deadlock stage,
boots a local map inside headless gamescope, attaches GStreamer (pipewiresrc +
NVENC) to gamescope's PipeWire video stream, drives hero selection, camera,
and ability casting over VConsole2, then produces crisp MP4 and GIF outputs.
"""
import argparse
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

RETAIL_DEFAULT = Path("/home/esoc/.local/share/Steam/steamapps/common/Deadlock/game")
STAGE_DEFAULT = Path("/mnt/storage/deadlock-capture/game")
PREFIX_DEFAULT = Path("/mnt/storage/proton-deadlock-capture")
PROTON_DEFAULT = Path("/home/esoc/.local/share/Steam/steamapps/common/Proton - Experimental/proton")
STEAM_DEFAULT = Path("/home/esoc/.local/share/Steam")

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


def stage_capture_tree(retail: Path, stage: Path, mod_vpk: Path | None):
    retail = retail.resolve(strict=True)
    stage = stage.resolve()
    assert stage != retail and retail not in stage.parents

    stage.mkdir(parents=True, exist_ok=True)
    for item in retail.iterdir():
        dst = stage / item.name
        if item.name == "bin":
            # bin/win64 must be a real dir with deadlock.exe copied (1 MB) so
            # Source 2 resolves GAMEROOT to `stage`, not `retail`.
            if dst.is_symlink():
                dst.unlink()
            (dst / "win64").mkdir(parents=True, exist_ok=True)
            for bitem in item.iterdir():
                if bitem.name == "win64":
                    for f in bitem.iterdir():
                        fdst = dst / "win64" / f.name
                        if f.name == "deadlock.exe":
                            if fdst.is_symlink():
                                fdst.unlink()
                            if not fdst.exists() or fdst.stat().st_size != f.stat().st_size:
                                shutil.copyfile(f, fdst)
                        else:
                            if not fdst.is_symlink() or fdst.resolve() != f.resolve():
                                if fdst.is_symlink() or fdst.exists():
                                    if fdst.is_dir() and not fdst.is_symlink():
                                        shutil.rmtree(fdst)
                                    else:
                                        fdst.unlink()
                                fdst.symlink_to(f)
                else:
                    bdst = dst / bitem.name
                    if not bdst.is_symlink():
                        if bdst.exists():
                            shutil.rmtree(bdst) if bdst.is_dir() else bdst.unlink()
                        bdst.symlink_to(bitem)
        elif item.name in ("citadel", "core"):
            if dst.is_symlink():
                dst.unlink()
            dst.mkdir(parents=True, exist_ok=True)
            for child in item.iterdir():
                if child.name in ("addons", "screenshots", "logs", "console.log", "capture_mod", "gameinfo.gi"):
                    continue
                cdst = dst / child.name
                if not cdst.is_symlink():
                    if cdst.exists():
                        shutil.rmtree(cdst) if cdst.is_dir() else cdst.unlink()
                    cdst.symlink_to(child)
        else:
            if not dst.is_symlink():
                if dst.exists():
                    shutil.rmtree(dst) if dst.is_dir() else dst.unlink()
                dst.symlink_to(item)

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

    if mod_vpk:
        mod = mod_vpk.resolve(strict=True)
        shutil.copyfile(mod, cap_mod / "pak01_dir.vpk")
        stem = mod.name[: -len("_dir.vpk")] if mod.name.endswith("_dir.vpk") else None
        if stem:
            for chunk in sorted(mod.parent.glob(f"{stem}_[0-9][0-9][0-9].vpk")):
                suffix = chunk.name[len(stem) :]
                (cap_mod / f"pak01{suffix}").symlink_to(chunk)


def find_gamescope_pw_node(launch_log: Path) -> int | None:
    if launch_log.is_file():
        m = re.search(r"pipewire: stream available on node ID:\s*(\d+)", launch_log.read_text(errors="replace"))
        if m:
            return int(m.group(1))
    try:
        out = subprocess.check_output(["pw-dump"], text=True, timeout=3)
        import json
        for obj in json.loads(out):
            if obj.get("type") == "PipeWire:Interface:Node":
                props = obj.get("info", {}).get("props", {})
                if props.get("node.name") == "gamescope" or props.get("application.name") == "gamescope":
                    return int(obj["id"])
    except Exception:
        pass
    return None


def start_pipewire_recorder(node_id: int, raw_mkv: Path) -> subprocess.Popen:
    raw_mkv.parent.mkdir(parents=True, exist_ok=True)
    if raw_mkv.exists():
        raw_mkv.unlink()
    gst_cmd = [
        "gst-launch-1.0", "-e",
        "pipewiresrc", f"path={node_id}", "do-timestamp=true", "keepalive-time=100",
        "!", "videoconvert",
        "!", "video/x-raw,format=NV12",
        "!", "nvh264enc", "bitrate=12000", "rc-mode=cbr",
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


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--hero", required=True, help="Hero name (e.g. chrono, hero_chrono, haze)")
    ap.add_argument("--ability", type=int, default=1, choices=(1, 2, 3, 4), help="Ability slot 1..4")
    ap.add_argument("--mod-vpk", type=Path, help="Mod *_dir.vpk to mount cleanly in isolated capture stage")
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
    ap.add_argument("--no-confirm", action="store_true", help="Skip +attack confirm click after ability press")
    ap.add_argument("--map", default="new_player_basics")
    ap.add_argument("--keep-hud", action="store_true")
    ap.add_argument("--extra-cmd", action="append", default=[])
    ap.add_argument("--port", type=int, default=29010)
    ap.add_argument("--stage", type=Path, default=STAGE_DEFAULT)
    ap.add_argument("--retail", type=Path, default=RETAIL_DEFAULT)
    ap.add_argument("--prefix", type=Path, default=PREFIX_DEFAULT)
    ap.add_argument("--proton", type=Path, default=PROTON_DEFAULT)
    ap.add_argument("--steam", type=Path, default=STEAM_DEFAULT)
    args = ap.parse_args()

    hero = args.hero if args.hero.startswith("hero_") else f"hero_{args.hero}"
    stage_capture_tree(args.retail, args.stage, args.mod_vpk)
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
            if not args.keep_hud:
                client.send_cmd("citadel_hud_visible 0")
            client.send_cmd(f"setang {args.pitch} {args.yaw} 0")
            for extra in args.extra_cmd:
                client.send_cmd(extra)
            client.drain(1.0)

            # 3. Start GStreamer NVENC PipeWire recording (unpauses gamescope swapchain!)
            print(f"[capture] Starting PipeWire NVENC recording (node {node_id})...", flush=True)
            gst_proc = start_pipewire_recorder(node_id, raw_mp4)
            time.sleep(1.5)
            if gst_proc.poll() is not None:
                raise RuntimeError(f"GStreamer exited early: {gst_proc.stdout.read()}")

            # 4. Cast ability!
            print(f"[capture] Casting ability {args.ability} and recording {args.duration:.1f}s...", flush=True)
            client.send_cmd(f"setang {args.pitch} {args.yaw} 0")
            client.send_cmd(f"+in_ability{args.ability}")
            time.sleep(0.18)
            client.send_cmd(f"-in_ability{args.ability}")
            if not args.no_confirm:
                time.sleep(0.22)
                client.send_cmd("+attack")
                time.sleep(0.15)
                client.send_cmd("-attack")
            time.sleep(args.duration)

            # 5. Cleanly finalize MP4 via SIGINT (GStreamer -e sends EOS)
            gst_proc.send_signal(signal.SIGINT)
            gst_out, _ = gst_proc.communicate(timeout=15)
            if gst_proc.returncode not in (0, -2, 2):
                print("GStreamer output:", gst_out, file=sys.stderr)
            gst_proc = None

            client.send_cmd("quit")
            time.sleep(1.0)
        finally:
            if gst_proc and gst_proc.poll() is None:
                gst_proc.send_signal(signal.SIGINT)
                try:
                    gst_proc.wait(timeout=5)
                except Exception:
                    gst_proc.kill()
            if client:
                client.close()
            try:
                os.killpg(proc.pid, signal.SIGTERM)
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
                subprocess.run([str(wineserver), "-k"], env=wenv, timeout=10, check=False)

    if not raw_mp4.is_file() or raw_mp4.stat().st_size < 10_000:
        raise RuntimeError(f"PipeWire capture produced empty/missing {raw_mp4}")

    print(f"[capture] Raw NVENC capture: {raw_mp4.stat().st_size} bytes; finalizing MP4 & GIF...", flush=True)
    finalize_outputs(raw_mp4, args.out_mp4, args.out_gif, args.gif_width, args.gif_fps, trim_start=0.5)
    print(f"[capture] Wrote MP4: {args.out_mp4} ({args.out_mp4.stat().st_size} bytes)")
    if args.out_gif:
        print(f"[capture] Wrote GIF: {args.out_gif} ({args.out_gif.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
