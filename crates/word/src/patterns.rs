//! Word's grammars: OPC part names and relationships, GFM cells, and [MS-DOC]'s fixed layouts.

use grammar::{compile, compile_bytes};
use regex::Regex;
use std::sync::LazyLock;

/// An OPC relationship's type (ECMA-376 Part 2, §9.3), transitional or strict: what it links.
pub(crate) static RELATIONSHIP: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"/relationships/(?<kind>officeDocument|header|footer|footnotes|endnotes|comments|image)\z",
    )
});
/// An absolute part name (Part 2, §9.1.1): its folder and file, which name its relationships part.
pub(crate) static PART: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\A/(?<dir>(?:[^/]+/)*)(?<file>[^/]*)\z"));
/// A part name (Part 2, §6.2.2.2: non-empty segments) as its zip item (Annex A): no leading slash.
pub(crate) static ITEM: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\A/(?<item>[^/]+(?:/[^/]+)*)\z"));
/// What parts a table cell's lines once a GFM row holds them on one.
pub(crate) static CELL_BREAK: LazyLock<Regex> = LazyLock::new(|| compile(r"\s*\n\s*"));
/// What a GFM cell escapes.
pub(crate) static CELL_PIPE: LazyLock<Regex> = LazyLock::new(|| compile(r"\|"));

/// [MS-DOC] §2.5.1: a Word 97 FIB's read fields at their fixed offsets, `fcClx`/`lcbClx` 34th.
pub(crate) static FIB: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    compile_bytes(
        r"(?s-u)\A\xEC\xA5(?<version>.{2}).{6}(?<flags>.{2}).{20}\x0E\x00.{28}\x16\x00.{12}(?<text>.{4})(?<footnotes>.{4})(?<headers>.{4}).{4}(?<comments>.{4})(?<endnotes>.{4})(?<boxes>.{4})(?<header_boxes>.{4}).{46}.{264}(?<clx_at>.{4})(?<clx_size>.{4})",
    )
});
/// §2.9.38: a Clx's `Prc`, which formatting fills; `cbGrpprl` bytes follow.
pub(crate) static CLX_PRC: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| compile_bytes(r"(?s-u)\A\x01(?<size>.{2})"));
/// §2.9.178: a Clx's `Pcdt`, whose `lcb` bytes are the `PlcPcd`.
pub(crate) static CLX_PCDT: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| compile_bytes(r"(?s-u)\A\x02(?<size>.{4})"));
/// §2.8.35: one of a `PlcPcd`'s character positions.
pub(crate) static POSITION: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| compile_bytes(r"(?s-u).{4}"));
/// §2.9.177: a `Pcd`, whose `fc` is the piece's `FcCompressed`.
pub(crate) static PIECE: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| compile_bytes(r"(?s-u).{2}(?<fc>.{4}).{2}"));
