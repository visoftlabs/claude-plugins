//! A Word document (ECMA-376) as Markdown: its parts found through their relationships (Part 2),
//! each part's XML through a Mealy machine (Part 1, §17), alternate content as Part 3 chooses it.

use crate::field::{Fields, Standing};
use crate::patterns::{CELL, FLOW, ITEM, LABEL, NON_ASCII, PART, RELATIONSHIP};
use image::ImageFormat;
use percent_encoding::percent_decode_str;
use quick_xml::{
    NsReader, XmlVersion,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event, attributes::AttrError},
    name::{Namespace, NamespaceResolver, ResolveResult},
};
use regex::{Captures, Regex, Replacer};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry},
    fmt::Write,
    io::{self, Cursor, Read},
    mem,
    string::FromUtf8Error,
};
use url::Url;
use zip::{ZipArchive, result::ZipError};

/// Calibrated: a transcript recurses into each open paragraph and table; on 2 MiB, a spawned
/// thread's default stack and below a main thread's (8 MiB on macOS, 16 MiB in the released binaries,
/// as zig links them), 2800 nested paragraphs fit and 3000 overflow it (measured, release, on arm64
/// macOS and x86_64 Linux), and nested tables fit 3000 elements and overflow at 9000 (arm64).
const DEPTH: usize = 512;

/// Part 2, §6.2.5: a package's XML is XML 1.0.
const VERSION: XmlVersion = XmlVersion::Explicit1_0;

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WORD_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const COMPATIBILITY: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const DRAWING: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const DRAWING_STRICT: &str = "http://purl.oclc.org/ooxml/drawingml/main";
const VML: &str = "urn:schemas-microsoft-com:vml";
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RELATIONSHIPS_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

