//! Tests of the best-effort reader over independently authored payloads.
//!
//! Every payload is assembled here from the documented layout, in the older
//! 64-byte record layout or in the Unicode 80-byte one. None is a drawing
//! saved by the application.

use std::io::{Cursor, Write};

use super::*;
use crate::DracadError;

type Record = Vec<u8>;

/// Record builder for one of the two layouts.
#[derive(Clone, Copy)]
struct Shape {
    wide: bool,
}

const NARROW: Shape = Shape { wide: false };
const WIDE: Shape = Shape { wide: true };

fn floats(values: &[f64]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

impl Shape {
    fn size(self) -> usize {
        if self.wide {
            80
        } else {
            64
        }
    }

    /// An object or attributed part: layer 3, color 7, line type 2, width 4,
    /// group 9 and a 48-byte body.
    fn object(self, tag: u16, span: u16, body: &[u8]) -> Record {
        let mut record = vec![0; self.size()];
        record[..2].copy_from_slice(&tag.to_le_bytes());
        if self.wide {
            record[4..8].copy_from_slice(&7u32.to_le_bytes());
            record[8] = 2;
            record[9] = 4;
            record[10..12].copy_from_slice(&3u16.to_le_bytes());
            record[12..16].copy_from_slice(&u32::from(span).to_le_bytes());
            record[16..18].copy_from_slice(&9u16.to_le_bytes());
            record[32..32 + body.len()].copy_from_slice(body);
        } else {
            record[2..4].copy_from_slice(&3u16.to_le_bytes());
            record[4] = 7;
            record[5] = 2;
            record[6] = 4;
            record[8..10].copy_from_slice(&span.to_le_bytes());
            record[10..12].copy_from_slice(&9u16.to_le_bytes());
            record[16..16 + body.len()].copy_from_slice(body);
        }
        record
    }

    /// Set the layer, color, line type and width fields of an object record.
    /// `layer` carries the sheet number above its nine bits, as the older
    /// layout saves it; the Unicode layout has a byte for the sheet.
    fn style(self, record: &mut Record, layer: u16, color: u8, line_type: u8, width: u8) {
        if self.wide {
            record[3] = (layer >> 9) as u8;
            record[4..8].copy_from_slice(&u32::from(color).to_le_bytes());
            record[8] = line_type;
            record[9] = width;
            record[10..12].copy_from_slice(&(layer & 0x01ff).to_le_bytes());
        } else {
            record[2..4].copy_from_slice(&layer.to_le_bytes());
            record[4] = color;
            record[5] = line_type;
            record[6] = width;
        }
    }

    fn link(self, mut records: Vec<Record>, link: u16) -> Vec<Record> {
        let at = if self.wide { 20 } else { 14 };
        records[0][at..at + 2].copy_from_slice(&link.to_le_bytes());
        records
    }

    /// A continuation or plain part: a 16-byte header and the rest as body.
    fn plain(self, tag: u8, header: &[u8], body: &[u8]) -> Record {
        let mut record = vec![0; self.size()];
        record[0] = tag;
        record[2..2 + header.len()].copy_from_slice(header);
        record[16..16 + body.len()].copy_from_slice(body);
        record
    }

    fn continuation(self, body: &[u8]) -> Record {
        self.plain(0xfe, &[], body)
    }

    fn line(self, tag: u16, start: [f64; 2], end: [f64; 2]) -> Vec<Record> {
        vec![self.object(
            tag,
            1,
            &floats(&[start[0], start[1], end[0], end[1], 0.0, 0.0]),
        )]
    }

    /// Circle, arc, ellipse or elliptical arc: a head and one continuation.
    fn curve(self, tag: u16, head: &[f64], tail: &[f64]) -> Vec<Record> {
        vec![
            self.object(tag, 2, &floats(head)),
            self.continuation(&floats(tail)),
        ]
    }

    fn encode(self, text: &str) -> Vec<u8> {
        if self.wide {
            text.encode_utf16().flat_map(u16::to_le_bytes).collect()
        } else {
            // Tests of the older layout pass ASCII or ready-made Shift_JIS bytes.
            text.as_bytes().to_vec()
        }
    }

    fn text_bytes(self, tag: u16, body: &[u8], font: &[u8], origin: u16) -> Vec<Record> {
        let unit = if self.wide { 2 } else { 1 };
        // A record holds 48 bytes of a string in both layouts.
        let capacity = 48;
        let body_records = (body.len() + unit).div_ceil(capacity);
        let mut records = vec![self.object(
            tag,
            3 + body_records as u16,
            &floats(&[10.0, 20.0, 0.0, 2.5, 4.0, 0.25]),
        )];
        let mut layout = [0u8; 4];
        layout[..2].copy_from_slice(&((body.len() / unit) as u16).to_le_bytes());
        layout[2..].copy_from_slice(&origin.to_le_bytes());
        // A numeric text is sized on the output sheet: byte 12 of this record.
        let mut sizing = [0u8; 11];
        sizing[10] = u8::from(tag as u8 == 20);
        records.push(self.plain(0xfe, &sizing, &layout));
        let mut style = floats(&[30.0, 5.0]);
        style.extend_from_slice(font);
        // Unit 19, item 1, flags 37, character set 128, family 49.
        records.push(self.plain(0xfe, &[19, 0, 1, 0, 37, 0, 128, 49], &style));
        for index in 0..body_records {
            let chunk =
                &body[(index * capacity).min(body.len())..body.len().min((index + 1) * capacity)];
            let mut header = vec![0u8; 14];
            if index == 0 {
                header[..4].copy_from_slice(&[44, 46, 3, 2]);
                header[6..14].copy_from_slice(&1234.5f64.to_le_bytes());
            }
            records.push(self.plain(0xfe, &header, chunk));
        }
        records
    }

    fn text(self, tag: u16, value: &str, origin: u16) -> Vec<Record> {
        self.text_bytes(tag, &self.encode(value), b"Font\0", origin)
    }

    fn group(self, tag: u16, body: &[u8], members: Vec<Vec<Record>>) -> Vec<Record> {
        let members: Vec<Record> = members.into_iter().flatten().collect();
        let mut records = vec![self.object(tag, 1 + members.len() as u16, body)];
        records.extend(members);
        records
    }

    fn part(self, tag: u8, values: &[f64]) -> Vec<Record> {
        vec![self.plain(tag, &[], &floats(values))]
    }

    /// A part that carries attribute references, such as a hatch line.
    fn attributed_part(self, tag: u16, span: u16, values: &[f64]) -> Record {
        self.object(tag, span, &floats(values))
    }

    fn point(self, position: [f64; 2], point_type: u32) -> Vec<Record> {
        let mut body = floats(&position);
        body.extend_from_slice(&point_type.to_le_bytes());
        vec![self.object(1, 1, &body)]
    }

    fn arrowhead(self, position: [f64; 2]) -> Vec<Record> {
        let mut body = floats(&[position[0], position[1], 1.0, 3.0, 270.0]);
        body.extend_from_slice(&[5, 0x80]);
        vec![self.object(0x34, 1, &body)]
    }

    fn insert(self, name: &str, reference: u32, position: [f64; 2]) -> Vec<Record> {
        let mut body = vec![0u8; 16];
        body[4..8].copy_from_slice(&reference.to_le_bytes());
        body.extend_from_slice(&self.encode(name));
        vec![
            self.object(6, 2, &body),
            self.continuation(&floats(&[position[0], position[1], -10.0, 2.0, 3.0, 45.0])),
        ]
    }

    /// File names of an image or external reference, with one continuation.
    fn names(self, values: &[&str]) -> Vec<Record> {
        let mut bytes = Vec::new();
        for value in values {
            bytes.extend_from_slice(&self.encode(value));
            bytes.resize(bytes.len() + if self.wide { 2 } else { 1 }, 0);
        }
        let capacity = 48;
        bytes.resize(bytes.len().div_ceil(capacity).max(2) * capacity, 0);
        let mut records = vec![self.plain(0x4a, &[], &bytes[..capacity])];
        for chunk in bytes[capacity..].chunks(capacity) {
            records.push(self.continuation(chunk));
        }
        records
    }
}

#[derive(Default)]
struct Parts {
    marker: u16,
    wide: bool,
    records: Vec<Record>,
    blocks: Vec<(Vec<u8>, Vec<Record>)>,
    flat_end: bool,
    without_tail: bool,
}

fn put(bytes: &mut [u8], at: usize, values: &[f64]) {
    bytes[at..at + values.len() * 8].copy_from_slice(&floats(values));
}

fn build(parts: &Parts) -> Vec<u8> {
    let shape = Shape { wide: parts.wide };
    let size = shape.size();
    let shift = if parts.wide { 0x40 } else { 0 };
    let mut terminal = vec![0u8; size];
    terminal[0] = 0xff;
    let mut bytes = vec![0u8; 8192];
    bytes[..18].copy_from_slice(b"DRACAD for Windows");
    bytes[0x22..0x24].copy_from_slice(&parts.marker.to_le_bytes());
    put(&mut bytes, 0x140 + shift, &[5.0, -6.0]);
    put(&mut bytes, 0x178 + shift, &[0.02]);
    put(&mut bytes, 0x188 + shift, &[420.0, 297.0, -100.0, 14850.0]);
    for record in parts.records.iter().chain([&terminal]) {
        assert_eq!(record.len(), size);
        bytes.extend_from_slice(record);
    }
    let mut sections = [bytes.len() as u32; 7];
    // Layer 3 is named and hidden; color 7, line type 2 and width 4 carry values.
    let (layer_row, color_row, name_at, rows) = if parts.wide {
        (552, 96, 32, [512usize, 258, 256, 256])
    } else {
        (64, 64, 32, [255, 255, 32, 16])
    };
    let first = usize::from(!parts.wide);
    let mut layers = vec![0u8; rows[0] * layer_row];
    let row = &mut layers[(3 - first) * layer_row..(4 - first) * layer_row];
    row[1] = 0x05;
    row[4] = 6;
    row[6] = 2;
    row[8] = 4;
    let name: Vec<u8> = if parts.wide {
        "\u{90e8}\u{54c1}"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        vec![0x95, 0x94, 0x95, 0x69]
    };
    row[name_at..name_at + name.len()].copy_from_slice(&name);
    let mut colors = vec![0u8; rows[1] * color_row];
    let at = (7 - first) * color_row;
    colors[at + 2..at + 7].copy_from_slice(&[35, 0, 10, 20, 30]);
    let mut line_types = vec![0u8; rows[2] * layer_row];
    let at = (2 - first) * layer_row;
    line_types[at + 2..at + 8].copy_from_slice(&[1, 0, 0x2c, 0x01, 0x64, 0x00]);
    let mut widths = vec![0u8; rows[3] * color_row];
    let at = (4 - first) * color_row;
    widths[at + 2..at + 4].copy_from_slice(&50u16.to_le_bytes());
    let extra = if parts.wide {
        [13824, 6400]
    } else {
        [3312, 4096]
    };
    let tables = [
        layers,
        colors,
        line_types,
        widths,
        vec![0; extra[0]],
        vec![0; extra[1]],
    ];
    for (index, table) in tables.iter().enumerate() {
        bytes.extend_from_slice(table);
        sections[index + 1] = bytes.len() as u32;
    }
    let (prefix, header_size, count_at) = if parts.wide {
        (1096, 656, 524)
    } else {
        (296, 176, 36)
    };
    bytes.resize(bytes.len() + prefix, 0);
    let block_start = if parts.blocks.is_empty() {
        0
    } else {
        bytes.len() as u32
    };
    for (name, records) in &parts.blocks {
        let mut header = vec![0u8; header_size];
        header[..name.len()].copy_from_slice(name);
        header[count_at..count_at + 4].copy_from_slice(&(records.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&header);
        for record in records.iter().chain([&terminal]) {
            bytes.extend_from_slice(record);
        }
    }
    if parts.wide {
        // The Unicode layout ends with a tail that holds no table rows.
        bytes.resize(bytes.len() + 1024, 0);
    } else if !parts.without_tail {
        let mut tail = vec![0u8; 1768];
        tail[..16].copy_from_slice(&[2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 64, 0, 0, 0]);
        tail[16 + 4..16 + 7].copy_from_slice(&[1, 2, 3]);
        tail[96 + 32..96 + 36].copy_from_slice(b"ZERO");
        tail[408 + 32..408 + 35].copy_from_slice(b"TOP");
        bytes.extend_from_slice(&tail);
    }
    let end = bytes.len() as u32;
    for (index, value) in sections.iter().enumerate() {
        bytes[0x28 + index * 4..0x2c + index * 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes[0x24..0x28].copy_from_slice(&8192u32.to_le_bytes());
    bytes[0x4c..0x50].copy_from_slice(&block_start.to_le_bytes());
    bytes[0x58..0x5c].copy_from_slice(&(parts.records.len() as u32).to_le_bytes());
    if !parts.flat_end {
        bytes[0x50..0x54].copy_from_slice(&end.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
    }
    bytes
}

fn read_bytes(bytes: &[u8]) -> Result<BestEffortDrawing> {
    read_best_effort(bytes, &ParseLimits::default(), &BestEffortLimits::default())
}

fn read_parts(parts: &Parts) -> BestEffortDrawing {
    read_bytes(&build(parts)).unwrap()
}

fn read(shape: Shape, marker: u16, records: Vec<Vec<Record>>) -> BestEffortDrawing {
    read_parts(&Parts {
        marker,
        wide: shape.wide,
        records: records.into_iter().flatten().collect(),
        ..Parts::default()
    })
}

fn kinds(entities: &[BestEffortEntity]) -> Vec<&'static str> {
    entities.iter().map(BestEffortEntity::kind).collect()
}

fn codes(drawing: &BestEffortDrawing) -> Vec<&'static str> {
    drawing
        .report
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code)
        .collect()
}

fn text_of(entity: &BestEffortEntity) -> &BestEffortText {
    match &entity.geometry {
        BestEffortGeometry::Text(text) => text,
        other => panic!("text expected, found {}", other.kind()),
    }
}

/// Entities with their record locations cleared, to compare two layouts.
fn shapes(entities: &[BestEffortEntity]) -> Vec<BestEffortEntity> {
    entities
        .iter()
        .map(|entity| {
            let mut entity = entity.clone();
            entity.source = BestEffortSource {
                table: BestEffortTable::Root,
                record_index: 0,
                payload_offset: 0,
                record_count: 0,
            };
            entity.attributes.tag_raw &= 0x00ff;
            if let BestEffortGeometry::Text(text) = &mut entity.geometry {
                text.text_bytes.clear();
            }
            if let BestEffortGeometry::Insert { name_bytes, .. } = &mut entity.geometry {
                name_bytes.clear();
            }
            entity.children = shapes(&entity.children);
            entity
        })
        .collect()
}

fn sample(shape: Shape) -> Vec<Vec<Record>> {
    let ring = |points: &[[f64; 2]]| -> Vec<Vec<Record>> {
        points
            .windows(2)
            .map(|pair| shape.line(0x0802, pair[0], pair[1]))
            .collect()
    };
    let square = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0], [0.0, 0.0]];
    let mut region = [0u8; 16];
    region[..3].copy_from_slice(&[0, 5, 6]);
    region[4..6].copy_from_slice(&1u16.to_le_bytes());
    region[6] = 40;
    region[12..14].copy_from_slice(&0x098du16.to_le_bytes());
    region[14..16].copy_from_slice(&2u16.to_le_bytes());
    let mut hatch = [0u8; 4];
    hatch[2..4].copy_from_slice(&0x098du16.to_le_bytes());
    let mut leader = vec![1u8, 0x80, 0, 7, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    leader.extend_from_slice(&floats(&[1.0, 3.0, 100.0, 300.0]));
    let mut fill_tail = floats(&[7.0, 0.0, 360.0, 0.0]);
    fill_tail.extend_from_slice(&[0xfd, 0, 40, 0x0c, 10, 20, 30, 0]);
    vec![
        shape.line(2, [1.0, 2.0], [3.0, 4.0]),
        vec![
            shape.object(3, 2, &floats(&[5.0, 6.0])),
            shape.continuation(&fill_tail),
        ],
        shape.curve(4, &[8.0, 9.0], &[2.0, 30.0, 120.0]),
        shape.curve(7, &[1.5, 2.5, 4.0, 2.0], &[15.0, 0.0, 360.0]),
        shape.curve(8, &[1.5, 2.5, 4.0, 2.0], &[15.0, 10.0, 80.0]),
        shape.point([9.0, 8.0], 3),
        shape.text(5, "A{\\uni\"9ad9\"}\rB", 9),
        shape.group(10, &[0, 0x0d, 0xfd, 0, 0, 0, 25, 0, 1, 2, 3], ring(&square)),
        shape.group(10, &[3, 0, 0, 10], ring(&square[..4])),
        shape.group(
            12,
            &region,
            vec![shape.group(10, &[0, 1, 0, 0], ring(&square))],
        ),
        shape.group(
            13,
            &hatch,
            vec![vec![shape.attributed_part(0x4b, 0, &[1.0, 2.0, 0.5, 45.0])]],
        ),
        shape.link(
            shape.group(
                26,
                &[3, 0x80, 2, 5, 1, 5, 1, 19],
                vec![
                    shape.part(0x41, &[10.0, 0.0, 5.0, 8.0]),
                    shape.part(0x42, &[0.0, 0.0, 10.0, 0.0, 58.0]),
                    shape.part(0x43, &[10.0, 0.0]),
                    shape.part(0x43, &[5.0, 8.0]),
                    shape.part(0x44, &[100.0, 300.0, 100.0, 300.0]),
                    shape.link(shape.text(20, "58", 1), 104),
                    shape.part(0x50, &[1.0, 3.0, 1.0, 3.0]),
                ],
            ),
            104,
        ),
        shape.group(
            27,
            &leader,
            vec![
                shape.part(0x46, &[10.0, 10.0, 21.5, 30.0]),
                shape.part(0x46, &[21.5, 30.0, 60.0, 30.0]),
                shape.text(5, "NOTE", 0),
            ],
        ),
        shape.group(
            48,
            &[4, 0, 0, 0, 7, 0, 0, 0],
            vec![
                shape.line(2, [10.0, 10.0], [21.5, 30.0]),
                shape.arrowhead([10.0, 10.0]),
            ],
        ),
        shape.insert("SYM", 2, [100.0, 200.0]),
        {
            let mut records = vec![
                shape.object(25, 5, &[]),
                shape.continuation(&floats(&[335.0, 107.0, 0.0, 0.4, 0.4, 1.0])),
                shape.continuation(&floats(&[69.0, 49.0, 90.0])),
            ];
            records.extend(shape.names(&["photo.tif", "E:\\Photo\\"]));
            records
        },
        {
            let mut records = vec![
                shape.object(24, 5, &[]),
                shape.continuation(&floats(&[1.0, 2.0, 0.0, 1.0, 1.0, 1.0])),
                shape.continuation(&floats(&[0.0, 0.0, 30.0])),
            ];
            records.extend(shape.names(&["frame.mps", "D:\\Work\\", ".\\"]));
            records
        },
    ]
}

#[test]
fn every_decoded_kind_keeps_its_stored_values() {
    let drawing = read(NARROW, 22, sample(NARROW));
    assert!(!drawing.report.lossy(), "{:?}", drawing.report);
    assert_eq!((drawing.marker_raw, drawing.marker_observed), (22, true));
    assert_eq!(
        kinds(&drawing.entities),
        [
            "LINE",
            "CIRCLE",
            "ARC",
            "ELLIPSE",
            "ELLIPTICAL_ARC",
            "POINT",
            "TEXT",
            "POLYLINE",
            "POLYLINE",
            "EXTENDED_POLYGON",
            "HATCH",
            "DIMENSION",
            "LEADER",
            "PACKAGE",
            "INSERT",
            "IMAGE",
            "EXTERNAL_REFERENCE"
        ]
    );
    let entities = &drawing.entities;
    assert_eq!(
        entities[0].geometry,
        BestEffortGeometry::Line {
            start: [1.0, 2.0],
            end: [3.0, 4.0],
            elevation: 0.0,
            thickness: 0.0
        }
    );
    let attributes = &entities[0].attributes;
    assert_eq!(
        (
            attributes.layer,
            attributes.color,
            attributes.line_type,
            attributes.width,
            attributes.group
        ),
        (3, 7, 2, 4, 9)
    );
    assert_eq!(
        entities[0].source,
        BestEffortSource {
            table: BestEffortTable::Root,
            record_index: 0,
            payload_offset: 8192,
            record_count: 1
        }
    );
    assert_eq!(
        entities[1].geometry,
        BestEffortGeometry::Circle {
            center: [5.0, 6.0],
            radius: 7.0,
            elevation: 0.0,
            fill: Some(BestEffortFill {
                color: 257,
                rgb: [10, 20, 30],
                transparency: 40,
                outline: true
            })
        }
    );
    assert_eq!(entities[2].source.record_index, 3);
    assert_eq!(
        entities[2].geometry,
        BestEffortGeometry::Arc {
            center: [8.0, 9.0],
            radius: 2.0,
            start_degrees: 30.0,
            end_degrees: 120.0,
            elevation: 0.0
        }
    );
    assert_eq!(
        entities[3].geometry,
        BestEffortGeometry::Ellipse {
            center: [1.5, 2.5],
            radius: [4.0, 2.0],
            rotation_degrees: 15.0,
            fill: None
        }
    );
    assert_eq!(
        entities[4].geometry,
        BestEffortGeometry::EllipticalArc {
            center: [1.5, 2.5],
            radius: [4.0, 2.0],
            rotation_degrees: 15.0,
            start_degrees: 10.0,
            end_degrees: 80.0
        }
    );
    assert_eq!(
        entities[5].geometry,
        BestEffortGeometry::Point {
            position: [9.0, 8.0],
            point_type: 3
        }
    );
    let text = text_of(&entities[6]);
    assert_eq!(text.text, "A\u{9ad9}\nB");
    assert_eq!(text.font_name, "Font");
    assert_eq!(
        (text.position, text.width, text.height, text.spacing),
        ([10.0, 20.0], 2.5, 4.0, 0.25)
    );
    assert_eq!(
        (text.rotation_degrees, text.slant_degrees, text.origin),
        (30.0, 5.0, 9)
    );
    assert_eq!(
        (
            text.flags_raw,
            text.charset,
            text.family,
            text.unit_raw,
            text.item_raw
        ),
        (37, 128, 49, 19, 1)
    );
    assert!(!text.numeric && text.number.is_none() && !text.lossy && !text.format_codes);
    assert!(!text.output_size);
    assert_eq!(
        entities[7].geometry,
        BestEffortGeometry::Polyline {
            curve_kind: 0,
            flags_raw: 0x0d,
            divisions: 0,
            three_d: false,
            fill: Some(BestEffortFill {
                color: 257,
                rgb: [1, 2, 3],
                transparency: 25,
                outline: true
            }),
            curve_points: None
        }
    );
    assert_eq!(kinds(&entities[7].children), ["LINE"; 4]);
    assert!(entities[7].children[0].attributes.polyline_member());
    assert!(matches!(
        &entities[8].geometry,
        BestEffortGeometry::Polyline { curve_kind: 3, curve_points: Some(points), .. } if points.len() == 31
    ));
    assert_eq!(
        entities[9].geometry,
        BestEffortGeometry::ExtendedPolygon {
            polygon_kind: 0,
            flags_raw: 5,
            fill: Some(BestEffortFill {
                color: 6,
                rgb: [0; 3],
                transparency: 40,
                outline: true
            }),
            reference_number: 1,
            hole_count: 2,
            link_id: 0x098d,
            name: String::new(),
        }
    );
    assert_eq!(entities[9].children[0].children.len(), 4);
    assert_eq!(
        entities[10].geometry,
        BestEffortGeometry::Hatch {
            hatch_type: 0,
            link_id: 0x098d,
            lines: vec![BestEffortHatchLine {
                origin: [1.0, 2.0],
                pitch: 0.5,
                angle_degrees: 45.0,
                color: 7,
                line_type: 2,
                width: 4
            }],
            pattern: None,
            gradation: None,
        }
    );
    assert_eq!(
        entities[11].geometry,
        BestEffortGeometry::Dimension {
            dimension_type: 3,
            flags_raw: 0x80,
            flags2_raw: 2,
            arrow_styles: [5, 1, 5, 1],
            text_position: 19,
            line: Some([[10.0, 0.0], [5.0, 8.0]]),
            arc: Some(BestEffortDimensionArc {
                center: [0.0, 0.0],
                radius: 10.0,
                start_degrees: 0.0,
                end_degrees: 58.0
            }),
            extension_origins: vec![[10.0, 0.0], [5.0, 8.0]],
            arrow_sizes: Some([100.0, 300.0, 100.0, 300.0]),
            arrow_paper_sizes: Some([1.0, 3.0, 1.0, 3.0])
        }
    );
    assert_eq!(entities[11].attributes.link_id, 104);
    let number = text_of(&entities[11].children[0]);
    assert!(number.numeric && number.output_size);
    assert_eq!((number.text.as_str(), number.number), ("58", Some(1234.5)));
    assert_eq!(entities[11].children[0].attributes.link_id, 104);
    assert_eq!(
        entities[12].geometry,
        BestEffortGeometry::Leader {
            leader_type: 1,
            flags_raw: 0x80,
            flags2_raw: 0,
            arrow_style: 7,
            lines: vec![[[10.0, 10.0], [21.5, 30.0]], [[21.5, 30.0], [60.0, 30.0]]],
            arrow_size: [100.0, 300.0],
            arrow_paper_size: [1.0, 3.0]
        }
    );
    assert_eq!(text_of(&entities[12].children[0]).text, "NOTE");
    assert_eq!(
        entities[13].geometry,
        BestEffortGeometry::Package {
            package_kind: 4,
            flags_raw: 0,
            reference_number: 7
        }
    );
    assert_eq!(kinds(&entities[13].children), ["LINE", "ARROWHEAD"]);
    assert_eq!(
        entities[13].children[1].geometry,
        BestEffortGeometry::Arrowhead {
            position: [10.0, 10.0],
            size: [1.0, 3.0],
            angle_degrees: 270.0,
            arrow_type: 5,
            flags_raw: 0x80
        }
    );
    assert_eq!(
        entities[14].geometry,
        BestEffortGeometry::Insert {
            name: "SYM".into(),
            name_bytes: b"SYM".to_vec(),
            reference_number: 2,
            position: [100.0, 200.0],
            elevation: -10.0,
            scale: [2.0, 3.0],
            rotation_degrees: 45.0
        }
    );
    assert_eq!(
        entities[15].geometry,
        BestEffortGeometry::Image {
            file_name: "photo.tif".into(),
            directory: "E:\\Photo\\".into(),
            position: [335.0, 107.0],
            elevation: 0.0,
            scale: [0.4, 0.4],
            size: [69.0, 49.0],
            rotation_degrees: 90.0
        }
    );
    assert_eq!(
        entities[16].geometry,
        BestEffortGeometry::ExternalReference {
            symbol: false,
            file_name: "frame.mps".into(),
            directory: "D:\\Work\\".into(),
            relative_directory: ".\\".into(),
            position: [1.0, 2.0],
            elevation: 0.0,
            scale: [1.0, 1.0],
            rotation_degrees: 30.0
        }
    );
    assert_eq!(drawing.report.decoded_counts["LINE"], 1 + 4 + 3 + 4 + 1);
    assert_eq!(drawing.report.decoded_counts["TEXT"], 3);
}

#[test]
fn the_unicode_layout_decodes_to_the_same_content() {
    let narrow = read(NARROW, 25, sample(NARROW));
    let wide = read(WIDE, 25, sample(WIDE));
    assert!(!wide.report.lossy(), "{:?}", wide.report);
    assert_eq!(shapes(&narrow.entities), shapes(&wide.entities));
    assert_eq!(narrow.report.decoded_counts, wide.report.decoded_counts);
    // Record locations follow the wider stride.
    assert_eq!(wide.entities[1].source.payload_offset, 8192 + 80);
    assert_eq!(wide.entities[2].source.record_index, 3);
    // Text is saved as UTF-16 code units; a character outside Shift_JIS needs no escape.
    let direct = read(WIDE, 25, vec![WIDE.text(5, "\u{9ad9}\u{2460} wide", 0)]);
    let text = text_of(&direct.entities[0]);
    assert_eq!(text.text, "\u{9ad9}\u{2460} wide");
    assert_eq!(text.text_bytes.len(), 2 * 7);
    let long = "x".repeat(70);
    let drawing = read(WIDE, 25, vec![WIDE.text(5, &long, 0)]);
    assert_eq!(text_of(&drawing.entities[0]).text, long);
    assert_eq!(drawing.entities[0].source.record_count, 3 + 3);
}

#[test]
fn unicode_tables_settings_and_blocks_are_read() {
    let name = |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let mut reference = WIDE.insert("alias", 0, [1.0, 2.0]);
    reference[0][12] = 3;
    reference.push(WIDE.plain(0x59, &[], &name("a long definition name")));
    let drawing = read_parts(&Parts {
        marker: 25,
        wide: true,
        records: reference,
        blocks: vec![
            (
                name("a long definition name"),
                WIDE.line(2, [0.0, 0.0], [1.0, 0.0]),
            ),
            (name("\u{90e8}\u{54c1}"), Vec::new()),
        ],
        ..Parts::default()
    });
    assert!(!drawing.report.lossy() && codes(&drawing).is_empty());
    assert!(matches!(
        &drawing.entities[0].geometry,
        BestEffortGeometry::Insert { name, name_bytes, .. }
            if name == "a long definition name" && *name_bytes == drawing.blocks[0].name_bytes
    ));
    assert_eq!(drawing.blocks.len(), 2);
    assert_eq!(drawing.blocks[1].name, "\u{90e8}\u{54c1}");
    let member = &drawing.blocks[0].entities[0];
    assert_eq!(member.source.table, BestEffortTable::Block(0));
    assert_eq!(
        member.source.payload_offset,
        drawing.blocks[0].header_offset + 656
    );
    assert_eq!(drawing.layers.len(), 257);
    let layer = &drawing.layers[3];
    assert_eq!(
        (
            layer.index,
            layer.name.as_str(),
            layer.hidden,
            layer.color,
            layer.line_type,
            layer.width
        ),
        (3, "\u{90e8}\u{54c1}", true, 6, 2, 4)
    );
    // The larger tables of this layout return the same index ranges.
    assert_eq!(drawing.colors.len(), 256);
    assert_eq!(
        (drawing.colors[6].index, drawing.colors[6].rgb),
        (7, [10, 20, 30])
    );
    assert_eq!((drawing.line_types.len(), drawing.widths.len()), (32, 16));
    assert_eq!(drawing.line_types[1].pattern, [3.0, 1.0]);
    assert_eq!((drawing.widths[3].index, drawing.widths[3].width), (4, 0.5));
    assert_eq!(
        drawing.settings,
        Some(BestEffortSettings {
            drawing_origin: [5.0, -6.0],
            drawing_scale: 50.0,
            paper_size: [420.0, 297.0],
            paper_origin: [-100.0, 14850.0],
            paper_type: 0,
            paper_portrait: false,
            scale_ratio: 1.0,
            comment: String::new(),
            width_by_color: false,
        })
    );
}

#[test]
fn dependent_attributes_and_layout_membership_are_distinguished() {
    for shape in [NARROW, WIDE] {
        let mut records = Vec::new();
        for (tag, color, line_type, width, layer) in [
            (0x0402u16, 0u8, 0u8, 255u8, 0x0201u16),
            (0x2402, 0, 255, 0, 0x0100),
            (0x4402, 0, 1, 1, 0),
            (0x0002, 0, 32, 16, 5),
            (0x0a02, 9, 1, 1, 1),
        ] {
            let mut record = shape.line(tag, [0.0, 0.0], [1.0, 1.0]).remove(0);
            shape.style(&mut record, layer, color, line_type, width);
            records.push(vec![record]);
        }
        let drawing = read(shape, 25, records);
        let values: Vec<_> = drawing
            .entities
            .iter()
            .map(|entity| {
                let a = &entity.attributes;
                (a.color, a.line_type, a.width, a.layer, a.segment)
            })
            .collect();
        assert_eq!(
            values,
            [
                (256, 33, 18, 1, 1),
                (257, 34, 17, 256, 0),
                (258, 1, 1, 0, 0),
                (256, 32, 16, 5, 0),
                (9, 1, 1, 1, 0),
            ]
        );
        let last = &drawing.entities[4].attributes;
        assert!(last.polyline_member() && !last.reversed_member());
        assert_eq!((last.tag_raw, last.flags_raw), (0x0a02, 0x0a));
        // The direction flag only counts on a member of a polyline.
        let flags = |flags_raw| BestEffortAttributes { flags_raw, ..*last };
        assert!(flags(0x18).reversed_member());
        assert!(!flags(0x10).reversed_member() && !flags(0x08).reversed_member());
    }
}

#[test]
fn text_bytes_are_decoded_per_generation() {
    // Two Shift_JIS characters, then an escaped character outside that set.
    let mut body = vec![0x90, 0x7d, 0x96, 0xca];
    body.extend_from_slice(b"{\\uni\"9ad9\"} A\rB");
    let old = read(
        NARROW,
        8,
        vec![NARROW.text_bytes(5, &body, &[0x82, 0x6c, 0x82, 0x72, 0], 9)],
    );
    let text = text_of(&old.entities[0]);
    assert_eq!(text.text, "\u{56f3}\u{9762}\u{9ad9} A\nB");
    assert_eq!(text.text_bytes, body);
    assert_eq!(text.font_name, "\u{ff2d}\u{ff33}");

    let font: Vec<u8> = "Wide".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let new = read(
        NARROW,
        25,
        vec![NARROW.text_bytes(20, &[b'x'; 100], &font, 1)],
    );
    let text = text_of(&new.entities[0]);
    assert_eq!((text.text.len(), text.font_name.as_str()), (100, "Wide"));
    assert_eq!(text.number, Some(1234.5));
    assert_eq!(new.entities[0].source.record_count, 6);

    let empty = read(NARROW, 5, vec![NARROW.text(5, "", 0)]);
    let text = text_of(&empty.entities[0]);
    assert!(text.text.is_empty() && text.text_bytes.is_empty());

    let styled = read(
        NARROW,
        22,
        vec![NARROW.text(
            5,
            "{\\FFont|128|49;\\H1.8;Head}{\\FFont|128|49;\\H1.5;\\nbody}",
            0,
        )],
    );
    let text = text_of(&styled.entities[0]);
    assert_eq!(text.text, "Head\nbody");
    assert!(text.format_codes);
}

#[test]
fn every_curve_kind_is_evaluated() {
    let members = |points: &[[f64; 2]]| -> Vec<Vec<Record>> {
        points
            .windows(2)
            .map(|pair| NARROW.line(0x0802, pair[0], pair[1]))
            .collect()
    };
    let points = [
        [0.0, 0.0],
        [10.0, 20.0],
        [30.0, 25.0],
        [50.0, 5.0],
        [70.0, 30.0],
    ];
    let mut closed = points[..4].to_vec();
    closed.push(points[0]);
    let mut broken = members(&points[..3]);
    broken.push(NARROW.line(0x0802, [9.0, 9.0], [8.0, 8.0]));
    let drawing = read(
        NARROW,
        5,
        vec![
            NARROW.group(10, &[2, 0, 0, 10], members(&points)),
            NARROW.group(10, &[2, 1, 0, 10], members(&closed)),
            NARROW.group(10, &[3, 0, 0, 10], members(&points)),
            NARROW.group(10, &[3, 1, 0, 5], members(&closed)),
            NARROW.group(10, &[3, 0x10, 0, 10], members(&points)),
            NARROW.group(10, &[3, 0x11, 0, 10], members(&closed)),
            NARROW.group(10, &[4, 0, 0, 10], members(&points)),
            NARROW.group(10, &[1, 0, 0, 0], members(&points)),
            NARROW.group(10, &[9, 0, 0, 10], members(&points)),
            NARROW.group(10, &[3, 0, 0, 10], broken),
            NARROW.group(10, &[3, 0, 0, 0], members(&points)),
            NARROW.group(18, &[0, 0, 0, 0], vec![]),
        ],
    );
    let curve = |index: usize| -> Option<&Vec<[f64; 2]>> {
        match &drawing.entities[index].geometry {
            BestEffortGeometry::Polyline { curve_points, .. } => curve_points.as_ref(),
            other => panic!("polyline expected, found {}", other.kind()),
        }
    };
    let near = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9;
    // Quadratic: three spans, the first around the second point.
    let quadratic = curve(0).unwrap();
    assert_eq!(quadratic.len(), 3 * 10 + 1);
    assert!(near(quadratic[1], [2.0, 3.825]) && near(quadratic[30], points[4]));
    assert_eq!(curve(1).unwrap().len(), 4 * 10 + 1);
    // Cubic: approaches its interior points.
    let cubic = curve(2).unwrap();
    assert_eq!(cubic.len(), 4 * 10 + 1);
    assert!(near(cubic[0], points[0]) && !near(cubic[10], points[1]));
    assert_eq!(curve(3).unwrap().len(), 4 * 5 + 1);
    // Through its points.
    let through = curve(4).unwrap();
    assert!(near(through[10], points[1]) && near(through[30], points[3]));
    let ring = curve(5).unwrap();
    assert!(near(ring[10], points[1]) && near(ring[40], points[0]));
    // Bezier: anchors and handles alternate.
    let bezier = curve(6).unwrap();
    assert_eq!(bezier.len(), 2 * 10 + 1);
    assert!(near(bezier[1], [2.73, 5.425]) && near(bezier[10], points[2]));
    // A saved evaluation, an unknown kind, unconnected members and no divisions.
    for index in 7..11 {
        assert!(curve(index).is_none(), "{index}");
    }
    assert!(matches!(
        drawing.entities[11].geometry,
        BestEffortGeometry::Polyline { three_d: true, .. }
    ));
    assert_eq!(
        codes(&drawing),
        ["curve_kind_not_evaluated", "curve_points_unusable"]
    );
    assert!(!drawing.report.lossy());
}

#[test]
fn fills_follow_the_generation() {
    let circle = |shape: Shape, fill: [u8; 8]| -> Vec<Record> {
        let mut tail = floats(&[5.0, 0.0, 360.0, 0.0]);
        tail.extend_from_slice(&fill);
        vec![
            shape.object(3, 2, &floats(&[0.0, 0.0])),
            shape.continuation(&tail),
        ]
    };
    let fill_of =
        |drawing: &BestEffortDrawing, index: usize| match &drawing.entities[index].geometry {
            BestEffortGeometry::Circle { fill, .. } | BestEffortGeometry::Polyline { fill, .. } => {
                *fill
            }
            other => panic!("filled shape expected, found {}", other.kind()),
        };
    let records = |shape: Shape| {
        vec![
            circle(shape, [0; 8]),
            circle(shape, [4, 0, 0, 0x04, 0, 0, 0, 0]),
            circle(shape, [0xfd, 0, 1, 0x0c, 10, 20, 30, 0]),
            circle(shape, [0xfd, 0, 0, 0x2c, 255, 255, 255, 0]),
            // An explicit color may be marked by the flag alone.
            circle(shape, [0, 0, 0, 0x0c, 54, 92, 60, 0]),
            circle(shape, [6, 0, 2, 0x06, 0, 0, 0, 0]),
            shape.group(10, &[0, 0x05, 0, 0], vec![]),
            shape.group(10, &[0, 0x01, 9, 0], vec![]),
        ]
    };
    for shape in [NARROW, WIDE] {
        let drawing = read(shape, 25, records(shape));
        let fill = |color, rgb, transparency, outline| {
            Some(BestEffortFill {
                color,
                rgb,
                transparency,
                outline,
            })
        };
        assert_eq!(fill_of(&drawing, 0), None);
        assert_eq!(fill_of(&drawing, 1), fill(4, [0; 3], 0, true));
        assert_eq!(fill_of(&drawing, 2), fill(257, [10, 20, 30], 1, true));
        assert_eq!(fill_of(&drawing, 3), fill(258, [255; 3], 0, true));
        assert_eq!(fill_of(&drawing, 4), fill(257, [54, 92, 60], 0, true));
        assert_eq!(fill_of(&drawing, 5), fill(6, [0; 3], 2, false));
        assert_eq!(fill_of(&drawing, 6), fill(256, [0; 3], 0, true));
        // A fill color without the fill flag does not fill ...
        assert_eq!(fill_of(&drawing, 7), None);
    }
    // ... except in the oldest generations, which have no such flag.
    let old = read(
        NARROW,
        4,
        vec![
            circle(NARROW, [4, 0, 0, 0, 0, 0, 0, 0]),
            NARROW.group(10, &[0, 0x01, 9, 0], vec![]),
            circle(NARROW, [0; 8]),
        ],
    );
    assert_eq!(fill_of(&old, 0).map(|fill| fill.color), Some(4));
    assert_eq!(fill_of(&old, 1).map(|fill| fill.color), Some(9));
    assert_eq!(fill_of(&old, 2), None);
}

#[test]
fn named_hatch_patterns_keep_their_name_and_numbers() {
    for shape in [NARROW, WIDE] {
        let mut body = [1u8, 0, 0, 0];
        body[2..4].copy_from_slice(&0x05b1u16.to_le_bytes());
        let mut name = shape.encode("Insulation 2");
        name.resize(shape.size() - 16, 0);
        let drawing = read(
            shape,
            10,
            vec![shape.group(
                13,
                &body,
                vec![vec![
                    shape.attributed_part(0x4c, 3, &[3.0, 4.0, 0.38, 360.0, 1.0, 90.0]),
                    shape.plain(0x4d, &[], &floats(&[0.005, 0.005, 360.0])),
                    shape.plain(0x4e, &[], &name),
                    shape.plain(0x5f, &[], &[]),
                ]],
            )],
        );
        assert_eq!(
            drawing.entities[0].geometry,
            BestEffortGeometry::Hatch {
                hatch_type: 1,
                link_id: 0x05b1,
                lines: Vec::new(),
                pattern: Some(BestEffortHatchPattern {
                    name: "Insulation 2".into(),
                    origin: [3.0, 4.0],
                    values: vec![0.38, 360.0, 1.0, 90.0, 0.005, 0.005, 360.0],
                    color: 7,
                    line_type: 2,
                    width: 4
                }),
                gradation: None,
            }
        );
        assert_eq!(codes(&drawing), ["hatch_parts_ignored"]);
        assert!(!drawing.report.lossy());
    }
}

#[test]
fn block_definitions_and_references_are_read() {
    let mut long = NARROW.insert("alias", 0, [1.0, 2.0]);
    long[0][8] = 3;
    long.push(NARROW.plain(0x59, &[], b"a long definition name"));
    let mut records = NARROW.insert("SYM", 0, [100.0, 200.0]);
    records.extend(long);
    let drawing = read_parts(&Parts {
        marker: 5,
        records,
        blocks: vec![
            (b"SYM".to_vec(), NARROW.line(2, [0.0, 0.0], [1.0, 0.0])),
            (vec![0x95, 0x94, 0x95, 0x69], Vec::new()),
        ],
        ..Parts::default()
    });
    assert!(matches!(
        &drawing.entities[0].geometry,
        BestEffortGeometry::Insert { name, reference_number: 0, .. } if name == "SYM"
    ));
    assert!(matches!(
        &drawing.entities[1].geometry,
        BestEffortGeometry::Insert { name, .. } if name == "a long definition name"
    ));
    assert_eq!(drawing.entities[1].source.record_count, 3);
    assert_eq!(drawing.blocks.len(), 2);
    let block = &drawing.blocks[0];
    assert_eq!((block.index, block.name.as_str()), (0, "SYM"));
    let member = &block.entities[0];
    assert_eq!(member.source.table, BestEffortTable::Block(0));
    assert_eq!(member.source.record_index, 0);
    assert_eq!(member.source.payload_offset, block.header_offset + 176);
    assert_eq!(drawing.blocks[1].name, "\u{90e8}\u{54c1}");
    assert!(drawing.blocks[1].entities.is_empty());
    // The special rows after the definitions are still found.
    assert_eq!(drawing.layers.len(), 257);
    assert!(!drawing.report.lossy());
}

#[test]
fn tables_and_settings_are_reported_without_being_applied() {
    let drawing = read(NARROW, 8, vec![NARROW.line(2, [1.0, 2.0], [3.0, 4.0])]);
    assert_eq!(drawing.layers.len(), 257);
    assert_eq!(
        (drawing.layers[0].index, drawing.layers[0].name.as_str()),
        (0, "ZERO")
    );
    assert_eq!(
        (drawing.layers[256].index, drawing.layers[256].name.as_str()),
        (256, "TOP")
    );
    let layer = &drawing.layers[3];
    assert_eq!(
        (layer.index, layer.name.as_str(), layer.hidden),
        (3, "\u{90e8}\u{54c1}", true)
    );
    assert_eq!(
        (layer.color, layer.line_type, layer.width, layer.flags_raw),
        (6, 2, 4, 0x0500)
    );
    assert!(!drawing.layers[1].hidden);
    assert_eq!(drawing.colors.len(), 256);
    let color = &drawing.colors[6];
    assert_eq!(
        (color.index, color.rgb, color.pen_width),
        (7, [10, 20, 30], 0.35)
    );
    assert_eq!(
        (drawing.colors[255].index, drawing.colors[255].rgb),
        (256, [1, 2, 3])
    );
    assert_eq!(drawing.line_types.len(), 32);
    assert_eq!(drawing.line_types[1].pattern, [3.0, 1.0]);
    assert_eq!(drawing.line_types[1].pen_style, 1);
    assert!(drawing.line_types[0].pattern.is_empty());
    assert_eq!((drawing.widths.len(), drawing.widths[3].width), (16, 0.5));
    assert_eq!(
        drawing.settings,
        Some(BestEffortSettings {
            drawing_origin: [5.0, -6.0],
            drawing_scale: 50.0,
            paper_size: [420.0, 297.0],
            paper_origin: [-100.0, 14850.0],
            paper_type: 0,
            paper_portrait: false,
            scale_ratio: 1.0,
            comment: String::new(),
            width_by_color: false,
        })
    );
    // Settings do not move the stored coordinates.
    assert!(matches!(
        drawing.entities[0].geometry,
        BestEffortGeometry::Line {
            start: [1.0, 2.0],
            ..
        }
    ));
}

#[test]
fn unknown_and_misfit_objects_are_counted_and_do_not_hide_later_ones() {
    let mut broken_line = NARROW.line(2, [0.0, 0.0], [1.0, 1.0]);
    broken_line[0][32..40].copy_from_slice(&f64::NAN.to_le_bytes());
    let mut lone_circle = NARROW.curve(3, &[0.0, 0.0], &[1.0]);
    lone_circle.truncate(1);
    lone_circle[0][8] = 1;
    let mut short_text = NARROW.text(5, "abc", 0);
    short_text[1][16] = 200;
    let property = vec![NARROW.object(0x33, 2, &[]), NARROW.continuation(&[])];
    let drawing = read(
        NARROW,
        5,
        vec![
            property,
            vec![NARROW.object(0x2e, 1, &[])],
            NARROW.group(0x2f, &[], vec![NARROW.line(2, [0.0, 0.0], [1.0, 1.0])]),
            broken_line,
            lone_circle,
            NARROW.curve(4, &[0.0, 0.0], &[-1.0, 0.0, 90.0]),
            short_text,
            vec![NARROW.object(25, 1, &[])],
            NARROW.line(2, [7.0, 7.0], [8.0, 8.0]),
        ],
    );
    assert_eq!(drawing.entities.len(), 1);
    assert_eq!(
        drawing.entities[0].geometry,
        BestEffortGeometry::Line {
            start: [7.0, 7.0],
            end: [8.0, 8.0],
            elevation: 0.0,
            thickness: 0.0
        }
    );
    let report = &drawing.report;
    assert!(report.lossy());
    assert_eq!(report.property_records, 1);
    assert_eq!(
        report.unsupported_counts.iter().collect::<Vec<_>>(),
        [(&0x2e, &1), (&0x2f, &1)]
    );
    assert_eq!(
        report.failed_counts.iter().collect::<Vec<_>>(),
        [(&2, &1), (&3, &1), (&4, &1), (&5, &1), (&25, &1)]
    );
    assert_eq!(codes(&drawing), ["object_layout_mismatch"; 5]);
    assert_eq!(report.diagnostics[0].record_index, Some(5));
    assert_eq!(report.diagnostics[0].tag_raw, Some(2));
    assert_eq!(report.diagnostics[0].table, Some(BestEffortTable::Root));
    assert_eq!(report.decoded_counts.get("LINE"), Some(&1));
}

#[test]
fn stray_continuations_and_overlong_objects_are_reported() {
    let mut overlong = NARROW.group(
        10,
        &[0, 0, 0, 0],
        vec![NARROW.line(0x0802, [0.0, 0.0], [1.0, 0.0])],
    );
    overlong[0][8] = 9;
    let drawing = read(
        NARROW,
        5,
        vec![
            vec![NARROW.continuation(&[])],
            NARROW.line(2, [0.0, 0.0], [1.0, 1.0]),
            vec![NARROW.continuation(&[])],
            overlong,
        ],
    );
    assert_eq!(drawing.report.orphan_records, 1);
    assert_eq!(drawing.report.clamped_spans, 1);
    assert!(drawing.report.lossy());
    // A continuation written after a single-record object stays with it.
    assert_eq!(drawing.entities[0].source.record_count, 2);
    assert_eq!(drawing.entities[1].children.len(), 1);
}

#[test]
fn the_drawing_table_ends_at_its_first_terminal() {
    let line = |end: f64| NARROW.line(2, [0.0, 0.0], [end, end]);
    let mut records = line(1.0);
    records.extend(NARROW.text(5, "KEPT", 0));
    let live = records.len();
    // The table once was longer. Behind its terminal stay a copy of a record
    // that moved towards the start, the terminal of the earlier table with
    // the rest of the header it overwrote, and an erased object.
    records.push(NARROW.plain(0xff, &[], &[]));
    records.extend(NARROW.text(5, "KEPT", 0));
    let mut earlier_terminal = line(7.0).remove(0);
    earlier_terminal[0] = 0xff;
    let earlier = records.len();
    records.push(earlier_terminal);
    records.extend(line(9.0));
    records.push(NARROW.object(0, 28, &[]));
    let behind = (records.len() - live) as u64;
    let mut bytes = build(&Parts {
        marker: 20,
        records,
        ..Parts::default()
    });
    // `build` ends the table with a terminal. The erased object states more
    // records than the table has left, so the last record is one of its own.
    let last = 8192 + (live + behind as usize) * 64;
    assert_eq!(bytes[last], 0xff);
    bytes[last] = 0xfe;
    let drawing = read_bytes(&bytes).unwrap();
    assert_eq!(kinds(&drawing.entities), ["LINE", "TEXT"]);
    assert_eq!(text_of(&drawing.entities[1]).text, "KEPT");
    assert_eq!(drawing.record_count, live as u64 + 1 + behind);
    assert_eq!(drawing.report.records_after_terminal, behind);
    // What stays behind the terminal is not part of the drawing: nothing of
    // it is counted as erased, stray, cut or lost.
    assert_eq!(drawing.report.erased_objects, 0);
    assert_eq!(drawing.report.orphan_records, 0);
    assert_eq!(drawing.report.clamped_spans, 0);
    assert!(!drawing.report.lossy());
    // The same holds when the last counted record is a terminal as well.
    bytes[last] = 0xff;
    let drawing = read_bytes(&bytes).unwrap();
    assert_eq!(kinds(&drawing.entities), ["LINE", "TEXT"]);
    assert_eq!(drawing.report.records_after_terminal, behind);
    // A table whose terminal is its last record leaves nothing behind.
    let plain = read(NARROW, 20, vec![line(1.0)]);
    assert_eq!(plain.report.records_after_terminal, 0);
    // A table without any terminal is damaged.
    for at in [live, earlier, live + behind as usize] {
        assert_eq!(bytes[8192 + at * 64], 0xff);
        bytes[8192 + at * 64] = 0xfe;
    }
    assert!(matches!(
        read_bytes(&bytes),
        Err(DracadError::InvalidFormat(message)) if message.contains("no terminal")
    ));
}

#[test]
fn every_saved_generation_is_known_and_others_are_read_with_a_note() {
    for marker in [3, 4, 5, 8, 9, 10, 12, 13, 14, 15, 17, 19, 20, 22, 25] {
        let drawing = read(NARROW, marker, vec![NARROW.line(2, [0.0, 0.0], [1.0, 1.0])]);
        assert!(
            drawing.marker_observed && codes(&drawing).is_empty(),
            "{marker}"
        );
    }
    let drawing = read(NARROW, 77, vec![NARROW.line(2, [0.0, 0.0], [1.0, 1.0])]);
    assert!(!drawing.marker_observed);
    assert_eq!(codes(&drawing), ["generation_not_observed"]);
    assert_eq!(drawing.entities.len(), 1);
    assert!(!drawing.report.lossy());

    let flat = read_parts(&Parts {
        marker: 8,
        records: NARROW.line(2, [0.0, 0.0], [1.0, 1.0]),
        flat_end: true,
        ..Parts::default()
    });
    assert_eq!(flat.format, DracadFormat::Mpx);
    assert_eq!(flat.entities.len(), 1);
    assert_eq!(flat.payload_sha256.len(), 64);
    assert!(codes(&flat).is_empty());
}

#[test]
fn a_missing_tail_only_costs_the_special_rows() {
    let drawing = read_parts(&Parts {
        marker: 4,
        records: NARROW.line(2, [0.0, 0.0], [1.0, 1.0]),
        without_tail: true,
        ..Parts::default()
    });
    assert_eq!(drawing.entities.len(), 1);
    assert_eq!((drawing.layers.len(), drawing.colors.len()), (255, 255));
    assert!(codes(&drawing).is_empty() && !drawing.report.lossy());
}

#[test]
fn budgets_are_errors() {
    let limited = |bytes: &[u8], limits: BestEffortLimits| {
        read_best_effort(bytes, &ParseLimits::default(), &limits)
    };
    let records: Vec<Record> = (0..4)
        .flat_map(|_| NARROW.line(2, [0.0, 0.0], [1.0, 1.0]))
        .collect();
    let bytes = build(&Parts {
        marker: 5,
        records,
        ..Parts::default()
    });
    assert!(matches!(
        limited(
            &bytes,
            BestEffortLimits {
                max_entities: 3,
                ..BestEffortLimits::default()
            }
        ),
        Err(DracadError::LimitExceeded {
            resource: "best_effort_entities",
            limit: 3,
            actual: 4
        })
    ));
    assert!(matches!(
        read_best_effort(
            &bytes,
            &ParseLimits {
                max_records: 4,
                ..ParseLimits::default()
            },
            &BestEffortLimits::default()
        ),
        Err(DracadError::LimitExceeded {
            resource: "records",
            ..
        })
    ));
    assert!(matches!(
        read_best_effort(
            &bytes,
            &ParseLimits {
                max_file_size: 100,
                ..ParseLimits::default()
            },
            &BestEffortLimits::default()
        ),
        Err(DracadError::LimitExceeded {
            resource: "file_size",
            ..
        })
    ));

    let nested = NARROW.group(
        48,
        &[],
        vec![NARROW.group(48, &[], vec![NARROW.group(48, &[], vec![])])],
    );
    let bytes = build(&Parts {
        marker: 5,
        records: nested,
        ..Parts::default()
    });
    assert!(matches!(
        limited(
            &bytes,
            BestEffortLimits {
                max_depth: 1,
                ..BestEffortLimits::default()
            }
        ),
        Err(DracadError::LimitExceeded {
            resource: "best_effort_depth",
            limit: 1,
            actual: 2
        })
    ));

    let spline = NARROW.group(
        10,
        &[3, 0, 0, 200],
        vec![
            NARROW.line(0x0802, [0.0, 0.0], [1.0, 0.0]),
            NARROW.line(0x0802, [1.0, 0.0], [1.0, 1.0]),
        ],
    );
    let bytes = build(&Parts {
        marker: 5,
        records: spline,
        ..Parts::default()
    });
    assert!(matches!(
        limited(
            &bytes,
            BestEffortLimits {
                max_curve_points: 400,
                ..BestEffortLimits::default()
            }
        ),
        Err(DracadError::LimitExceeded {
            resource: "best_effort_curve_points",
            limit: 400,
            actual: 401
        })
    ));

    let blocks = (0..3).map(|_| (b"B".to_vec(), Vec::new())).collect();
    let bytes = build(&Parts {
        marker: 5,
        blocks,
        ..Parts::default()
    });
    assert!(matches!(
        limited(
            &bytes,
            BestEffortLimits {
                max_block_definitions: 2,
                ..BestEffortLimits::default()
            }
        ),
        Err(DracadError::LimitExceeded {
            resource: "block_definitions",
            limit: 2,
            actual: 3
        })
    ));

    let noisy: Vec<Record> = (0..5)
        .flat_map(|_| NARROW.curve(4, &[0.0, 0.0], &[-1.0]))
        .collect();
    let bytes = build(&Parts {
        marker: 5,
        records: noisy,
        ..Parts::default()
    });
    let drawing = limited(
        &bytes,
        BestEffortLimits {
            max_diagnostics: 2,
            ..BestEffortLimits::default()
        },
    )
    .unwrap();
    assert_eq!(
        (
            drawing.report.diagnostics.len(),
            drawing.report.diagnostics_suppressed
        ),
        (2, 3)
    );
    assert_eq!(drawing.report.failed_counts[&4], 5);
}

#[test]
fn damaged_tables_are_errors_not_partial_results() {
    let good = build(&Parts {
        marker: 5,
        records: NARROW.line(2, [0.0, 0.0], [1.0, 1.0]),
        ..Parts::default()
    });
    let mutate = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = good.clone();
        change(&mut bytes);
        read_bytes(&bytes)
    };
    assert!(read_bytes(&good).is_ok());
    for result in [
        mutate(&|bytes| bytes[0] = b'X'),
        mutate(&|bytes| bytes[0x58] = 7),
        mutate(&|bytes| bytes[8192 + 64] = 0x02),
        mutate(&|bytes| bytes.truncate(bytes.len() - 1)),
        mutate(&|bytes| bytes[0x2c..0x30].copy_from_slice(&1u32.to_le_bytes())),
        mutate(&|bytes| bytes[0x4c] = 1),
        read_bytes(&good[..0x40]),
    ] {
        assert!(
            matches!(result, Err(DracadError::InvalidFormat(_))),
            "{result:?}"
        );
    }
    // A terminal with flag bits is still a terminal.
    assert!(mutate(&|bytes| bytes[8192 + 64 + 1] = 0x04).is_ok());
    // Tables of another size are skipped, not guessed.
    let resized = mutate(&|bytes| {
        let value = u32::from_le_bytes(bytes[0x2c..0x30].try_into().unwrap()) - 64;
        bytes[0x2c..0x30].copy_from_slice(&value.to_le_bytes());
    })
    .unwrap();
    assert!(resized.layers.is_empty() && resized.colors.is_empty());
    assert_eq!(resized.entities.len(), 1);
    assert_eq!(codes(&resized), ["style_tables_not_read"]);
    // A block table that does not start with a definition is noted.
    let odd = build(&Parts {
        marker: 5,
        blocks: vec![(b"B".to_vec(), Vec::new())],
        ..Parts::default()
    });
    let start = u32::from_le_bytes(odd[0x4c..0x50].try_into().unwrap()) as usize;
    let mut bytes = odd.clone();
    bytes[start] = 0;
    let drawing = read_bytes(&bytes).unwrap();
    assert!(drawing.blocks.is_empty());
    assert_eq!(codes(&drawing), ["block_definitions_not_read"]);
}

