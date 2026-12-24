#!/usr/bin/env python3
"""Makes phone.heic, a photo as phones store it: four HEVC tiles in a grid,
cut to 120 by 88 and turned a quarter to the left for display. The stored
picture is red, green / blue, white from the top left, so the shown one is
88 by 120 with green, white / red, blue.

Needs FFmpeg with libx265:  python3 make_heic.py phone.heic
"""
import struct
import subprocess
import sys

COLORS = ["red", "lime", "blue", "white"]
TILE = 64


def box(kind, *parts):
    body = b"".join(parts)
    return struct.pack(">I", 8 + len(body)) + kind + body


def full(kind, version, flags, *parts):
    return box(kind, struct.pack(">I", version << 24 | flags), *parts)


def find(data, kind):
    at = data.index(kind)
    size = struct.unpack(">I", data[at - 4:at])[0]
    return data[at - 4:at - 4 + size]


def tile(color):
    """The configuration and the one sample of a still picture."""
    mp4 = subprocess.run(
        ["ffmpeg", "-loglevel", "error", "-f", "lavfi",
         "-i", f"color={color}:s={TILE}x{TILE}", "-frames:v", "1",
         "-pix_fmt", "yuv420p", "-c:v", "libx265", "-tag:v", "hvc1",
         "-x265-params", "log-level=none:info=0:keyint=1",
         "-movflags", "frag_keyframe+empty_moov", "-f", "mp4", "-"],
        check=True, capture_output=True).stdout
    sample = find(mp4, b"mdat")[8:]
    return find(mp4, b"hvcC"), sample


tiles = [tile(c) for c in COLORS]
grid = struct.pack(">BBBBHH", 0, 0, 1, 1, 120, 88)
payloads = [s for _, s in tiles] + [grid]
GRID = 5
infe = [full(b"infe", 2, 1, struct.pack(">HH", i, 0), b"hvc1", b"\0") for i in range(1, 5)]
infe.append(full(b"infe", 2, 0, struct.pack(">HH", GRID, 0), b"grid", b"\0"))
properties = box(
    b"ipco", tiles[0][0],
    full(b"ispe", 0, 0, struct.pack(">II", TILE, TILE)),
    full(b"ispe", 0, 0, struct.pack(">II", 120, 88)),
    box(b"irot", b"\1"))
links = b"".join(struct.pack(">HBBB", i, 2, 0x81, 2) for i in range(1, 5))
links += struct.pack(">HBBB", GRID, 2, 3, 0x84)


def meta(start):
    places, at = b"", start
    for i, p in enumerate(payloads, 1):
        places += struct.pack(">HHHII", i, 0, 1, at, len(p))
        at += len(p)
    return full(
        b"meta", 0, 0,
        full(b"hdlr", 0, 0, bytes(4), b"pict", bytes(13)),
        full(b"pitm", 0, 0, struct.pack(">H", GRID)),
        full(b"iloc", 0, 0, b"\x44\0", struct.pack(">H", GRID), places),
        full(b"iinf", 0, 0, struct.pack(">H", GRID), *infe),
        full(b"iref", 0, 0, box(b"dimg", struct.pack(">HH4H", GRID, 4, 1, 2, 3, 4))),
        box(b"iprp", properties,
            full(b"ipma", 0, 0, struct.pack(">I", GRID), links)))


head = box(b"ftyp", b"heic", bytes(4), b"mif1heic")
start = len(head) + len(meta(0)) + 8
with open(sys.argv[1], "wb") as f:
    f.write(head + meta(start) + box(b"mdat", *payloads))
