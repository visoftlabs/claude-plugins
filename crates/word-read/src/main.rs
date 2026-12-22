//! A reader of the Word files Claude's own `Read` refuses: a stdio MCP server, `.docx` as Markdown and images, `.doc` as text.

mod patterns;

use base64ct::{Base64, Encoding};
use patterns::WORD;
use rmcp::{
    ServiceExt,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_router,
    transport::stdio,
};
use serde::Deserialize;
use std::{
    io,
    path::{Path, PathBuf},
};
use word::{doc, docx};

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
    #[error("does not open: {0}")]
    Io(#[from] io::Error),
    #[error("is no Word document that reads: {0}")]
    Docx(#[from] docx::Unreadable),
    #[error("is no Word 97–2003 document that reads: {0}")]
    Doc(#[from] doc::Unreadable),
}

/// The Word format a file's name says it holds.
enum Format {
    Docx,
    Doc,
}

impl Format {
    fn of(path: &Path) -> Result<Self, Unread> {
        let named = WORD.captures(path.to_str().ok_or(Unread::Unnamed)?);
        match named.ok_or(Unread::Unnamed)?.name("package") {
            Some(_) => Ok(Format::Docx),
            None => Ok(Format::Doc),
        }
    }
}

/// A package's parts as Markdown, each image labelled where it sits and following in order, or a Word 97 file's subdocuments.
fn contents(path: &Path) -> Result<Vec<ContentBlock>, Unread> {
    let format = Format::of(path)?;
    let bytes = std::fs::read(path)?;
    match format {
        Format::Docx => {
            let document = docx::read(&bytes)?;
            let rasters = document.rasters();
            let labels: Vec<String> = (1..=rasters.len())
                .map(|n| format!("[image {n}]"))
                .collect();
            let text = ContentBlock::text(document.markdown(&labels).join("\n\n"));
            let images = (labels.into_iter().zip(rasters)).flat_map(|(label, (format, bytes))| {
                let image =
                    ContentBlock::image(Base64::encode_string(bytes), format.to_mime_type());
                [ContentBlock::text(label), image]
            });
            Ok([text].into_iter().chain(images).collect())
        }
        Format::Doc => Ok(vec![ContentBlock::text(doc::read(&bytes)?.join("\n\n"))]),
    }
}

struct Reader;

#[tool_router(server_handler)]
impl Reader {
    #[tool(
        name = "read_word",
        description = "Read a Word document (.docx or .doc) at an absolute path: its text as Markdown, then each image it embeds."
    )]
    fn read(&self, Parameters(Read { path }): Parameters<Read>) -> CallToolResult {
        match contents(&path) {
            Ok(content) => CallToolResult::success(content),
            Err(why) => CallToolResult::error(vec![ContentBlock::text(format!(
                "{} {why}",
                path.display()
            ))]),
        }
    }
}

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
    match Reader.serve(stdio()).await {
        Ok(running) => {
            running.waiting().await?;
            Ok(())
        }
        Err(refused) => Err(Stopped::Handshake(Box::new(refused))),
    }
}
