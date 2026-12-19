"""Regenerate icon.ico and icon.res from icon.png (needs Pillow).

icon.res is the Windows icon resource that build.rs hands to the MSVC linker,
so the .exe (and a pinned taskbar entry) shows the app icon without rc.exe.
Run from this directory: python make_icon_res.py
"""
import struct
from PIL import Image

SIZES = [16, 20, 24, 32, 40, 48, 64, 256]


def entry(rtype, name, data, flags, lang=0x0409):
    header = struct.pack("<II HH HH IHHII", len(data), 32, 0xFFFF, rtype,
                         0xFFFF, name, 0, flags, lang, 0, 0)
    return header + data + b"\0" * (-len(data) % 4)


def res_from_ico(ico):
    _, _, count = struct.unpack_from("<HHH", ico)
    out = entry(0, 0, b"", 0, 0)
    group = struct.pack("<HHH", 0, 1, count)
    for i in range(count):
        fields = struct.unpack_from("<BBBBHHII", ico, 6 + 16 * i)
        size, offset = fields[6], fields[7]
        out += entry(3, i + 1, ico[offset:offset + size], 0x1010)
        group += struct.pack("<BBBBHHIH", *fields[:7], i + 1)
    return out + entry(14, 1, group, 0x1030)


if __name__ == "__main__":
    Image.open("icon.png").save("icon.ico", sizes=[(s, s) for s in SIZES])
    with open("icon.ico", "rb") as f:
        res = res_from_ico(f.read())
    with open("icon.res", "wb") as f:
        f.write(res)
    # Self-check: one RT_GROUP_ICON listing every RT_ICON.
    assert res.count(struct.pack("<HHHH", 0xFFFF, 3, 0xFFFF, 1)) == 1
    assert struct.pack("<HHH", 0, 1, len(SIZES)) in res
