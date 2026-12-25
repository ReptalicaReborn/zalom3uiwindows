//! Color emoji on Linux.
//!
//! For a character that Roboto lacks, GPUI's text system tries DejaVu Sans and FreeSans before Noto
//! Color Emoji, and those have many emoji as plain outlines. A fallback font that the app names
//! comes before them. But GPUI passes over one that lacks the letter "m", and over one of another
//! weight than the text (names are bold). So the app adds the installed emoji font a second time,
//! which then claims to have an "m" and to come in every weight.

use std::path::Path;

/// What the installed font and the added one are both called.
pub const FAMILY: &str = "Noto Color Emoji";

/// The emoji font at `path`, changed so that GPUI takes [`FAMILY`] as a fallback. Only the changed
/// pages take up memory; the pictures are read from the file when they are drawn.
pub fn usable_as_fallback(path: &Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: an update replaces a font file, it doesn't write into it. GPUI relies on that too.
    let mut font = unsafe { memmap2::MmapOptions::new().map_copy(&file) }.ok()?;
    adapt(&mut font)?;
    Some(Box::leak(Box::new(font)))
}

/// One of the tables a font consists of.
struct Table {
    tag: [u8; 4],
    start: usize,
    len: usize,
}

/// Gives `font` an "m" and a weight axis. They take the place of its measures for vertical text.
fn adapt(font: &mut [u8]) -> Option<()> {
    let count = u16_at(font, 4)?.into();
    let read = |at| {
        let tag = *font.get(at..)?.first_chunk()?;
        Some(Table { tag, start: u32_at(font, at + 8)?, len: u32_at(font, at + 12)? })
    };
    let mut tables: Vec<Table> = (0..count).map(|i| read(12 + i * 16)).collect::<Option<_>>()?;
    if tables.iter().any(|table| &table.tag == b"fvar") {
        return None;
    }
    let vertical = tables.iter().position(|table| &table.tag == b"vmtx")?;
    let room = tables.remove(vertical);
    tables.retain(|table| &table.tag != b"vhea");

    let cmap = tables.iter_mut().find(|table| &table.tag == b"cmap")?;
    let characters = with_m(font.get(cmap.start..)?.get(..cmap.len)?)?;
    let axis = weight_axis();
    let axis_start = characters.len().next_multiple_of(4);
    let new = font.get_mut(room.start..)?.get_mut(..room.len)?;
    new.get_mut(axis_start..)?.get_mut(..axis.len())?.copy_from_slice(&axis);
    new[..characters.len()].copy_from_slice(&characters);
    (cmap.start, cmap.len) = (room.start, characters.len());
    tables.push(Table { tag: *b"fvar", start: room.start + axis_start, len: axis.len() });

    tables.sort_by_key(|table| table.tag);
    font[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
    for (record, table) in font[12..].as_chunks_mut::<16>().0.iter_mut().zip(&tables) {
        record[..4].copy_from_slice(&table.tag);
        // Nobody looks at the checksum.
        record[4..8].fill(0);
        record[8..12].copy_from_slice(&(table.start as u32).to_be_bytes());
        record[12..].copy_from_slice(&(table.len as u32).to_be_bytes());
    }
    Some(())
}

/// The character table `cmap` with an "m" that looks like a space.
fn with_m(cmap: &[u8]) -> Option<Vec<u8>> {
    let count: usize = u16_at(cmap, 2)?.into();
    // Each record tells where a map starts. Format 12 is the one for all of Unicode.
    let start_of = |record| u32_at(cmap, record + 4);
    let is_full_map = |record: &usize| start_of(*record).and_then(|start| u16_at(cmap, start)) == Some(12);
    let records: Vec<usize> = (0..count).map(|i| 4 + i * 8).filter(is_full_map).collect();
    let map = cmap.get(start_of(*records.first()?)?..)?;

    // From one character to another, and the glyph of the first.
    let groups = map.get(16..)?.as_chunks::<12>().0.iter().take(u32_at(map, 12)?);
    let mut groups: Vec<[usize; 3]> =
        groups.map(|group| [0, 4, 8].map(|at| u32_at(group, at).unwrap_or_default())).collect();
    let (space, m) = (usize::from(b' '), usize::from(b'm'));
    let [first, _, glyph] = *groups.iter().find(|[first, last, _]| (first..=last).contains(&&space))?;
    if groups.iter().any(|[first, last, _]| (first..=last).contains(&&m)) {
        return Some(cmap.to_vec());
    }
    let after = groups.partition_point(|[first, ..]| *first < m);
    groups.insert(after, [m, m, glyph + space - first]);

    let mut new = cmap.to_vec();
    new.resize(new.len().next_multiple_of(4), 0);
    let start = new.len() as u32;
    for record in records {
        new[record + 4..record + 8].copy_from_slice(&start.to_be_bytes());
    }
    new.extend([0, 12, 0, 0]);
    // Its length, no particular language, and the number of groups.
    let numbers = [16 + groups.len() * 12, 0, groups.len()].into_iter().chain(groups.into_iter().flatten());
    new.extend(numbers.flat_map(|n| (n as u32).to_be_bytes()));
    Some(new)
}

/// An `fvar` table that says the font comes in all weights from 1 to 1000.
fn weight_axis() -> Vec<u8> {
    // Version 1.0; from byte 16 on, one axis of 20 bytes; no named instances (they'd have 8 bytes).
    let header = [1, 0, 16, 2, 1, 20, 0, 8].into_iter().flat_map(u16::to_be_bytes);
    // Lowest, normal and highest weight, as fixed-point numbers. No flags and no name of its own.
    let axis = [1 << 16, 400 << 16, 1000 << 16, 0].into_iter().flat_map(u32::to_be_bytes);
    header.chain(*b"wght").chain(axis).collect()
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    bytes.get(at..)?.first_chunk().map(|b| u16::from_be_bytes(*b))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    bytes.get(at..)?.first_chunk().map(|b| u32::from_be_bytes(*b) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut font = [&[0, 1, 0, 0, 0, tables.len() as u8][..], &[0; 6]].concat();
        let mut start = 12 + tables.len() * 16;
        for (tag, content) in tables {
            font.extend([&tag[..], &[0; 4]].concat());
            font.extend([start as u32, content.len() as u32].map(u32::to_be_bytes).concat());
            start += content.len().next_multiple_of(4);
        }
        for (_, content) in tables {
            font.extend(content);
            font.resize(font.len().next_multiple_of(4), 0);
        }
        font
    }

    /// Reads a font as a program would that draws text with it.
    fn table<'a>(font: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
        let count = u16::from_be_bytes([font[4], font[5]]).into();
        let records: Vec<_> = font[12..].as_chunks::<16>().0.iter().take(count).collect();
        assert!(records.is_sorted_by_key(|record| &record[..4]));
        let record = records[records.binary_search_by_key(&&tag[..], |record| &record[..4]).ok()?];
        let number = |at: usize| u32::from_be_bytes(record[at..at + 4].try_into().unwrap()) as usize;
        Some(&font[number(8)..][..number(12)])
    }

    /// A map of all these characters, after one of another kind.
    fn cmap(groups: &[[u32; 3]]) -> Vec<u8> {
        let variations = [0, 14, 0, 0, 0, 10, 0, 0, 0, 0];
        let mut cmap = vec![0, 0, 0, 2, 0, 0, 0, 5, 0, 0, 0, 20, 0, 3, 0, 10, 0, 0, 0, 30];
        cmap.extend(variations);
        cmap.extend([0, 12, 0, 0]);
        cmap.extend([16 + groups.len() as u32 * 12, 0, groups.len() as u32].map(u32::to_be_bytes).concat());
        cmap.extend(groups.iter().flatten().flat_map(|n| n.to_be_bytes()));
        cmap
    }

    fn glyph(font: &[u8], ch: char) -> Option<u32> {
        let cmap = table(font, b"cmap").unwrap();
        let number = |at: usize| u32::from_be_bytes(cmap[at..at + 4].try_into().unwrap());
        let map = number(16) as usize;
        assert_eq!((&cmap[map..map + 4], number(map + 4)), (&[0, 12, 0, 0][..], 16 + number(map + 12) * 12));
        let group = |i| [0, 4, 8].map(|at| number(map + 16 + i as usize * 12 + at));
        let groups: Vec<_> = (0..number(map + 12)).map(group).collect();
        assert!(groups.is_sorted());
        let [first, _, glyph] = *groups.iter().find(|[first, last, _]| (*first..=*last).contains(&(ch as u32)))?;
        Some(glyph + ch as u32 - first)
    }

    #[test]
    fn the_emoji_font_gets_an_m_and_every_weight() {
        let characters = cmap(&[[0x20, 0x20, 3], [0x30, 0x39, 4], [0xA9, 0xA9, 14], [0x1F600, 0x1F64F, 100]]);
        let pictures = b"the pictures".to_vec();
        let tables = |room| [(b"CBDT", pictures.clone()), (b"cmap", characters.clone()), (b"vhea", vec![1; 36]), (b"vmtx", vec![2; room])];
        let mut font_file = font(&tables(208));
        assert_eq!((glyph(&font_file, 'm'), glyph(&font_file, '\u{1F602}')), (None, Some(102)));

        adapt(&mut font_file).unwrap();
        assert_eq!(glyph(&font_file, 'm'), Some(3));
        let others = [' ', '7', '\u{A9}', '\u{1F602}', 'n', '\u{1F650}'].map(|ch| glyph(&font_file, ch));
        assert_eq!(others, [Some(3), Some(11), Some(14), Some(102), None, None]);
        assert_eq!(table(&font_file, b"CBDT"), Some(&pictures[..]));
        assert_eq!(table(&font_file, b"cmap").unwrap()[20..30], characters[20..30]);
        let axis = table(&font_file, b"fvar").unwrap();
        assert_eq!((axis.len(), &axis[16..20]), (36, &b"wght"[..]));
        assert_eq!(axis[20..32], [0, 1, 0, 0, 1, 144, 0, 0, 3, 232, 0, 0]);
        assert!(table(&font_file, b"vmtx").is_none() && table(&font_file, b"vhea").is_none());

        // Not enough room, or no font at all: it's left alone.
        assert!(adapt(&mut font(&tables(207))).is_none());
        for len in 0..font_file.len() {
            adapt(&mut font_file[..len].to_vec());
        }
    }
}
