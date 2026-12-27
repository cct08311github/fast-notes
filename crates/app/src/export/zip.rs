//! The container of a Word file: files one after another and a list of them at the end.

use std::collections::HashSet;

use miniz_oxide::deflate::compress_to_vec;
use miniz_oxide::inflate::decompress_to_vec_with_limit;

/// What there is room for when files are unpacked.
pub struct Room {
    /// How many files.
    pub files: usize,
    /// And how large they are together.
    pub bytes: usize,
}

/// Deflate, the one way of compressing that Word uses.
const DEFLATE: u16 = 8;

/// Unpacks a Word or Excel file, of which no part has a name in other letters.
pub fn unpack(content: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let mut room = Room {
        files: 1_000,
        bytes: 64 << 20,
    };
    let files = unpack_any(content, &mut room)?;
    files
        .iter()
        .all(|(name, _)| name.is_ascii())
        .then_some(files)
}

/// Unpacks the files in the order of the list; `None` if anything is not as it should be.
/// Each file takes its room before it is unpacked, and keeps it also if that fails: the
/// work has been done.
pub fn unpack_any(content: &[u8], room: &mut Room) -> Option<Vec<(String, Vec<u8>)>> {
    // The end of the list has a comment after it, which may be empty.
    let first = content.len().saturating_sub(22 + usize::from(u16::MAX));
    let mut ends = content.get(first..)?.windows(4);
    let end = first + ends.rposition(|bytes| bytes == b"PK\x05\x06")?;
    let end = content.get(end..end + 22)?;
    let count = usize::from(short(end, 10)?);
    let mut at = long(end, 16)?;
    if count > room.files {
        return None;
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut names = HashSet::new();
    // No byte belongs to two files, so all together are no longer than the whole. Else a
    // short one could take hours.
    let mut unread = content.len();
    for _ in 0..count {
        let entry = content.get(at..at.checked_add(46)?)?;
        let flags = short(entry, 8)?;
        let method = short(entry, 10)?;
        let sum = long(entry, 16)?;
        let (packed, size) = (long(entry, 20)?, long(entry, 24)?);
        let long_name = usize::from(short(entry, 28)?);
        let more = usize::from(short(entry, 30)?) + usize::from(short(entry, 32)?);
        let place = long(entry, 42)?;
        let name = content.get(at + 46..at + 46 + long_name)?;
        at += 46 + long_name + more;
        // The first flag is encryption.
        if !entry.starts_with(b"PK\x01\x02") || flags & 1 != 0 || size > room.bytes {
            return None;
        }
        let name = std::str::from_utf8(name).ok()?.to_string();
        let twice = !names.insert(name.to_ascii_lowercase());
        let odd = name.contains(['\\', ':', '\0']) || name.split('/').any(|part| part == "..");
        if twice || odd || name.starts_with('/') {
            return None;
        }
        let head = content.get(place..place.checked_add(30)?)?;
        let skip = usize::from(short(head, 26)?) + usize::from(short(head, 28)?);
        let from = place + 30 + skip;
        let bytes = content.get(from..from.checked_add(packed)?)?;
        unread = unread.checked_sub(packed)?;
        room.files = room.files.checked_sub(1)?;
        room.bytes -= size;
        let file = match method {
            0 => bytes.to_vec(),
            DEFLATE => decompress_to_vec_with_limit(bytes, size).ok()?,
            _ => return None,
        };
        if !head.starts_with(b"PK\x03\x04") || file.len() != size || crc32(&file) as usize != sum {
            return None;
        }
        files.push((name, file));
    }
    Some(files)
}

fn short(bytes: &[u8], at: usize) -> Option<u16> {
    let two = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(two.try_into().ok()?))
}

fn long(bytes: &[u8], at: usize) -> Option<usize> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_le_bytes(four.try_into().ok()?)).ok()
}

/// Packs files with their names. There have to be fewer than 65,536 of them, with
/// less than 4 GiB together. It is for the caller to see to these limits.
pub fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut list = Vec::new();
    for (name, content) in files {
        let at = out.len() as u32;
        // Pictures are packed already, which the start of them shows.
        let start = content.get(..1 << 16).unwrap_or_default();
        let raw = !start.is_empty() && compress_to_vec(start, 1).len() > start.len() / 10 * 9;
        let (method, packed) = match raw {
            true => (0, content.to_vec()),
            false => (DEFLATE as u8, compress_to_vec(content, 6)),
        };
        // What both kinds of entry have in common, from the version on. The day is
        // 1980-01-01, the first one there is, so that the file does not tell a time.
        // The flag says that the name is UTF-8.
        let utf8 = if name.is_ascii() { 0 } else { 8 };
        let mut common = vec![20, 0, 0, utf8, method, 0, 0, 0, 0x21, 0];
        common.extend(crc32(content).to_le_bytes());
        common.extend((packed.len() as u32).to_le_bytes());
        common.extend((content.len() as u32).to_le_bytes());
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend(packed);
        list.extend(b"PK\x01\x02\x14\x00");
        list.extend(&common);
        list.extend([0; 10]);
        list.extend(at.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let count = (files.len() as u16).to_le_bytes();
    let at = (out.len() as u32).to_le_bytes();
    let size = (list.len() as u32).to_le_bytes();
    out.extend(list);
    out.extend(b"PK\x05\x06\x00\x00\x00\x00");
    out.extend(count);
    out.extend(count);
    out.extend(size);
    out.extend(at);
    out.extend([0, 0]);
    out
}

fn crc32(content: &[u8]) -> u32 {
    let step = |crc: u32, _| match crc & 1 {
        1 => (crc >> 1) ^ 0xedb8_8320,
        _ => crc >> 1,
    };
    let table: [u32; 256] = std::array::from_fn(|byte| (0..8).fold(byte as u32, step));
    let add = |crc: u32, byte: &u8| {
        let low = (crc as u8 ^ byte) as usize;
        table.get(low).unwrap_or(&0) ^ (crc >> 8)
    };
    !content.iter().fold(!0, add)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sum_is_the_known_one() {
        assert_eq!(super::crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn what_was_packed_is_unpacked_and_nothing_else() {
        let long = vec![b'x'; 100_000];
        let packed = super::pack(&[("a.xml", b"1"), ("b/c.xml", &long)]);
        let files = super::unpack(&packed).unwrap_or_default();
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|(n, c)| n == "b/c.xml" && *c == long));
        // Whatever is cut off or changed, it says no or gives the same, but does not stop.
        for at in 0..packed.len() {
            assert!(super::unpack(packed.get(..at).unwrap_or_default()).is_none());
            let mut bad = packed.clone();
            if let Some(byte) = bad.get_mut(at) {
                *byte ^= 0x55;
            }
            let _ = super::unpack(&bad);
        }
    }
}
