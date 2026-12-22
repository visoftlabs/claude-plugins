//! A Word 97–2003 document ([MS-DOC]) as text: its piece table's characters (§2.4.1), one text per
//! subdocument, each through a Mealy machine over the control characters (§2.8.25).

use crate::field::{Fields, Standing};
use crate::patterns::{CLX_PCDT, CLX_PRC, FIB, PIECE, POSITION};
use cfb::CompoundFile;
use encoding_rs::WINDOWS_1252;
use std::io::{self, Cursor, Read};

/// §2.5.2: `nFib` of Word 97 and later; earlier files lay the FIB out otherwise.
const WORD_97: u16 = 0x00C1;
/// §2.5.2: `FibBase`'s `fEncrypted` and `fWhichTblStm` bits.
const ENCRYPTED: u16 = 0x0100;
const TABLE_ONE: u16 = 0x0200;
/// §2.9.73: an `FcCompressed`'s `fCompressed` bit, and its offset below it.
const COMPRESSED: u32 = 0x4000_0000;
const OFFSET: u32 = 0x3FFF_FFFF;
/// §2.5.6: the subdocuments in character-position order, as `FibRgLw97` counts them.
const SUBDOCUMENTS: [&str; 7] = [
    "text",
    "footnotes",
    "headers",
    "comments",
    "endnotes",
    "boxes",
    "header_boxes",
];

