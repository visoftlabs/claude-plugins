//! A Word document (ECMA-376) as Markdown: its parts found through their relationships (Part 2),
//! each part's XML through a Mealy machine (Part 1, §17), alternate content as Part 3 chooses it.

use crate::field::{Fields, Standing};
use crate::patterns::{
    AFTER_IMAGE, CELL, FLOW, ITEM, LABEL, NON_ASCII, PART, PREFIX, PRIVATE, RELATIONSHIP,
};
use crate::symbol;
use image::ImageFormat;
use percent_encoding::percent_decode_str;
use quick_xml::{
    NsReader, XmlVersion,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event, attributes::AttrError},
    name::{Namespace, NamespaceResolver, QName, ResolveResult},
};
use regex::{Captures, Regex, Replacer};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry},
    fmt::Write,
    io::{self, Cursor, Read},
    iter, mem,
    string::FromUtf8Error,
};
use url::Url;
use zip::{ZipArchive, result::ZipError};

/// Calibrated: a transcript recurses into each open paragraph and table; on 2 MiB, a spawned
/// thread's default stack, 2800 nested paragraphs fit and 3000 overflow it (measured, release, on arm64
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
const MATH: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const MATH_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/math";
/// Word's own drawings, whose text boxes and pictures are read as any other.
const SHAPE: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
const GROUP: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";
const CANVAS: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas";
const PLACED: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing";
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
    #[error("two relationships of one part share an id")]
    Ambiguous,
    #[error("no part is its main document")]
    Headless,
    #[error("an element stands where WordprocessingML allows none")]
    Shape,
    #[error("a field's instruction never ends")]
    Unended,
    #[error("a part ends within an open element")]
    Truncated,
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

type Row = Vec<Cell>;

/// A table cell: its blocks, and the merged cell it goes on with, if any.
struct Cell {
    merged: Merged,
    blocks: Vec<Block>,
}

/// Whether a cell goes on with the one it is merged with: GFM joins none, so each stands, marked
/// behind the `[` its own text never opens with unescaped.
#[derive(Clone, Copy)]
enum Merged {
    Alone,
    /// With the cell on its left (Part 1, §17.4, `gridSpan`; Part 4, `hMerge`).
    Left,
    /// With the cell above (Part 1, §17.4, `vMerge`).
    Above,
}

impl Merged {
    fn mark(self) -> &'static str {
        match self {
            Merged::Alone => "",
            Merged::Left => "[←]",
            Merged::Above => "[↑]",
        }
    }
}

enum Piece {
    Text(String),
    /// An embedded image, by its zip item's index.
    Image(usize),
}

/// An embedded image, as its bytes decode.
enum Picture {
    Raster(ImageFormat, Vec<u8>),
    /// EMF, WMF, SVG and the rest no raster decoder reads: marked `[image]` where it sits.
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
                    Picture::Unread => "[image]".to_owned(),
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
                    (rows.iter().flatten())
                        .try_for_each(|cell| self.blocks(&cell.blocks, place))?;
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

