//! A Word document (ECMA-376) as Markdown: its parts found through their relationships (Part 2),
//! each part's XML through a Mealy machine (Part 1, §17), alternate content as Part 3 chooses it.

use crate::field::{Fields, Standing};
use crate::patterns::{CELL_BREAK, CELL_PIPE, ITEM, PART, RELATIONSHIP};
use image::ImageFormat;
use percent_encoding::percent_decode_str;
use quick_xml::{
    NsReader, XmlVersion,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event, attributes::AttrError},
    name::{Namespace, NamespaceResolver, ResolveResult},
};
use regex::NoExpand;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{self, Cursor, Read},
    string::FromUtf8Error,
};
use url::Url;
use zip::{ZipArchive, result::ZipError};

/// Policy: a zip bomb's output bound, ten times the 24 MiB a request's base64 carries; a person's 8 `IN_FLIGHT` hold at most 1.9 GiB.
const UNZIPPED: u64 = 10 * 24 * 1024 * 1024;

/// Calibrated: a transcript recurses into each open table; measured on a worker's 2 MiB stack, 3000
/// elements deep fit and 9000 overflow it.
const DEPTH: usize = 512;

/// Part 2, §8.1.4: a package's XML is XML 1.0.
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
    #[error("a part's name: {0}")]
    Escaped(#[from] std::str::Utf8Error),
    #[error("a part is no UTF-8: {0}")]
    Utf8(#[from] FromUtf8Error),
    #[error("a relationship's target: {0}")]
    Target(#[from] url::ParseError),
    #[error("a relationship's target names no part")]
    Unnamed,
    #[error("it holds more than {UNZIPPED} bytes once unzipped")]
    Large,
    #[error("no part is its main document")]
    Headless,
    #[error("an element stands where WordprocessingML allows none")]
    Shape,
    #[error("a field's instruction never ends")]
    Unended,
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
    /// An embedded image, by its zip item.
    Image(String),
}

/// An embedded image, as its bytes decode.
enum Picture {
    Raster(ImageFormat, Vec<u8>),
    /// EMF, WMF, SVG and the rest no raster decoder reads, so no text of theirs is read (README, Bounds).
    Unread,
}

/// A document's parts, body first, and the images they embed, each once.
pub struct Document {
    parts: Vec<Vec<Block>>,
    pictures: Vec<(String, Picture)>,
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

    /// Each part as Markdown, `read` the text of each of `rasters` in order; empty parts left out.
    pub fn markdown(&self, read: &[String]) -> Vec<String> {
        let mut read = read.iter();
        let texts: HashMap<&str, &str> = (self.pictures.iter())
            .map(|(item, picture)| {
                let text = match picture {
                    // PROOF: `read` holds one text per raster, in `rasters`' order.
                    Picture::Raster(..) => read.next().expect("a raster's text").as_str(),
                    Picture::Unread => "",
                };
                (item.as_str(), text)
            })
            .collect();
        (self.parts.iter())
            .map(|blocks| flow(blocks, &texts))
            .filter(|text| !text.is_empty())
            .collect()
    }
}

/// Blocks as Markdown, a blank line between them; a paragraph's text boxes follow it.
fn flow(blocks: &[Block], texts: &HashMap<&str, &str>) -> String {
    let rendered: Vec<String> = (blocks.iter())
        .flat_map(|block| match block {
            Block::Paragraph(pieces, boxes) => [line(pieces, texts), flow(boxes, texts)],
            Block::Table(rows) => [table(rows, texts), String::new()],
        })
        .filter(|text| !text.is_empty())
        .collect();
    rendered.join("\n\n")
}

fn line(pieces: &[Piece], texts: &HashMap<&str, &str>) -> String {
    (pieces.iter())
        .map(|piece| match piece {
            Piece::Text(text) => text.as_str(),
            // PROOF: `markdown` keyed every image the parts embed.
            Piece::Image(item) => texts[item.as_str()],
        })
        .collect()
}

/// A GFM table, the first row its header; a cell's lines joined, its pipes escaped.
fn table(rows: &[Row], texts: &HashMap<&str, &str>) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or_default();
    let cell = |blocks: &Vec<Block>| {
        let text = flow(blocks, texts);
        let joined = CELL_BREAK.replace_all(&text, NoExpand(" "));
        CELL_PIPE.replace_all(&joined, NoExpand(r"\|")).into_owned()
    };
    let row = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
    let mut lines = (rows.iter()).map(|cells| cells.iter().map(cell).collect::<Vec<String>>());
    // GFM fills a short body row itself; the header and delimiter rows fix the width.
    let header = lines.next().map(|mut header| {
        header.resize(width, String::new());
        [header, vec!["---".to_owned(); width]]
    });
    (header.into_iter().flatten().chain(lines).map(row))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a relationship links: the parts a transcript reads, in its order, and images.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Link {
    Document,
    Header,
    Footer,
    Footnotes,
    Endnotes,
    Comments,
    Image,
}

impl Link {
    fn of(kind: &str) -> Option<Self> {
        match kind {
            "officeDocument" => Some(Link::Document),
            "header" => Some(Link::Header),
            "footer" => Some(Link::Footer),
            "footnotes" => Some(Link::Footnotes),
            "endnotes" => Some(Link::Endnotes),
            "comments" => Some(Link::Comments),
            "image" => Some(Link::Image),
            _ => None,
        }
    }
}

/// A part's relationships it reads: by id, so read in one order, its link and target's zip item.
type Relationships = BTreeMap<String, (Link, String)>;

/// The zip, and what may still be unzipped from it.
struct Package<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    left: u64,
}

impl Package<'_> {
    /// Item `item` whole, within what is left to unzip.
    fn item(&mut self, item: &str) -> Result<Vec<u8>, Unreadable> {
        let mut bytes = Vec::new();
        self.zip
            .by_name(item)?
            .take(self.left + 1)
            .read_to_end(&mut bytes)?;
        match self.left.checked_sub(bytes.len() as u64) {
            Some(left) => {
                self.left = left;
                Ok(bytes)
            }
            None => Err(Unreadable::Large),
        }
    }

    /// Part `part`'s relationships (Part 2, §9.3): none when it has no relationships part.
    fn relationships(&mut self, part: &str) -> Result<Relationships, Unreadable> {
        // PROOF: `read` passes `/` or `/` and an item `ITEM` named, which `PART` reads whole.
        let named = PART.captures(part).expect("an absolute part name");
        let item = format!("{}_rels/{}.rels", &named["dir"], &named["file"]);
        let xml = match self.item(&item) {
            Ok(xml) => String::from_utf8(xml)?,
            Err(Unreadable::Zip(ZipError::FileNotFound)) => return Ok(Relationships::new()),
            Err(other) => return Err(other),
        };
        let base = Url::parse(&format!("opc:{part}"))?;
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
                    let link = (attribute("Type")?)
                        .and_then(|kind| Some(RELATIONSHIP.captures(&kind)?["kind"].to_owned()))
                        .and_then(|kind| Link::of(&kind));
                    // Part 2, §9.3.2.2: an external target is no part of the package.
                    let mode = attribute("TargetMode")?;
                    let internal = match (
                        link,
                        attribute("Id")?,
                        attribute("Target")?,
                        mode.as_deref(),
                    ) {
                        (Some(link), Some(id), Some(target), None | Some("Internal")) => {
                            let resolved = base.join(&target)?;
                            // RFC 3986 §2.1: `Url` escapes the target; the zip names its item
                            // unescaped, so the name is read once unescaped, an escaped `/` included.
                            let path = percent_decode_str(resolved.path()).decode_utf8()?;
                            let named = ITEM.captures(&path).ok_or(Unreadable::Unnamed)?;
                            Some((id, (link, named["item"].to_owned())))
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
}

/// `bytes` as a document: its main part, then the parts it links in `Link` order, and their images.
pub fn read(bytes: &[u8]) -> Result<Document, Unreadable> {
    let mut package = Package {
        zip: ZipArchive::new(Cursor::new(bytes))?,
        left: UNZIPPED,
    };
    let root = package.relationships("/")?;
    let main = (root.values())
        .find_map(|(link, item)| (*link == Link::Document).then(|| item.clone()))
        .ok_or(Unreadable::Headless)?;
    let main_links = package.relationships(&format!("/{main}"))?;
    let mut linked: Vec<(Link, String)> = (main_links.values())
        .filter(|(link, _)| !matches!(link, Link::Document | Link::Image))
        .map(|(link, item)| (*link, item.clone()))
        .collect();
    linked.sort();
    // A part linked twice is read once.
    linked.dedup();
    let mut items = vec![(main, main_links)];
    for (_, item) in linked {
        let links = package.relationships(&format!("/{item}"))?;
        items.push((item, links));
    }
    let mut parts = Vec::new();
    for (item, links) in &items {
        let xml = String::from_utf8(package.item(item)?)?;
        parts.push(transcribe(&xml, links)?);
    }
    let mut seen = HashSet::new();
    let embedded: Vec<String> = (parts.iter())
        .flat_map(|blocks| images(blocks))
        .filter(|item| seen.insert(*item))
        .map(str::to_owned)
        .collect();
    let mut pictures = Vec::new();
    for item in embedded {
        let bytes = package.item(&item)?;
        let picture = match image::guess_format(&bytes) {
            Ok(
                format @ (ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::Gif
                | ImageFormat::WebP),
            ) => Picture::Raster(format, bytes),
            Ok(_) | Err(_) => Picture::Unread,
        };
        pictures.push((item, picture));
    }
    Ok(Document { parts, pictures })
}

/// The images `blocks` embed, in order, tables included.
fn images(blocks: &[Block]) -> Vec<&str> {
    (blocks.iter())
        .flat_map(|block| match block {
            Block::Paragraph(pieces, boxes) => (pieces.iter())
                .filter_map(|piece| match piece {
                    Piece::Image(item) => Some(item.as_str()),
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

/// The Mealy machine over one part's events; its output is the part's blocks.
struct Machine<'a> {
    frames: Vec<Frame>,
    fields: Fields,
    blocks: Vec<Block>,
    links: &'a Relationships,
}

/// Part `xml`'s blocks, its images resolved through `links`.
fn transcribe(xml: &str, links: &Relationships) -> Result<Vec<Block>, Unreadable> {
    let mut reader = NsReader::from_str(xml);
    let mut machine = Machine {
        frames: Vec::new(),
        fields: Fields::default(),
        blocks: Vec::new(),
        links,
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
                    Some("begin") => self.fields.begin(),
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
                    Some((Link::Image, item)) => Some(item.clone()),
                    Some((
                        Link::Document
                        | Link::Header
                        | Link::Footer
                        | Link::Footnotes
                        | Link::Endnotes
                        | Link::Comments,
                        _,
                    ))
                    | None => None,
                });
                image
                    .into_iter()
                    .try_for_each(|item| self.emit(Piece::Image(item)))?;
                Frame::Passed
            }
            (_, Tag::Other) => Frame::Passed,
        };
        self.frames.push(frame);
        Ok(())
    }

    fn end(&mut self) -> Result<(), Unreadable> {
        match self.frames.pop() {
            Some(Frame::Paragraph(pieces, boxes)) => self.deliver(Block::Paragraph(pieces, boxes)),
            Some(Frame::Table(rows)) => self.deliver(Block::Table(rows)),
            Some(Frame::Row(cells)) => match self.parent() {
                Some(Frame::Table(rows)) => {
                    rows.push(cells);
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
            Some(Frame::Cell(blocks)) => match self.parent() {
                Some(Frame::Row(cells)) => {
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

    /// The innermost frame a content control (`w:sdt`, `w:customXml`) passed through leaves.
    fn parent(&mut self) -> Option<&mut Frame> {
        (self.frames.iter_mut().rev()).find(|frame| !matches!(frame, Frame::Passed))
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
            | (Some(Piece::Text(_)), piece @ Piece::Image(_)) => pieces.push(piece),
        }
        Ok(())
    }

    /// A finished block into the innermost cell, the paragraph a text box is anchored in, or the part.
    fn deliver(&mut self, block: Block) -> Result<(), Unreadable> {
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
