#!/usr/bin/env python3
"""Send console commands to a Source 2 engine over the VConsole2 protocol and
print everything it logs back, on every channel. The plain net console
(netcon.sh) returns nothing and console.log never gets the "Console" channel
(convar values, help, find, cvarlist, command errors); VConsole2 gets it all.

usage: vconsole.py [--host H] [--port 29000] [--wait S] [--quiet S] [--channels] [--raw] CMD...
       vconsole.py --follow [--channels] [--raw] [CMD...]

Wire format, read out of vconcomm.dll / engine2.dll (Deadlock, 2026-10):
frame = type (4 ASCII) | version u16 BE (0xd4) | total length u32 BE | handle u16 | payload.
PRNT: channel id u32 BE (CRC32 of the channel name plus its NUL), flags, severity,
RGBA, ms timestamp, extra-context length, 4 unset bytes, then NUL-terminated text
at payload offset 28. CHAN: count u16 BE, then 58-byte entries (id u32 BE at 0,
name at 24). CMND and USRN: NUL-terminated text.

The engine serves -vconmax clients (default 1, so the VConsole2 GUI is enough to
fill it) and leaves the rest sitting unaccepted in the listen queue. Whatever a
queued client sends runs whenever a slot frees up, so nothing is sent until the
engine has spoken first. On connect the engine replays its buffered log; that
burst is skipped (--raw still shows it).
"""

import argparse
import os
import re
import socket
import struct
import sys
import time
from typing import NamedTuple

HEADER = struct.Struct(">4sHIH")
VERSION = 0xD4
MAX_FRAME = 64 << 20
CHAN_ENTRY = 58
PRNT_TEXT = 28
HANDSHAKE_S = 3.0
SETTLE_S = 0.3
SETTLE_MAX_S = 3.0
LINE = re.compile(r"[^\n]*\n|[^\n]+")


class VConsoleError(Exception):
    pass


class Frame(NamedTuple):
    kind: str
    version: int
    handle: int
    payload: bytes


def write(text: str) -> None:
    sys.stdout.buffer.write(text.encode("utf-8", "replace"))
    sys.stdout.buffer.flush()


def hexdump(data: bytes) -> str:
    rows = []
    for off in range(0, len(data), 16):
        chunk = data[off : off + 16]
        text = "".join(chr(b) if 32 <= b < 127 else "." for b in chunk)
        rows.append(f"  {off:04x}  {chunk.hex(' '):<47}  {text}\n")
    return "".join(rows)


def clean(raw: bytes) -> str:
    text = raw.split(b"\0", 1)[0].decode("utf-8", "replace")
    return text.replace("\r\n", "\n").replace("\r", "\n")


class Connection:
    def __init__(self, host: str, port: int, raw: bool) -> None:
        self.raw = raw
        self.buf = bytearray()
        try:
            self.sock = socket.create_connection((host, port), timeout=5)
        except OSError as e:
            raise VConsoleError(f"cannot connect to {host}:{port}: {e.strerror or e}") from None

    def send(self, kind: str, text: str) -> None:
        payload = text.encode() + b"\0"
        data = HEADER.pack(kind.encode(), VERSION, HEADER.size + len(payload), 0) + payload
        if self.raw:
            write(f"-> {kind} v{VERSION} len={len(data)}\n{hexdump(payload)}")
        self.sock.sendall(data)

    def read(self, timeout: float) -> Frame | None:
        deadline = time.monotonic() + timeout
        while True:
            if len(self.buf) >= HEADER.size:
                kind, version, length, handle = HEADER.unpack_from(self.buf)
                if not HEADER.size <= length <= MAX_FRAME:
                    raise VConsoleError(f"bad frame length {length}: not a VConsole2 server?")
                if len(self.buf) >= length:
                    payload = bytes(self.buf[HEADER.size : length])
                    del self.buf[:length]
                    return Frame(kind.decode("latin-1"), version, handle, payload)
            left = deadline - time.monotonic()
            if left <= 0:
                return None
            self.sock.settimeout(left)
            try:
                chunk = self.sock.recv(1 << 16)
            except TimeoutError:
                return None
            if not chunk:
                raise VConsoleError("engine closed the connection")
            self.buf += chunk

    def close(self) -> None:
        self.sock.close()


