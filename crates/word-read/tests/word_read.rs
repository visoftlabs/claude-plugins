//! `word-read` as a Claude client runs it: MCP over its stdio, one JSON-RPC message a line, reading
//! the files LibreOffice wrote from `files/document.fodt`.

use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

/// `files/document.fodt`'s picture, which LibreOffice embeds unchanged.
const PICTURE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEElEQVR42mM4o6QERwzEcQDE4xEBiJHuEAAAAABJRU5ErkJggg==";

/// Calibrated on an arm64 Mac: an answer's bound, well above the slowest here (2.6 s, `fields` in a
/// debug build), well below `fields` read in time quadratic in its fields (75 s, release).
const ANSWER: Duration = Duration::from_secs(30);

/// A generated package's main document.
const MAIN: &str = "word/document.xml";

/// A main document whose body is `content`.
fn body(content: &str) -> String {
    format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{content}</w:body></w:document>"#
    )
}

/// A main document of one paragraph, `content` in its one run.
fn paragraph(content: &str) -> String {
    body(&format!("<w:p><w:r>{content}</w:r></w:p>"))
}

/// A relationships part linking each `(kind, target)`, by ids `rId1` on.
fn relationships(links: &[(&str, &str)]) -> String {
    let links: String = (links.iter().enumerate())
        .map(|(at, (kind, target))| format!(r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#, at + 1))
        .collect();
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{links}</Relationships>"#
    )
}

/// A server spawned for one test, killed and reaped on every path out of it.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        // PROOF: `kill` of an exited child is `Ok`, and `wait` of a reaped one returns its status.
        (self.0.kill().and_then(|()| self.0.wait())).expect("the server reaped");
    }
}

/// Fields opened and separated, then characters shown through all of them.
const FIELDS: usize = 300_000;
const TABS: usize = 1_000_000;

/// `read_word`'s result for each path, read by one `program` after its handshake.
fn read(program: &Path, paths: &[PathBuf]) -> Vec<Value> {
    let mut server = Server(
        Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let input = server.0.stdin.take().unwrap();
    // Read apart, so each answer, and the output's end, is awaited within `ANSWER`.
    let (answered, answers) = mpsc::channel();
    let output = BufReader::new(server.0.stdout.take().unwrap());
    thread::spawn(move || {
        (output.lines()).try_for_each(|line| answered.send(Some(line.unwrap())))?;
        answered.send(None)
    });
    let answer = || -> Value {
        let line = answers.recv_timeout(ANSWER).unwrap().expect("an answer");
        serde_json::from_str(&line).unwrap()
    };
    // Its input ends with this block, and the server closes its output as it exits.
    let results = {
        let mut input = input;
        let mut send = |message: Value| writeln!(input, "{message}").unwrap();
        send(
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "claude-desktop", "version": "1" } } }),
        );
        let initialized = answer();
        assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
        send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        let results = (paths.iter().enumerate()).map(|(id, path)| {
            send(
                json!({ "jsonrpc": "2.0", "id": id + 1, "method": "tools/call",
            "params": { "name": "read_word", "arguments": { "path": path } } }),
            );
            answer()["result"].clone()
        });
        results.collect()
    };
    assert_eq!(answers.recv_timeout(ANSWER).unwrap(), None);
    assert!(server.0.wait().unwrap().success());
    results
}

#[test]
fn word_files_read_as_their_source_says() {
    reads_as_source_says(Path::new(env!("CARGO_BIN_EXE_word-read")));
}

/// The released plugin as Claude installs it: the `release` target's zip (README, Validation),
/// unpacked with its modes, its server launched by the command its `.mcp.json` names; Windows'
/// process creation appends `.exe` to it. Linux has no binary in it.
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn the_plugin_reads_them_too() {
    let zip = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/plugin/word-read.zip");
    let root = tempfile::tempdir().unwrap();
    zip::ZipArchive::new(File::open(zip).unwrap())
        .unwrap()
        .extract(root.path())
        .unwrap();
    let servers: Value =
        serde_json::from_slice(&std::fs::read(root.path().join(".mcp.json")).unwrap()).unwrap();
    let command = "${CLAUDE_PLUGIN_ROOT}/server/word-read";
    assert_eq!(servers["mcpServers"]["word-read"]["command"], command);
    reads_as_source_says(&root.path().join("server/word-read"));
}

