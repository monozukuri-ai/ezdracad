//! Objects pasted from other programs.
//!
//! A drawing ends with the number of the objects it holds from other programs
//! and, when there are any, a list with one entry per object. The data of an
//! object is not part of the drawing payload: the compound file has a storage
//! `Embedding <number>` for it next to the drawing stream.
//!
//! The list is an archive of the application framework. Its first entry names
//! the class of the entries, the later ones refer back to it; every entry then
//! has the same 96 bytes: 18 that the framework writes for any pasted object,
//! and 78 with the rectangle and size the drawing gives it.
//!
//! A list of any other shape is an error. Its bytes follow the last offset the
//! drawing declares, so nothing but the known layout tells them from damage.

use std::io::Read;

use super::{text, BestEffortEmbeddedContent, BestEffortEmbeddedObject};
use crate::container::open_cfb;
use crate::preflight::invalid;
use crate::{DracadError, ParseLimits, Result};

/// Tag of an entry that introduces its class: schema, name length, name.
const NEW_CLASS: u16 = 0xffff;
/// Tag of an entry of the first class the archive introduced.
const CLASS_REFERENCE: u16 = 0x8001;
const CLASS_NAME: &[u8] = b"CRectItem";
/// The object is linked or embedded with the second object model; the list
/// has no other kind.
const OLE2_ITEM: u32 = 256;
const ENTRY: usize = 96;
/// Bytes of the first entry before its 96: tag, schema, name length, name.
const FIRST_PREFIX: usize = 6 + CLASS_NAME.len();

/// Class identifiers of pictures that are their own data, without a program
/// that would draw them.
const BITMAP_PICTURE: &str = "00000316-0000-0000-c000-000000000046";
const METAFILE_PICTURE: &str = "00000315-0000-0000-c000-000000000046";
const ENHANCED_METAFILE_PICTURE: &str = "00000319-0000-0000-c000-000000000046";