#[derive(Debug, thiserror::Error)]
pub enum Unreadable {
    #[error("its package: {0}")]
    Zip(#[from] ZipError),
    // Told without its cause, which quotes the document's text.
    #[error("its XML is malformed")]
    Xml(#[from] quick_xml::Error),
    #[error("an element's attributes are malformed")]
    Attribute(#[from] AttrError),
    #[error("a part: {0}")]
    Io(#[from] io::Error),
    #[error("a part is no UTF-8: {0}")]
    Utf8(#[from] FromUtf8Error),
    #[error("a relationship's target: {0}")]
    Target(#[from] url::ParseError),
    #[error("a relationship's target names no part")]
    Unnamed,
    #[error("two of its items name one part")]
    Equivalent,
    #[error("it unzips to more than {0} bytes, its targets resolved and its transcript included")]
    Large(u64),
    #[error("no part is its main document")]
    Headless,
    #[error("an element stands where WordprocessingML allows none")]
    Shape,
    #[error("a field's instruction never ends")]
    Unended,
    #[error("a field begins within {} open instructions", u32::MAX)]
    Crowded,
    #[error("its elements nest deeper than {DEPTH}")]
    Deep,
    #[error("it references an entity XML predefines no meaning for")]
    Entity,
}

/// A part's content: paragraphs and tables, in order.
enum Block {
    /// A paragraph's runs, then the blocks of each text box anchored in it.
    Paragraph(Vec<Piece>, Vec<Block>),
    Table(Vec<Row>),
}

type Row = Vec<Vec<Block>>;

enum Piece {
    Text(String),
    /// An embedded image, by its zip item's index.
    Image(usize),
}

/// An embedded image, as its bytes decode.
enum Picture {
    Raster(ImageFormat, Vec<u8>),
    /// EMF, WMF, SVG and the rest no raster decoder reads, so no text of theirs is read (README, Bounds).
    Unread,
}

/// A document's parts, body first, and the images they embed, each once by its zip item's index.
pub struct Document {
    parts: Vec<Vec<Block>>,
    pictures: Vec<(usize, Picture)>,
}

/// Texts given for a document's raster images that are not one for each.
#[derive(Debug, thiserror::Error)]
#[error("the texts given are not one for each raster image")]
pub struct Mismatch;

/// Markdown past the bound its reader binds, in bytes: an image's text is written at each of its references.
#[derive(Debug, thiserror::Error)]
#[error("its Markdown is longer than {0} bytes")]
pub struct Long(usize);

/// Why a document is not written as Markdown.
#[derive(Debug, thiserror::Error)]
pub enum Unwritten {
    #[error(transparent)]
    Mismatch(#[from] Mismatch),
    #[error(transparent)]
    Long(#[from] Long),
}

impl Document {
    /// The raster images, in order: what the reader reads.
    pub fn rasters(&self) -> Vec<(ImageFormat, &[u8])> {
        (self.pictures.iter())
            .filter_map(|(_, picture)| match picture {
                Picture::Raster(format, bytes) => Some((*format, bytes.as_slice())),
                Picture::Unread => None,
            })
            .collect()
    }

    /// Each part as Markdown, each of `rasters` as `texts` reads it, in their order; empty parts
    /// left out; refused as it passes `bound` bytes, one run's escaped copy the most made beyond them.
    pub fn markdown(&self, texts: Vec<String>, bound: usize) -> Result<Vec<String>, Unwritten> {
        let mut given = texts.into_iter();
        let texts: HashMap<usize, String> = (self.pictures.iter())
            .map(|(at, picture)| {
                let text = match picture {
                    Picture::Raster(..) => given.next().ok_or(Mismatch)?,
                    Picture::Unread => String::new(),
                };
                Ok((*at, text))
            })
            .collect::<Result<_, Mismatch>>()?;
        given.next().map_or(Ok(()), |_| Err(Mismatch))?;
        let mut render = Render {
            out: String::new(),
            texts: &texts,
            bound,
            left: bound,
        };
        let mut parts = Vec::new();
        for blocks in &self.parts {
            render.blocks(blocks, Place::Flow)?;
            parts.push(mem::take(&mut render.out));
        }
        parts.retain(|text| !text.is_empty());
        Ok(parts)
    }
}

/// Where a block is written: a part's Markdown, or the one line of a GFM cell begun at an offset.
#[derive(Clone, Copy)]
enum Place {
    Flow,
    Cell(usize),
}

/// One part's Markdown, written once into one string: each character escaped once, where it is read.
struct Render<'a> {
    out: String,
    texts: &'a HashMap<usize, String>,
    /// What every part may hold together, and what is left of it.
    bound: usize,
    left: usize,
}

impl Render<'_> {
    /// `blocks` in order, a paragraph's text boxes after it; in a cell a nested table as its cells'
    /// text, as GFM nests none.
    fn blocks(&mut self, blocks: &[Block], place: Place) -> Result<(), Long> {
        for block in blocks {
            match (block, place) {
                (Block::Paragraph(pieces, boxes), _) => {
                    self.item(place, |render| render.line(pieces, place))?;
                    self.blocks(boxes, place)?;
                }
                (Block::Table(rows), Place::Flow) => {
                    self.item(place, |render| render.table(rows))?;
                }
                (Block::Table(rows), Place::Cell(_)) => {
                    (rows.iter().flatten()).try_for_each(|cell| self.blocks(cell, place))?;
                }
            }
        }
        Ok(())
    }

    /// `text` counted, refused where it passes what is left.
    fn charge(&mut self, text: &str) -> Result<(), Long> {
        self.left = (self.left.checked_sub(text.len())).ok_or(Long(self.bound))?;
        Ok(())
    }

    /// `text` written where it is within what is left.
    fn push(&mut self, text: &str) -> Result<(), Long> {
        self.charge(text)?;
        self.out.push_str(text);
        Ok(())
    }

    /// What `write` writes, apart from what `place` already holds by a blank line, in a cell a
    /// space; nothing where it writes nothing.
    fn item(
        &mut self,
        place: Place,
        write: impl FnOnce(&mut Self) -> Result<(), Long>,
    ) -> Result<(), Long> {
        let (start, separator) = match place {
            Place::Flow => (0, "\n\n"),
            Place::Cell(start) => (start, " "),
        };
        let mark = self.out.len();
        // PROOF: a cell's start is the offset its row wrote up to, and the string only grows past it.
        let separator = match mark - start {
            0 => "",
            1.. => separator,
        };
        self.out.push_str(separator);
        let written = self.out.len();
        write(self)?;
        // Charged once it stands: a separator nothing follows is no part of the Markdown.
        match self.out.len() - written {
            0 => self.out.truncate(mark),
            1.. => self.charge(separator)?,
        }
        Ok(())
    }

    /// A paragraph's runs, the document's text escaped and an image's text as given; in a cell, the
    /// line breaks of both spaces and their pipes escaped.
    fn line(&mut self, pieces: &[Piece], place: Place) -> Result<(), Long> {
        let texts = self.texts;
        pieces.iter().try_for_each(|piece| match (piece, place) {
            (Piece::Text(text), Place::Flow) => self.escape(&FLOW, text),
            (Piece::Text(text), Place::Cell(_)) => self.escape(&CELL, text),
            // PROOF: `markdown` keyed every image the parts embed.
            (Piece::Image(at), Place::Flow) => self.push(&texts[at]),
            (Piece::Image(at), Place::Cell(_)) => self.escape(&LABEL, &texts[at]),
        })
    }

    /// `text`, what `grammar` finds in it escaped.
    fn escape(&mut self, grammar: &Regex, text: &str) -> Result<(), Long> {
        self.push(&grammar.replace_all(text, Escape))
    }

    /// A GFM table, the first row its header; GFM fills a short body row itself, so the header and
    /// delimiter rows alone fix the width, which a transcript keeps above zero.
    fn table(&mut self, rows: &[Row]) -> Result<(), Long> {
        let width = rows.iter().map(Vec::len).max().unwrap_or_default();
        for (at, cells) in rows.iter().enumerate() {
            match at {
                0 => {
                    self.row(cells)?;
                    (cells.len()..width).try_for_each(|_| self.push("  |"))?;
                    self.push("\n|")?;
                    (0..width).try_for_each(|_| self.push(" --- |"))?;
                }
                1.. => {
                    self.push("\n")?;
                    self.row(cells)?;
                }
            }
        }
        Ok(())
    }

    fn row(&mut self, cells: &[Vec<Block>]) -> Result<(), Long> {
        self.push("|")?;
        for cell in cells {
            self.push(" ")?;
            let start = self.out.len();
            self.blocks(cell, Place::Cell(start))?;
            self.push(" |")?;
        }
        Ok(())
    }
}

/// What `FLOW`, `CELL` and `LABEL` find, written as CommonMark reads it as text (§2.4): a line
/// break a space, any other find behind a backslash.
struct Escape;

impl Replacer for Escape {
    fn replace_append(&mut self, found: &Captures<'_>, out: &mut String) {
        match (found.name("break"), found.name("marker")) {
            (Some(_), _) => out.push(' '),
            (None, Some(marker)) => {
                out.push_str(&found["lead"]);
                out.push('\\');
                out.push_str(marker.as_str());
            }
            (None, None) => {
                out.push('\\');
                out.push_str(&found[0]);
            }
        }
    }
}

/// A part a relationship links, as a transcript reads it, in its order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Link {
    Document,
    Header,
    Footer,
    Footnotes,
    Endnotes,
    Comments,
}

/// What a relationship links, by its type: a part read, or an image.
enum Kind {
    Part(Link),
    Image,
}

impl Kind {
    fn of(kind: &str) -> Option<Self> {
        match kind {
            "officeDocument" => Some(Kind::Part(Link::Document)),
            "header" => Some(Kind::Part(Link::Header)),
            "footer" => Some(Kind::Part(Link::Footer)),
            "footnotes" => Some(Kind::Part(Link::Footnotes)),
            "endnotes" => Some(Kind::Part(Link::Endnotes)),
            "comments" => Some(Kind::Part(Link::Comments)),
            "image" => Some(Kind::Image),
            _ => None,
        }
    }
}

/// A relationship's target the package holds, as it is read: a part or an image, by its zip item's
/// index, so neither a relationship nor a reference holds a copy of its name.
enum Target {
    Part(Link, usize),
    Image(usize),
}

/// A part's relationships it reads, by id, so read in one order.
type Relationships = BTreeMap<String, Target>;

/// What a read may still hold of its bound: each item it unzips, each target it resolves, and each
/// element its transcripts keep.
struct Budget {
    bound: u64,
    left: u64,
}

impl Budget {
    /// `bytes` taken from what is left.
    fn take(&mut self, bytes: usize) -> Result<(), Unreadable> {
        let left = self.left.checked_sub(bytes as u64);
        self.left = left.ok_or(Unreadable::Large(self.bound))?;
        Ok(())
    }
}

/// The zip, its items by the parts they name, and what the read may still hold.
struct Package<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    /// Each item's index by its `folded` name; an item whose name is no UTF-8 names no part.
    items: HashMap<String, usize>,
    budget: Budget,
}

impl<'a> Package<'a> {
    /// `bytes`' zip, refused where two items name one part (Part 2, §6.2.2.3, §7.2.5.2).
    fn new(bytes: &'a [u8], bound: u64) -> Result<Self, Unreadable> {
        let zip = ZipArchive::new(Cursor::new(bytes))?;
        let mut items = HashMap::new();
        let named = (zip.file_names_raw().enumerate())
            .filter_map(|(at, name)| Some((at, std::str::from_utf8(name).ok()?)));
        for (at, name) in named {
            match items.entry(folded(name)) {
                Entry::Vacant(vacant) => {
                    vacant.insert(at);
                }
                Entry::Occupied(_) => return Err(Unreadable::Equivalent),
            }
        }
        let budget = Budget { bound, left: bound };
        Ok(Package { zip, items, budget })
    }

    /// The item naming part `name`, as `folded` writes it.
    fn index(&self, name: &str) -> Option<usize> {
        self.items.get(&folded(name)).copied()
    }

    /// The part item `at` names, as `folded` writes it.
    fn name(&self, at: usize) -> Result<String, Unreadable> {
        // PROOF: `at` is one of `items`' indices, each a UTF-8 name's, which `name_for_index` keeps.
        let name = self.zip.name_for_index(at).expect("an item")?;
        Ok(folded(&name))
    }

    /// The zip's item `at` whole, within what is left of the budget.
    fn unzip(&mut self, at: usize) -> Result<Vec<u8>, Unreadable> {
        let mut bytes = Vec::new();
        self.zip
            .by_index(at)?
            .take(self.budget.left.saturating_add(1))
            .read_to_end(&mut bytes)?;
        self.budget.take(bytes.len())?;
        Ok(bytes)
    }

    /// The relationships (Part 2, §6.5) of part `name`, as `folded` writes it, the root's empty:
    /// none when it has no relationships part.
    fn relationships(&mut self, name: &str) -> Result<Relationships, Unreadable> {
        // PROOF: `read` passes the root's empty name or an item's equivalent to a name an `ITEM`
        // capture found: non-empty segments, none holding a `/`, which `PART` reads whole.
        let named = PART.captures(name).expect("a part name");
        let rels = format!("{}_rels/{}.rels", &named["dir"], &named["file"]);
        let xml = match self.index(&rels) {
            Some(at) => String::from_utf8(self.unzip(at)?)?,
            None => return Ok(Relationships::new()),
        };
        // `folded` kept each escaped ASCII character escaped; `Url` escapes the rest (RFC 3986 §2.1).
        let base = Url::parse(&format!("opc:/{name}"))?;
        let mut reader = NsReader::from_str(&xml);
        let mut found = Relationships::new();
        loop {
            match reader.read_event()? {
                Event::Start(element) | Event::Empty(element) => {
                    let attribute = |name: &str| -> Result<Option<String>, Unreadable> {
                        match element.try_get_attribute(name)? {
                            Some(value) => Ok(Some(value.normalized_value(VERSION)?.into_owned())),
                            None => Ok(None),
                        }
                    };
                    let kind = (attribute("Type")?)
                        .and_then(|kind| Some(RELATIONSHIP.captures(&kind)?["kind"].to_owned()))
                        .and_then(|kind| Kind::of(&kind));
                    // Part 2, §6.5.3.4: an external target is no part of the package.
                    let mode = attribute("TargetMode")?;
                    let internal = match (
                        kind,
                        attribute("Id")?,
                        attribute("Target")?,
                        mode.as_deref(),
                    ) {
                        (Some(kind), Some(id), Some(target), None | Some("Internal")) => {
                            (self.target(&base, &target)?).map(|at| match kind {
                                Kind::Part(link) => (id, Target::Part(link, at)),
                                Kind::Image => (id, Target::Image(at)),
                            })
                        }
                        _ => None,
                    };
                    found.extend(internal);
                }
                Event::Eof => return Ok(found),
                Event::End(_)
                | Event::Text(_)
                | Event::CData(_)
                | Event::GeneralRef(_)
                | Event::Comment(_)
                | Event::Decl(_)
                | Event::PI(_)
                | Event::DocType(_) => {}
            }
        }
    }

    /// The item an internal `target` names, resolved against `base` (Part 2, §6.4): none where the
    /// package lacks it, as an unlinked id is, or where it resolves to another scheme or a host, as
    /// a relative reference to a part (§6.5.3.4) never does.
    fn target(&mut self, base: &Url, target: &str) -> Result<Option<usize>, Unreadable> {
        let resolved = base.join(target)?;
        // Each resolution repeats its part's folder, so it counts as unzipped.
        self.budget.take(resolved.path().len())?;
        let local = Some(&resolved)
            .filter(|resolved| resolved.scheme() == base.scheme() && !resolved.has_host());
        match local {
            Some(resolved) => {
                let named = ITEM.captures(resolved.path()).ok_or(Unreadable::Unnamed)?;
                Ok(self.index(&named["item"]))
            }
            None => Ok(None),
        }
    }
}

/// A zip item's or a resolved target's name as its part's, less the leading slash, written once
/// for every equivalent name: each escaped non-ASCII character unescaped (Part 2, §7.3.5), each
/// escaped ASCII one and each octet no UTF-8 holds kept escaped (RFC 3987 §3.2), and ASCII letters
/// lowercased (§6.2.2.3).
fn folded(name: &str) -> String {
    NON_ASCII.replace_all(name, Unescape).to_ascii_lowercase()
}

/// A run of escaped non-ASCII octets as `folded` writes it.
struct Unescape;

impl Replacer for Unescape {
    fn replace_append(&mut self, found: &Captures<'_>, out: &mut String) {
        let octets: Vec<u8> = percent_decode_str(&found[0]).collect();
        for chunk in octets.utf8_chunks() {
            out.push_str(chunk.valid());
            for octet in chunk.invalid() {
                // PROOF: writing to a `String` never fails.
                write!(out, "%{octet:02X}").expect("a string");
            }
        }
    }
}

/// `bytes` as a document: its main part, then the parts it links in `Link` order, and their images;
/// refused once what it unzips, each target's resolved name and each element its transcripts keep
/// pass `unzipped` bytes, a zip bomb's bound its reader binds.
pub fn read(bytes: &[u8], unzipped: u64) -> Result<Document, Unreadable> {
    let mut package = Package::new(bytes, unzipped)?;
    let root = package.relationships("")?;
    let main = (root.into_values())
        .find_map(|target| match target {
            Target::Part(Link::Document, at) => Some(at),
            Target::Part(..) | Target::Image(_) => None,
        })
        .ok_or(Unreadable::Headless)?;
    let name = package.name(main)?;
    let main_links = package.relationships(&name)?;
    let ordered: BTreeSet<(Link, usize)> = (main_links.values())
        .filter_map(|target| match target {
            Target::Part(Link::Document, _) | Target::Image(_) => None,
            Target::Part(link, at) => Some((*link, *at)),
        })
        .collect();
    // Each part read once, by the least `Link` that links it, in the zip's order; the main
    // document is read already.
    let mut read = HashSet::from([main]);
    let linked = (ordered.into_iter()).filter(|(_, at)| read.insert(*at));
    let mut items = vec![(main, main_links)];
    for (_, at) in linked {
        let name = package.name(at)?;
        items.push((at, package.relationships(&name)?));
    }
    let mut parts = Vec::new();
    for (at, links) in &items {
        let xml = String::from_utf8(package.unzip(*at)?)?;
        parts.push(transcribe(&xml, links, &mut package.budget)?);
    }
    let mut seen = HashSet::new();
    let embedded: Vec<usize> = (parts.iter())
        .flat_map(|blocks| images(blocks))
        .filter(|at| seen.insert(*at))
        .collect();
    let mut pictures = Vec::new();
    for at in embedded {
        let bytes = package.unzip(at)?;
        let picture = match image::guess_format(&bytes) {
            Ok(
                format @ (ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::Gif
                | ImageFormat::WebP),
            ) => Picture::Raster(format, bytes),
            Ok(_) | Err(_) => Picture::Unread,
        };
        pictures.push((at, picture));
    }
    Ok(Document { parts, pictures })
}

/// The images `blocks` embed, in order, tables included.
fn images(blocks: &[Block]) -> Vec<usize> {
    (blocks.iter())
        .flat_map(|block| match block {
            Block::Paragraph(pieces, boxes) => (pieces.iter())
                .filter_map(|piece| match piece {
                    Piece::Image(at) => Some(*at),
                    Piece::Text(_) => None,
                })
                .chain(images(boxes))
                .collect::<Vec<_>>(),
            Block::Table(rows) => (rows.iter().flatten())
                .flat_map(|cell| images(cell))
                .collect(),
        })
        .collect()
}

/// An element's namespace, as far as the transcript reads it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    Word,
    Compatibility,
    Drawing,
    Vml,
    Relationships,
    Other,
}

impl Space {
    fn of(resolved: &ResolveResult) -> Self {
        match resolved {
            ResolveResult::Bound(Namespace(uri)) => match *uri {
                WORD | WORD_STRICT => Space::Word,
                COMPATIBILITY => Space::Compatibility,
                DRAWING | DRAWING_STRICT => Space::Drawing,
                VML => Space::Vml,
                RELATIONSHIPS | RELATIONSHIPS_STRICT => Space::Relationships,
                _ => Space::Other,
            },
            ResolveResult::Unbound | ResolveResult::Unknown(_) => Space::Other,
        }
    }
}

/// What an element is to the transcript.
enum Tag {
    Paragraph,
    Table,
    Row,
    Cell,
    Text,
    /// An element written as one character.
    Character(&'static str),
    FieldCharacter,
    /// Deleted or moved-away text, a field's instruction, and properties, which hold none.
    Dropped,
    Alternate,
    Choice,
    Fallback,
    /// An image a DrawingML `blip` embeds by `r:embed`, or a VML `imagedata` by `r:id`.
    Image(&'static str),
    Other,
}

impl Tag {
    fn of(space: Space, local: &str) -> Self {
        match (space, local) {
            (Space::Word, "p") => Tag::Paragraph,
            (Space::Word, "tbl") => Tag::Table,
            (Space::Word, "tr") => Tag::Row,
            (Space::Word, "tc") => Tag::Cell,
            (Space::Word, "t") => Tag::Text,
            (Space::Word, "tab") => Tag::Character("\t"),
            (Space::Word, "br" | "cr") => Tag::Character("\n"),
            (Space::Word, "noBreakHyphen") => Tag::Character("\u{2011}"),
            (Space::Word, "softHyphen") => Tag::Character("\u{AD}"),
            (Space::Word, "fldChar") => Tag::FieldCharacter,
            (
                Space::Word,
                "del" | "moveFrom" | "delText" | "instrText" | "delInstrText" | "pPr" | "rPr",
            ) => Tag::Dropped,
            (Space::Compatibility, "AlternateContent") => Tag::Alternate,
            (Space::Compatibility, "Choice") => Tag::Choice,
            (Space::Compatibility, "Fallback") => Tag::Fallback,
            (Space::Drawing, "blip") => Tag::Image("embed"),
            (Space::Vml, "imagedata") => Tag::Image("id"),
            (
                Space::Word
                | Space::Compatibility
                | Space::Drawing
                | Space::Vml
                | Space::Relationships
                | Space::Other,
                _,
            ) => Tag::Other,
        }
    }
}

/// An open element, as the machine keeps it until its end.
enum Frame {
    Paragraph(Vec<Piece>, Vec<Block>),
    Table(Vec<Row>),
    Row(Row),
    Cell(Vec<Block>),
    Text,
    /// `mc:AlternateContent`: the first `Choice` is read, every other branch dropped (Part 3, §10.2).
    Alternate(Chosen),
    Dropped,
    Passed,
}

#[derive(Clone, Copy)]
enum Chosen {
    Open,
    Taken,
}

/// What the innermost open element makes of a new one.
enum Within {
    Dropped,
    Alternate(Chosen),
    Other,
}

/// The Mealy machine over one part's events; its output is the part's blocks, each element it
/// keeps charged to `budget` as it is kept.
struct Machine<'a> {
    frames: Vec<Frame>,
    fields: Fields,
    blocks: Vec<Block>,
    links: &'a Relationships,
    budget: &'a mut Budget,
}

/// Part `xml`'s blocks, its images resolved through `links`, each element kept charged to `budget`:
/// the text they hold is no longer than the XML it was read from, which `budget` holds already.
fn transcribe(
    xml: &str,
    links: &Relationships,
    budget: &mut Budget,
) -> Result<Vec<Block>, Unreadable> {
    let mut reader = NsReader::from_str(xml);
    let mut machine = Machine {
        frames: Vec::new(),
        fields: Fields::default(),
        blocks: Vec::new(),
        links,
        budget,
    };
    loop {
        let (resolved, event) = reader.read_resolved_event()?;
        let space = Space::of(&resolved);
        match event {
            Event::Start(element) => machine.start(space, &element, reader.resolver())?,
            Event::Empty(element) => {
                machine.start(space, &element, reader.resolver())?;
                machine.end()?;
            }
            Event::End(_) => machine.end()?,
            Event::Text(text) => machine.text(&text.xml10_content())?,
            Event::CData(data) => machine.text(&data.xml10_content())?,
            Event::GeneralRef(reference) => {
                let character = reference.resolve_char_ref()?.map(String::from);
                let named = || resolve_predefined_entity(&reference).map(str::to_owned);
                match character.or_else(named) {
                    Some(text) => machine.text(&text)?,
                    None => return Err(Unreadable::Entity),
                }
            }
            Event::Eof => {
                machine.fields.finish().or(Err(Unreadable::Unended))?;
                return Ok(machine.blocks);
            }
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }
}

impl Machine<'_> {
    fn start(
        &mut self,
        space: Space,
        element: &BytesStart,
        resolver: &NamespaceResolver,
    ) -> Result<(), Unreadable> {
        match self.frames.len() {
            0..DEPTH => {}
            DEPTH.. => return Err(Unreadable::Deep),
        }
        let within = match self.frames.last() {
            Some(Frame::Dropped) => Within::Dropped,
            Some(Frame::Alternate(chosen)) => Within::Alternate(*chosen),
            Some(
                Frame::Paragraph(..)
                | Frame::Table(_)
                | Frame::Row(_)
                | Frame::Cell(_)
                | Frame::Text
                | Frame::Passed,
            )
            | None => Within::Other,
        };
        let frame = match (within, Tag::of(space, element.local_name().as_ref())) {
            (Within::Dropped, _) => Frame::Dropped,
            (Within::Alternate(Chosen::Open), Tag::Choice) => {
                // PROOF: `within` read the innermost frame as an open `AlternateContent`.
                drop(self.frames.pop());
                self.frames.push(Frame::Alternate(Chosen::Taken));
                Frame::Passed
            }
            (Within::Alternate(Chosen::Open), Tag::Fallback) => Frame::Passed,
            (Within::Alternate(Chosen::Taken), Tag::Choice | Tag::Fallback) => Frame::Dropped,
            (Within::Other, Tag::Choice | Tag::Fallback) => return Err(Unreadable::Shape),
            (_, Tag::Paragraph) => Frame::Paragraph(Vec::new(), Vec::new()),
            (_, Tag::Table) => Frame::Table(Vec::new()),
            (_, Tag::Row) => Frame::Row(Vec::new()),
            (_, Tag::Cell) => Frame::Cell(Vec::new()),
            (_, Tag::Text) => Frame::Text,
            (_, Tag::Character(character)) => {
                self.emit(Piece::Text(character.to_owned()))?;
                Frame::Passed
            }
            (_, Tag::FieldCharacter) => {
                let phase = attribute(element, resolver, Space::Word, "fldCharType")?;
                match phase.as_deref() {
                    Some("begin") => self.fields.begin().or(Err(Unreadable::Crowded))?,
                    Some("separate") => self.fields.separate().or(Err(Unreadable::Shape))?,
                    Some("end") => self.fields.end().or(Err(Unreadable::Shape))?,
                    Some(_) | None => return Err(Unreadable::Shape),
                }
                Frame::Passed
            }
            (_, Tag::Dropped) => Frame::Dropped,
            (_, Tag::Alternate) => Frame::Alternate(Chosen::Open),
            (_, Tag::Image(name)) => {
                let id = attribute(element, resolver, Space::Relationships, name)?;
                let image = id.and_then(|id| match self.links.get(&id) {
                    Some(Target::Image(at)) => Some(*at),
                    Some(Target::Part(..)) | None => None,
                });
                image
                    .into_iter()
                    .try_for_each(|at| self.emit(Piece::Image(at)))?;
                Frame::Passed
            }
            (_, Tag::Other) => Frame::Passed,
        };
        self.frames.push(frame);
        Ok(())
    }

    /// An element's end, a paragraph, row or table holding nothing dropped: GFM has no row of no
    /// cells, and Markdown shows the rest as nothing.
    fn end(&mut self) -> Result<(), Unreadable> {
        match self.frames.pop() {
            Some(Frame::Paragraph(pieces, boxes)) => match (pieces.as_slice(), boxes.as_slice()) {
                ([], []) => Ok(()),
                ([_, ..], _) | ([], [_, ..]) => self.deliver(Block::Paragraph(pieces, boxes)),
            },
            Some(Frame::Table(rows)) => match rows.as_slice() {
                [] => Ok(()),
                [_, ..] => self.deliver(Block::Table(rows)),
            },
            Some(Frame::Row(cells)) => match parent(&mut self.frames) {
                Some(Frame::Table(rows)) => {
                    match cells.as_slice() {
                        [] => {}
                        [_, ..] => {
                            self.budget.take(size_of::<Row>())?;
                            rows.push(cells);
                        }
                    }
                    Ok(())
                }
                Some(
                    Frame::Paragraph(..)
                    | Frame::Row(_)
                    | Frame::Cell(_)
                    | Frame::Text
                    | Frame::Alternate(_)
                    | Frame::Dropped
                    | Frame::Passed,
                )
                | None => Err(Unreadable::Shape),
            },
            Some(Frame::Cell(blocks)) => match parent(&mut self.frames) {
                Some(Frame::Row(cells)) => {
                    self.budget.take(size_of::<Vec<Block>>())?;
                    cells.push(blocks);
                    Ok(())
                }
                Some(
                    Frame::Paragraph(..)
                    | Frame::Table(_)
                    | Frame::Cell(_)
                    | Frame::Text
                    | Frame::Alternate(_)
                    | Frame::Dropped
                    | Frame::Passed,
                )
                | None => Err(Unreadable::Shape),
            },
            Some(Frame::Text | Frame::Alternate(_) | Frame::Dropped | Frame::Passed) => Ok(()),
            None => Err(Unreadable::Shape),
        }
    }

    /// Character data counts only inside `w:t`.
    fn text(&mut self, text: &str) -> Result<(), Unreadable> {
        match self.frames.last() {
            Some(Frame::Text) => self.emit(Piece::Text(text.to_owned())),
            Some(
                Frame::Paragraph(..)
                | Frame::Table(_)
                | Frame::Row(_)
                | Frame::Cell(_)
                | Frame::Alternate(_)
                | Frame::Dropped
                | Frame::Passed,
            )
            | None => Ok(()),
        }
    }

    /// `piece` into the innermost paragraph, unless a field's instruction is open.
    fn emit(&mut self, piece: Piece) -> Result<(), Unreadable> {
        match self.fields.standing() {
            Standing::Instructing => return Ok(()),
            Standing::Shown => {}
        }
        let pieces = (self.frames.iter_mut().rev())
            .find_map(|frame| match frame {
                Frame::Paragraph(pieces, _) => Some(pieces),
                Frame::Table(_)
                | Frame::Row(_)
                | Frame::Cell(_)
                | Frame::Text
                | Frame::Alternate(_)
                | Frame::Dropped
                | Frame::Passed => None,
            })
            .ok_or(Unreadable::Shape)?;
        match (pieces.last_mut(), piece) {
            (Some(Piece::Text(last)), Piece::Text(text)) => last.push_str(&text),
            (Some(Piece::Image(_)) | None, piece)
            | (Some(Piece::Text(_)), piece @ Piece::Image(_)) => {
                self.budget.take(size_of::<Piece>())?;
                pieces.push(piece);
            }
        }
        Ok(())
    }

    /// A finished block into the innermost cell, the paragraph a text box is anchored in, or the part.
    fn deliver(&mut self, block: Block) -> Result<(), Unreadable> {
        self.budget.take(size_of::<Block>())?;
        let host = (self.frames.iter_mut().rev()).find_map(|frame| match frame {
            Frame::Cell(blocks) | Frame::Paragraph(_, blocks) => Some(blocks),
            Frame::Table(_)
            | Frame::Row(_)
            | Frame::Text
            | Frame::Alternate(_)
            | Frame::Dropped
            | Frame::Passed => None,
        });
        match host {
            Some(blocks) => blocks.push(block),
            None => self.blocks.push(block),
        }
        Ok(())
    }
}

/// The innermost frame a content control (`w:sdt`, `w:customXml`) passed through leaves.
fn parent(frames: &mut [Frame]) -> Option<&mut Frame> {
    (frames.iter_mut().rev()).find(|frame| !matches!(frame, Frame::Passed))
}

/// `element`'s attribute `local` in `space`, unescaped.
fn attribute(
    element: &BytesStart,
    resolver: &NamespaceResolver,
    space: Space,
    local: &str,
) -> Result<Option<String>, Unreadable> {
    let found = element.attributes().find_map(|attribute| match attribute {
        Ok(attribute) => {
            let (resolved, name) = resolver.resolve_attribute(attribute.key);
            (Space::of(&resolved) == space && name.as_ref() == local).then_some(Ok(attribute))
        }
        Err(error) => Some(Err(error)),
    });
    match found.transpose()? {
        Some(attribute) => Ok(Some(attribute.normalized_value(VERSION)?.into_owned())),
        None => Ok(None),
    }
}