fn compound(clsid: &str, stream: &str, contents: &[u8]) -> Vec<u8> {
    let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    compound
        .set_storage_clsid("/", clsid.parse().unwrap())
        .unwrap();
    compound
        .create_stream(stream)
        .unwrap()
        .write_all(contents)
        .unwrap();
    compound.flush().unwrap();
    compound.into_inner().into_inner()
}

/// The compressed envelope of the security formats: kind 0 and 1 for the
/// older layout, 2 and 3 for the Unicode one; odd kinds carry an extension.
fn envelope(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(payload).unwrap();
    let encoded = encoder.finish().unwrap();
    let mut bytes = vec![0u8; 122];
    for at in [0, 4, 8] {
        bytes[at] = 1;
    }
    bytes[18] = kind;
    if kind & 1 != 0 {
        bytes.extend_from_slice(&[
            0, 0, 0, 0, 0x18, 0xfc, 0xff, 0xff, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x24, 0x40, 1, 0, 0,
            0,
        ]);
    }
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&encoded);
    bytes
}

#[test]
fn compound_containers_are_identified_by_content() {
    let payload = build(&Parts {
        marker: 5,
        records: NARROW.line(2, [0.0, 0.0], [1.0, 1.0]),
        ..Parts::default()
    });
    let drawing = read_bytes(&compound(crate::DRACAD_CLSID, "/Contents", &payload)).unwrap();
    assert_eq!(drawing.format, DracadFormat::Mpz);
    assert_eq!(drawing.entities.len(), 1);
    assert_eq!(drawing.payload_size, payload.len() as u64);
    for bytes in [
        compound(
            "00000000-0000-0000-0000-000000000001",
            "/Contents",
            &payload,
        ),
        compound(crate::DRACAD_CLSID, "/Other", &payload),
        compound(crate::DRACAD_CLSID, "/SecureContents", &payload),
    ] {
        assert!(matches!(
            read_bytes(&bytes),
            Err(DracadError::UnsupportedFormat(_))
        ));
    }
    assert!(matches!(
        read_bytes(b"not a drawing"),
        Err(DracadError::InvalidFormat(_))
    ));
}