#[derive(Debug, thiserror::Error)]
pub enum Unreadable {
    #[error("its compound file: {0}")]
    File(#[from] io::Error),
    #[error("its `WordDocument` stream holds no Word 97 FIB")]
    Unrecognized,
    #[error("it is a Word file older than Word 97 (nFib {0:#06x})")]
    Old(u16),
    #[error("it is encrypted")]
    Encrypted,
    #[error("its piece table stands outside its streams")]
    Pieces,
    #[error("its text is no UTF-16")]
    Text,
    #[error("a field ends that never began")]
    Field,
    #[error("a field's instruction never ends")]
    Unended,
}

/// `bytes`' subdocuments, each as text, empty ones left out.
pub fn read(bytes: &[u8]) -> Result<Vec<String>, Unreadable> {
    let mut file = CompoundFile::open(Cursor::new(bytes))?;
    let word = stream(&mut file, "/WordDocument")?;
    let fib = FIB.captures(&word).ok_or(Unreadable::Unrecognized)?;
    let (version, flags) = (u16_of(&fib["version"]), u16_of(&fib["flags"]));
    match (version, flags & ENCRYPTED) {
        (..WORD_97, _) => return Err(Unreadable::Old(version)),
        (_, ENCRYPTED) => return Err(Unreadable::Encrypted),
        (WORD_97.., _) => {}
    }
    let table = match flags & TABLE_ONE {
        0 => stream(&mut file, "/0Table")?,
        _ => stream(&mut file, "/1Table")?,
    };
    let (at, size) = (u32_of(&fib["clx_at"]), u32_of(&fib["clx_size"]));
    let clx = (table.get(at as usize..))
        .and_then(|rest| rest.get(..size as usize))
        .ok_or(Unreadable::Pieces)?;
    let (starts, offsets) = pieces(clx)?;
    let counts = SUBDOCUMENTS.map(|name| u32_of(&fib[name]) as usize);
    let units = characters(&word, &starts, &offsets, counts.iter().sum())?;
    let mut start = 0;
    let mut texts = Vec::new();
    for count in counts {
        let end = start + count;
        let subdocument = units.get(start..end).ok_or(Unreadable::Pieces)?;
        let text = String::from_utf16(subdocument).or(Err(Unreadable::Text))?;
        texts.push(transcribe(&text)?);
        start = end;
    }
    Ok(texts.into_iter().filter(|text| !text.is_empty()).collect())
}

fn stream(file: &mut CompoundFile<Cursor<&[u8]>>, name: &str) -> Result<Vec<u8>, Unreadable> {
    let mut bytes = Vec::new();
    file.open_stream(name)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The Clx's `PlcPcd` (§2.9.38), after any `Prc`s: n + 1 character positions, n pieces' offsets.
fn pieces(mut clx: &[u8]) -> Result<(Vec<usize>, Vec<u32>), Unreadable> {
    let plc = loop {
        match (CLX_PRC.captures(clx), CLX_PCDT.captures(clx)) {
            (Some(prc), _) => {
                let skip = 3 + usize::from(u16_of(&prc["size"]));
                clx = clx.get(skip..).ok_or(Unreadable::Pieces)?;
            }
            (None, Some(pcdt)) => {
                let size = u32_of(&pcdt["size"]) as usize;
                break clx.get(5..).and_then(|rest| rest.get(..size));
            }
            (None, None) => break None,
        }
    }
    .ok_or(Unreadable::Pieces)?;
    // §2.8.35: n + 1 four-byte positions, then n eight-byte `Pcd`s.
    let count = match plc.len().checked_sub(4).map(|rest| (rest / 12, rest % 12)) {
        Some((count, 0)) => count,
        Some(_) | None => return Err(Unreadable::Pieces),
    };
    let (starts, pieces) = plc.split_at(4 * (count + 1));
    let starts: Vec<usize> = (POSITION.find_iter(starts))
        .map(|start| u32_of(start.as_bytes()) as usize)
        .collect();
    let offsets = (PIECE.captures_iter(pieces))
        .map(|piece| u32_of(&piece["fc"]))
        .collect();
    Ok((starts, offsets))
}

/// The first `total` characters as UTF-16 units, piece by piece: cp1252 or UTF-16LE (§2.4.1).
fn characters(
    word: &[u8],
    starts: &[usize],
    offsets: &[u32],
    total: usize,
) -> Result<Vec<u16>, Unreadable> {
    let (mut units, mut read) = (Vec::new(), 0);
    for (span, &offset) in starts.windows(2).zip(offsets) {
        let length =
            (span[1].checked_sub(span[0]).ok_or(Unreadable::Pieces)?).min(total - units.len());
        let (at, bytes, decode): (_, _, Decode) = match offset & COMPRESSED {
            0 => ((offset & OFFSET) as usize, 2 * length, utf16),
            _ => (((offset & OFFSET) / 2) as usize, length, cp1252),
        };
        // Pieces never overlap, so together they hold at most the stream's bytes.
        read += bytes;
        let piece = (word.get(at..))
            .and_then(|rest| rest.get(..bytes))
            .filter(|_| read <= word.len())
            .ok_or(Unreadable::Pieces)?;
        units.extend(decode(piece).ok_or(Unreadable::Text)?);
    }
    Ok(units)
}

type Decode = fn(&[u8]) -> Option<Vec<u16>>;

fn utf16(piece: &[u8]) -> Option<Vec<u16>> {
    Some(
        piece
            .as_chunks()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect(),
    )
}

fn cp1252(piece: &[u8]) -> Option<Vec<u16>> {
    let text = WINDOWS_1252.decode_without_bom_handling_and_without_replacement(piece)?;
    Some(text.encode_utf16().collect())
}

/// A character as the transcript reads it (§2.8.25).
enum Mark {
    FieldBegin,
    FieldSeparator,
    FieldEnd,
    Paragraph,
    /// A table cell's or row's end.
    Cell,
    /// A line, page or section break.
    Break,
    /// A picture, drawn object, footnote or comment reference: no text of its own.
    Object,
    Character(char),
}

impl Mark {
    fn of(character: char) -> Self {
        match character {
            '\u{13}' => Mark::FieldBegin,
            '\u{14}' => Mark::FieldSeparator,
            '\u{15}' => Mark::FieldEnd,
            '\r' => Mark::Paragraph,
            '\u{07}' => Mark::Cell,
            '\u{0B}' | '\u{0C}' => Mark::Break,
            '\u{01}' | '\u{02}' | '\u{05}' | '\u{08}' => Mark::Object,
            '\u{1E}' => Mark::Character('\u{2011}'),
            '\u{1F}' => Mark::Character('\u{AD}'),
            other => Mark::Character(other),
        }
    }
}

/// A subdocument's characters as text: paragraphs on lines, cells apart by tabs, fields' results.
fn transcribe(text: &str) -> Result<String, Unreadable> {
    let mut fields = Fields::default();
    let mut written = String::new();
    for character in text.chars() {
        match (Mark::of(character), fields.standing()) {
            (Mark::FieldBegin, _) => fields.begin(),
            (Mark::FieldSeparator, _) => fields.separate().or(Err(Unreadable::Field))?,
            (Mark::FieldEnd, _) => fields.end().or(Err(Unreadable::Field))?,
            (_, Standing::Instructing) => {}
            (Mark::Paragraph | Mark::Break, Standing::Shown) => written.push('\n'),
            (Mark::Cell, Standing::Shown) => written.push('\t'),
            (Mark::Object, Standing::Shown) => {}
            (Mark::Character(character), Standing::Shown) => written.push(character),
        }
    }
    fields.finish().or(Err(Unreadable::Unended))?;
    Ok(written)
}

fn u16_of(bytes: &[u8]) -> u16 {
    // PROOF: each caller passes a capture its grammar fixes at two bytes.
    u16::from_le_bytes(bytes.try_into().expect("two bytes"))
}

fn u32_of(bytes: &[u8]) -> u32 {
    // PROOF: each caller passes a capture its grammar fixes at four bytes.
    u32::from_le_bytes(bytes.try_into().expect("four bytes"))
}
