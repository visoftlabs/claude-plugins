# visoftlabs plugins for Claude

A Claude plugin marketplace, `visoftlabs`. Each plugin ships what it runs, built reproducibly from
the source in this repository, so adding the marketplace installs everything: no runtime, package
manager or download on your machine.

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
  as Markdown; tables as GFM tables, a text box after the paragraph it is anchored in, tracked
  deletions and field instructions left out. Each raster image (PNG, JPEG, GIF, WebP) follows the
  text, labelled `[image n]` where it sits.
- **`.doc`** (Word 97–2003, MS-DOC): each subdocument's text: body, footnotes, headers and footers,
  comments, endnotes and text boxes, cells apart by tabs.

A file it can't read is the tool's error, which Claude reads and explains.

### Bounds

- EMF, WMF, SVG and other vector images have no raster decoder here, so they are neither sent nor
  read.
- A `.docx` inflating past 240 MiB, or nesting elements deeper than 512, is refused: a zip bomb's
  and a stack's bound.
- A `.doc` older than Word 97, or encrypted, is refused.

## Layout

| Path                 | What it is                                                      |
| -------------------- | --------------------------------------------------------------- |
| `.claude-plugin/`    | The marketplace: its plugins, by relative path.                 |
| `plugins/word-read/` | The plugin: its manifest, `.mcp.json` and `server/`'s binaries. |
| `crates/word/`       | Word documents as text, `.docx` and `.doc`.                     |
| `crates/word-read/`  | The MCP server, and its workflow test over `tests/files/`.      |
| `crates/grammar/`    | Typed regex grammars, and check digits these crates do not use. |
| `Containerfile`      | `check`, the binaries (`server`) and the test files (`files`).  |

`server/` holds a universal macOS binary, `word-read`, and a Windows x64 one, `word-read.exe`; the
manifest names one command, `${CLAUDE_PLUGIN_ROOT}/server/word-read`, which each system resolves to
its own. Windows on ARM runs the x64 binary under emulation. Linux, where Claude
Desktop is in beta, would need a third command name and is not supported yet.

## Validation

`rust-toolchain.toml`, `Cargo.lock` and the Containerfile's digests and checksums pin every input
the binaries are built from; the tools fetched beside them (curl, xz) and the `files` stage's
LibreOffice come from Debian's archive as it stands. With Docker (Apple's `container` writes a local output under `<dest>/out.tar/<platform>/` instead):

```bash
docker build --file Containerfile --target check --tag check . && docker run --rm check
# The reproducibility gate: rebuilt from source, `server/` holds the committed binaries alone.
rm -rf plugins/word-read/server
docker build --file Containerfile --target server --output type=local,dest=plugins/word-read/server .
git add --all && git diff --cached --exit-code --stat
```

CI runs both on GitHub's runners, on every push and pull request, and runs `cargo test --locked
--package word-read` on macOS (arm64 and Intel) and Windows (x64 and ARM64), where the test also
launches the committed binary by `.mcp.json`'s command. The `plugin` stage strips the
macOS binary as it links and leaves the Windows one unstamped (`-Brepro`), as their linker otherwise
hashes rustc's temporary object names into the Mach-O UUID and the link's time into the PE header;
measured: two uncached builds on one arm64 Mac give the same bytes, but not those of GitHub's x86_64
runner, so the bytes are a function of the source and the builder's architecture, and the committed ones
are that runner's: elsewhere than on x86_64 the gate above fails.

**What a passing run guarantees:** the crates format, lint and pass their workflow test, which
reads `tests/files/` through the built server over MCP; and the committed binaries are bit for bit
what this source builds on x86_64, and `server/` holds nothing else; on each of those four systems, the
committed binary passes the same workflow test.

**Trusted:** the Rust toolchain, zig and cargo-zigbuild at their pinned versions, the crates in
`Cargo.lock`, and LibreOffice as the writer of the test files, an oracle apart from `crates/word`.
Two platform assumptions: Windows resolves a command with no extension by appending `.com`, then
`.exe` (as libuv's process spawning does), so the gate keeping `server/` to the build's two files
leaves `.exe` the one it finds, where the test's launcher, Rust's, appends `.exe` alone; and macOS
runs the ad-hoc signed binary from a repository Claude clones, where the test's checkout carries no
quarantine for Gatekeeper to judge.

**Holes:** the test files come from LibreOffice only, and CI does not rebuild them from
`document.fodt`; `plugin.json`, `marketplace.json` and their `version` are read by Claude alone, not
by CI; and the four bounds above have no test.

## Release

1. Change the source; bump `version` in the plugin's `.claude-plugin/plugin.json` (Claude updates
   a plugin when its version changes).
2. Push it: CI's `reproducible` job fails on the new bytes and keeps them as the run's `server`
   artifact. Commit those as `server/`; the next run, green, has built them again.
3. Where a commit SHA is pinned, move the pin to that green commit.

The test files change only with `tests/files/document.fodt`: rebuild them with the `files` target
(`--output type=local,dest=crates/word-read/tests/files`) and commit them.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this repository by you, as defined in the Apache-2.0 license, shall be dual licensed as
above, without any additional terms or conditions.
