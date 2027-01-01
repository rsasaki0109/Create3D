"""Takes the outlines of letters out of the Inter typeface, for the `text` shape.

    python extract.py Inter-Regular.otf regular.bin

Needs fonttools and uharfbuzz. All numbers in the output are little-endian:
u16 height of capitals, u16 count of letters, then for each, in order of its code: u32 code,
u16 advance, u8 count of outlines, and for each of these u16 count of points, then i16 x, i16 y,
u8 kind: 0 on the outline, 1 control point of a cubic curve. At last u32 count of pairs that are
set closer or wider, then for each u16 first and u16 second letter, by place in the list, i16 by
how much.
"""
import struct
import sys

import uharfbuzz as hb
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.ttLib import TTFont

RANGES = [(0x20, 0x7E), (0xA0, 0x17F), (0x386, 0x3CE), (0x400, 0x45F), (0x490, 0x491)]
OTHERS = "–—‘’‚“”„†‡•…‰‹›€₤₩₿№™←↑→↓↔↕−×÷≈≠≤≥∞√"
CLOSE = [(0x20, 0x7E), (0xC0, 0xFF), (0x391, 0x3CE), (0x410, 0x44F)]


def main(source, target):
    font = TTFont(source)
    letters, names = font.getGlyphSet(), font.getBestCmap()
    codes = {c for a, b in RANGES for c in range(a, b + 1)} | {ord(c) for c in OTHERS}
    codes = sorted(c for c in codes if c in names)
    out = struct.pack("<HH", font["OS/2"].sCapHeight, len(codes))
    for code in codes:
        pen = DecomposingRecordingPen(letters)
        letters[names[code]].draw(pen)
        outlines = []
        for step, points in pen.value:
            if step == "moveTo":
                outlines.append([(*points[0], 0)])
            elif step == "lineTo":
                outlines[-1].append((*points[0], 0))
            elif step == "curveTo":
                assert len(points) == 3
                outlines[-1] += [(*points[0], 1), (*points[1], 1), (*points[2], 0)]
            else:
                assert step in ("closePath", "endPath"), step
        for outline in outlines:
            if outline[0] == outline[-1]:
                outline.pop()
        out += struct.pack("<IHB", code, round(letters[names[code]].width), len(outlines))
        for outline in outlines:
            out += struct.pack("<H", len(outline))
            for x, y, kind in outline:
                out += struct.pack("<hhB", round(x), round(y), kind)

    shaper = hb.Font(hb.Face(hb.Blob.from_file_path(source)))

    def width(text):
        buffer = hb.Buffer()
        buffer.add_str(text)
        buffer.guess_segment_properties()
        hb.shape(shaper, buffer, {"kern": True, "calt": False, "liga": False, "ccmp": False})
        return [p.x_advance for p in buffer.glyph_positions]

    pairs = []
    for block in CLOSE:
        # Letters of one script go together, and all with the signs of the first block.
        own = [c for c in codes if block[0] <= c <= block[1]]
        signs = [c for c in codes if c <= 0x7E]
        for a, b in {(a, b) for x, y in ((own, own), (own, signs), (signs, own)) for a in x for b in y}:
            both, one = width(chr(a) + chr(b)), width(chr(a))
            if len(both) == 2 and both[0] != one[0]:
                pairs.append((codes.index(a), codes.index(b), both[0] - one[0]))
    pairs = sorted(set(pairs))
    out += struct.pack("<I", len(pairs)) + b"".join(struct.pack("<HHh", *p) for p in pairs)
    open(target, "wb").write(out)
    print(len(codes), "letters,", len(pairs), "pairs,", len(out), "bytes")


main(*sys.argv[1:3])
