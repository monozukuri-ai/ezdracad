"""Independently authored fixtures for best-effort reading, never native evidence.

Two payloads are assembled from scratch with the same content. `best-effort8`
uses the older record layout: 64-byte records, Shift_JIS strings and a font
name that is not UTF-16. `best-effort25u` uses the Unicode record layout:
80-byte records and UTF-16 strings, inside a compressed envelope. Each holds one
object of every kind the best-effort reader decodes, one of a kind it does not,
and one that does not fit its layout.

`best-effort1` is a small drawing the way the first releases saved it: style
tables with fewer rows, leftover bytes wherever nothing is stored, and a
compound file without a class identifier.

`best-effort-pasted6` is a drawing with objects pasted from other programs: a
bitmap picture, a metafile picture and a sheet of an invented program. The
payload ends with their number and list; the compound file has a storage for
each, and one more that no entry of the list names.

`best-effort-leftover20` is a drawing whose table once was longer. The header
still counts the records behind the terminal of the table: copies of records
that moved towards the start, the terminal of the earlier table and erased
objects, the last of which the end of the table cuts.
"""

from __future__ import annotations

import argparse
import struct
import uuid
import zlib
from pathlib import Path

from make_mps_fixtures import wrap_secure_contents
from make_test_fixture import END, FAT, FREE, directory_entry

ROOT = Path(__file__).resolve().parents[1]
LINK = 104
REGION = 0x098D
#: A record holds this many bytes of a string, in both layouts.
STRING_BYTES = 48