#[test]
fn a_large_drawing_whose_difat_chain_ends_with_freesect_is_read() {
    // With 512-byte sectors, a drawing above about 7 MB needs a DIFAT sector.
    // Saved drawings have been seen to end that chain with FREESECT where
    // MS-CFB 2.5 asks for ENDOFCHAIN; they read the same as their twins that
    // end it with ENDOFCHAIN.
    let lines = 120_000;
    let payload = build(&Parts {
        marker: 5,
        records: (0..lines)
            .flat_map(|at| NARROW.line(2, [at as f64, 0.0], [at as f64, 1.0]))
            .collect(),
        ..Parts::default()
    });
    assert!(payload.len() > 7_200_000);
    let mut file =
        cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new())).unwrap();
    file.set_storage_clsid("/", crate::DRACAD_CLSID.parse().unwrap())
        .unwrap();
    file.create_stream("/Contents")
        .unwrap()
        .write_all(&payload)
        .unwrap();
    file.flush().unwrap();
    let twin = file.into_inner().into_inner();
    let word = |offset: usize| u32::from_le_bytes(twin[offset..offset + 4].try_into().unwrap());
    assert_eq!(word(72), 1, "one DIFAT sector");
    let link = (word(68) as usize + 2) * 512 - 4;
    assert_eq!(word(link), 0xffff_fffe);
    let mut bytes = twin.clone();
    bytes[link..link + 4].copy_from_slice(&0xffff_ffff_u32.to_le_bytes());
    let drawing = read_bytes(&bytes).unwrap();
    assert_eq!(drawing.format, DracadFormat::Mpz);
    assert_eq!(drawing.entities.len(), lines);
    assert_eq!(drawing.payload_size, payload.len() as u64);
    assert_eq!(drawing.entities, read_bytes(&twin).unwrap().entities);
    assert!(codes(&drawing).is_empty());
}