class Console:
    def __init__(self, channels: bool, raw: bool) -> None:
        self.channels = channels
        self.raw = raw
        self.names: dict[int, str] = {}
        self.bol = True
        self.last = ""

    def name(self, cid: int) -> str:
        return self.names.get(cid, f"#{cid:08x}")

    def handle(self, frame: Frame, show: bool) -> bool:
        if frame.kind == "CHAN":
            (count,) = struct.unpack_from(">H", frame.payload)
            for off in range(2, 2 + count * CHAN_ENTRY, CHAN_ENTRY):
                (cid,) = struct.unpack_from(">I", frame.payload, off)
                self.names[cid] = clean(frame.payload[off + 24 : off + CHAN_ENTRY - 2])
        is_print = frame.kind == "PRNT"
        channel = self.name(struct.unpack_from(">I", frame.payload)[0]) if is_print else ""
        if self.raw:
            tag = f" [{channel}]" if is_print else ""
            write(
                f"<- {frame.kind} v{frame.version} len={HEADER.size + len(frame.payload)}"
                f" handle={frame.handle}{tag}\n{hexdump(frame.payload)}"
            )
        elif is_print and show:
            self.emit(channel, clean(frame.payload[PRNT_TEXT:]))
        return is_print

    def emit(self, channel: str, text: str) -> None:
        out = []
        for piece in LINE.findall(text):
            if self.channels:
                if not self.bol and channel != self.last:
                    out.append("\n")
                    self.bol = True
                if self.bol:
                    out.append(f"[{channel}] ")
            out.append(piece)
            self.bol = piece.endswith("\n")
            self.last = channel
        write("".join(out))

    def finish(self) -> None:
        if not self.bol:
            write("\n")
            self.bol = True


def run(args: argparse.Namespace, console: Console) -> int:
    conn = Connection(args.host, args.port, args.raw)
    try:
        first = conn.read(HANDSHAKE_S)
        if first is None:
            raise VConsoleError(
                f"{args.host}:{args.port} took the connection but sent no handshake in "
                f"{HANDSHAKE_S:g}s: every VConsole slot is taken (default 1, e.g. by the "
                "VConsole2 GUI). Close it or relaunch the engine with -vconmax 2"
            )
        console.handle(first, show=False)
        settle_end = time.monotonic() + SETTLE_MAX_S
        while (left := settle_end - time.monotonic()) > 0:
            frame = conn.read(min(SETTLE_S, left))
            if frame is None:
                break
            console.handle(frame, show=False)

        conn.send("USRN", "vconsole.py")
        for cmd in args.cmd:
            conn.send("CMND", cmd)

        if args.follow:
            while True:
                frame = conn.read(3600)
                if frame is not None:
                    console.handle(frame, show=True)

        deadline = time.monotonic() + args.wait
        quiet_end = time.monotonic() + args.quiet
        while (left := min(deadline, quiet_end) - time.monotonic()) > 0:
            frame = conn.read(left)
            if frame is not None and console.handle(frame, show=True):
                quiet_end = time.monotonic() + args.quiet
        return 0
    finally:
        conn.close()


def main() -> int:
    ap = argparse.ArgumentParser(
        description="Run console commands over VConsole2 and print all console output."
    )
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=29000)
    ap.add_argument(
        "--wait", type=float, default=10.0, help="max seconds to collect output after sending (10)"
    )
    ap.add_argument(
        "--quiet", type=float, default=1.5, help="stop after this many seconds without output (1.5)"
    )
    ap.add_argument("--channels", action="store_true", help="prefix each line with its channel")
    ap.add_argument("--raw", action="store_true", help="dump every frame as hex instead of text")
    ap.add_argument("--follow", action="store_true", help="stream output until Ctrl-C")
    ap.add_argument("cmd", nargs="*", metavar="CMD")
    args = ap.parse_args()
    if not args.cmd and not args.follow:
        ap.error("give at least one CMD, or --follow")

    console = Console(args.channels, args.raw)
    try:
        code = run(args, console)
    except VConsoleError as e:
        console.finish()
        print(f"vconsole: {e}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        code = 0 if args.follow else 130
    except BrokenPipeError:
        os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
        return 0
    console.finish()
    return code


if __name__ == "__main__":
    sys.exit(main())
