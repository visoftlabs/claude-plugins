# `check` runs every validation; `release` is the plugin as Claude installs it; `files` what the tests read.

FROM docker.io/library/rust:1.100.1-slim-trixie@sha256:996ea1f6b13cbc7c6af06cca5e109a178aadc9717bfcd58ca64240f9bbc15e7c AS rust

# The workspace alone: the binaries are a function of it.
FROM scratch AS sources
COPY rust-toolchain.toml Cargo.toml Cargo.lock /src/
COPY crates /src/crates

# Every check; its tests run via `run`, as the workflow runs them.
FROM rust AS check
WORKDIR /src
COPY --from=sources /src ./
RUN cargo fmt --all --check \
 && cargo clippy --release --locked --all-targets -- --deny warnings \
 && cargo test --release --locked --workspace --no-run
CMD ["cargo", "test", "--release", "--locked", "--workspace"]

# `word-read`: a universal macOS binary and a Windows `.exe` for one command; zig links both without their SDKs.
# Built on x86_64 wherever the build runs (emulated elsewhere): a link's bytes depend on its builder's architecture.
FROM --platform=linux/amd64 docker.io/library/rust:1.100.1-slim-trixie@sha256:996ea1f6b13cbc7c6af06cca5e109a178aadc9717bfcd58ca64240f9bbc15e7c AS plugin
ARG DEBIAN_FRONTEND=noninteractive
ARG ZIG=0.17.1
RUN apt-get update \
 && apt-get install --yes --no-install-recommends curl jq xz-utils zip \
 && rm --recursive --force /var/lib/apt/lists/* \
 && curl --fail --location --remote-name "https://ziglang.org/download/$ZIG/zig-x86_64-linux-$ZIG.tar.xz" \
 && echo "3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a  zig-x86_64-linux-$ZIG.tar.xz" | sha256sum --check --strict \
 && tar --extract --file "zig-x86_64-linux-$ZIG.tar.xz" --directory /opt \
 && ln --symbolic "/opt/zig-x86_64-linux-$ZIG/zig" /usr/local/bin/zig \
 && cargo install --locked cargo-zigbuild@0.25.0
# Links rebuilt bit for bit: a Mach-O's UUID hashes its symbol table, which names rustc's randomly
# named temporary objects until stripped, so it is stripped as it links; a PE stamps the link's time.
ENV CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="-C link-arg=-s" \
    CARGO_TARGET_X86_64_APPLE_DARWIN_RUSTFLAGS="-C link-arg=-s" \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C link-arg=-Wl,-Brepro"
WORKDIR /src
COPY --from=sources /src ./
RUN rustup target add aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-gnu \
 && cargo zigbuild --release --locked --package word-read --target universal2-apple-darwin \
 && cargo zigbuild --release --locked --package word-read --target x86_64-pc-windows-gnu \
 && install -D target/universal2-apple-darwin/release/word-read /server/word-read \
 && install -D target/x86_64-pc-windows-gnu/release/word-read.exe /server/word-read.exe

# The plugin as one zip, whose bytes are a function of its files alone: sorted, no directory or
# extra fields, each time zip's earliest (1980-01-01 UTC), so `marketplace.json`'s sha256 pins it.
FROM plugin AS package
WORKDIR /word-read
COPY --chmod=0644 plugins/word-read/.mcp.json ./
COPY --chmod=0644 plugins/word-read/.claude-plugin/plugin.json .claude-plugin/
RUN install -D --target-directory=server /server/word-read /server/word-read.exe \
 && find . -exec touch --no-dereference --date=@315532800 {} + \
 && zip -X -D /word-read.zip .claude-plugin/plugin.json .mcp.json server/word-read server/word-read.exe

# `--output type=local,dest=target/plugin` (README, Validation): the zip a release publishes.
FROM scratch AS release
COPY --from=package /word-read.zip /

# The reproducibility gate: `marketplace.json` pins this version's release and this zip's sha256.
FROM package AS pinned
COPY .claude-plugin/marketplace.json /
RUN jq --exit-status --arg version "$(jq --raw-output .version .claude-plugin/plugin.json)" \
      '.plugins[] | select(.name == "word-read").source.url | endswith("/v\($version)/word-read.zip")' /marketplace.json \
 && jq --raw-output '.plugins[] | select(.name == "word-read").source.sha256 + "  /word-read.zip"' /marketplace.json \
  | sha256sum --check --strict \
 || { sha256sum /word-read.zip; exit 1; }

# Word's and Word 97's files as LibreOffice writes them from one source, an oracle apart from `crates/word`.
# On x86_64 as `plugin`; whether LibreOffice's bytes follow the builder's architecture is unmeasured.
FROM --platform=linux/amd64 docker.io/library/debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS convert
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install --yes --no-install-recommends libreoffice-writer-nogui \
 && rm --recursive --force /var/lib/apt/lists/*
WORKDIR /files
COPY crates/word-read/tests/files/document.fodt ./
RUN soffice --headless --convert-to 'docx:MS Word 2007 XML' document.fodt \
 && soffice --headless --convert-to 'doc:MS Word 97' document.fodt

# `--output type=local,dest=crates/word-read/tests/files`, run once per source change and committed.
FROM scratch AS files
COPY --from=convert /files/document.docx /files/document.doc /