#[test]
fn compressed_envelopes_of_both_layouts_are_read() {
    let narrow = build(&Parts {
        marker: 22,
        records: sample(NARROW).into_iter().flatten().collect(),
        ..Parts::default()
    });
    let wide = build(&Parts {
        marker: 25,
        wide: true,
        records: sample(WIDE).into_iter().flatten().collect(),
        ..Parts::default()
    });
    for (kind, payload, format) in [
        (0, &narrow, DracadFormat::Mps),
        (1, &narrow, DracadFormat::Mps),
        (2, &wide, DracadFormat::Mpuw),
        (3, &wide, DracadFormat::Mpuw),
    ] {
        let file = compound(
            crate::DRACAD_CLSID,
            "/SecureContents",
            &envelope(kind, payload),
        );
        let drawing = read_bytes(&file).unwrap();
        assert_eq!(drawing.format, format, "{kind}");
        assert_eq!(drawing.entities.len(), 17);
        assert_eq!(drawing.payload_size, payload.len() as u64);
        assert!(!drawing.report.lossy());
    }
    // The other entry points do not decode the Unicode envelopes.
    let file = compound(crate::DRACAD_CLSID, "/SecureContents", &envelope(3, &wide));
    let info = crate::inspect(&file, &ParseLimits::default()).unwrap();
    assert_eq!(info.format, DracadFormat::MpsCandidate);
    assert!(info.payload.is_none());
    // An unknown envelope kind and a damaged stream stay unread.
    let unknown = compound(crate::DRACAD_CLSID, "/SecureContents", &envelope(4, &wide));
    assert!(matches!(
        read_bytes(&unknown),
        Err(DracadError::UnsupportedFormat(_))
    ));
    let mut damaged = envelope(2, &wide);
    let last = damaged.len() - 1;
    damaged[last] ^= 0xff;
    let damaged = compound(crate::DRACAD_CLSID, "/SecureContents", &damaged);
    assert!(matches!(
        read_bytes(&damaged),
        Err(DracadError::InvalidFormat(_))
    ));
    assert!(matches!(
        read_best_effort(
            &file,
            &ParseLimits {
                max_decompressed_size: 1000,
                ..ParseLimits::default()
            },
            &BestEffortLimits::default()
        ),
        Err(DracadError::LimitExceeded {
            resource: "decompressed_size",
            ..
        })
    ));
}

