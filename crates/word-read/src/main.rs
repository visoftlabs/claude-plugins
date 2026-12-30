//! A reader of the Word files Claude's own `Read` refuses: a stdio MCP server, `.docx` as Markdown and images, `.doc` as text.

use base64::{Engine, engine::general_purpose::STANDARD};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::Deserialize;
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read as _},
    path::{Component, Path, PathBuf, Prefix},
    thread,
};
use word::{doc, docx};

/// Policy: a zip bomb's bound, 96 MiB, holding a read under 1 GiB resident, as one client's one
/// thread reads one document at a time. Measured (release, arm64 Mac), the costliest is one
/// paragraph or table cell of 96 MiB of `\`, escaped twice over (Markdown, then JSON): 874 MiB;
/// floods of empty or one-letter paragraphs, rows and cells, each element kept charged, peaked at
/// 103 to 290 MiB; a 100 MiB relationship target at 519 MiB, a 100 MiB
/// image at 377 MiB.
const UNZIPPED: u64 = 96 << 20;

/// A document's Markdown: each byte kept is escaped into two at most, and each element, kept at 24 bytes
/// or more, adds fewer than 24 (a cell's marks, an image's label), so only a defect passes it.
const MARKDOWN: usize = 2 * UNZIPPED as usize;

/// Policy: a file's bound, 64 MiB, read no further, holding a `.doc`'s read, which no inflation
/// bounds, under 1 GiB resident too. Measured (release, arm64 Mac), the costliest is a `.doc` of one
/// piece of 64 MiB of a control character, each written `\u000e` in JSON: 902 MiB; at 96 MiB, 1.35
/// GiB. A `.docx` of 770 000 empty items, 63 MiB, peaked at 286 MiB.
const FILE: u64 = 64 << 20;

/// Calibrated: each read's own stack, so `docx`'s nesting bound holds whatever stack a platform
/// gives its main thread (1 MiB on Windows x64 as MSVC links, where a debug build overflowed at 508).
/// Measured on arm64 macOS: 512 elements deep read on 512 KiB in release, and need 1 MiB in debug.
const STACK: usize = 8 << 20;

