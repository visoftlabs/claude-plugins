//! `word-read` as a Claude client runs it: MCP over its stdio, one JSON-RPC message a line, reading
//! the files LibreOffice wrote from `files/document.fodt`.

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// `files/document.fodt`'s picture, which LibreOffice embeds unchanged.
const PICTURE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEElEQVR42mM4o6QERwzEcQDE4xEBiJHuEAAAAABJRU5ErkJggg==";

/// ECMA-376 Part 2, §6.2.2.2: a part name's segments hold no `/`, escaped (`%2F`) or not; this
/// package's one relationship names its document through two escaped ones.
const ESCAPED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word%2F%2Fdocument.xml"/></Relationships>"#;

/// `read_word`'s result for each path, read by one `program` after its handshake.
fn read(program: &Path, paths: &[PathBuf]) -> Vec<Value> {
    let mut server = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap()).lines();
    let mut send = |message: Value| writeln!(input, "{message}").unwrap();
    send(
        json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "claude-desktop", "version": "1" } } }),
    );
    let initialized: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    let results = (paths.iter().enumerate()).map(|(id, path)| {
        send(
            json!({ "jsonrpc": "2.0", "id": id + 1, "method": "tools/call",
            "params": { "name": "read_word", "arguments": { "path": path } } }),
        );
        let answer: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
        answer["result"].clone()
    });
    let results = results.collect();
    drop(input);
    assert!(server.wait().unwrap().success());
    results
}

#[test]
fn word_files_read_as_their_source_says() {
    reads_as_source_says(Path::new(env!("CARGO_BIN_EXE_word-read")));
}

/// The committed binary for this system, launched by the command `.mcp.json` names; Windows'
/// process creation appends `.exe` to it. Linux has no committed binary.
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn the_plugin_reads_them_too() {
    let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/word-read");
    let servers: Value =
        serde_json::from_slice(&std::fs::read(plugin.join(".mcp.json")).unwrap()).unwrap();
    let command = "${CLAUDE_PLUGIN_ROOT}/server/word-read";
    assert_eq!(servers["mcpServers"]["word-read"]["command"], command);
    reads_as_source_says(&plugin.join("server/word-read"));
}

fn reads_as_source_says(program: &Path) {
    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let dir = tempfile::tempdir().unwrap();
    let copy = |from: &str, to: &str| {
        let path = dir.path().join(to);
        std::fs::copy(files.join(from), &path).unwrap();
        path
    };
    let escaped = dir.path().join("escaped.docx");
    let mut package = zip::ZipWriter::new(std::fs::File::create(&escaped).unwrap());
    let stored = zip::write::SimpleFileOptions::default();
    package.start_file("_rels/.rels", stored).unwrap();
    package.write_all(ESCAPED.as_bytes()).unwrap();
    package.finish().unwrap();
    let [docx, upper, doc, unnamed, misnamed, escaped] = read(
        program,
        &[
            files.join("document.docx"),
            copy("document.docx", "Umowa najmu.DOCX"),
            files.join("document.doc"),
            copy("document.doc", "document.pdf"),
            copy("document.doc", "document.docx"),
            escaped,
        ],
    )
    .try_into()
    .unwrap();
    // The body, a text box after the paragraph it is anchored in, then the page's header.
    let text = [
        "Zażółć gęślą jaźń.",
        "Before  after.",
        "Boxed",
        "| Name | Value |\n| --- | --- |\n| Rent | 1200 |",
        "Picture: [image 1]",
        "The end.",
        "Nagłówek strony",
    ];
    assert_eq!(
        docx["content"],
        json!([
            { "type": "text", "text": text.join("\n\n") },
            { "type": "text", "text": "[image 1]" },
            { "type": "image", "data": PICTURE, "mimeType": "image/png" },
        ])
    );
    assert_eq!(docx["isError"], false);
    assert_eq!(upper, docx);
    // Word 97's subdocuments: the body, cells closed by marks, then the section's header and
    // footer stories (the empty ones a lone mark) and the text boxes' story.
    let text = [
        "Zażółć gęślą jaźń.\nBefore  after.\nName\tValue\t\tRent\t1200\t\tPicture: \nThe end.\n",
        "Nagłówek strony\n\n\n\n\n",
        "Boxed\n\n\n",
    ];
    assert_eq!(
        doc["content"],
        json!([{ "type": "text", "text": text.join("\n\n") }])
    );
    // A file it cannot read is the tool's error, which Claude reads, not the protocol's.
    for refused in [unnamed, misnamed, escaped] {
        assert_eq!(refused["isError"], true, "{refused}");
    }
}