    /// A paragraph's runs, the document's text escaped and an image's text as given, no text after
    /// it making it a link's; in a cell, the line breaks of both spaces and their pipes escaped.
    fn line(&mut self, pieces: &[Piece], place: Place) -> Result<(), Long> {
        let texts = self.texts;
        let before = iter::once(None).chain(pieces.iter().map(Some));
        before.zip(pieces).try_for_each(|(before, piece)| {
            match (before, piece) {
                (Some(Piece::Image(_)), Piece::Text(text)) => {
                    (AFTER_IMAGE.find(text)).map_or(Ok(()), |_| self.push("\\"))?;
                }
                (Some(Piece::Text(_)) | None, _) | (_, Piece::Image(_)) => {}
            }
            match (piece, place) {
                (Piece::Text(text), Place::Flow) => self.escape(&FLOW, text),
                (Piece::Text(text), Place::Cell(_)) => self.escape(&CELL, text),
                // PROOF: `markdown` keyed every image the parts embed.
                (Piece::Image(at), Place::Flow) => self.push(&texts[at]),
                (Piece::Image(at), Place::Cell(_)) => self.escape(&LABEL, &texts[at]),
            }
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

    fn row(&mut self, cells: &[Cell]) -> Result<(), Long> {
        self.push("|")?;
        for cell in cells {
            self.push(" ")?;
            let start = self.out.len();
            self.push(cell.merged.mark())?;
            self.blocks(&cell.blocks, Place::Cell(start))?;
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
        let marked = (found.name("lead").zip(found.name("marker")))
            .or_else(|| found.name("number").zip(found.name("delimiter")));
        match (found.name("break"), marked) {
            (Some(_), _) => out.push(' '),
            (None, Some((lead, marker))) => {
                out.push_str(lead.as_str());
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
        // `file_names_raw` gives two items of one name once, the last.
        let zip = Some(ZipArchive::new(Cursor::new(bytes))?)
            .filter(|zip| !zip.has_duplicate_names())
            .ok_or(Unreadable::Equivalent)?;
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
        // Its first element: a part cut to nothing links nothing by loss, not by choice.
        let mut root = None;
        loop {
            match reader.read_event()? {
                Event::Start(element) | Event::Empty(element) => {
                    root.get_or_insert_with(|| element.local_name().as_ref().to_owned());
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
                    // An id names one target (Part 2, §6.5.3.4), or a part would go unread.
                    (internal.into_iter()).try_for_each(|(id, target)| {
                        found
                            .insert(id, target)
                            .map_or(Ok(()), |_| Err(Unreadable::Ambiguous))
                    })?;
                }
                Event::Eof => {
                    closed(&reader)?;
                    return match root.as_deref() {
                        Some("Relationships") => Ok(found),
                        Some(_) => Err(Unreadable::Shape),
                        None => Err(Unreadable::Truncated),
                    };
                }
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
                .flat_map(|cell| images(&cell.blocks))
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
    Math,
    /// Word's own drawings, passed through to what they hold.
    Shape,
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
                MATH | MATH_STRICT => Space::Math,
                SHAPE | GROUP | CANVAS | PLACED => Space::Shape,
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
    /// How many columns of its table a cell spans.
    Span,
    /// That a cell goes on with a merged one, unless it says it starts it.
    Merged(Merged),
    Text,
    /// An element written as one character.
    Character(&'static str),
    FieldCharacter,
    /// A symbol font's character.
    Symbol,
    Equation,
    /// A paragraph of equations, each on a line of its own.
    Equations,
    /// WordArt's words, a watermark's among them.
    Drawn,
    /// A part of an equation written as one line of text (`Math`).
    Math(Math),
    /// A script, numerator or denominator, by what opens it.
    Part(&'static str),
    Degree,
    /// An operand, `m:e`, and a limit, `m:lim`: what opens them is their parent's.
    Element,
    Limit,
    /// The character a `Listed`'s properties name for one of its places.
    Mark(Mark),
    /// A fraction's type.
    Bar,
    /// A part of an equation no line of text writes without changing it: an accent, a bar, a strike, a
    /// phantom, a matrix, a system, scripts before their base.
    Unlinear,
    /// A run's own formatting, and in it whether its text is raised or lowered, by what opens it.
    Properties,
    Script,
    /// An equation object's own formatting, and a deletion, which there deletes the object (§22.1.2.23).
    Control,
    Deleted,
    /// Moved-away text, a field's instruction, and properties, which hold none.
    Dropped,
    Alternate,
    Choice,
    /// A `Choice` requiring a namespace not read here.
    Unread,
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
            (Space::Word, "gridSpan") => Tag::Span,
            (Space::Word, "hMerge") => Tag::Merged(Merged::Left),
            (Space::Word, "vMerge") => Tag::Merged(Merged::Above),
            (Space::Word, "t") => Tag::Text,
            (Space::Word, "tab" | "ptab") => Tag::Character("\t"),
            (Space::Word, "br" | "cr") => Tag::Character("\n"),
            (Space::Word, "noBreakHyphen") => Tag::Character("\u{2011}"),
            (Space::Word, "softHyphen") => Tag::Character("\u{AD}"),
            (Space::Word, "fldChar") => Tag::FieldCharacter,
            (
                Space::Word,
                "moveFrom" | "delText" | "instrText" | "delInstrText" | "pPr" | "rPrChange"
                | "tcPrChange",
            ) => Tag::Dropped,
            (Space::Word, "rPr") => Tag::Properties,
            (Space::Word, "vertAlign") => Tag::Script,
            (Space::Word, "del") => Tag::Deleted,
            (Space::Word, "sym") => Tag::Symbol,
            (Space::Math, "ctrlPr") => Tag::Control,
            (Space::Math, "t") => Tag::Text,
            (Space::Math, "oMath") => Tag::Equation,
            (Space::Math, "oMathPara") => Tag::Equations,
            // Their defaults (Part 1, §22.1.2.24, §22.1.2.70, §22.1.2.36).
            (Space::Math, "d") => Tag::Math(Math::listed("(", "|", ")")),
            (Space::Math, "nary") => Tag::Math(Math::listed("∫", "", "")),
            // Whole within its own brackets, and apart from a number before it: `2 ((1)/(2))`.
            (Space::Math, "f") => Tag::Math(Math::listed(" (", "/", ")")),
            (Space::Math, "rad") => Tag::Math(Math::Radical(Some("√("))),
            (Space::Math, "func") => Tag::Math(Math::Function),
            (Space::Math, "limLow") => Tag::Math(Math::Lower),
            (Space::Math, "limUpp") => Tag::Math(Math::Upper),
            (Space::Math, "num" | "den") => Tag::Part("("),
            (Space::Math, "deg") => Tag::Degree,
            (Space::Math, "sub") => Tag::Part("_("),
            (Space::Math, "sup") => Tag::Part("^("),
            (Space::Math, "e") => Tag::Element,
            (Space::Math, "lim") => Tag::Limit,
            (Space::Math, "begChr" | "chr") => Tag::Mark(Mark::Open),
            (Space::Math, "sepChr") => Tag::Mark(Mark::Between),
            (Space::Math, "endChr") => Tag::Mark(Mark::Close),
            (Space::Math, "type") => Tag::Bar,
            (
                Space::Math,
                "acc" | "bar" | "borderBox" | "eqArr" | "groupChr" | "m" | "phant" | "sPre",
            ) => Tag::Unlinear,
            (Space::Compatibility, "AlternateContent") => Tag::Alternate,
            (Space::Compatibility, "Choice") => Tag::Choice,
            (Space::Compatibility, "Fallback") => Tag::Fallback,
            (Space::Drawing, "blip") => Tag::Image("embed"),
            (Space::Vml, "imagedata") => Tag::Image("id"),
            (Space::Vml, "textpath") => Tag::Drawn,
            (
                Space::Word
                | Space::Compatibility
                | Space::Drawing
                | Space::Vml
                | Space::Relationships
                | Space::Math
                | Space::Shape
                | Space::Other,
                _,
            ) => Tag::Other,
        }
    }
}

/// An open part of an equation, written linearly as UnicodeMath does (Unicode Technical Note 28).
enum Math {
    /// Written between what opens it, held until something stands in it, and `)`.
    Group(Option<&'static str>),
    /// A run's text raised or lowered, by what opens it.
    Script(&'static str, Stage),
    /// Operands apart: a delimiter's, an integral's or sum's after its sign, a fraction's two.
    Listed(Listed),
    /// `√(` about its operand, or, where its degree opened it already, `√(3&`, its close alone.
    Radical(Option<&'static str>),
    /// A root's degree, by what opens it, held until something stands in it.
    Degree(Option<&'static str>),
    /// `(` about its operand; `_(` and `^(` about its limit.
    Function,
    Lower,
    Upper,
}

/// Whether text stands in a run's script yet.
#[derive(Clone, Copy)]
enum Stage {
    Empty,
    Opened,
}

struct Listed {
    open: String,
    between: String,
    close: String,
    place: Operand,
}

/// Which operand of a `Listed` comes next.
#[derive(Clone, Copy)]
enum Operand {
    First,
    Later,
}

/// A place of a `Listed` its properties name a character for.
#[derive(Clone, Copy)]
enum Mark {
    Open,
    Between,
    Close,
}

impl Math {
    fn listed(open: &str, between: &str, close: &str) -> Self {
        Math::Listed(Listed {
            open: open.to_owned(),
            between: between.to_owned(),
            close: close.to_owned(),
            place: Operand::First,
        })
    }
}

impl Listed {
    fn mark(&mut self, mark: Mark, character: String) {
        match mark {
            Mark::Open => self.open = character,
            Mark::Between => self.between = character,
            Mark::Close => self.close = character,
        }
    }

    /// What stands before the next operand.
    fn next(&mut self) -> String {
        match mem::replace(&mut self.place, Operand::Later) {
            Operand::First => self.open.clone(),
            Operand::Later => self.between.clone(),
        }
    }
}

/// An open element, as the machine keeps it until its end.
enum Frame {
    /// Its pieces, its text boxes, and what opened the script that ends what was last written in it,
    /// which a run of the same goes on in.
    Paragraph(Vec<Piece>, Vec<Block>, Option<&'static str>),
    Table(Vec<Row>),
    Row(Row),
    /// A cell and the columns it spans past its first.
    Cell(Cell, u32),
    Text,
    /// `mc:AlternateContent`: the first `Choice` read here in every namespace it requires, or the
    /// `Fallback`, every other branch dropped (Part 3, §7.6).
    Alternate(Chosen),
    Math(Math),
    Dropped,
    /// An equation object's `m:ctrlPr`.
    Control,
    /// A run's `w:rPr`, which holds no text.
    Properties,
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
    /// In an equation's part, by what opens an operand, a limit there.
    Math(Option<&'static str>, Option<&'static str>),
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
/// the text they hold is no longer than the XML it was read from, which `budget` holds already, but
/// for what an equation's parts add, which is charged too.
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
    // One element, WordprocessingML's: a part cut to nothing is not an empty one.
    let mut roots = Vec::new();
    loop {
        let (resolved, event) = reader.read_resolved_event()?;
        let space = Space::of(&resolved);
        // A prefix bound to nothing would hide its element's text (Namespaces in XML 1.0, §5).
        match (&resolved, &event) {
            (ResolveResult::Unknown(_), _) => return Err(Unreadable::Shape),
            (_, Event::Start(_) | Event::Empty(_)) => {
                roots.extend(machine.frames.is_empty().then_some(space));
            }
            (ResolveResult::Bound(_) | ResolveResult::Unbound, _) => {}
        }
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
                closed(&reader)?;
                match roots.as_slice() {
                    [Space::Word] => {}
                    [] => return Err(Unreadable::Truncated),
                    [_, ..] => return Err(Unreadable::Shape),
                }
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
            Some(Frame::Math(math)) => match math {
                Math::Radical(open) => Within::Math(*open, None),
                Math::Function => Within::Math(Some("("), None),
                Math::Lower => Within::Math(None, Some("_(")),
                Math::Upper => Within::Math(None, Some("^(")),
                Math::Group(_) | Math::Script(..) | Math::Degree(_) | Math::Listed(_) => {
                    Within::Math(None, None)
                }
            },
            Some(
                Frame::Paragraph(..)
                | Frame::Table(_)
                | Frame::Row(_)
                | Frame::Cell(..)
                | Frame::Text
                | Frame::Control
                | Frame::Properties
                | Frame::Passed,
            )
            | None => Within::Other,
        };
        let frame = match (within, tag(space, element, resolver)?) {
            (Within::Dropped, _) => Frame::Dropped,
            (Within::Alternate(Chosen::Open), Tag::Choice | Tag::Fallback) => {
                // PROOF: `within` read the innermost frame as an open `AlternateContent`.
                self.frames.pop();
                self.frames.push(Frame::Alternate(Chosen::Taken));
                Frame::Passed
            }
            (Within::Alternate(Chosen::Taken), Tag::Choice | Tag::Fallback)
            | (Within::Alternate(_), Tag::Unread) => Frame::Dropped,
            (Within::Math(..) | Within::Other, Tag::Choice | Tag::Unread | Tag::Fallback) => {
                return Err(Unreadable::Shape);
            }
            (_, Tag::Paragraph) => Frame::Paragraph(Vec::new(), Vec::new(), None),
            (_, Tag::Table) => Frame::Table(Vec::new()),
            (_, Tag::Row) => Frame::Row(Vec::new()),
            (_, Tag::Cell) => {
                let (merged, blocks) = (Merged::Alone, Vec::new());
                Frame::Cell(Cell { merged, blocks }, 0)
            }
            (_, Tag::Span) => {
                let span = attribute(element, resolver, Space::Word, "val")?;
                // One that is no number spans its own column alone, as one unsaid does.
                let past = (span.and_then(|span| span.parse::<u32>().ok()))
                    .map_or(0, |span| span.saturating_sub(1));
                if let Some(Frame::Cell(_, spanned)) = parent(&mut self.frames) {
                    *spanned = past;
                }
                Frame::Passed
            }
            (_, Tag::Merged(merged)) => {
                let phase = attribute(element, resolver, Space::Word, "val")?;
                let merged = match phase.as_deref() {
                    Some("restart") => Merged::Alone,
                    Some(_) | None => merged,
                };
                if let Some(Frame::Cell(cell, _)) = parent(&mut self.frames) {
                    cell.merged = merged;
                }
                Frame::Passed
            }
            (_, Tag::Text) => Frame::Text,
            (_, Tag::Character(character)) => {
                self.emit(Piece::Text(character.to_owned()))?;
                Frame::Passed
            }
            (_, Tag::FieldCharacter) => {
                let phase = attribute(element, resolver, Space::Word, "fldCharType")?;
                match phase.as_deref() {
                    Some("begin") => self.fields.begin(),
                    Some("separate") => self.fields.separate().or(Err(Unreadable::Shape))?,
                    Some("end") => self.fields.end().or(Err(Unreadable::Shape))?,
                    Some(_) | None => return Err(Unreadable::Shape),
                }
                Frame::Passed
            }
            (_, Tag::Symbol) => {
                let font = attribute(element, resolver, Space::Word, "font")?.unwrap_or_default();
                let read = match attribute(element, resolver, Space::Word, "char")? {
                    Some(code) => {
                        let code = u32::from_str_radix(&code, 16).or(Err(Unreadable::Shape))?;
                        symbol::read(&font, code)
                    }
                    // Its schema lets it name none.
                    None => symbol::UNKNOWN,
                };
                self.emit(Piece::Text(read.into()))?;
                Frame::Passed
            }
            // One in no paragraph (Part 1, §17.2.2) is one of its own.
            (_, Tag::Equation) => {
                self.operand()?;
                match self.hosted() {
                    Some(()) => Frame::Passed,
                    None => Frame::Paragraph(Vec::new(), Vec::new(), None),
                }
            }
            (_, Tag::Equations) => match self.hosted() {
                Some(()) => Frame::Math(Math::listed("", "\n", "")),
                None => Frame::Passed,
            },
            (_, Tag::Drawn) => {
                let words = attribute(element, resolver, Space::Other, "string")?;
                (words.into_iter()).try_for_each(|words| self.say(&words))?;
                Frame::Passed
            }
            (_, Tag::Math(math)) => Frame::Math(math),
            (_, Tag::Part(open)) => {
                self.operand()?;
                Frame::Math(Math::Group(Some(open)))
            }
            (_, Tag::Degree) => Frame::Math(Math::Degree(Some("√("))),
            (Within::Math(Some(open), _), Tag::Element)
            | (Within::Math(_, Some(open)), Tag::Limit) => Frame::Math(Math::Group(Some(open))),
            (_, Tag::Element | Tag::Limit) => {
                self.operand()?;
                Frame::Passed
            }
            (_, Tag::Mark(mark)) => {
                let character = attribute(element, resolver, Space::Math, "val")?;
                (character.into_iter()).for_each(|character| self.mark(mark, &character));
                Frame::Passed
            }
            (_, Tag::Bar) => {
                let bar = attribute(element, resolver, Space::Math, "val")?;
                (bar.into_iter().filter(|bar| bar == "noBar"))
                    .for_each(|_| self.mark(Mark::Between, " over "));
                Frame::Passed
            }
            (_, Tag::Unlinear) => {
                self.say("(equation)")?;
                Frame::Dropped
            }
            (_, Tag::Control) => Frame::Control,
            (_, Tag::Properties) => Frame::Properties,
            // A run raised or lowered is written as an equation's script is, once text stands in it.
            (_, Tag::Script) => {
                let script = attribute(element, resolver, Space::Word, "val")?;
                let open = match script.as_deref() {
                    Some("superscript") => Some("^("),
                    Some("subscript") => Some("_("),
                    Some(_) | None => None,
                };
                let run = match self.frames.as_mut_slice() {
                    [.., run @ Frame::Passed, Frame::Properties] => Some(run),
                    _ => None,
                };
                (run.into_iter().zip(open))
                    .for_each(|(run, open)| *run = Frame::Math(Math::Script(open, Stage::Empty)));
                Frame::Passed
            }
            (_, Tag::Deleted) => {
                // Its operands' runs carry their own deletion; its signs go with it.
                let object = match self.frames.as_mut_slice() {
                    [.., object @ Frame::Math(_), Frame::Passed, Frame::Control] => Some(object),
                    _ => None,
                };
                (object.into_iter()).for_each(|object| *object = Frame::Dropped);
                Frame::Dropped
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
            Some(Frame::Paragraph(pieces, boxes, _)) => match (pieces.as_slice(), boxes.as_slice())
            {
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
                    | Frame::Cell(..)
                    | Frame::Text
                    | Frame::Alternate(_)
                    | Frame::Dropped
                    | Frame::Math(_)
                    | Frame::Control
                    | Frame::Properties
                    | Frame::Passed,
                )
                | None => Err(Unreadable::Shape),
            },
            Some(Frame::Cell(cell, spanned)) => match parent(&mut self.frames) {
                Some(Frame::Row(cells)) => {
                    let past = (0..spanned).map(|_| Cell {
                        merged: Merged::Left,
                        blocks: Vec::new(),
                    });
                    iter::once(cell).chain(past).try_for_each(|cell| {
                        self.budget.take(size_of::<Cell>())?;
                        cells.push(cell);
                        Ok(())
                    })
                }
                Some(
                    Frame::Paragraph(..)
                    | Frame::Table(_)
                    | Frame::Cell(..)
                    | Frame::Text
                    | Frame::Alternate(_)
                    | Frame::Dropped
                    | Frame::Math(_)
                    | Frame::Control
                    | Frame::Properties
                    | Frame::Passed,
                )
                | None => Err(Unreadable::Shape),
            },
            Some(Frame::Math(Math::Group(None) | Math::Radical(None))) => self.say(")"),
            Some(Frame::Math(Math::Script(open, Stage::Opened))) => {
                self.say(")")?;
                (paragraph(&mut self.frames).into_iter())
                    .for_each(|(_, scripted)| *scripted = Some(open));
                Ok(())
            }
            Some(Frame::Math(Math::Degree(None))) => {
                let root = match parent(&mut self.frames) {
                    Some(Frame::Math(Math::Radical(open))) => Some(open),
                    Some(_) | None => None,
                };
                (root.into_iter()).for_each(|open| *open = None);
                self.say("&")
            }
            Some(Frame::Math(Math::Listed(listed))) => self.say(&listed.close),
            Some(Frame::Math(
                Math::Group(Some(_))
                | Math::Script(_, Stage::Empty)
                | Math::Degree(Some(_))
                | Math::Radical(Some(_))
                | Math::Function
                | Math::Lower
                | Math::Upper,
            )) => Ok(()),
            Some(
                Frame::Text
                | Frame::Alternate(_)
                | Frame::Dropped
                | Frame::Control
                | Frame::Properties
                | Frame::Passed,
            ) => Ok(()),
            None => Err(Unreadable::Shape),
        }
    }

    /// Character data counts only inside `w:t`.
    fn text(&mut self, text: &str) -> Result<(), Unreadable> {
        match self.frames.last() {
            Some(Frame::Text) => {
                let read = PRIVATE.replace_all(text, "\u{FFFD}");
                self.emit(Piece::Text(read.into_owned()))
            }
            Some(
                Frame::Paragraph(..)
                | Frame::Table(_)
                | Frame::Row(_)
                | Frame::Cell(..)
                | Frame::Alternate(_)
                | Frame::Dropped
                | Frame::Math(_)
                | Frame::Control
                | Frame::Properties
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
        let opened = self.open()?;
        let (pieces, scripted) = paragraph(&mut self.frames).ok_or(Unreadable::Shape)?;
        let resumed = (scripted.take()).filter(|open| opened.as_deref() == Some(*open));
        let opened = match (resumed, pieces.last_mut()) {
            (Some(_), Some(Piece::Text(last))) => {
                // PROOF: the `)` that closed the script is the last thing written.
                last.pop();
                None
            }
            (Some(_), Some(Piece::Image(_)) | None) | (None, _) => opened,
        };
        for piece in opened.map(Piece::Text).into_iter().chain([piece]) {
            match (pieces.last_mut(), piece) {
                (Some(Piece::Text(last)), Piece::Text(text)) => last.push_str(&text),
                (Some(Piece::Image(_)) | None, piece)
                | (Some(Piece::Text(_)), piece @ Piece::Image(_)) => {
                    self.budget.take(size_of::<Piece>())?;
                    pieces.push(piece);
                }
            }
        }
        Ok(())
    }

    /// What opens each group of an equation the innermost paragraph holds, once something stands in it.
    fn open(&mut self) -> Result<Option<String>, Unreadable> {
        let opened: String = (self.frames.iter_mut().rev())
            .take_while(|frame| !matches!(frame, Frame::Paragraph(..)))
            .filter_map(|frame| match frame {
                Frame::Math(Math::Group(open) | Math::Degree(open)) => open.take(),
                Frame::Math(Math::Script(open, stage)) => {
                    match mem::replace(stage, Stage::Opened) {
                        Stage::Empty => Some(*open),
                        Stage::Opened => None,
                    }
                }
                Frame::Math(
                    Math::Listed(_) | Math::Radical(_) | Math::Function | Math::Lower | Math::Upper,
                )
                | Frame::Paragraph(..)
                | Frame::Table(_)
                | Frame::Row(_)
                | Frame::Cell(..)
                | Frame::Text
                | Frame::Alternate(_)
                | Frame::Dropped
                | Frame::Control
                | Frame::Properties
                | Frame::Passed => None,
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        self.budget.take(opened.len())?;
        Ok(Some(opened).filter(|opened| !opened.is_empty()))
    }

    /// `text` an equation's part adds, where it is any.
    fn say(&mut self, text: &str) -> Result<(), Unreadable> {
        match text {
            "" => Ok(()),
            text => {
                self.budget.take(text.len())?;
                self.emit(Piece::Text(text.to_owned()))
            }
        }
    }

    /// What an operand beginning in a `Listed` stands after.
    fn operand(&mut self) -> Result<(), Unreadable> {
        let before = match self.frames.last_mut() {
            Some(Frame::Math(Math::Listed(listed))) => listed.next(),
            Some(_) | None => String::new(),
        };
        self.say(&before)
    }

    /// `character` named by the properties of the `Listed` they stand in.
    fn mark(&mut self, mark: Mark, character: &str) {
        let listed = match parent(&mut self.frames) {
            Some(Frame::Math(Math::Listed(listed))) => Some(listed),
            Some(_) | None => None,
        };
        (listed.into_iter()).for_each(|listed| listed.mark(mark, character.to_owned()));
    }

    /// That what stands here is a paragraph's: one is open, and no cell within it.
    fn hosted(&self) -> Option<()> {
        (self.frames.iter().rev())
            .find(|frame| matches!(frame, Frame::Paragraph(..) | Frame::Cell(..)))
            .filter(|frame| matches!(frame, Frame::Paragraph(..)))
            .map(|_| ())
    }

    /// A finished block into the innermost cell, the paragraph a text box is anchored in, or the part.
    fn deliver(&mut self, block: Block) -> Result<(), Unreadable> {
        self.budget.take(size_of::<Block>())?;
        let host = (self.frames.iter_mut().rev()).find_map(|frame| match frame {
            Frame::Cell(Cell { blocks, .. }, _) | Frame::Paragraph(_, blocks, _) => Some(blocks),
            Frame::Table(_)
            | Frame::Row(_)
            | Frame::Text
            | Frame::Alternate(_)
            | Frame::Dropped
            | Frame::Math(_)
            | Frame::Control
            | Frame::Properties
            | Frame::Passed => None,
        });
        match host {
            Some(blocks) => blocks.push(block),
            None => self.blocks.push(block),
        }
        Ok(())
    }
}

/// The innermost paragraph's pieces, and what opened the script that ends them, if any.
fn paragraph(frames: &mut [Frame]) -> Option<(&mut Vec<Piece>, &mut Option<&'static str>)> {
    (frames.iter_mut().rev()).find_map(|frame| match frame {
        Frame::Paragraph(pieces, _, scripted) => Some((pieces, scripted)),
        Frame::Table(_)
        | Frame::Row(_)
        | Frame::Cell(..)
        | Frame::Text
        | Frame::Alternate(_)
        | Frame::Dropped
        | Frame::Math(_)
        | Frame::Control
        | Frame::Properties
        | Frame::Passed => None,
    })
}

/// The innermost frame a content control (`w:sdt`, `w:customXml`) passed through leaves.
fn parent(frames: &mut [Frame]) -> Option<&mut Frame> {
    (frames.iter_mut().rev()).find(|frame| !matches!(frame, Frame::Passed))
}

/// `element`'s tag, a `Choice` told by the namespaces it requires (Part 3, §7.6).
fn tag(
    space: Space,
    element: &BytesStart,
    resolver: &NamespaceResolver,
) -> Result<Tag, Unreadable> {
    let found = Tag::of(space, element.local_name().as_ref());
    let requires = (Some(&found).filter(|tag| matches!(tag, Tag::Choice)))
        .and_then(|_| element.try_get_attribute("Requires").transpose())
        .transpose()?;
    let requires = match (requires, &found) {
        (Some(requires), _) => requires.normalized_value(VERSION)?.into_owned(),
        (None, Tag::Choice) => return Err(Unreadable::Shape),
        (None, _) => return Ok(found),
    };
    let unread = PREFIX.find_iter(&requires).find(|prefix| {
        let named = format!("{}:x", prefix.as_str());
        let resolved = resolver.resolve_prefix(QName(&named).prefix(), false);
        Space::of(&resolved) == Space::Other
    });
    Ok(unread.map_or(found, |_| Tag::Unread))
}

/// XML 1.0 §2.1: a document's end closes its every element, which the reader leaves unchecked.
fn closed(reader: &NsReader<&[u8]>) -> Result<(), Unreadable> {
    match reader.resolver().level() {
        0 => Ok(()),
        1.. => Err(Unreadable::Truncated),
    }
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
