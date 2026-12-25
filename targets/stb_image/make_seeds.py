#!/usr/bin/env python3
"""Writes one tiny valid image per format into seeds/."""
import struct, zlib, os
out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "seeds")
os.makedirs(out, exist_ok=True)

def save(name, data):
    with open(os.path.join(out, name), "wb") as f:
        f.write(data)

def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

def png(colour, depth, rows, extra=b"", interlace=0, w=8, h=8):
    ihdr = struct.pack(">IIBBBBB", w, h, depth, colour, 0, 0, interlace)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + extra
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))

rgb = b"".join(bytes([y % 5]) + bytes((x * y) & 255 for x in range(24)) for y in range(8))
save("rgb.png", png(2, 8, rgb))
indexed = b"".join(bytes([0]) + bytes([0x1b, 0xe4]) for _ in range(8))
save("palette.png", png(3, 2, indexed, chunk(b"PLTE", bytes(range(12))) + chunk(b"tRNS", b"\0\x80")))
save("bmp24.bmp", b"BM" + struct.pack("<IHHI", 54 + 48, 0, 0, 54)
     + struct.pack("<IiiHHIIiiII", 40, 4, 4, 1, 24, 0, 48, 0, 0, 0, 0) + bytes(range(48)))
save("rle.tga", struct.pack("<BBBHHBHHHHBB", 0, 0, 10, 0, 0, 0, 0, 0, 4, 4, 24, 0)
     + b"\x87\x01\x02\x03" + b"\x07" + bytes(range(24)))
save("two.gif", b"GIF89a" + struct.pack("<HHBBB", 4, 4, 0x91, 0, 0) + bytes(range(12))
     + b"\x21\xf9\x04\x01\0\0\0\0" + b"\x2c" + struct.pack("<HHHHB", 0, 0, 4, 4, 0)
     + b"\x02\x05\x84\x8f\xa9\xcb\x05\0" + b"\x3b")
save("raw.psd", b"8BPS" + struct.pack(">H6xHIIHH", 1, 3, 4, 4, 8, 3) + b"\0" * 12
     + struct.pack(">H", 0) + bytes(range(48)))
save("tiny.pgm", b"P5\n4 4\n255\n" + bytes(range(16)))
save("tiny.pic", b"\x53\x80\xf6\x34" + b"\0" * 84 + b"PICT" + struct.pack(">HHIHH", 4, 4, 0, 3, 0)
     + b"\0\x08\0\xe0" + bytes(range(48)))