/// Records of a string object: a head with `owner` in its body, then the
/// strings in continuation records of 48 bytes each.
fn string_records(shape: Shape, tag: u16, owner: &str, strings: &[u8]) -> Vec<Record> {
    let mut body = vec![0u8; 16];
    body.extend_from_slice(owner.as_bytes());
    let chunks: Vec<&[u8]> = strings.chunks(48).collect();
    let mut records = vec![shape.object(tag, 1 + chunks.len() as u16, &body)];
    records.extend(chunks.into_iter().map(|chunk| shape.continuation(chunk)));
    records
}

fn terminated(shape: Shape, values: &[&str]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in values {
        bytes.extend_from_slice(&shape.encode(value));
        bytes.resize(bytes.len() + if shape.wide { 2 } else { 1 }, 0);
    }
    bytes
}

#[test]
fn properties_keep_their_owner_name_and_value() {
    for shape in [NARROW, WIDE] {
        // The value runs over three records; the older layout escapes U+9AD9.
        let long = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-0123456789ABCDEFGHIJ";
        let strings = if shape.wide {
            terminated(shape, &["Owner \u{9ad9}", long])
        } else {
            let mut bytes = b"Owner {\\uni\"9ad9\"}\0".to_vec();
            bytes.extend_from_slice(long.as_bytes());
            bytes.push(0);
            bytes
        };
        let drawing = read(
            shape,
            25,
            vec![
                string_records(shape, 0x33, "DRACAD_SYSTEM_DRAWING_PSET", &strings),
                // A property without a value, in the kind of the first releases.
                string_records(
                    shape,
                    0x3f,
                    "DRACAD_SYSTEM",
                    &terminated(shape, &["PSET_LIST"]),
                ),
                // An erased object keeps its records and loses its tag.
                shape.line(0, [1.0, 1.0], [2.0, 2.0]),
                shape.line(2, [0.0, 0.0], [1.0, 1.0]),
            ],
        );
        assert_eq!(kinds(&drawing.entities), ["LINE"]);
        assert!(!drawing.report.lossy(), "{:?}", drawing.report);
        assert_eq!(drawing.report.property_records, 2);
        assert_eq!(drawing.report.erased_objects, 1);
        let values: Vec<_> = drawing
            .properties
            .iter()
            .map(|property| {
                (
                    property.owner.as_str(),
                    property.name.as_str(),
                    property.value.as_str(),
                    property.lossy,
                    property.source.record_index,
                )
            })
            .collect();
        assert_eq!(
            values,
            [
                (
                    "DRACAD_SYSTEM_DRAWING_PSET",
                    "Owner \u{9ad9}",
                    long,
                    false,
                    0
                ),
                ("DRACAD_SYSTEM", "PSET_LIST", "", false, values[1].4),
            ]
        );
        assert_eq!(
            drawing.properties[0].source.record_count,
            1 + strings.len().div_ceil(48) as u64
        );
    }
}