class Layout:
    """Record builder for the older (64-byte) or the Unicode (80-byte) layout."""

    def __init__(self, wide):
        self.wide = wide
        self.size = 80 if wide else 64

    def encode(self, value):
        return value.encode("utf-16-le" if self.wide else "cp932")

    def head(self, tag, span=1, *, body=b"", **attributes):
        """An object or attributed part: attribute references and a 48-byte body."""
        layer = attributes.get("layer", 3)
        color = attributes.get("color", 7)
        line_type = attributes.get("line_type", 2)
        width = attributes.get("width", 4)
        link = attributes.get("link", 0)
        # The sheet an object is drawn on: a byte of its own in the Unicode
        # layout, above the nine bits of the layer in the older one.
        segment = attributes.get("segment", 0)
        record = bytearray(self.size)
        if self.wide:
            struct.pack_into(
                "<HxBIBBHIH2xH",
                record,
                0,
                tag,
                segment,
                color,
                line_type,
                width,
                layer,
                span,
                9,
                link,
            )
        else:
            struct.pack_into(
                "<HHBBBxHH2xH",
                record,
                0,
                tag,
                layer | segment << 9,
                color,
                line_type,
                width,
                span,
                9,
                link,
            )
        assert len(body) <= 48
        at = self.size - 48
        record[at : at + len(body)] = body
        return record

    def plain(self, tag, body=b"", header=b""):
        """A continuation or plain part: a 16-byte header, the rest is body."""
        record = bytearray(self.size)
        record[0] = tag
        record[2 : 2 + len(header)] = header
        assert len(body) <= self.size - 16
        record[16 : 16 + len(body)] = body
        return record

    def line(self, start, end, *, tag=2, **attributes):
        body = struct.pack("<6d", *start, *end, 0, 0)
        return [self.head(tag, body=body, **attributes)]

    def line_3d(self, start, end):
        return [self.head(19, body=struct.pack("<6d", *start, *end))]

    def curve(self, tag, center, *tail_values, radius=(), fill=b""):
        """Circle, arc, ellipse or elliptical arc: a head and one continuation."""
        body = struct.pack(f"<{2 + len(radius)}d", *center, *radius)
        tail = struct.pack(f"<{len(tail_values)}d", *tail_values).ljust(32, b"\0")
        return [self.head(tag, 2, body=body), self.plain(0xFE, tail + fill)]

    def point(self, position, kind=1):
        return [self.head(1, body=struct.pack("<2dI", *position, kind))]

    def text(self, value, *, tag=5, origin=0, position=(10.0, 20.0), **attributes):
        body = value if isinstance(value, bytes) else self.encode(value)
        unit = 2 if self.wide else 1
        capacity = STRING_BYTES
        count = (len(body) + unit + capacity - 1) // capacity
        cell = struct.pack("<6d", *position, 0, 2.5, 4.0, 0.25)
        style = struct.pack("<2d", attributes.pop("rotation", 0.0), 5.0)
        # Byte 12 of the first continuation: the sizes are output millimetres.
        sizing = bytes(10) + bytes((attributes.pop("output_size", False),))
        records = [
            self.head(tag, 3 + count, body=cell, **attributes),
            self.plain(0xFE, struct.pack("<HH", len(body) // unit, origin), sizing),
            self.plain(
                0xFE,
                style + self.encode("ＭＳ ゴシック"),
                struct.pack("<HHHBB", 19, 1, 37, 128, 49),
            ),
        ]
        number = bytes((44, 46, 3, 2, 0, 0)) + struct.pack("<d", 1234.5)
        for index in range(count):
            chunk = body[index * capacity : (index + 1) * capacity]
            records.append(self.plain(0xFE, chunk, number if index == 0 else b""))
        return records

    def group(self, tag, body, members, **attributes):
        members = [record for member in members for record in member]
        head = self.head(tag, 1 + len(members), body=body, **attributes)
        return [head, *members]

    def part(self, tag, *values):
        return [self.plain(tag, struct.pack(f"<{len(values)}d", *values))]

    def arrowhead(self, position, angle):
        body = struct.pack("<5dBB", *position, 1.0, 3.0, angle, 5, 0x80)
        return [self.head(0x34, body=body)]

    def insert(self, name, position):
        return [
            self.head(6, 2, body=bytes(16) + self.encode(name)),
            self.plain(0xFE, struct.pack("<6d", *position, 0, 2.0, 2.0, 90.0)),
        ]

    def strings(self, tag, *values):
        """A part of terminated strings and the continuations that hold the rest."""
        data = b"".join(self.encode(value + "\0") for value in values)
        chunks = [
            data[at : at + STRING_BYTES] for at in range(0, len(data), STRING_BYTES)
        ]
        return [self.plain(tag, chunks[0])] + [
            self.plain(0xFE, chunk) for chunk in chunks[1:]
        ]

    def placed_file(self, tag, first, second, *names, parts=()):
        """An image or external reference: two continuations and its file names."""
        names = self.strings(0x4A, *names)
        return [
            self.head(tag, 3 + len(parts) + len(names)),
            self.plain(0xFE, struct.pack("<6d", *first)),
            self.plain(0xFE, struct.pack("<3d", *second)),
            *parts,
            *names,
        ]

    def property(self, tag, owner, name, value):
        """A property: its owner in the head, name and value as strings after it."""
        data = self.encode(name + "\0" + value + "\0")
        chunks = [
            data[at : at + STRING_BYTES] for at in range(0, len(data), STRING_BYTES)
        ]
        head = self.head(
            tag,
            1 + len(chunks),
            body=bytes(16) + owner.encode("ascii"),
            layer=0,
            color=0,
            line_type=0,
            width=0,
        )
        return [head] + [self.plain(0xFE, chunk) for chunk in chunks]

    def sight(self, tag, position, target):
        """A camera or a light: where it stands and what it looks at."""
        return [
            self.head(tag, 3),
            self.plain(0xFE, struct.pack("<6d", *position, *target)),
            self.plain(0xFE),
        ]

    def face(self, z):
        """A closed polyline in space."""
        corners = [(0, 0, z), (4, 0, z), (4, 4, z), (0, 0, z)]
        edges = [
            [self.head(0x0813, body=struct.pack("<6d", *a, *b))]
            for a, b in zip(corners, corners[1:])
        ]
        return self.group(18, bytes((0, 1, 0, 0)), edges)

    def ring(self, points, tag=0x0802):
        return [self.line(a, b, tag=tag) for a, b in zip(points, points[1:])]

    def region(self, flags, color, serial, region, loops):
        """A region bounded by closed polylines; the first is the outer one."""
        body = struct.pack(
            "<BBBxH6xHH", 0, flags, color, serial, region, len(loops) - 1
        )
        loops = [self.group(10, bytes((0, 1, 0, 0)), self.ring(loop)) for loop in loops]
        return self.group(12, body, loops)

    def text_values(self):
        """The same strings, saved the way each layout saves them."""
        if self.wide:
            return "図面 A髙\r2", "58°"
        return "図面 A".encode("cp932") + b'{\\uni"9ad9"}\r2', "58°"

    def records(self):
        square = [(0, 0), (40, 0), (40, 40), (0, 40), (0, 0)]
        hole = [(10, 10), (30, 10), (30, 30), (10, 30), (10, 10)]
        mixed, degrees = self.text_values()
        note = {"position": (60.0, 30.0)}
        sized = {"output_size": True}
        company = "設計室 A"
        # The continuation of this arc keeps leftover bytes in its header.
        arc = self.curve(4, (8.0, 9.0), 2.0, 30.0, 120.0)
        arc[1][1:8] = bytes((0xFF, 0xFF, 0xFF, 0xA0, 0x88, 0xE7, 0x00))
        # A named area: its attribute parts, then the text that labels it. The
        # name part saves a length where an object saves its record count.
        room = self.encode("居室")
        area = self.group(
            12,
            struct.pack("<BBBxHBx6xH", 1, 4, 4, 0, 204, 0),
            [
                self.group(10, bytes((0, 1, 0, 0)), self.ring(hole)),
                [self.plain(0x56, bytes(range(16)))],
                self.part(0x57, 0.0, 0.0, 0.0, 10.0, 10.0),
                self.part(0x5E, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0),
                [self.plain(0x58, room, bytes(12) + struct.pack("<H", len(room)))],
                self.text("居室", origin=5, position=(20.0, 20.0)),
            ],
        )
        gradation = struct.pack(
            "<4d8BB", 0.0, 40.0, 0.0, 0.0, 130, 224, 255, 0, 255, 255, 255, 0, 0
        )
        viewport = [
            self.head(
                29,
                4,
                body=bytes((0, 0x80)) + bytes(30) + struct.pack("<2d", 148.5, 105.0),
                segment=1,
            ),
            self.plain(0xFE, struct.pack("<5d", -4484.0, 9311.0, 0.02, 0.02, 0.0)),
            self.plain(0xFE),
            self.plain(0x52, struct.pack("<4d", 148.5, 105.0, 128.5, 85.0)),
        ]
        layout = [
            self.head(
                30,
                4,
                body=struct.pack("<HH4x2f", 1, 5, 297.0, 210.0),
                layer=0,
                color=0,
                line_type=0,
                width=0,
            ),
            self.plain(0xFE),
            self.plain(0xFE),
            self.plain(0x51, self.encode("配置図")),
        ]
        return [
            self.property(0x33, "DRACAD_SYSTEM_DRAWING_PSET", "会社名", company),
            self.line((1.0, 2.0), (3.0, 4.0)),
            # Filled with an explicit color, 40% transparent.
            self.curve(
                3,
                (5.0, 6.0),
                7.0,
                0.0,
                360.0,
                fill=bytes((0xFD, 0, 40, 0x0C, 10, 20, 30)),
            ),
            arc,
            # Filled with palette color 6, without its outline.
            self.curve(
                7,
                (1.5, 2.5),
                15.0,
                0.0,
                360.0,
                radius=(4.0, 2.0),
                fill=bytes((6, 0, 0, 0x06)),
            ),
            self.curve(8, (1.5, 2.5), 15.0, 10.0, 80.0, radius=(4.0, 2.0)),
            self.point((9.0, 8.0), 3),
            self.text(mixed, origin=9, rotation=30.0),
            self.text(
                "{\\FＭＳ ゴシック|128|49;\\H1.8;\\C016;見出し}"
                "{\\FＭＳ ゴシック|128|49;\\H1.5;\\n本文}"
            ),
            self.group(
                10,
                bytes((0, 5, 4, 0)),
                self.ring(square[:3])
                # The path runs from (40, 40) back to (0, 40): against the angles.
                + [self.curve(0x1804, (20.0, 40.0), 20.0, 180.0, 360.0)],
            ),
            self.group(10, bytes((3, 0, 0, 10)), self.ring(square[:4])),
            # A region hatched with two line families ...
            self.region(1, 0, 1, REGION, [square]),
            self.group(
                13,
                struct.pack("<HH", 0, REGION),
                [
                    [self.head(0x4B, body=struct.pack("<4d", 0.0, 0.0, 5.0, 45.0))],
                    [self.head(0x4B, body=struct.pack("<4d", 0.0, 0.0, 5.0, 135.0))],
                ],
            ),
            # ... a filled one with a hole, and one hatched with a named pattern.
            self.region(5, 6, 0, 0, [square, hole]),
            self.region(3, 0, 2, REGION + 1, [hole]),
            self.group(
                13,
                struct.pack("<HH", 1, REGION + 1),
                [
                    [
                        self.head(
                            0x4C,
                            3,
                            body=struct.pack("<6d", 3.0, 4.0, 0.38, 360.0, 1.0, 90.0),
                        ),
                        self.plain(0x4D, struct.pack("<3d", 0.005, 0.005, 360.0)),
                        self.plain(0x4E, self.encode("断熱材2")),
                    ]
                ],
            ),
            # A linear dimension and the package that draws it.
            self.group(
                26,
                bytes((2, 33, 0, 3, 1, 3, 1, 51)),
                [
                    self.part(0x41, 0.0, 60.0, 40.0, 60.0),
                    self.part(0x43, 0.0, 40.0),
                    self.part(0x43, 40.0, 40.0),
                    self.part(0x44, 3.0, 3.0, 3.0, 3.0),
                    self.text(
                        "40",
                        tag=20,
                        origin=1,
                        position=(20.0, 60.0),
                        link=LINK,
                        **sized,
                    ),
                ],
                link=LINK,
            ),
            self.group(
                48,
                struct.pack("<BBxxI", 3, 0, 1),
                [
                    self.line((0.0, 60.0), (40.0, 60.0), link=LINK),
                    self.line((0.0, 40.0), (0.0, 60.0)),
                    self.point((0.0, 40.0)),
                    self.arrowhead((0.0, 60.0), 180.0),
                    self.arrowhead((40.0, 60.0), 0.0),
                    self.text(
                        "40",
                        tag=20,
                        origin=1,
                        position=(20.0, 60.0),
                        link=LINK,
                        **sized,
                    ),
                ],
            ),
            # An angle dimension keeps its arc.
            self.group(
                26,
                bytes((3, 0x80, 2, 5, 1, 5, 1, 19)),
                [
                    self.part(0x41, 10.0, 0.0, 5.3, 8.5),
                    self.part(0x42, 0.0, 0.0, 10.0, 0.0, 58.0),
                    self.part(0x43, 10.0, 0.0),
                    self.part(0x43, 5.3, 8.5),
                    self.part(0x44, 100.0, 300.0, 100.0, 300.0),
                    self.text(degrees, tag=20, origin=1, link=LINK + 1),
                    self.part(0x50, 1.0, 3.0, 1.0, 3.0),
                ],
                link=LINK + 1,
            ),
            # A leader and the package that draws it.
            self.group(
                27,
                bytes((1, 0x80, 0, 7)) + bytes(12) + struct.pack("<4d", 1, 3, 100, 300),
                [
                    self.part(0x46, 10.0, 10.0, 21.5, 30.0),
                    self.part(0x46, 21.5, 30.0, 60.0, 30.0),
                    self.text("注記", link=LINK + 2, **note),
                ],
                link=LINK + 2,
            ),
            self.group(
                48,
                struct.pack("<BBxxI", 4, 0, 2),
                [
                    self.line((10.0, 10.0), (21.5, 30.0), link=LINK + 2),
                    self.line((21.5, 30.0), (60.0, 30.0)),
                    self.arrowhead((10.0, 10.0), 240.0),
                    self.text("注記", link=LINK + 2, **note),
                ],
            ),
            self.insert("SYM", (100.0, 200.0)),
            self.placed_file(
                25,
                (335.0, 107.0, 0.0, 0.4, 0.4, 1.0),
                (69.0, 49.0, 90.0),
                "写真.tif",
                "E:\\Photo\\",
            ),
            self.placed_file(
                24,
                (1.0, 2.0, 0.0, 1.0, 1.0, 1.0),
                (0.0, 0.0, 30.0),
                "図面枠.mps",
                "D:\\Work\\",
                ".\\",
            ),
            self.line_3d((1.0, 2.0, 3.0), (4.0, 5.0, 6.0)),
            # A named area with a transparent fill, and a gradation hatch.
            area,
            self.group(
                13, struct.pack("<HH", 2, REGION + 2), [[self.plain(0x4F, gradation)]]
            ),
            # A sheet with a window onto the model and a line of its own.
            viewport,
            self.line((10.0, 10.0), (100.0, 50.0), segment=1),
            layout,
            # Parts of a model: a face with a hole, a part from another file,
            # a camera and a light.
            self.group(
                48,
                struct.pack("<BBxxI", 0, 0, 0),
                [
                    self.group(
                        22, struct.pack("<H", 1), [self.face(0.0), self.face(5.0)]
                    ),
                    self.placed_file(
                        23,
                        (10.0, 20.0, 275.0, 1.0, 1.0, 1.0),
                        (0.0, 0.0, 270.0),
                        "椅子.mps",
                        "C:\\Work\\Projects\\Building A\\Parts\\",
                        parts=(self.plain(0x49),),
                    ),
                    self.sight(49, (1.0, 2.0, 3.0), (4.0, 5.0, 6.0)),
                    self.sight(50, (7.0, 8.0, 9.0), (7.0, 8.0, 0.0)),
                ],
            ),
            # A property the way the first releases tag it, and an erased object.
            self.property(0x3F, "DRACAD_SYSTEM", "PSET_LIST", "会社名"),
            self.line((9.0, 9.0), (8.0, 8.0), tag=0),
            [self.head(0x2E)],
            self.curve(4, (0.0, 0.0), -1.0, 0.0, 90.0),
            self.line(
                (7.0, 7.0), (8.0, 8.0), tag=0x2402, color=0, line_type=0, width=255
            ),
        ]

    def block_members(self):
        return self.line((0.0, 0.0), (1.0, 0.0)) + self.curve(
            3, (0.5, 0.0), 0.25, 0.0, 360.0
        )


def make_contents(layout, marker):
    wide = layout.wide
    root = b"".join(record for item in layout.records() for record in item)
    shift = 0x40 if wide else 0
    data = bytearray(8192)
    data[:18] = b"DRACAD for Windows"
    struct.pack_into("<H", data, 0x22, marker)
    struct.pack_into("<2d", data, 0x140 + shift, 0.0, 0.0)
    struct.pack_into("<d", data, 0x178 + shift, 1 / 50)
    # Paper A3 upright, widths by color, and a stated scale of 1:100.
    struct.pack_into("<2I", data, 0x180 + shift, 4, 1)
    struct.pack_into("<4d", data, 0x188 + shift, 420.0, 297.0, -100.0, 14850.0)
    struct.pack_into("<I", data, 0x200 + shift, 1)
    struct.pack_into("<d", data, 0x278 + shift, 0.5)
    comment = layout.encode("改修工事 A棟")
    data[0x350 + shift : 0x350 + shift + len(comment)] = comment
    data += root + layout.plain(0xFF)
    sections = [len(data)]
    # Rows of the Unicode tables are longer and start at index zero.
    long_row, short_row, first = (552, 96, 0) if wide else (64, 64, 1)
    counts = (512, 258, 256, 256) if wide else (255, 255, 32, 16)
    layers = bytearray(counts[0] * long_row)
    at = (3 - first) * long_row
    layers[at + 1] = 0x04
    struct.pack_into("<3H", layers, at + 4, 6, 2, 4)
    name = layout.encode("寸法")
    layers[at + 32 : at + 32 + len(name)] = name
    layers[(5 - first) * long_row + 1] = 0x01
    colors = bytearray(counts[1] * short_row)
    struct.pack_into("<H3B", colors, (7 - first) * short_row + 2, 35, 10, 20, 30)
    line_types = bytearray(counts[2] * long_row)
    struct.pack_into("<3H", line_types, (2 - first) * long_row + 2, 1, 300, 100)
    widths = bytearray(counts[3] * short_row)
    struct.pack_into("<H", widths, (4 - first) * short_row + 2, 50)
    extra = (bytes(13824), bytes(6400)) if wide else (bytes(3312), bytes(4096))
    if wide:
        # Color 256 is a table row here; the older layout keeps it in its tail.
        colors[256 * short_row + 4 : 256 * short_row + 7] = bytes((1, 2, 3))
    for table in (layers, colors, line_types, widths, *extra):
        data += table
        sections.append(len(data))
    data += bytes(1096 if wide else 296)
    block_start = len(data)
    members = layout.block_members()
    header = bytearray(656 if wide else 176)
    name = layout.encode("SYM")
    header[: len(name)] = name
    struct.pack_into("<I", header, 524 if wide else 36, len(members))
    data += header + b"".join(members) + layout.plain(0xFF)
    if wide:
        data += bytes(1024)
    else:
        tail = bytearray(1768)
        struct.pack_into("<4I", tail, 0, 2, 256, 0, 64)
        tail[16 + 4 : 16 + 7] = bytes((1, 2, 3))
        struct.pack_into("<4I", tail, 80, 1, 0, 0, 296)
        struct.pack_into("<4I", tail, 392, 1, 256, 0, 296)
        data += tail
    end = len(data)
    data += bytes(4)
    struct.pack_into("<I7I", data, 0x24, 8192, *sections)
    struct.pack_into("<2I", data, 0x4C, block_start, end)
    struct.pack_into("<I", data, 0x58, len(root) // layout.size)
    return bytes(data)


def make_early_contents():
    """A small drawing as the first releases saved it.

    The style tables have 200 layers, 32 colors, 16 line types and 16 widths;
    bytes that hold nothing keep whatever was there, here 0xCD and 0xFE.
    """
    layout = Layout(False)
    arc = layout.curve(4, (8.0, 9.0), 2.0, 30.0, 120.0)
    arc[1][1:16] = bytes((0xCD,)) * 15
    root = b"".join(
        record
        for item in [
            layout.line(
                (1.0, 2.0), (3.0, 4.0), layer=30, color=9, line_type=1, width=1
            ),
            layout.curve(3, (5.0, 6.0), 7.0, 0.0, 360.0),
            arc,
            layout.text("TILE 300", position=(0.0, 0.0)),
            layout.point((9.0, 8.0), 0),
            layout.line((9.0, 9.0), (8.0, 8.0), tag=0),
        ]
        for record in item
    )
    data = bytearray(8192)
    data[:18] = b"DRACAD for Windows"
    data[19:32] = bytes((0xFE,)) * 13
    struct.pack_into("<H", data, 0x22, 1)
    comment = "300x300mmタイル".encode("cp932")
    data[0x90 : 0x90 + len(comment)] = comment
    struct.pack_into("<d", data, 0x178, 1 / 50)
    struct.pack_into("<2I", data, 0x180, 3, 0)
    struct.pack_into("<4d", data, 0x188, 594.0, 420.0, -14850.0, 14545.0)
    struct.pack_into("<d", data, 0x278, 1.0)
    data += root + layout.plain(0xFF)
    sections = [len(data)]
    filler = 0xCD
    layers = bytearray((filler,)) * (200 * 64)
    for row in range(200):
        at = row * 64
        layers[at + 1 : at + 8] = bytes((0, 0, 0, 1, 0, 1, 0))
        layers[at + 32] = 0
    layers[1] = 0x04
    # Every row is set as far as its fields go; the rest of it keeps the filler.
    colors = bytearray((filler,)) * (32 * 64)
    for row in range(32):
        struct.pack_into("<H4B", colors, row * 64 + 2, 10, 0, 0, 0, 2)
    for row, (pen, rgb) in enumerate([(10, (0, 0, 255)), (15, (255, 0, 0))]):
        struct.pack_into("<H4B", colors, row * 64 + 2, pen, *rgb, 2)
    struct.pack_into("<H4B", colors, 8 * 64 + 2, 10, 0, 0, 128, 2)
    line_types = bytearray((filler,)) * (16 * 64)
    for row in range(16):
        # A style number and the zero that ends an empty pattern.
        struct.pack_into("<2H", line_types, row * 64 + 2, 0, 0)
    struct.pack_into("<7H", line_types, 64 + 2, 1, 100, 200, 200, 200, 100, 0)
    widths = bytearray((filler,)) * (16 * 64)
    for row, width in enumerate(
        (1, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 60, 70, 80, 90, 100)
    ):
        struct.pack_into("<H", widths, row * 64 + 2, width)
    for table in (layers, colors, line_types, widths, bytes(5888), bytes(4096)):
        data += table
        sections.append(len(data))
    data += bytes(9472)
    end = len(data)
    data += bytes(4)
    struct.pack_into("<I7I", data, 0x24, 8192, *sections)
    struct.pack_into("<I", data, 0x50, end)
    struct.pack_into("<I", data, 0x58, len(root) // 64)
    return bytes(data)


CLASS_IDENTIFIER = uuid.UUID("0d4c9b60-7843-11cf-1234-56789abcdeff")


def wrap_contents(contents, class_identifier=CLASS_IDENTIFIER):
    """An independently assembled compound file with one regular stream.

    The directory comes first, then as many sectors of the allocation table as
    the stream needs, then the stream. `None` leaves the root without a class
    identifier, as the first releases saved their drawings.
    """
    assert len(contents) >= 4096
    stream = (len(contents) + 511) // 512
    tables = 1
    while 1 + tables + stream > tables * 128:
        tables += 1
    assert tables <= 109
    header = bytearray(512)
    header[:8] = bytes.fromhex("d0cf11e0a1b11ae1")
    struct.pack_into("<HHHHH", header, 24, 0x3E, 3, 0xFFFE, 9, 6)
    struct.pack_into("<IIIIIIIII", header, 40, 0, tables, 0, 0, 4096, END, 0, END, 0)
    struct.pack_into(
        "<109I", header, 76, *range(1, 1 + tables), *([FREE] * (109 - tables))
    )
    first = 1 + tables
    root = directory_entry("Root Entry", 5, child=1, sector=END)
    if class_identifier is not None:
        root[80:96] = class_identifier.bytes_le
    directory = (
        root
        + directory_entry("Contents", 2, sector=first, size=len(contents))
        + bytes(256)
    )
    entries = [END, *([FAT] * tables), *range(first + 1, first + stream), END]
    table = struct.pack(
        f"<{tables * 128}I", *entries, *([FREE] * (tables * 128 - len(entries)))
    )
    return bytes(header) + directory + table + contents.ljust(stream * 512, b"\0")


def bitmap_file(width, height):
    """An authored two-color bitmap file: a frame and one diagonal."""
    stride = (width + 31) // 32 * 4
    rows = []
    for y in range(height):
        row = bytearray(b"\xff" * stride)
        for x in range(width):
            frame = x < 4 or y < 4 or x >= width - 4 or y >= height - 4
            if frame or abs(x * height - y * width) < 2 * width:
                row[x // 8] &= ~(0x80 >> x % 8)
        rows.append(bytes(row))
    pixels = b"".join(rows)
    header = struct.pack("<2sIHHI", b"BM", 62 + len(pixels), 0, 0, 62)
    info = struct.pack(
        "<IiiHHIIiiII", 40, width, height, 1, 1, 0, len(pixels), 3780, 3780, 2, 2
    )
    palette = bytes((0, 0, 0, 0, 255, 255, 255, 0))
    return header + info + palette + pixels


def class_stream(class_identifier, user_type, clipboard_format, program):
    """The stream that names the kind of a pasted object."""

    def text(value):
        value = value.encode("ascii") + b"\0"
        return struct.pack("<I", len(value)) + value

    return (
        struct.pack("<III", 0xFFFE0001, 0x00000A03, 0xFFFFFFFF)
        + class_identifier.bytes_le
        + text(user_type)
        + struct.pack("<II", 0xFFFFFFFF, clipboard_format)
        + text(program)
        + struct.pack("<IIII", 0x71B239F4, 0, 0, 0)
    )


BITMAP_PICTURE = uuid.UUID("00000316-0000-0000-c000-000000000046")
METAFILE_PICTURE = uuid.UUID("00000315-0000-0000-c000-000000000046")
#: Class of an invented program; no application registers it.
EXAMPLE_SHEET = uuid.UUID("5e2f3a10-9b1c-4c1e-8a44-0123456789ab")
#: A metafile picture that draws nothing: only the header of its frame.
EMPTY_METAFILE = struct.pack("<IH4hHIH", 0x9AC6CDD7, 0, 0, 0, 300, 200, 1440, 0, 0)
PASTED_PICTURE = bitmap_file(400, 300)
#: Top left corner, width and height of each pasted object by its number.
PASTED_RECTANGLES = {
    1: (20.0, 250.0, 400 / 96 * 25.4 * 0.5, 300 / 96 * 25.4 * 0.5),
    2: (100.0, 250.0, 60.0, 40.0),
    4: (200.0, 250.0, 30.0, 20.0),
}


def pasted_list(entries):
    """The list after the drawing: one entry per `(item, object, natural, scale)`."""
    data = bytearray()
    for index, (item, number, natural, scale) in enumerate(entries):
        data += (
            struct.pack("<HHH", 0xFFFF, 0, 9) + b"CRectItem"
            if index == 0
            else struct.pack("<H", 0x8001)
        )
        left, top, width, height = PASTED_RECTANGLES[number]
        view = (
            round(left),
            round(297 - top),
            round(left + width),
            round(297 - top + height),
        )
        data += struct.pack("<IIIHI", 256, item, 0, 0, 1)
        data += struct.pack("<H4i2II", 0x5501, *view, *natural, number)
        data += struct.pack("<6d", left, top, width, height, *scale)
    return bytes(data)


def make_pasted_contents():
    """A sheet with three pasted objects between its lines and its title."""
    layout = Layout(False)

    def pasted(number):
        body = struct.pack("<4dI", *PASTED_RECTANGLES[number], number)
        return [layout.head(32, body=body, layer=5, color=2, line_type=1, width=1)]

    root = b"".join(
        record
        for item in [
            layout.line((10.0, 10.0), (410.0, 10.0)),
            pasted(1),
            layout.text("PASTED", position=(20.0, 20.0)),
            pasted(2),
            pasted(4),
            layout.line((10.0, 287.0), (410.0, 287.0)),
        ]
        for record in item
    )
    data = bytearray(8192)
    data[:18] = b"DRACAD for Windows"
    struct.pack_into("<H", data, 0x22, 6)
    struct.pack_into("<d", data, 0x178, 1.0)
    # Paper A3 lying, at full size, with its top left corner at (0, 297).
    struct.pack_into("<2I", data, 0x180, 4, 0)
    struct.pack_into("<4d", data, 0x188, 420.0, 297.0, 0.0, 297.0)
    struct.pack_into("<d", data, 0x278, 1.0)
    data += root + layout.plain(0xFF)
    sections = [len(data)]
    for size in (255 * 64, 255 * 64, 32 * 64, 16 * 64, 3312, 4096):
        data += bytes(size)
        sections.append(len(data))
    # No block definitions: the tail follows a fixed empty prefix.
    data += bytes(296)
    tail = bytearray(1768)
    struct.pack_into("<4I", tail, 0, 2, 256, 0, 64)
    data += tail
    end = len(data)
    entries = [
        (2, 1, (round(400 / 96 * 2540), round(300 / 96 * 2540)), (0.5, 0.5)),
        (3, 2, (6000, 4000), (1.0, 1.0)),
        (6, 4, (0, 0), (1.0, 1.0)),
    ]
    data += struct.pack("<I", len(entries)) + pasted_list(entries)
    struct.pack_into("<I7I", data, 0x24, 8192, *sections)
    struct.pack_into("<2I", data, 0x4C, 0, end)
    struct.pack_into("<I", data, 0x58, len(root) // layout.size)
    return bytes(data)


def make_leftover_contents():
    """A sheet whose table once was longer: records stay behind its terminal."""
    layout = Layout(False)
    frame = [
        layout.line((10.0, 10.0), (410.0, 10.0)),
        layout.line((410.0, 10.0), (410.0, 287.0)),
        layout.line((410.0, 287.0), (10.0, 287.0)),
        layout.line((10.0, 287.0), (10.0, 10.0)),
    ]
    title = layout.text("KEPT", position=(20.0, 20.0))
    circle = layout.curve(3, (210.0, 148.5), 40.0, 0.0, 360.0)
    live = [record for item in [*frame, title, circle] for record in item]
    # The earlier table held a diagonal and a second text in front of the
    # title. Erasing them moved the title and the circle towards the start;
    # their old records stayed, and so did the terminal of that table, which
    # had taken the place of an object and kept the rest of its header.
    earlier_terminal = layout.head(2, layer=9, color=3)
    earlier_terminal[0] = 0xFF
    # An even longer table left erased objects behind that terminal. The last
    # one states more records than the table has left.
    erased = layout.head(0, 28, layer=1, color=1)
    leftover = [
        record
        for item in [
            title,
            circle,
            [earlier_terminal],
            layout.line((60.0, 60.0), (360.0, 240.0)),
            layout.text("GONE", position=(60.0, 250.0)),
            [erased, layout.plain(0xFE), layout.plain(0xFE)],
        ]
        for record in item
    ]
    data = bytearray(8192)
    data[:18] = b"DRACAD for Windows"
    struct.pack_into("<H", data, 0x22, 20)
    struct.pack_into("<d", data, 0x178, 1.0)
    # Paper A3 lying, at full size, with its top left corner at (0, 297).
    struct.pack_into("<2I", data, 0x180, 4, 0)
    struct.pack_into("<4d", data, 0x188, 420.0, 297.0, 0.0, 297.0)
    struct.pack_into("<d", data, 0x278, 1.0)
    data += b"".join(live) + layout.plain(0xFF) + b"".join(leftover)
    sections = [len(data)]
    for size in (255 * 64, 255 * 64, 32 * 64, 16 * 64, 3312, 4096):
        data += bytes(size)
        sections.append(len(data))
    # No block definitions: the tail follows a fixed empty prefix.
    data += bytes(296)
    tail = bytearray(1768)
    struct.pack_into("<4I", tail, 0, 2, 256, 0, 64)
    data += tail
    end = len(data)
    data += bytes(4)
    struct.pack_into("<I7I", data, 0x24, 8192, *sections)
    struct.pack_into("<2I", data, 0x4C, 0, end)
    # The header counts every record of the table but the last.
    struct.pack_into("<I", data, 0x58, len(live) + len(leftover))
    return bytes(data)


def wrap_storages(contents, storages, class_identifier=CLASS_IDENTIFIER):
    """An independently assembled compound file with storages next to the drawing.

    `storages` lists `(name, class identifier, {stream name: bytes})`. Streams
    shorter than 4096 bytes share the short-stream container, as the format
    asks. The sectors are, in order: the allocation table, the directory, the
    short-stream table, the short-stream container and the regular streams.
    """

    def key(name):
        return (len(name), name.upper())

    # Numbered in this order: the root, the drawing, then every storage
    # followed by its streams.
    entries = [{"name": "Root Entry", "kind": 5, "clsid": class_identifier}]
    entries.append({"name": "Contents", "kind": 2, "data": contents})
    top = [1]
    for name, clsid, streams in storages:
        top.append(len(entries))
        storage = {"name": name, "kind": 1, "clsid": clsid}
        entries.append(storage)
        members = []
        for stream, data in streams.items():
            members.append(len(entries))
            entries.append({"name": stream, "kind": 2, "data": data})
        storage["members"] = members
    entries[0]["members"] = top
    # Siblings are a chain to the right in name order: shorter names first.
    for entry in entries:
        members = sorted(
            entry.get("members", ()), key=lambda index: key(entries[index]["name"])
        )
        entry["child"] = members[0] if members else FREE
        for current, following in zip(members, members[1:]):
            entries[current]["right"] = following

    short = bytearray()
    short_table = []
    regular = []
    for entry in entries:
        data = entry.get("data")
        if data is None:
            continue
        if len(data) < 4096:
            first = len(short) // 64
            count = (len(data) + 63) // 64
            entry["start"] = first if count else END
            short_table += (
                [*range(first + 1, first + count), END][-count:] if count else []
            )
            short += data.ljust(count * 64, b"\0")
        else:
            regular.append(entry)
    directory_sectors = (len(entries) + 3) // 4
    short_table_sectors = (len(short_table) + 127) // 128
    short_sectors = (len(short) + 511) // 512
    regular_sectors = [(len(entry["data"]) + 511) // 512 for entry in regular]
    rest = (
        directory_sectors + short_table_sectors + short_sectors + sum(regular_sectors)
    )
    tables = 1
    while tables + rest > tables * 128:
        tables += 1
    assert tables <= 109

    table = [FAT] * tables
    sectors = []

    def chain(count):
        first = len(table)
        table.extend([*range(first + 1, first + count), END][-count:] if count else [])
        return first if count else END

    directory_start = chain(directory_sectors)
    short_table_start = chain(short_table_sectors)
    entries[0]["start"] = chain(short_sectors)
    entries[0]["size"] = len(short)
    for entry, count in zip(regular, regular_sectors):
        entry["start"] = chain(count)

    directory = bytearray()
    for entry in entries:
        data = entry.get("data")
        record = directory_entry(
            entry["name"],
            entry["kind"],
            child=entry.get("child", FREE),
            sector=entry.get("start", 0),
            size=entry.get("size", 0 if data is None else len(data)),
        )
        struct.pack_into("<I", record, 72, entry.get("right", FREE))
        if entry.get("clsid") is not None:
            record[80:96] = entry["clsid"].bytes_le
        directory += record
    sectors.append(bytes(directory).ljust(directory_sectors * 512, b"\0"))
    sectors.append(
        struct.pack(
            f"<{short_table_sectors * 128}I",
            *short_table,
            *([FREE] * (short_table_sectors * 128 - len(short_table))),
        )
    )
    sectors.append(bytes(short).ljust(short_sectors * 512, b"\0"))
    for entry, count in zip(regular, regular_sectors):
        sectors.append(entry["data"].ljust(count * 512, b"\0"))

    header = bytearray(512)
    header[:8] = bytes.fromhex("d0cf11e0a1b11ae1")
    struct.pack_into("<HHHHH", header, 24, 0x3E, 3, 0xFFFE, 9, 6)
    struct.pack_into(
        "<IIIIIIIII",
        header,
        40,
        0,
        tables,
        directory_start,
        0,
        4096,
        short_table_start,
        short_table_sectors,
        END,
        0,
    )
    struct.pack_into("<109I", header, 76, *range(tables), *([FREE] * (109 - tables)))
    allocation = struct.pack(
        f"<{tables * 128}I", *table, *([FREE] * (tables * 128 - len(table)))
    )
    return bytes(header) + allocation + b"".join(sectors)


def pasted_storages():
    picture = class_stream(
        BITMAP_PICTURE, "Picture (Device Independent Bitmap)", 8, "StaticDib"
    )
    metafile = class_stream(METAFILE_PICTURE, "Picture (Metafile)", 3, "StaticMetafile")
    link = struct.pack("<IIIII", 0x02000001, 0, 0, 0, 0)
    return [
        # Left over from an object that is no longer in the drawing.
        (
            "Embedding 1",
            METAFILE_PICTURE,
            {"\x01Ole": link, "\x01CompObj": metafile, "CONTENTS": EMPTY_METAFILE},
        ),
        (
            "Embedding 2",
            BITMAP_PICTURE,
            {"\x01Ole": link, "\x01CompObj": picture, "CONTENTS": PASTED_PICTURE},
        ),
        (
            "Embedding 3",
            EXAMPLE_SHEET,
            {
                "\x01Ole": link,
                "\x01CompObj": class_stream(
                    EXAMPLE_SHEET, "Example Sheet", 0x0E, "Example.Sheet.1"
                ),
                "Sheet": b"A1=1\nA2=2\n",
            },
        ),
        (
            "Embedding 6",
            METAFILE_PICTURE,
            {"\x01Ole": link, "\x01CompObj": metafile, "CONTENTS": EMPTY_METAFILE},
        ),
    ]


def unicode_envelope(contents):
    """An authored one-member compressed envelope of the Unicode layout."""
    prefix = bytearray(122)
    struct.pack_into("<III", prefix, 0, 1, 1, 1)
    struct.pack_into("<H", prefix, 18, 2)
    encoded = zlib.compress(contents, 9)
    return bytes(prefix) + struct.pack("<II", len(contents), len(encoded)) + encoded


def fixtures():
    narrow = make_contents(Layout(False), 8)
    wide = make_contents(Layout(True), 25)
    pasted = make_pasted_contents()
    leftover = make_leftover_contents()
    return {
        "best-effort8.bin": narrow,
        "best-effort8.cfb": wrap_contents(narrow),
        "best-effort25u.mpuw": wrap_secure_contents(unicode_envelope(wide)),
        "best-effort1.cfb": wrap_contents(make_early_contents(), None),
        "best-effort-pasted6.bin": pasted,
        "best-effort-pasted6.cfb": wrap_storages(pasted, pasted_storages()),
        "best-effort-leftover20.bin": leftover,
        "best-effort-leftover20.cfb": wrap_contents(leftover),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for name, value in fixtures().items():
        path = ROOT / "tests/fixtures" / name
        if args.check:
            assert path.read_bytes() == value, path
        else:
            with path.open("xb") as stream:
                stream.write(value)
    print(
        "Best-effort fixtures verified"
        if args.check
        else "Best-effort fixtures authored"
    )


if __name__ == "__main__":
    main()