fn reads_as_source_says(program: &Path) {
    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let dir = tempfile::tempdir().unwrap();
    let copy = |from: &str, to: &str| {
        let path = dir.path().join(to);
        std::fs::copy(files.join(from), &path).unwrap();
        path
    };
    // A package whose root relationship names its main document `target`, then `items`.
    let package = |name: &str, target: &str, items: &mut [(&str, &mut dyn Read)]| {
        let path = dir.path().join(name);
        let mut package = zip::ZipWriter::new(File::create(&path).unwrap());
        let deflated = zip::write::SimpleFileOptions::default();
        package.start_file("_rels/.rels", deflated).unwrap();
        write!(package, "{}", relationships(&[("officeDocument", target)])).unwrap();
        for (item, content) in items {
            package.start_file(*item, deflated).unwrap();
            io::copy(content, &mut package).unwrap();
        }
        package.finish().unwrap();
        path
    };
    // README's bound on a file, 64 MiB: a package of that size, stored, an item it never reads
    // padding it, is read; a byte more is refused unread.
    let sized = |name: &str, size: u64| {
        let padded = |padding: u64| {
            let path = dir.path().join(name);
            let mut package = zip::ZipWriter::new(File::create(&path).unwrap());
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            package.start_file("_rels/.rels", stored).unwrap();
            write!(package, "{}", relationships(&[("officeDocument", MAIN)])).unwrap();
            package.start_file(MAIN, stored).unwrap();
            write!(package, "{}", paragraph("<w:t>Sized</w:t>")).unwrap();
            package.start_file("padding", stored).unwrap();
            io::copy(&mut io::repeat(0).take(padding), &mut package).unwrap();
            package.finish().unwrap();
            path
        };
        let unpadded = std::fs::metadata(padded(0)).unwrap().len();
        padded(size - unpadded)
    };
    // VML's image of relationship `id`.
    let image = |id: &str| {
        format!(
            r#"<v:imagedata xmlns:v="urn:schemas-microsoft-com:vml" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:id="{id}"/>"#
        )
    };
    // One header and one image, each spelt by several valid targets; the header linked as a footer
    // too, and the main document as a header.
    let linked = paragraph(&format!(
        "<w:t>Body</w:t>{}{}",
        image("rId6"),
        image("rId7")
    ));
    let linked_links = relationships(&[
        ("header", "header%C5%BC.xml"),
        ("header", "../word/header%c5%bc.xml"),
        ("header", "/word/headerż.xml"),
        ("footer", "header%C5%BC.xml"),
        ("header", "dokument%c5%bc.xml"),
        ("image", "media/a.png"),
        ("image", "../word/media/a.png"),
    ]);
    let header = paragraph("<w:t>Header</w:t>");
    let picture = STANDARD.decode(PICTURE).unwrap();
    // ECMA-376 Part 2, §7.3.4: a folder whose part name holds an escaped `%`, kept escaped in its
    // zip item's name (Annex A: `/%2541.xml` stays itself), and an image whose non-ASCII name
    // its item's escapes.
    let percent = paragraph(&format!("<w:t>Percent</w:t>{}", image("rId1")));
    let percent_links = relationships(&[("image", "media/ż.png")]);
    // §6.2.2.3: a part name matches its item's whatever the ASCII letters' case.
    let cased = paragraph(&format!("<w:t>Cased</w:t>{}", image("rId2")));
    let cased_links = relationships(&[("header", "HEADER1.XML"), ("image", "Media/A.png")]);
    // §6.5.3.4: an internal target is a relative reference to a part, so one with a scheme or a
    // host names none, though its path names one; nor does one the package lacks.
    let hosted = paragraph("<w:t>Hosted</w:t>");
    let hosted_links = relationships(&[
        ("header", "//host/word/header1.xml"),
        ("footer", "http://host/word/header1.xml"),
        ("footnotes", "missing.xml"),
    ]);
    // A result's own field, instructing, keeps its result hidden too.
    let nested = paragraph(concat!(
        r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="begin"/><w:t>x</w:t>"#,
        r#"<w:fldChar w:fldCharType="separate"/><w:t>hidden</w:t><w:fldChar w:fldCharType="end"/>"#,
        r#"<w:fldChar w:fldCharType="separate"/><w:t>shown</w:t><w:fldChar w:fldCharType="end"/>"#,
    ));
    // Targets that each repeat their part's long folder once resolved, past the unzipped bound.
    let folder = "d".repeat(60_000);
    let (based_item, based_rels) = (
        format!("{folder}/document.xml"),
        format!("{folder}/_rels/document.xml.rels"),
    );
    let targets: Vec<String> = (0..2000).map(|at| format!("h{at}.xml")).collect();
    let based_links: Vec<(&str, &str)> =
        (targets.iter()).map(|at| ("image", at.as_str())).collect();
    let based_links = relationships(&based_links);
    // A table nested in a cell, which GFM cannot hold, and pipes in both; a carriage return, which
    // ends a line (CommonMark §2.1), in a cell; then a table of a row with no cells.
    let cell = |text: &str| format!("<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>");
    let tables = body(&format!(
        "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>a|b</w:t></w:r></w:p><w:tbl><w:tr>{}{}</w:tr></w:tbl></w:tc>{}</w:tr></w:tbl><w:tbl><w:tr/></w:tbl>",
        cell("c|d"),
        cell("e"),
        cell("f&#13;g"),
    ));
    // A header cell over two columns, one over two rows, and one of the older form; what a tracked
    // change says a cell was is no merge, and a table nested in a cell has no columns to keep.
    let merged = |properties: &str, text: &str| {
        format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
    };
    let spans = body(&format!(
        "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}{}<w:tc><w:tbl><w:tr>{}{}</w:tr></w:tbl></w:tc></w:tr><w:tr>{}{}{}</w:tr></w:tbl>",
        merged(r#"<w:gridSpan w:val="2"/>"#, "Rent"),
        cell("Due"),
        merged(r#"<w:vMerge w:val="restart"/>"#, "May"),
        merged(
            r#"<w:tcPrChange><w:tcPr><w:gridSpan w:val="3"/><w:vMerge/></w:tcPr></w:tcPrChange>"#,
            "1200",
        ),
        merged(r#"<w:gridSpan w:val="2"/>"#, "the"),
        cell("5th"),
        merged("<w:vMerge/>", ""),
        merged(r#"<w:hMerge w:val="restart"/>"#, "paid"),
        merged(r#"<w:hMerge w:val="continue"/>"#, ""),
    ));
    // A drawing no raster decoder reads, where it sits.
    let vector = paragraph(&format!("<w:t>Seal: </w:t>{}", image("rId1")));
    let vector_links = relationships(&[("image", "media/a.emf")]);
    // Text that would read as a label, a link, a table, a heading or a list, were it not escaped;
    // a number a line opens with is none, and stays whole for whoever reads it next.
    let markdown = body(concat!(
        r"<w:p><w:r><w:t>[image 1] [a](b) \| c</w:t></w:r></w:p>",
        "<w:p><w:r><w:t># Heading</w:t><w:br/><w:t>1. item</w:t><w:br/><w:t>601-202-303</w:t><w:br/><w:t>30-001 Kraków</w:t><w:br/><w:t>12.05.1985 r.</w:t><w:br/><w:t>- item</w:t><w:br/><w:t>| --- |</w:t></w:r></w:p>",
        r"<w:tbl><w:tr><w:tc><w:p><w:r><w:t>[image 1] [↑] \</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
    ));
    // Text right after an image that would make its label a link or a link's definition; then a line
    // a carriage return ends.
    let captioned = body(&format!(
        "<w:p><w:r>{0}<w:t>(https://a.test) pay</w:t></w:r></w:p><w:p><w:r>{0}<w:t>: Signed</w:t></w:r></w:p><w:p><w:r><w:t>a&#13;# b</w:t></w:r></w:p>",
        image("rId1"),
    ));
    let captioned_links = relationships(&[("image", "media/a.png")]);
    // A part cut off between its elements, and a relationships part cut off so.
    let cut = paragraph("<w:t>within 12 days</w:t>").replace("</w:body></w:document>", "");
    let cut_links = relationships(&[("header", "header1.xml")]).replace("</Relationships>", "");
    // Ticked and empty boxes, a Greek letter, a symbol of a font no table holds, one of a text font.
    let symbols = paragraph(concat!(
        r#"<w:sym w:font="Wingdings" w:char="F0FE"/><w:sym w:font="Wingdings" w:char="F0A8"/>"#,
        r#"<w:sym w:font="Symbol" w:char="F061"/><w:sym w:font="Webdings" w:char="F061"/>"#,
        r#"<w:sym w:font="ZapfDingbats" w:char="0034"/><w:sym w:font="Wingdings"/>"#,
        r#"<w:sym w:font="Wingdings 2" w:char="0052"/><w:sym w:font="Arial" w:char="2022"/>"#,
        // One typed as text, a tab to the margin, and a watermark's words.
        r#"<w:t>&#xF0FE; 12</w:t><w:ptab/><w:t>2026 </w:t>"#,
        r#"<w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml"><v:textpath string="DRAFT"/></v:shape></w:pict>"#,
    ));
    // Equations (Part 1, §22.1): a half, a power with an index, a root, a sum, a binomial in its
    // delimiters, an interval, a limit, and a matrix, which no line writes.
    let equations: String = [
        "<m:f><m:num>1</m:num><m:den>2</m:den></m:f>",
        "<m:sSubSup><m:e>x</m:e><m:sub>i</m:sub><m:sup>2</m:sup></m:sSubSup>",
        // A half after a number, and a fraction's square.
        "<m:e>2</m:e><m:f><m:num>1</m:num><m:den>2</m:den></m:f>",
        "<m:sSup><m:e><m:f><m:num>2</m:num><m:den>3</m:den></m:f></m:e><m:sup>2</m:sup></m:sSup>",
        "<m:rad><m:deg/><m:e>y</m:e></m:rad>",
        "<m:rad><m:deg>3</m:deg><m:e>y</m:e></m:rad>",
        // One not filled in, closed all the same, and a fraction deleted with its signs.
        "<m:rad><m:deg>3</m:deg><m:e/></m:rad><m:e>+1</m:e>",
        "<m:e>7</m:e><m:f><m:fPr><m:ctrlPr><w:del/></m:ctrlPr></m:fPr><m:num/><m:den/></m:f>",
        // Two of one paragraph.
        "<m:oMathPara><m:oMath><m:e>x=1</m:e></m:oMath><m:oMath><m:e>2y=3</m:e></m:oMath></m:oMathPara>",
        r#"<m:nary><m:naryPr><m:chr m:val="∑"/></m:naryPr><m:sub>i</m:sub><m:sup/><m:e>a</m:e></m:nary>"#,
        r#"<m:d><m:e><m:f><m:fPr><m:type m:val="noBar"/></m:fPr><m:num>n</m:num><m:den>k</m:den></m:f></m:e></m:d>"#,
        r#"<m:d><m:dPr><m:begChr m:val="["/><m:sepChr m:val=";"/></m:dPr><m:e>0</m:e><m:e>1</m:e></m:d>"#,
        "<m:func><m:fName><m:limLow><m:e>lim</m:e><m:lim>n</m:lim></m:limLow></m:fName><m:e>b</m:e></m:func>",
        "<m:m><m:mr><m:e>z</m:e></m:mr></m:m>",
        "<m:sPre><m:sub>6</m:sub><m:sup>14</m:sup><m:e>C</m:e></m:sPre>",
    ]
    .iter()
    .map(|equation| {
        let runs = Regex::new(r">([^<>]+)<").unwrap();
        let equation = runs.replace_all(equation, "><m:r><m:t>$1</m:t></m:r><");
        format!(
            r#"<w:p><m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">{equation}</m:oMath></w:p>"#
        )
    })
    .collect();
    let equations = body(&equations);
    // Part 3, §7.6: ink is not read here, so its fallback is; a shape is, so its choice is.
    let alternate = |namespace: &str, choice: &str, fallback: &str| {
        format!(
            r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:n="http://schemas.microsoft.com/office/word/2010/{namespace}"><mc:Choice Requires="n">{choice}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent>"#
        )
    };
    let alternates = paragraph(&format!(
        "{}{}",
        alternate("wordprocessingInk", "<n:ink/>", "<w:t>Inked</w:t>"),
        alternate(
            "wordprocessingShape",
            "<w:t> shaped</w:t>",
            "<w:t>unread</w:t>"
        ),
    ));
    // Parts that hide their text: a prefix bound to nothing, no element at all, two targets of one id, and a
    // choice that names nothing it requires (Part 3, §7.6).
    let hidden = |name: &str, main: String, links: String| {
        package(
            name,
            MAIN,
            &mut [
                (MAIN, &mut main.as_bytes()),
                ("word/_rels/document.xml.rels", &mut links.as_bytes()),
                ("word/header1.xml", &mut header.as_bytes()),
                ("word/header2.xml", &mut header.as_bytes()),
            ],
        )
    };
    let whole = paragraph("<w:t>Hidden</w:t>");
    let unbound = whole.replace("xmlns:w=", "xmlns:u=");
    let shared = relationships(&[("header", "header1.xml"), ("header", "header2.xml")]);
    let shared = shared.replace("rId2", "rId1");
    let free = alternate("wordprocessingInk", "<w:t>A</w:t>", "<w:t>B</w:t>");
    let free = paragraph(&free.replace(r#" Requires="n""#, ""));
    let hiding = [
        hidden("unbound.docx", unbound, relationships(&[])),
        hidden("nothing.docx", String::new(), relationships(&[])),
        hidden("unlinked.docx", whole.clone(), String::new()),
        hidden("shared.docx", whole, shared),
        hidden("free.docx", free, relationships(&[])),
    ];
    let [unbound, nothing, unlinked, shared, free] = hiding;
    // Two items of one name, which no writer here makes: the second renamed in the package's bytes.
    let doubled = || {
        let twin = "word/document.xmk";
        let path = package(
            "doubled.docx",
            MAIN,
            &mut [
                (MAIN, &mut paragraph("<w:t>First</w:t>").as_bytes()),
                (twin, &mut paragraph("<w:t>Second</w:t>").as_bytes()),
            ],
        );
        let bytes = std::fs::read(&path).unwrap();
        let renamed = regex::bytes::Regex::new(twin).unwrap();
        std::fs::write(&path, renamed.replace_all(&bytes, MAIN.as_bytes())).unwrap();
        path
    };
    // Its body's first letters as Word's column break and two footnote separators.
    let marked = || {
        let bytes = std::fs::read(files.join("document.doc")).unwrap();
        let wide = regex::bytes::Regex::new(r"(?-u)B\x00e\x00f\x00").unwrap();
        let path = dir.path().join("marked.doc");
        let marks = b"\x0E\x00\x03\x00\x04\x00".as_slice();
        std::fs::write(&path, wide.replace_all(&bytes, marks)).unwrap();
        path
    };
    let escaped = paragraph("<w:t>Escaped</w:t>");
    // README's bound on nesting: 512 elements deep read, 513 refused.
    let nest = |paragraphs: usize| {
        body(&format!(
            "{}<w:r><w:t>Deep</w:t></w:r>{}",
            "<w:p>".repeat(paragraphs),
            "</w:p>".repeat(paragraphs)
        ))
    };
    let (deepest, deep) = (nest(512 - 4), nest(513 - 4));
    // README's bound on inflation, 96 MiB: the root's relationships, its target's resolved name and
    // a main document holding no element, padded to it, are read; a byte more is refused.
    let root = relationships(&[("officeDocument", MAIN)]);
    let empty = body("");
    let padding = (96 << 20) - root.len() - format!("/{MAIN}").len() - empty.len();
    let padded = |spaces: usize| empty.clone() + &" ".repeat(spaces);
    let (bounded, inflated) = (padded(padding), padded(padding + 1));
    let field = r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="separate"/>"#;
    let fields = paragraph(&(field.repeat(FIELDS) + &"<w:tab/>".repeat(TABS)));
    let [
        docx,
        upper,
        doc,
        unnamed,
        misnamed,
        escaped,
        full,
        oversized,
        bounded,
        inflated,
        deepest,
        deep,
        fields,
        linked,
        percent,
        cased,
        equivalent,
        hosted,
        nested,
        tables,
        spans,
        vector,
        markdown,
        backslash,
        unreserved,
        based,
        captioned,
        cut,
        uncut,
        symbols,
        equations,
        alternates,
        doubled,
        marked,
        unbound,
        nothing,
        unlinked,
        shared,
        free,
    ] = read(
        program,
        &[
            files.join("document.docx"),
            copy("document.docx", "Umowa najmu.DOCX"),
            files.join("document.doc"),
            copy("document.doc", "document.pdf"),
            copy("document.doc", "document.docx"),
            // ECMA-376 Part 2, §6.2.2.2 [M1.7]: no segment escapes `/`, though decoded it names one.
            package(
                "escaped.docx",
                "word%2Fdocument.xml",
                &mut [(MAIN, &mut escaped.as_bytes())],
            ),
            sized("largest.docx", 64 << 20),
            sized("large.docx", (64 << 20) + 1),
            package("bounded.docx", MAIN, &mut [(MAIN, &mut bounded.as_bytes())]),
            package(
                "inflated.docx",
                MAIN,
                &mut [(MAIN, &mut inflated.as_bytes())],
            ),
            package("deepest.docx", MAIN, &mut [(MAIN, &mut deepest.as_bytes())]),
            package("deep.docx", MAIN, &mut [(MAIN, &mut deep.as_bytes())]),
            package("fields.docx", MAIN, &mut [(MAIN, &mut fields.as_bytes())]),
            // A main document whose name an escaped `ż` spells.
            package(
                "linked.docx",
                "word/dokument%C5%BC.xml",
                &mut [
                    ("word/dokumentż.xml", &mut linked.as_bytes()),
                    (
                        "word/_rels/dokumentż.xml.rels",
                        &mut linked_links.as_bytes(),
                    ),
                    ("word/headerż.xml", &mut header.as_bytes()),
                    ("word/media/a.png", &mut picture.as_slice()),
                ],
            ),
            package(
                "percent.docx",
                "word%2531/document.xml",
                &mut [
                    ("word%2531/document.xml", &mut percent.as_bytes()),
                    (
                        "word%2531/_rels/document.xml.rels",
                        &mut percent_links.as_bytes(),
                    ),
                    ("word%2531/media/%C5%BC.png", &mut picture.as_slice()),
                    // §7.2.5.5: `%31` escapes an unreserved `1`, so this item names no part.
                    ("word%31/document.xml", &mut escaped.as_bytes()),
                ],
            ),
            package(
                "cased.docx",
                "WORD/Document.XML",
                &mut [
                    (MAIN, &mut cased.as_bytes()),
                    ("word/_rels/document.xml.rels", &mut cased_links.as_bytes()),
                    ("word/header1.xml", &mut header.as_bytes()),
                    ("word/media/a.png", &mut picture.as_slice()),
                ],
            ),
            // §6.2.2.3: no two parts' names are equivalent.
            package(
                "equivalent.docx",
                MAIN,
                &mut [
                    (MAIN, &mut escaped.as_bytes()),
                    ("Word/Document.xml", &mut escaped.as_bytes()),
                ],
            ),
            package(
                "hosted.docx",
                MAIN,
                &mut [
                    (MAIN, &mut hosted.as_bytes()),
                    ("word/_rels/document.xml.rels", &mut hosted_links.as_bytes()),
                    ("word/header1.xml", &mut header.as_bytes()),
                ],
            ),
            package("nested.docx", MAIN, &mut [(MAIN, &mut nested.as_bytes())]),
            package("tables.docx", MAIN, &mut [(MAIN, &mut tables.as_bytes())]),
            package("spans.docx", MAIN, &mut [(MAIN, &mut spans.as_bytes())]),
            package(
                "vector.docx",
                MAIN,
                &mut [
                    (MAIN, &mut vector.as_bytes()),
                    ("word/_rels/document.xml.rels", &mut vector_links.as_bytes()),
                    ("word/media/a.emf", &mut b"\x01\0\0\0 EMF".as_slice()),
                ],
            ),
            package(
                "markdown.docx",
                MAIN,
                &mut [(MAIN, &mut markdown.as_bytes())],
            ),
            // §6.2.2.2 [M1.7, M1.8]: no `\`, escaped or not, and no unreserved character escaped.
            package(
                "backslash.docx",
                "word\\document.xml",
                &mut [("word\\document.xml", &mut escaped.as_bytes())],
            ),
            package(
                "unreserved.docx",
                "word/document%2Exml",
                &mut [(MAIN, &mut escaped.as_bytes())],
            ),
            package(
                "based.docx",
                &based_item,
                &mut [
                    (&based_item, &mut escaped.as_bytes()),
                    (&based_rels, &mut based_links.as_bytes()),
                ],
            ),
            package(
                "captioned.docx",
                MAIN,
                &mut [
                    (MAIN, &mut captioned.as_bytes()),
                    (
                        "word/_rels/document.xml.rels",
                        &mut captioned_links.as_bytes(),
                    ),
                    ("word/media/a.png", &mut picture.as_slice()),
                ],
            ),
            package("cut.docx", MAIN, &mut [(MAIN, &mut cut.as_bytes())]),
            package(
                "uncut.docx",
                MAIN,
                &mut [
                    (MAIN, &mut escaped.as_bytes()),
                    ("word/_rels/document.xml.rels", &mut cut_links.as_bytes()),
                ],
            ),
            package("symbols.docx", MAIN, &mut [(MAIN, &mut symbols.as_bytes())]),
            package(
                "equations.docx",
                MAIN,
                &mut [(MAIN, &mut equations.as_bytes())],
            ),
            package(
                "alternates.docx",
                MAIN,
                &mut [(MAIN, &mut alternates.as_bytes())],
            ),
            doubled(),
            marked(),
            unbound,
            nothing,
            unlinked,
            shared,
            free,
        ],
    )
    .try_into()
    .unwrap();
    // The body, a text box after the paragraph it is anchored in, a deletion left out; then the
    // page's header, its number a field's result, the footer, the footnote, the endnote and the comment.
    let text = [
        "Zażółć gęślą jaźń.",
        "Before  after.",
        "Boxed",
        "| Name | Value |\n| --- | --- |\n| Rent | 1200 |",
        "Picture: [image 1]",
        "Noted, commented, kept.",
        "The end.",
        "Nagłówek strony 1",
        "Stopka strony",
        "\tA footnote.",
        "\tAn endnote.",
        "A comment.",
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
    // Word 97's subdocuments: the body, cells closed by marks, a deletion kept (README, Bounds);
    // the footnotes, the section's header and footer stories (the empty ones a lone mark), the
    // comments, the endnotes and the text boxes' story.
    let text = [
        "Zażółć gęślą jaźń.\nBefore  after.\nName\tValue\t\tRent\t1200\t\tPicture: \nNoted, commented, keptgone.\nThe end.\n",
        "\tA footnote.\n\n",
        "Nagłówek strony 1\n\nStopka strony\n\n\n\n\n\n\n",
        "A comment.\n\n",
        "\tAn endnote.\n\n",
        "Boxed\n\n\n",
    ];
    assert_eq!(
        doc["content"],
        json!([{ "type": "text", "text": text.join("\n\n") }])
    );
    assert_eq!(
        fields["content"],
        json!([{ "type": "text", "text": "\t".repeat(TABS) }])
    );
    // Each part and image read once, however its target spells it.
    let pictured = |text: &str| {
        json!([
            { "type": "text", "text": text },
            { "type": "text", "text": "[image 1]" },
            { "type": "image", "data": PICTURE, "mimeType": "image/png" },
        ])
    };
    assert_eq!(
        linked["content"],
        pictured("Body[image 1][image 1]\n\nHeader")
    );
    assert_eq!(percent["content"], pictured("Percent[image 1]"));
    assert_eq!(cased["content"], pictured("Cased[image 1]\n\nHeader"));
    let text = |text: &str| json!([{ "type": "text", "text": text }]);
    assert_eq!(hosted["content"], text("Hosted"));
    assert_eq!(deepest["content"], text("Deep"));
    assert_eq!(bounded["content"], text(""));
    assert_eq!(full["content"], text("Sized"));
    assert_eq!(
        nested["content"],
        json!([{ "type": "text", "text": "shown" }])
    );
    assert_eq!(
        tables["content"],
        text("| a\\|b c\\|d e | f g |\n| --- | --- |")
    );
    assert_eq!(
        spans["content"],
        text(
            "| Rent | [←] | Due |\n| --- | --- | --- |\n| May | 1200 | the 5th |\n| [↑] | paid | [←] |"
        )
    );
    assert_eq!(vector["content"], text("Seal: [image]"));
    let markdown_text = [
        r"\[image 1] \[a](b) \\\| c",
        "\\# Heading\n1\\. item\n601-202-303\n30-001 Kraków\n12.05.1985 r.\n\\- item\n\\| --- \\|",
        "| \\[image 1] \\[↑] \\\\ |\n| --- |",
    ];
    assert_eq!(markdown["content"], text(&markdown_text.join("\n\n")));
    assert_eq!(
        captioned["content"],
        pictured("[image 1]\\(https://a.test) pay\n\n[image 1]\\: Signed\n\na\r\\# b")
    );
    assert_eq!(
        symbols["content"],
        text("🗹🞎α\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}•\u{FFFD} 12\t2026 DRAFT")
    );
    let equations_text = [
        " ((1)/(2))",
        "x_(i)^(2)",
        "2 ((1)/(2))",
        " ((2)/(3))^(2)",
        "√(y)",
        "√(3&y)",
        "√(3&)+1",
        "7",
        "x=1\n2y=3",
        "∑_(i)a",
        "( ((n) over (k)))",
        r"\[0;1)",
        "lim_(n)(b)",
        "(equation)",
        "(equation)",
    ];
    assert_eq!(equations["content"], text(&equations_text.join("\n\n")));
    assert_eq!(alternates["content"], text("Inked shaped"));
    let marked = marked["content"][0]["text"].as_str().unwrap();
    assert!(
        marked.starts_with("Zażółć gęślą jaźń.\n\nore  after.\n"),
        "{marked}"
    );
    // A file it cannot read is the tool's error, which Claude reads, not the protocol's.
    let refused = [
        &unnamed,
        &misnamed,
        &escaped,
        &oversized,
        &inflated,
        &deep,
        &equivalent,
        &backslash,
        &unreserved,
        &based,
        &cut,
        &uncut,
        &doubled,
        &unbound,
        &nothing,
        &unlinked,
        &shared,
        &free,
    ];
    for refused in refused {
        assert_eq!(refused["isError"], true, "{refused}");
    }
    let said = |refused: &Value| refused["content"][0]["text"].as_str().unwrap().to_owned();
    let large = " is no Word document that reads: it unzips to more than ";
    assert!(said(&inflated).contains(large));
    assert!(said(&based).contains(large));
    assert!(
        said(&deep).contains(" is no Word document that reads: its elements nest deeper than ")
    );
    assert!(said(&oversized).contains(" is larger than 67108864 bytes"));
    for doubled in [&equivalent, &doubled] {
        assert!(said(doubled).contains(" is no Word document that reads: two of its items "));
    }
    for cut in [&cut, &uncut] {
        assert!(said(cut).contains(" is no Word document that reads: a part ends within "));
    }
}