#[test]
fn settings_carry_the_paper_the_stated_scale_and_the_comment() {
    for shape in [NARROW, WIDE] {
        let shift = if shape.wide { 0x40 } else { 0 };
        let mut bytes = build(&Parts {
            marker: 25,
            wide: shape.wide,
            ..Parts::default()
        });
        bytes[0x180 + shift] = 4;
        bytes[0x184 + shift] = 1;
        bytes[0x200 + shift] = 1;
        put(&mut bytes, 0x278 + shift, &[0.01]);
        let long = shape.encode("Site A");
        bytes[0x350 + shift..0x350 + shift + long.len()].copy_from_slice(&long);
        let short = shape.encode("old");
        bytes[0x90..0x90 + short.len()].copy_from_slice(&short);
        let settings = read_bytes(&bytes).unwrap().settings.unwrap();
        assert_eq!(settings.paper_type, 4);
        assert!(settings.paper_portrait);
        assert!(settings.width_by_color);
        assert_eq!(settings.scale_ratio, 0.01);
        assert_eq!(settings.stated_scale(), 5000.0);
        assert_eq!(settings.comment, "Site A");
        // Without the long field the short one of the first releases counts.
        bytes[0x350 + shift..0x350 + shift + long.len()].fill(0);
        let settings = read_bytes(&bytes).unwrap().settings.unwrap();
        assert_eq!(settings.comment, "old");
        // A ratio that is no positive number is read as none.
        put(&mut bytes, 0x278 + shift, &[-1.0]);
        assert_eq!(
            read_bytes(&bytes).unwrap().settings.unwrap().scale_ratio,
            1.0
        );
    }
}

#[test]
fn leftover_bytes_in_unused_places_do_not_hide_objects() {
    // A continuation header beyond its first byte is unused.
    let mut arc = NARROW.curve(4, &[8.0, 9.0], &[2.0, 30.0, 120.0]);
    arc[1][1..16].copy_from_slice(&[
        0xff, 0xff, 0xff, 0xa0, 0x88, 0xe7, 0, 0x40, 0x74, 0, 0, 0x1c, 0xa5, 0xb8, 0,
    ]);
    let mut payload = build(&Parts {
        marker: 17,
        records: arc,
        ..Parts::default()
    });
    // So are the bytes after the terminator of the identifier.
    payload[19..32].fill(0xfe);
    let drawing = read_bytes(&payload).unwrap();
    assert_eq!(kinds(&drawing.entities), ["ARC"]);
    assert!(!drawing.report.lossy());
    // The other entry points keep to the zeroed field.
    let file = compound(crate::DRACAD_CLSID, "/Contents", &payload);
    assert!(crate::inspect(&file, &ParseLimits::default()).is_err());
    assert_eq!(read_bytes(&file).unwrap().entities.len(), 1);
    // The identifier itself must end where it ends.
    payload[18] = b'!';
    assert!(read_bytes(&payload).is_err());
}

#[test]
fn compound_files_without_a_class_identifier_are_read() {
    const NONE: &str = "00000000-0000-0000-0000-000000000000";
    let payload = build(&Parts {
        marker: 3,
        records: NARROW.line(2, [0.0, 0.0], [1.0, 1.0]),
        ..Parts::default()
    });
    let plain = compound(NONE, "/Contents", &payload);
    let drawing = read_bytes(&plain).unwrap();
    assert_eq!(
        (drawing.format, drawing.entities.len()),
        (DracadFormat::Mpz, 1)
    );
    let secure = compound(NONE, "/SecureContents", &envelope(0, &payload));
    assert_eq!(read_bytes(&secure).unwrap().format, DracadFormat::Mps);
    // A further switch of the envelope is set in some drawings.
    let mut switched = envelope(0, &payload);
    switched[16] = 1;
    let switched = compound(NONE, "/SecureContents", &switched);
    assert_eq!(read_bytes(&switched).unwrap().entities.len(), 1);
    // A switch that forbids printing stays unread, like a password.
    let mut locked = envelope(0, &payload);
    locked[10] = 1;
    let locked = compound(crate::DRACAD_CLSID, "/SecureContents", &locked);
    assert!(matches!(
        read_bytes(&locked),
        Err(DracadError::UnsupportedFormat(_))
    ));
    // Another program's stream of the same name is no drawing.
    let foreign = compound(NONE, "/Contents", &vec![7u8; 9000]);
    assert!(matches!(
        read_bytes(&foreign),
        Err(DracadError::UnsupportedFormat(_))
    ));
    // The other entry points still ask for the class identifier.
    let info = crate::inspect(&plain, &ParseLimits::default()).unwrap();
    assert_eq!(info.format, DracadFormat::UnknownCfb);
}