fn short(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn long(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn number(bytes: &[u8], at: usize) -> Option<f64> {
    let raw: [u8; 8] = bytes.get(at..at + 8)?.try_into().ok()?;
    let value = f64::from_le_bytes(raw);
    value.is_finite().then_some(value)
}

/// Whether `count` entries of the known layout fill `length` bytes exactly.
fn fills(count: u64, length: u64) -> bool {
    count
        .checked_mul(ENTRY as u64 + 2)
        // The first entry spells its class out where the others have a tag.
        .and_then(|extent| extent.checked_add(FIRST_PREFIX as u64 - 2))
        == Some(length)
}

/// Whether `list` is what follows the count of `count` pasted objects.
///
/// The qualified readers use this to tell a drawing with pasted objects,
/// which they do not read, from a payload that is longer than it declares.
pub(crate) fn is_list(list: &[u8], count: u64) -> bool {
    count != 0 && entries(list, count).is_ok()
}

fn unknown(message: &str) -> DracadError {
    DracadError::UnsupportedFeature(message.into())
}

/// Entries of the list that follows the count of `count` pasted objects.
pub(crate) fn entries(list: &[u8], count: u64) -> Result<Vec<BestEffortEmbeddedObject>> {
    const NUMBER: &str = "a pasted object has a non-finite placement";
    if !fills(count, list.len() as u64) {
        return Err(invalid(
            "the list of pasted objects does not fill the payload after the drawing",
        ));
    }
    let mut objects = Vec::with_capacity(count as usize);
    let mut at = 0;
    for index in 0..count {
        if index == 0 {
            if short(list, 0) != NEW_CLASS
                || short(list, 2) != 0
                || usize::from(short(list, 4)) != CLASS_NAME.len()
                || &list[6..FIRST_PREFIX] != CLASS_NAME
            {
                return Err(unknown(
                    "the list of pasted objects starts with a class this reader does not know",
                ));
            }
            at = FIRST_PREFIX;
        } else {
            if short(list, at) != CLASS_REFERENCE {
                return Err(unknown(
                    "the list of pasted objects holds an entry of another class",
                ));
            }
            at += 2;
        }
        let entry = &list[at..at + ENTRY];
        at += ENTRY;
        if long(entry, 0) != OLE2_ITEM {
            return Err(unknown(
                "a pasted object is not of the one kind this reader knows",
            ));
        }
        // The drawing's own part of an entry follows the 18 framework bytes.
        let own = &entry[18..];
        let pair = |first: usize| -> Option<[f64; 2]> {
            Some([number(own, first)?, number(own, first + 8)?])
        };
        objects.push(BestEffortEmbeddedObject {
            object_id: long(own, 26),
            item_number: long(entry, 4),
            position: pair(30).ok_or_else(|| invalid(NUMBER))?,
            size: pair(46).ok_or_else(|| invalid(NUMBER))?,
            scale: pair(62).ok_or_else(|| invalid(NUMBER))?,
            natural_size: [long(own, 18), long(own, 22)],
            view_rectangle: [
                long(own, 2) as i32,
                long(own, 6) as i32,
                long(own, 10) as i32,
                long(own, 14) as i32,
            ],
            advise_aspect_raw: long(entry, 8),
            moniker_raw: short(entry, 12),
            draw_aspect_raw: long(entry, 14),
            marker_raw: short(own, 0),
            class_id: String::new(),
            class_name: String::new(),
            content: BestEffortEmbeddedContent::Missing,
        });
    }
    Ok(objects)
}

/// User type name of a `CompObj` stream: a length-prefixed string after 28
/// bytes of header. Empty when the stream does not have that shape.
fn user_type(stream: &[u8]) -> String {
    let Some(length) = stream.get(28..32).map(|raw| long(raw, 0) as usize) else {
        return String::new();
    };
    let Some(name) = stream.get(32..32usize.saturating_add(length)) else {
        return String::new();
    };
    let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
    text::shift_jis(name).0
}

/// A bitmap file: its signature, and a declared length the stream can hold.
fn is_bitmap_file(stream: &[u8]) -> bool {
    stream.len() >= 54 && stream.starts_with(b"BM") && long(stream, 2) as usize <= stream.len()
}

/// Fill in the class and data of every listed object from its storage.
///
/// `file` is the compound file the drawing payload came from. A listed object
/// without a storage keeps [`BestEffortEmbeddedContent::Missing`].
pub(crate) fn attach(
    file: &[u8],
    limits: &ParseLimits,
    objects: &mut [BestEffortEmbeddedObject],
) -> Result<()> {
    if objects.is_empty() {
        return Ok(());
    }
    let (mut compound, _) = open_cfb(file, limits)?;
    for object in objects {
        let storage = format!("/Embedding {}", object.item_number);
        if !compound.is_storage(&storage) {
            continue;
        }
        object.class_id = compound
            .entry(&storage)
            .map_err(|error| invalid(error.to_string()))?
            .clsid()
            .to_string();
        let mut read = |name: &str| -> Result<Option<Vec<u8>>> {
            let path = format!("{storage}/{name}");
            if !compound.is_stream(&path) {
                return Ok(None);
            }
            let mut bytes = Vec::new();
            compound
                .open_stream(&path)
                .and_then(|mut stream| stream.read_to_end(&mut bytes))
                .map_err(|error| invalid(error.to_string()))?;
            Ok(Some(bytes))
        };
        if let Some(stream) = read("\u{1}CompObj")? {
            object.class_name = user_type(&stream);
        }
        let picture = matches!(
            object.class_id.as_str(),
            BITMAP_PICTURE | METAFILE_PICTURE | ENHANCED_METAFILE_PICTURE
        );
        object.content = match (picture, if picture { read("CONTENTS")? } else { None }) {
            (true, Some(stream)) => match object.class_id.as_str() {
                BITMAP_PICTURE if is_bitmap_file(&stream) => {
                    BestEffortEmbeddedContent::Bitmap(stream)
                }
                METAFILE_PICTURE => BestEffortEmbeddedContent::Metafile(stream),
                ENHANCED_METAFILE_PICTURE => BestEffortEmbeddedContent::EnhancedMetafile(stream),
                _ => BestEffortEmbeddedContent::Other,
            },
            _ => BestEffortEmbeddedContent::Other,
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(item: u32, object: u32) -> Vec<u8> {
        let mut entry = vec![0; ENTRY];
        entry[0..4].copy_from_slice(&OLE2_ITEM.to_le_bytes());
        entry[4..8].copy_from_slice(&item.to_le_bytes());
        entry[14..18].copy_from_slice(&1_u32.to_le_bytes());
        let own = &mut entry[18..];
        own[0..2].copy_from_slice(&0x5501_u16.to_le_bytes());
        for (index, value) in [10_u32, 20, 110, 70, 2540, 1270, object].iter().enumerate() {
            own[2 + index * 4..6 + index * 4].copy_from_slice(&value.to_le_bytes());
        }
        for (index, value) in [5.0_f64, 80.0, 50.0, 25.0, 2.0, 2.0].iter().enumerate() {
            own[30 + index * 8..38 + index * 8].copy_from_slice(&value.to_le_bytes());
        }
        entry
    }

    fn list(items: &[(u32, u32)]) -> Vec<u8> {
        let mut list = Vec::new();
        for (index, (item, object)) in items.iter().enumerate() {
            if index == 0 {
                list.extend_from_slice(&NEW_CLASS.to_le_bytes());
                list.extend_from_slice(&[0, 0, CLASS_NAME.len() as u8, 0]);
                list.extend_from_slice(CLASS_NAME);
            } else {
                list.extend_from_slice(&CLASS_REFERENCE.to_le_bytes());
            }
            list.extend(entry(*item, *object));
        }
        list
    }

    #[test]
    fn entries_keep_every_field() {
        let objects = entries(&list(&[(4, 2), (6, 3)]), 2).unwrap();
        assert_eq!(objects.len(), 2);
        let second = &objects[1];
        assert_eq!((second.item_number, second.object_id), (6, 3));
        assert_eq!(second.position, [5.0, 80.0]);
        assert_eq!(second.size, [50.0, 25.0]);
        assert_eq!(second.scale, [2.0, 2.0]);
        assert_eq!(second.natural_size, [2540, 1270]);
        assert_eq!(second.view_rectangle, [10, 20, 110, 70]);
        assert_eq!((second.draw_aspect_raw, second.marker_raw), (1, 0x5501));
        assert_eq!(second.content, BestEffortEmbeddedContent::Missing);
    }

    #[test]
    fn a_list_of_another_shape_is_refused_with_a_reason() {
        let good = list(&[(1, 1), (2, 2)]);
        assert!(is_list(&good, 2));
        // One byte short, a count that does not match, and no entries at all.
        assert!(entries(&good[..good.len() - 1], 2).is_err());
        assert!(entries(&good, 1).is_err());
        assert!(!is_list(&[], 0));
        // Another class name of the same length, and another kind of object.
        let mut renamed = good.clone();
        renamed[6] = b'D';
        assert!(entries(&renamed, 2).is_err());
        let mut kind = good.clone();
        kind[FIRST_PREFIX] = 1;
        assert!(entries(&kind, 2).is_err());
        // A later entry that introduces a class of its own.
        let mut tagged = good.clone();
        tagged[FIRST_PREFIX + ENTRY] = 0x02;
        assert!(entries(&tagged, 2).is_err());
        // A placement that is not a number.
        let mut infinite = good;
        infinite[FIRST_PREFIX + 18 + 30..FIRST_PREFIX + 18 + 38]
            .copy_from_slice(&f64::INFINITY.to_le_bytes());
        assert!(entries(&infinite, 2).is_err());
    }

    #[test]
    fn a_huge_count_cannot_overflow_the_length_check() {
        assert!(!fills(u64::MAX, 111));
        assert!(fills(1, 111));
        assert!(fills(5, 503));
    }

    #[test]
    fn user_type_reads_a_terminated_name() {
        let mut stream = vec![0; 28];
        stream.extend_from_slice(&8_u32.to_le_bytes());
        stream.extend_from_slice(b"Picture\0");
        assert_eq!(user_type(&stream), "Picture");
        assert_eq!(user_type(&stream[..30]), "");
        stream[28] = 200;
        assert_eq!(user_type(&stream), "");
    }
}
