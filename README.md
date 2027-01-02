# visoftlabs plugins for Claude

A Claude plugin marketplace, `visoftlabs`. Each plugin ships what it runs as one zip on this
repository's releases, built reproducibly from the source here and pinned by its sha256 in the
marketplace, so installing it needs no runtime or package manager on your machine.

| Plugin      | What it does                                                                        |
| ----------- | ----------------------------------------------------------------------------------- |
| `word-read` | Reads Word documents (`.docx`, `.doc`): text as Markdown, then each embedded image. |

## Install

**Claude Desktop:** in its plugin settings, add a marketplace from the GitHub repository
`visoftlabs/claude-plugins`, then install `word-read`. Where an administrator manages Claude, they
can pin this marketplace instead, to a full commit SHA.

**Claude Code:**

```text
/plugin marketplace add visoftlabs/claude-plugins
/plugin install word-read@visoftlabs
```

Then hand Claude a `.docx` or `.doc` by its path; it calls `read_word`.

## word-read

A stdio MCP server with one tool, `read_word`, taking a file's absolute path:

- **`.docx`** (ECMA-376): the body, then headers, footers, footnotes, endnotes and comments, each
  as Markdown; tables as GFM tables (one nested in a cell as its cells' text), each column a merged
  cell goes on in marked `[←]` and each row `[↑]`, a text box after the paragraph it is anchored in, tracked deletions and field instructions left out. An equation is one
  line of text (`((1)/(2))`, `x_(i)^(2)`, `√(y)`, a cube root `√(3&y)`); a matrix, system, accent, bar, brace, box,
  phantom, strike or script before its base is the word `(equation)`. Raised and lowered text is written as an
  equation's scripts are (10⁶ as `10^(6)`, H₂O as `H_(2)O`). An inserted symbol of the Symbol or Wingdings
  font, a ticked box say, is Unicode's; one of Webdings, Wingdings 2 or 3, Zapf Dingbats, Monotype Sorts, MT Extra or
  Marlett, or typed as text from any font's private use, is `�`. Each raster image (PNG, JPEG, GIF, WebP) follows the text, labelled
  `[image n]` where it sits; any other image is `[image]`. The document's own `\`, `[` and `|`, each line's leading marker of a
  block (`#`, `>`, `- `, `1. ` and the rest, never the digits of `601-202-303`), and a `(` or `:` right after an image, are escaped
  (CommonMark §2.4), so none of its text reads as a label, mark, link, table or block.
- **`.doc`** (Word 97–2003, MS-DOC): each subdocument's text: body, footnotes, headers and footers,
  comments, endnotes and text boxes, cells apart by tabs, field instructions left out.

A document of no text says so. A file it can't read is the tool's error, which Claude reads and explains. It opens a
regular file on this machine alone: a relative path, a Windows share's (`\\server\share`), a pipe or a device is refused
unopened.

### Bounds

- Images other than PNG, JPEG, GIF and WebP (EMF, WMF, SVG, BMP, TIFF) are neither sent nor read, only marked; one
  the package links but does not hold, and any image of a `.doc`, is not marked either.
- The columns a table's row leaves out before or after its cells (`gridBefore`, `gridAfter`) are not marked.
- A file larger than 64 MiB is refused unread.
- A `.docx` is refused once what it inflates, each relationship's target counted by its resolved
  part name and each paragraph, table, row, cell and run it keeps by its size in memory (24 to
  48 bytes), passes 96 MiB, or once its elements nest deeper than 512: a zip bomb's and a stack's
  bounds. Measured on an arm64 Mac, a read peaks under 1 GiB resident within either size bound,
  and 2800 nested paragraphs fit a 2 MiB stack there and on x86_64 Linux; each read runs on its own
  8 MiB stack, not the main thread's, which Windows x64 sizes at 1 MiB. A paragraph, row or table
  holding nothing is left out as it ends.
- **Read as if it were not there, or plainly:** automatic numbers, a contract's clause numbers among
  them, which Word keeps apart from the text, are left out, and so is whether a legacy form's box
  (`FORMCHECKBOX`) is ticked or which entry its list (`FORMDROPDOWN`) shows, a chart's, SmartArt's or embedded
  file's (`altChunk`) text, and alternate content (ISO 29500-3, §7.6) that requires what is not
  read here and has no fallback; hidden text is read as any other, a character
  raised or lowered by its style alone, or in a `.doc`, as one on the line, a deleted matrix or accent as `(equation)`, and a `.doc`'s inserted symbol as `(`.
- A `.docx` with a part cut off within an element or before its first, an unbound prefix, or two relationships of
  one id is refused.
- A `.docx` part's name matches its zip item's whatever its ASCII letters' case and however its
  non-ASCII characters are escaped (ECMA-376 Part 2, §6.2.2.3, §7.3.5); a package in which two
  items' names match so is refused. A target the package lacks, or one an internal relationship gives a
  scheme or a host, is not read.
- A `.doc` older than Word 97, or encrypted, is refused: its FIB must be laid out as Word 97's,
  which no file Word 6 or 95 writes is in practice; one that is reads whatever its `nFib`, 0x00C0
  and 0x00C2 included.
- A `.doc`'s tracked deletions are read as text: they stand among its characters, marked only by
  formatting, which is not read.

## Layout

| Path                 | What it is                                                      |
| -------------------- | --------------------------------------------------------------- |
| `.claude-plugin/`    | The marketplace: each plugin's released zip, by URL and sha256. |
| `plugins/word-read/` | The plugin's manifest and `.mcp.json`, zipped beside its server. |
| `crates/word/`       | Word documents as text, `.docx` and `.doc`.                     |
| `crates/word-read/`  | The MCP server, and its workflow test over `tests/files/`.      |
| `Containerfile`      | `check`, the zip (`release`), test `files`.                     |

The zip's `server/` holds a universal macOS binary, `word-read`, and a Windows x64 one, `word-read.exe`; the
manifest names one command, `${CLAUDE_PLUGIN_ROOT}/server/word-read`, which each system resolves to
its own. Windows on ARM runs the x64 binary under emulation. Linux, where Claude
Desktop is in beta, would need a third command name and is not supported yet.

## Validation

`rust-toolchain.toml`, `Cargo.lock` and the Containerfile's digests and checksums pin every input
the binaries are built from; the tools fetched beside them (curl, xz) and the `files` stage's
LibreOffice come from Debian's archive as it stands. With Docker as below; Apple's `container` takes
the same commands with `,platform-split=false` added to each `--output`, without which it writes
under `<dest>/linux_arm64/` on an arm64 Mac, and into a `<dest>` that exists already writes
`<dest>/out.tar/` (both measured, `container` 1.7.1), and needs each build to ask for a builder
above its default 2 GiB, in which the emulated links thrash; `container build` sizes the builder
itself, recreating it when the size differs (measured: `--cpus 12 --memory 32g` on each build builds
the binaries in 5 minutes). Every build writes under `target/`, which the Rust template ignores:

```bash
docker build --file Containerfile --target check --tag check . && docker run --rm --network none check
# The zip, twice, no cache shared: the same bytes.
rm -rf target/plugin target/again
docker build --file Containerfile --target release --output type=local,dest=target/plugin .
docker build --no-cache --file Containerfile --target release --output type=local,dest=target/again .
cmp target/plugin/word-read.zip target/again/word-read.zip
# Each zip `marketplace.json` pins: published, of its sha256, attested (`gh` signed in).
.github/published.sh
# On macOS or Windows, the plugin test unpacks `target/plugin/word-read.zip` and runs its server.
cargo test --locked --package word-read
```

CI runs all but the last on GitHub's runners, on every push and pull request, keeps the zip as the
run's `plugin` artifact, and runs `cargo test --locked --package word-read` with it on macOS (arm64
and Intel) and Windows (x64 and ARM64), where the test unpacks it and launches its server by its
`.mcp.json`'s command. The `package` stage zips the plugin's files sorted, with one fixed time and
mode each and no extra fields, so the zip's bytes follow its files'. The `plugin` stage strips the
macOS binary as it links and leaves the Windows one unstamped (`-Brepro`), as their linker otherwise
hashes rustc's temporary object names into the Mach-O UUID and the link's time into the PE header.
The bytes still follow the builder's architecture (measured: two uncached builds on one arm64 Mac
gave the same bytes, but not those of GitHub's x86_64 runner), so the `plugin` stage runs on
`linux/amd64` wherever the build does, emulated elsewhere, and `convert` with it; measured: on an
arm64 Mac, under Apple's `container` and Rosetta, a build gave the binaries GitHub's runner built.