/// A payload with the style tables of the first releases: 200 layers, 32
/// colors, 16 line types and 16 widths, unused bytes left as they were.
fn build_early(marker: u16, records: Vec<Record>) -> Vec<u8> {
    let mut terminal = vec![0u8; 64];
    terminal[0] = 0xff;
    let mut bytes = vec![0u8; 8192];
    bytes[..18].copy_from_slice(b"DRACAD for Windows");
    bytes[0x22..0x24].copy_from_slice(&marker.to_le_bytes());
    put(&mut bytes, 0x178, &[0.02]);
    put(&mut bytes, 0x188, &[594.0, 420.0, 0.0, 21000.0]);
    let count = records.len() as u32;
    for record in records.iter().chain([&terminal]) {
        bytes.extend_from_slice(record);
    }
    let mut sections = vec![bytes.len() as u32];
    let mut layers = vec![0xcdu8; 200 * 64];
    for row in layers.chunks_exact_mut(64) {
        row[1] = 0;
        row[2..8].copy_from_slice(&[0, 0, 1, 0, 1, 0]);
        row[32] = 0;
    }
    layers[64 + 1] = 0x04;
    let mut colors = vec![0xcdu8; 32 * 64];
    colors[2..8].copy_from_slice(&[10, 0, 0, 0, 255, 2]);
    let mut line_types = vec![0xcdu8; 16 * 64];
    line_types[2..6].copy_from_slice(&[0, 0, 0, 0]);
    line_types[64 + 2..64 + 12].copy_from_slice(&[1, 0, 100, 0, 200, 0, 100, 0, 0, 0]);
    let mut widths = vec![0xcdu8; 16 * 64];
    widths[2..4].copy_from_slice(&[1, 0]);
    widths[64 + 2..64 + 4].copy_from_slice(&[5, 0]);
    for table in [
        layers,
        colors,
        line_types,
        widths,
        vec![0; 5888],
        vec![0; 4096],
    ] {
        bytes.extend_from_slice(&table);
        sections.push(bytes.len() as u32);
    }
    bytes.resize(bytes.len() + 9472, 0);
    let end = bytes.len() as u32;
    bytes[0x24..0x28].copy_from_slice(&8192u32.to_le_bytes());
    for (index, value) in sections.iter().enumerate() {
        bytes[0x28 + index * 4..0x2c + index * 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes[0x50..0x54].copy_from_slice(&end.to_le_bytes());
    bytes[0x58..0x5c].copy_from_slice(&count.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes
}

#[test]
fn the_tables_of_the_first_releases_are_read() {
    let drawing = read_bytes(&build_early(1, NARROW.line(2, [0.0, 0.0], [1.0, 1.0]))).unwrap();
    assert!(drawing.marker_observed);
    assert!(codes(&drawing).is_empty(), "{:?}", drawing.report);
    assert_eq!(
        (
            drawing.layers.len(),
            drawing.colors.len(),
            drawing.line_types.len(),
            drawing.widths.len()
        ),
        (200, 32, 16, 16)
    );
    // Leftover bytes are no flags, widths or names.
    let layer = &drawing.layers[1];
    assert_eq!(
        (layer.index, layer.flags_raw, layer.hidden),
        (2, 0x0400, false)
    );
    assert_eq!((layer.color, layer.line_type, layer.width), (1, 1, 0));
    assert_eq!(layer.name, "");
    assert_eq!(drawing.colors[0].rgb, [0, 0, 255]);
    assert_eq!(drawing.colors[0].pen_width, 0.1);
    // A zero ends a line pattern; what follows was never set.
    assert!(drawing.line_types[0].pattern.is_empty());
    assert_eq!(drawing.line_types[1].pattern, [1.0, 2.0, 1.0]);
    assert_eq!(drawing.widths[1].width, 0.05);
    assert_eq!(drawing.entities.len(), 1);
}

#[test]
fn named_areas_gradations_and_their_parts_are_read() {
    for shape in [NARROW, WIDE] {
        let ring = |points: &[[f64; 2]]| -> Vec<Vec<Record>> {
            points
                .windows(2)
                .map(|pair| shape.line(0x0802, pair[0], pair[1]))
                .collect()
        };
        let square = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 0.0]];
        // The name part saves a length where an object saves its span.
        let name = shape.encode("Room");
        let mut length = [0u8; 14];
        length[12..14].copy_from_slice(&(name.len() as u16).to_le_bytes());
        let mut region = [0u8; 16];
        region[0] = 1;
        region[1] = 4;
        region[2] = 4;
        region[6] = 204;
        let mut gradation = floats(&[1.0, 2.0, 3.0, 4.0]);
        gradation.extend_from_slice(&[18, 204, 237, 0, 255, 255, 255, 0, 2]);
        let mut hatch = [2u8, 0, 0, 0];
        hatch[2..4].copy_from_slice(&7u16.to_le_bytes());
        let drawing = read(
            shape,
            25,
            vec![
                shape.group(
                    12,
                    &region,
                    vec![
                        shape.group(10, &[0, 1, 0, 0], ring(&square)),
                        vec![shape.plain(0x56, &[], &[1, 2, 3, 4])],
                        shape.part(0x57, &[0.0, 0.0, 0.0, 9.0, 8.0]),
                        shape.part(0x5e, &[1.0, 0.0, 0.0, 0.0, 0.0, 1.0]),
                        vec![shape.plain(0x58, &length, &name)],
                        shape.text(5, "Room", 5),
                    ],
                ),
                shape.group(13, &hatch, vec![vec![shape.plain(0x4f, &[], &gradation)]]),
            ],
        );
        assert!(!drawing.report.lossy(), "{:?}", drawing.report);
        assert!(codes(&drawing).is_empty());
        let area = &drawing.entities[0];
        assert!(matches!(
            &area.geometry,
            BestEffortGeometry::ExtendedPolygon { name, fill: Some(fill), .. }
                if name == "Room" && fill.transparency == 204
        ));
        assert_eq!(kinds(&area.children), ["POLYLINE", "TEXT"]);
        assert_eq!(
            drawing.entities[1].geometry,
            BestEffortGeometry::Hatch {
                hatch_type: 2,
                link_id: 7,
                lines: Vec::new(),
                pattern: None,
                gradation: Some(BestEffortGradation {
                    start: [1.0, 2.0],
                    end: [3.0, 4.0],
                    rgb_start: [18, 204, 237],
                    rgb_end: [255, 255, 255],
                    gradation_type: 2,
                }),
            }
        );
    }
}

#[test]
fn sheets_and_their_windows_are_read() {
    for shape in [NARROW, WIDE] {
        let on_sheet = |mut records: Vec<Record>| {
            shape.style(&mut records[0], 1 << 9 | 3, 7, 2, 4);
            records
        };
        let mut view = vec![0u8; 48];
        view[1] = 0x80;
        view[32..48].copy_from_slice(&floats(&[148.5, 105.0]));
        let mut viewport = vec![shape.object(29, 4, &view)];
        viewport.push(shape.continuation(&floats(&[-4484.0, 9311.0, 0.02, 0.02, 30.0])));
        viewport.push(shape.continuation(&[]));
        viewport.extend(shape.part(0x52, &[148.5, 105.0, 128.5, 85.0]));
        let mut paper = vec![0u8; 16];
        paper[..4].copy_from_slice(&[1, 0, 5, 0]);
        paper[8..12].copy_from_slice(&297.0f32.to_le_bytes());
        paper[12..16].copy_from_slice(&210.0f32.to_le_bytes());
        let mut layout = vec![shape.object(30, 4, &paper)];
        layout.push(shape.continuation(&[]));
        layout.push(shape.continuation(&[]));
        layout.push(shape.plain(0x51, &[], &shape.encode("Sheet")));
        let drawing = read(
            shape,
            25,
            vec![
                shape.line(2, [0.0, 0.0], [1.0, 1.0]),
                on_sheet(viewport),
                on_sheet(shape.line(2, [10.0, 10.0], [100.0, 50.0])),
                layout,
            ],
        );
        assert!(!drawing.report.lossy(), "{:?}", drawing.report);
        assert_eq!(
            kinds(&drawing.entities),
            ["LINE", "VIEWPORT", "LINE", "LAYOUT"]
        );
        let segments: Vec<u8> = drawing
            .entities
            .iter()
            .map(|entity| entity.attributes.segment)
            .collect();
        assert_eq!(segments, [0, 1, 1, 0]);
        assert_eq!(drawing.entities[2].attributes.layer, 3);
        assert_eq!(
            drawing.entities[1].geometry,
            BestEffortGeometry::Viewport {
                flags_raw: 0x80,
                paper_point: [148.5, 105.0],
                model_point: [-4484.0, 9311.0],
                scale: [0.02, 0.02],
                rotation_degrees: 30.0,
                window: Some([[148.5, 105.0], [128.5, 85.0]]),
            }
        );
        assert_eq!(
            drawing.entities[3].geometry,
            BestEffortGeometry::Layout {
                number: 1,
                name: "Sheet".into(),
                paper_type: 5,
                paper_size: [297.0, 210.0],
            }
        );
    }
}

#[test]
fn faces_symbols_cameras_and_lights_are_read() {
    for shape in [NARROW, WIDE] {
        let edge = |z: f64| vec![shape.object(0x0813, 1, &floats(&[0.0, 0.0, z, 1.0, 0.0, z]))];
        let loop_of = |z: f64| shape.group(18, &[0, 1, 0, 0], vec![edge(z), edge(z)]);
        let mut symbol = vec![shape.object(23, 0, &[])];
        symbol.push(shape.continuation(&floats(&[10.0, 20.0, 275.0, 1.0, 1.0, 1.0])));
        symbol.push(shape.continuation(&floats(&[0.0, 0.0, 270.0])));
        symbol.push(shape.plain(0x49, &[], &[]));
        // A directory longer than one record of names.
        let directory = "C:\\Work\\Projects\\Building A\\Parts\\";
        symbol.extend(shape.names(&["Chair.mps", directory]));
        let span = symbol.len() as u16;
        symbol[0] = shape.object(23, span, &[]);
        let sight = |tag: u16| {
            vec![
                shape.object(tag, 3, &[]),
                shape.continuation(&floats(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0])),
                shape.continuation(&[]),
            ]
        };
        let drawing = read(
            shape,
            22,
            vec![
                shape.group(22, &[1, 0], vec![loop_of(0.0), loop_of(5.0)]),
                symbol,
                sight(49),
                sight(50),
            ],
        );
        assert!(!drawing.report.lossy(), "{:?}", drawing.report);
        assert_eq!(
            kinds(&drawing.entities),
            ["POLYGON_3D", "EXTERNAL_REFERENCE", "CAMERA", "LIGHT"]
        );
        assert_eq!(
            drawing.entities[0].geometry,
            BestEffortGeometry::Polygon3D { hole_count: 1 }
        );
        assert_eq!(kinds(&drawing.entities[0].children), ["POLYLINE"; 2]);
        assert_eq!(
            drawing.entities[1].geometry,
            BestEffortGeometry::ExternalReference {
                symbol: true,
                file_name: "Chair.mps".into(),
                directory: directory.into(),
                relative_directory: String::new(),
                position: [10.0, 20.0],
                elevation: 275.0,
                scale: [1.0, 1.0],
                rotation_degrees: 270.0,
            }
        );
        for (index, camera) in [(2, true), (3, false)] {
            let expected = ([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]);
            match &drawing.entities[index].geometry {
                BestEffortGeometry::Camera { position, target } if camera => {
                    assert_eq!((*position, *target), expected);
                }
                BestEffortGeometry::Light { position, target } if !camera => {
                    assert_eq!((*position, *target), expected);
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

#[test]
fn long_strings_run_over_records_of_48_bytes_in_both_layouts() {
    let value = "A drawing note of more than twenty-four characters, twice over";
    for shape in [NARROW, WIDE] {
        let drawing = read(shape, 25, vec![shape.text(5, value, 0)]);
        assert!(!drawing.report.lossy(), "{:?}", drawing.report);
        assert_eq!(text_of(&drawing.entities[0]).text, value);
    }
}

/// One entry of the list of pasted objects, without its class tag: the
/// rectangle is the top left corner, the width and the height.
fn pasted_entry(item: u32, object: u32, rectangle: [f64; 4]) -> Vec<u8> {
    let mut entry = vec![0u8; 96];
    entry[0..4].copy_from_slice(&256u32.to_le_bytes());
    entry[4..8].copy_from_slice(&item.to_le_bytes());
    entry[14..18].copy_from_slice(&1u32.to_le_bytes());
    let own = &mut entry[18..];
    own[0..2].copy_from_slice(&0x5501u16.to_le_bytes());
    for (index, value) in [12u32, 34, 112, 84, 5080, 2540, object].iter().enumerate() {
        own[2 + index * 4..6 + index * 4].copy_from_slice(&value.to_le_bytes());
    }
    own[30..62].copy_from_slice(&floats(&rectangle));
    own[62..78].copy_from_slice(&floats(&[0.5, 0.25]));
    entry
}

/// `payload` with the list of `entries` after it and their number before it.
fn with_pasted(mut payload: Vec<u8>, entries: &[Vec<u8>]) -> Vec<u8> {
    let count = payload.len() - 4;
    payload[count..].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    for (index, entry) in entries.iter().enumerate() {
        if index == 0 {
            payload.extend_from_slice(&[0xff, 0xff, 0, 0, 9, 0]);
            payload.extend_from_slice(b"CRectItem");
        } else {
            payload.extend_from_slice(&[0x01, 0x80]);
        }
        payload.extend_from_slice(entry);
    }
    payload
}

/// The record of a pasted object: its rectangle and the number of its entry.
fn pasted_record(shape: Shape, object: u32, rectangle: [f64; 4]) -> Vec<Record> {
    let mut body = floats(&rectangle);
    body.extend_from_slice(&object.to_le_bytes());
    vec![shape.object(32, 1, &body)]
}

/// An authored bitmap file header with `extra` bytes after it.
fn bitmap_file(extra: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; 54 + extra];
    bytes[..2].copy_from_slice(b"BM");
    bytes[2..6].copy_from_slice(&((54 + extra) as u32).to_le_bytes());
    bytes[10] = 54;
    bytes[14] = 40;
    bytes
}

/// The stream that names the kind of a pasted object.
fn class_stream(name: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; 28];
    bytes.extend_from_slice(&(name.len() as u32 + 1).to_le_bytes());
    bytes.extend_from_slice(name);
    bytes.push(0);
    bytes
}

const BITMAP_CLASS: &str = "00000316-0000-0000-c000-000000000046";
const METAFILE_CLASS: &str = "00000315-0000-0000-c000-000000000046";
const SHEET_CLASS: &str = "5e2f3a10-9b1c-4c1e-8a44-0123456789ab";

/// Storage of a pasted object: number, class, name of its kind, and one
/// stream with its data.
type Stored<'a> = (u32, &'a str, &'a [u8], &'a str, &'a [u8]);

/// A drawing container with one storage per entry of `storages`.
fn pasted_compound(payload: &[u8], storages: &[Stored<'_>]) -> Vec<u8> {
    let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    compound
        .set_storage_clsid("/", crate::DRACAD_CLSID.parse().unwrap())
        .unwrap();
    compound
        .create_stream("/Contents")
        .unwrap()
        .write_all(payload)
        .unwrap();
    for (number, class, name, stream, data) in storages {
        let storage = format!("/Embedding {number}");
        compound.create_storage(&storage).unwrap();
        compound
            .set_storage_clsid(&storage, class.parse().unwrap())
            .unwrap();
        compound
            .create_stream(format!("{storage}/\u{1}CompObj"))
            .unwrap()
            .write_all(&class_stream(name))
            .unwrap();
        compound
            .create_stream(format!("{storage}/{stream}"))
            .unwrap()
            .write_all(data)
            .unwrap();
    }
    compound.flush().unwrap();
    compound.into_inner().into_inner()
}

fn pasted_payload(shape: Shape, marker: u16) -> Vec<u8> {
    let records = [
        shape.line(2, [0.0, 0.0], [1.0, 1.0]),
        pasted_record(shape, 3, [10.0, 90.0, 40.0, 20.0]),
        pasted_record(shape, 1, [60.0, 90.0, 30.0, 30.0]),
        pasted_record(shape, 4, [10.0, 50.0, 8.0, 6.0]),
        pasted_record(shape, 6, [30.0, 50.0, 8.0, 6.0]),
        pasted_record(shape, 7, [50.0, 50.0, 8.0, 6.0]),
    ];
    let payload = build(&Parts {
        marker,
        wide: shape.wide,
        records: records.into_iter().flatten().collect(),
        ..Parts::default()
    });
    with_pasted(
        payload,
        &[
            pasted_entry(2, 1, [60.0, 90.0, 30.0, 30.0]),
            pasted_entry(5, 3, [10.0, 90.0, 40.0, 20.0]),
            pasted_entry(8, 4, [10.0, 50.0, 8.0, 6.0]),
            pasted_entry(11, 6, [30.0, 50.0, 8.0, 6.0]),
            pasted_entry(12, 7, [50.0, 50.0, 8.0, 6.0]),
        ],
    )
}

#[test]
fn pasted_objects_are_read_with_what_their_storages_hold() {
    let picture = bitmap_file(5000);
    for (shape, marker) in [(NARROW, 6), (WIDE, 25)] {
        let payload = pasted_payload(shape, marker);
        let file = pasted_compound(
            &payload,
            &[
                // Item 9 is left over from an object that is no longer listed.
                (
                    9,
                    METAFILE_CLASS,
                    b"Picture (Metafile)",
                    "CONTENTS",
                    &[0xd7; 22],
                ),
                (
                    2,
                    BITMAP_CLASS,
                    b"Picture (Device Independent Bitmap)",
                    "CONTENTS",
                    &picture,
                ),
                (5, SHEET_CLASS, b"Example Sheet", "Workbook", b"cells"),
                (
                    8,
                    METAFILE_CLASS,
                    b"Picture (Metafile)",
                    "CONTENTS",
                    &[0xd7; 22],
                ),
                // A bitmap picture whose stream is not a bitmap file.
                (
                    11,
                    BITMAP_CLASS,
                    b"Picture (Device Independent Bitmap)",
                    "CONTENTS",
                    b"BM?",
                ),
            ],
        );
        let drawing = read_bytes(&file).unwrap();
        assert_eq!(drawing.format, DracadFormat::Mpz);
        assert!(!drawing.report.lossy());
        assert_eq!(
            drawing.report.decoded_counts.get("EMBEDDED_OBJECT"),
            Some(&5)
        );
        assert_eq!(drawing.entities.len(), 6);
        let entity = &drawing.entities[1];
        assert_eq!(entity.kind(), "EMBEDDED_OBJECT");
        assert_eq!(
            entity.geometry,
            BestEffortGeometry::EmbeddedObject {
                object_id: 3,
                position: [10.0, 90.0],
                size: [40.0, 20.0],
            }
        );
        assert_eq!((entity.attributes.layer, entity.attributes.color), (3, 7));

        let objects = &drawing.embedded_objects;
        assert_eq!(
            objects
                .iter()
                .map(|object| (object.object_id, object.item_number))
                .collect::<Vec<_>>(),
            [(1, 2), (3, 5), (4, 8), (6, 11), (7, 12)]
        );
        let first = &objects[0];
        assert_eq!(first.position, [60.0, 90.0]);
        assert_eq!(first.size, [30.0, 30.0]);
        assert_eq!(first.scale, [0.5, 0.25]);
        assert_eq!(first.natural_size, [5080, 2540]);
        assert_eq!(first.view_rectangle, [12, 34, 112, 84]);
        assert_eq!(
            (
                first.draw_aspect_raw,
                first.advise_aspect_raw,
                first.moniker_raw,
                first.marker_raw
            ),
            (1, 0, 0, 0x5501)
        );
        assert_eq!(first.class_id, BITMAP_CLASS);
        assert_eq!(first.class_name, "Picture (Device Independent Bitmap)");
        assert_eq!(
            first.content,
            BestEffortEmbeddedContent::Bitmap(picture.clone())
        );
        // An object of another program: its class is kept, its data is not.
        assert_eq!(objects[1].class_id, SHEET_CLASS);
        assert_eq!(objects[1].class_name, "Example Sheet");
        assert_eq!(objects[1].content, BestEffortEmbeddedContent::Other);
        assert_eq!(
            objects[2].content,
            BestEffortEmbeddedContent::Metafile(vec![0xd7; 22])
        );
        assert_eq!(objects[3].content, BestEffortEmbeddedContent::Other);
        // Item 12 has no storage.
        assert_eq!(objects[4].content, BestEffortEmbeddedContent::Missing);
        assert_eq!(
            (objects[4].class_id.as_str(), objects[4].class_name.as_str()),
            ("", "")
        );
    }
}

#[test]
fn a_flat_payload_lists_pasted_objects_without_their_data() {
    let drawing = read_bytes(&pasted_payload(NARROW, 6)).unwrap();
    assert_eq!(drawing.format, DracadFormat::Mpx);
    assert_eq!(drawing.embedded_objects.len(), 5);
    assert!(drawing
        .embedded_objects
        .iter()
        .all(|object| object.content == BestEffortEmbeddedContent::Missing));
    // A drawing without pasted objects has an empty list.
    let plain = read(NARROW, 6, vec![NARROW.line(2, [0.0, 0.0], [1.0, 1.0])]);
    assert!(plain.embedded_objects.is_empty());
}

#[test]
fn a_list_of_pasted_objects_in_another_layout_is_an_error() {
    let good = pasted_payload(NARROW, 6);
    assert!(read_bytes(&good).is_ok());
    let list = good.len() - (15 + 96 + 4 * 98);
    // Cut short, or longer than its entries.
    for bytes in [
        &good[..good.len() - 1],
        &[&good[..], &[0u8][..]].concat()[..],
    ] {
        assert!(matches!(
            read_bytes(bytes),
            Err(DracadError::InvalidFormat(message)) if message.contains("pasted objects")
        ));
    }
    // A class of another name, a later entry with a tag of its own, and
    // another kind of object.
    for (at, value) in [(list + 6, b'D'), (list + 15 + 96, 0x02), (list + 15, 1)] {
        let mut bytes = good.clone();
        bytes[at] = value;
        assert!(matches!(
            read_bytes(&bytes),
            Err(DracadError::UnsupportedFeature(message)) if message.contains("pasted object")
        ));
    }
    // A placement that is not a number.
    let mut bytes = good.clone();
    bytes[list + 15 + 18 + 30..list + 15 + 18 + 38].copy_from_slice(&f64::NAN.to_le_bytes());
    assert!(matches!(
        read_bytes(&bytes),
        Err(DracadError::InvalidFormat(_))
    ));
    // Bytes after a count of zero belong to nothing, and neither does an end
    // inside the record table.
    let mut plain = build(&Parts {
        marker: 6,
        records: NARROW.line(2, [0.0, 0.0], [1.0, 1.0]),
        ..Parts::default()
    });
    plain.push(0);
    let mut early = good.clone();
    early[0x50..0x54].copy_from_slice(&8192u32.to_le_bytes());
    for bytes in [plain, early] {
        assert!(matches!(
            read_bytes(&bytes),
            Err(DracadError::InvalidFormat(message)) if message.contains("declared payload end")
        ));
    }
}

#[test]
fn a_pasted_object_with_a_damaged_record_is_counted() {
    let mut record = pasted_record(NARROW, 1, [60.0, 90.0, 30.0, 30.0]);
    record[0][16 + 16..16 + 24].copy_from_slice(&f64::INFINITY.to_le_bytes());
    let payload = build(&Parts {
        marker: 6,
        records: [record, NARROW.line(2, [0.0, 0.0], [1.0, 1.0])]
            .into_iter()
            .flatten()
            .collect(),
        ..Parts::default()
    });
    let payload = with_pasted(payload, &[pasted_entry(2, 1, [60.0, 90.0, 30.0, 30.0])]);
    let drawing = read_bytes(&payload).unwrap();
    assert_eq!(kinds(&drawing.entities), ["LINE"]);
    assert_eq!(
        drawing.report.failed_counts.iter().collect::<Vec<_>>(),
        [(&32, &1)]
    );
    assert_eq!(codes(&drawing), ["object_layout_mismatch"]);
    // The list is still read: it is what holds the object.
    assert_eq!(drawing.embedded_objects.len(), 1);
}