/// The tool's input: a Word file Claude was handed.
#[derive(Deserialize, schemars::JsonSchema)]
struct Read {
    /// The file's absolute path.
    path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
enum Unread {
    #[error("names no .docx or .doc file")]
    Unnamed,
    #[error("is no absolute path on this machine")]
    Elsewhere,
    #[error("is no regular file")]
    Irregular,
    #[error("does not read: its reader failed")]
    Failed,
    #[error("does not open: {0}")]
    Io(#[from] io::Error),
    #[error("has no thread to read it on: {0}")]
    Thread(io::Error),
    #[error("is larger than {FILE} bytes")]
    Large,
    #[error("is no Word document that reads: {0}")]
    Docx(#[from] docx::Unreadable),
    #[error("does not write as Markdown: {0}")]
    Unwritten(#[from] docx::Unwritten),
    #[error("is no Word 97–2003 document that reads: {0}")]
    Doc(#[from] doc::Unreadable),
}

/// The Word format a file's name says it holds.
enum Format {
    Docx,
    Doc,
}

impl Format {
    /// By its extension, either case: a package's `.docx`, a Word 97–2003 file's `.doc`.
    fn of(path: &Path) -> Result<Self, Unread> {
        let extension = path.extension().map(OsStr::to_ascii_lowercase);
        match extension.as_ref().and_then(|extension| extension.to_str()) {
            Some("docx") => Ok(Format::Docx),
            Some("doc") => Ok(Format::Doc),
            Some(_) | None => Err(Unread::Unnamed),
        }
    }
}

/// `path` where it is absolute and names a regular file on this machine: a pipe would keep the reader
/// waiting, and a Windows share's path (`\\server\share`) send this account's sign-in to the server it names.
fn local(path: &Path) -> Result<&Path, Unread> {
    let path = (Some(path).filter(|path| path.is_absolute())).ok_or(Unread::Elsewhere)?;
    match path.components().next() {
        Some(Component::RootDir) => {}
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
            Prefix::UNC(..)
            | Prefix::VerbatimUNC(..)
            | Prefix::DeviceNS(_)
            | Prefix::Verbatim(_) => {
                return Err(Unread::Elsewhere);
            }
        },
        Some(Component::CurDir | Component::ParentDir | Component::Normal(_)) | None => {
            return Err(Unread::Elsewhere);
        }
    }
    let seen = fs::metadata(path)?;
    seen.is_file().then_some(path).ok_or(Unread::Irregular)
}

/// A document's text, or that it holds none, as a client takes no empty block.
fn said(parts: Vec<String>) -> ContentBlock {
    let text = parts.join("\n\n");
    ContentBlock::text(match text.as_str() {
        "" => "The document holds no text.".to_owned(),
        _ => text,
    })
}

/// A package's parts as Markdown, each image labelled where it sits and following in order, or a Word 97 file's subdocuments.
fn contents(path: &Path) -> Result<Vec<ContentBlock>, Unread> {
    let format = Format::of(path)?;
    let mut bytes = Vec::new();
    File::open(local(path)?)?
        .take(FILE + 1)
        .read_to_end(&mut bytes)?;
    let bytes = Some(bytes)
        .filter(|bytes| bytes.len() as u64 <= FILE)
        .ok_or(Unread::Large)?;
    match format {
        Format::Docx => {
            let document = docx::read(&bytes, UNZIPPED)?;
            let rasters = document.rasters();
            let labels: Vec<String> = (1..=rasters.len())
                .map(|n| format!("[image {n}]"))
                .collect();
            let text = said(document.markdown(labels.clone(), MARKDOWN)?);
            let images = (labels.into_iter().zip(rasters)).flat_map(|(label, (format, bytes))| {
                let image = ContentBlock::image(STANDARD.encode(bytes), format.to_mime_type());
                [ContentBlock::text(label), image]
            });
            Ok([text].into_iter().chain(images).collect())
        }
        Format::Doc => Ok(vec![said(doc::read(&bytes)?)]),
    }
}

struct Reader;

#[tool_router]
impl Reader {
    #[tool(
        name = "read_word",
        description = "Read a Word document (.docx or .doc) at an absolute path: a .docx as Markdown, then each image it embeds; a .doc as plain text alone, its images left out and its tracked deletions still in it. In a .docx, [image] marks an image it cannot show; in its tables, [←] and [↑] mark a cell merged with the one to its left or above, and ^( ) and _( ) hold raised and lowered text.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn read(&self, Parameters(Read { path }): Parameters<Read>) -> CallToolResult {
        let read = thread::scope(|scope| {
            let reader = thread::Builder::new().stack_size(STACK);
            let reader = reader.spawn_scoped(scope, || contents(&path));
            // A read's panic, told on stderr, is that read's answer: the server goes on.
            (reader.map_err(Unread::Thread)?.join()).unwrap_or(Err(Unread::Failed))
        });
        match read {
            Ok(content) => CallToolResult::success(content),
            Err(why) => CallToolResult::error(vec![ContentBlock::text(format!(
                "{} {why}",
                path.display()
            ))]),
        }
    }
}

#[tool_handler(name = "word-read")]
impl ServerHandler for Reader {}

/// Why the server stopped short of its client's end.
#[derive(Debug, thiserror::Error)]
enum Stopped {
    #[error("MCP's handshake: {0}")]
    Handshake(Box<rmcp::service::ServerInitializeError>),
    #[error("its task: {0}")]
    Task(#[from] tokio::task::JoinError),
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Stopped> {
    let running =
        (Reader.serve(stdio()).await).map_err(|refused| Stopped::Handshake(Box::new(refused)))?;
    running.waiting().await?;
    Ok(())
}