**What a passing run guarantees:** the crates format, lint and pass their workflow test, which
reads `tests/files/` through the built server over MCP; this source builds the same
zip twice on `linux/amd64`; on each of those four systems, that zip's server, unpacked with its modes,
passes the same workflow test; and the zip `marketplace.json` pins is published, of that sha256, and
attested as built by `release.yaml`. The pin and the source are apart: between releases the source is
ahead of what Claude installs. A release (`release.yaml`) runs `ci` on its tag's commit, attests
the zip those four systems ran and publishes it; the repository's immutable releases keep its tag and asset from
moving.

**Trusted:** the Rust toolchain, zig and cargo-zigbuild at their pinned versions, the crates in
`Cargo.lock`, LibreOffice as the writer of the test files, an oracle apart from `crates/word`, and a
builder's emulation of x86_64 where it has another architecture.
Three platform assumptions: Windows resolves a command with no extension by appending `.com`, then
`.exe` (as libuv's process spawning does), so the zip holding the build's two files alone leaves
`.exe` the one it finds, where the test's launcher, Rust's, appends `.exe` alone; Claude Code and
Claude Desktop keep a zip entry's Unix mode as they unpack it, which their documentation does not
state; and macOS runs the ad-hoc signed binary from the zip Claude downloads, which must carry no
quarantine for Gatekeeper to judge, also unstated. The last two are checked by hand on a release's
first install (Release).

**Holes:** the test files come from LibreOffice only, and CI does not rebuild them from
`document.fodt`; `marketplace.json`'s other fields and `plugin.json`'s other than `version` are read
by Claude alone, not by CI; one bound above has no test, a `.doc` older than Word 97 or encrypted; and the escapes leave emphasis, code spans, inline HTML and entity references
as the document wrote them, and a paragraph it indents four columns reads as code.

## Release

The source changes on `main` whenever it needs to; Claude installs what `marketplace.json` pins until
the last step below. So a pin names only what is published already.

1. Bump `version` in the plugin's `.claude-plugin/plugin.json` (Claude updates a plugin when its
   version changes), push, and see CI green.
2. Tag that commit `v<version>` and push the tag: `release.yaml` runs `ci` on it, then publishes the
   zip it tested.
3. Pin it: in `marketplace.json`, that tag's URL and the zip's sha256, which `gh release view
   v<version> --json assets --jq '.assets[].digest'` prints; push, and see CI green.
4. Install it once from the pinning commit in Claude Code on macOS and Claude Desktop on macOS and
   Windows (`xattr -l` and `ls -l` on the unpacked `server/word-read` on macOS), then move any
   pinned commit SHA there, stage first.

The test files change only with `tests/files/document.fodt`: rebuild them with the `files` target
(`--output type=local,dest=crates/word-read/tests/files`) and commit them.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE.txt) or [MIT license](LICENSE-MIT.txt)
at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this repository by you, as defined in the Apache-2.0 license, shall be dual licensed as
above, without any additional terms or conditions.
