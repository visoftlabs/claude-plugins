//! Word's grammars: OPC part names and relationships, Markdown's escapes, and [MS-DOC]'s fixed
//! layouts.

use regex::Regex;
use std::sync::LazyLock;

fn compile(pattern: &str) -> Regex {
    // PROOF: literals the workflow compiles.
    Regex::new(pattern).expect("a valid pattern")
}

/// `compile` over bytes, for a stream not yet known to be UTF-8.
fn compile_bytes(pattern: &str) -> regex::bytes::Regex {
    // PROOF: as `compile`.
    regex::bytes::Regex::new(pattern).expect("a valid pattern")
}

/// An OPC relationship's type (ECMA-376 Part 2, §6.5), transitional or strict: what it links.
pub(crate) static RELATIONSHIP: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"/relationships/(?<kind>officeDocument|header|footer|footnotes|endnotes|comments|image)\z",
    )
});
/// A part name less its leading slash, the root's empty: its folder and file, which name its
/// relationships part (Part 2, §6.5.2.3).
pub(crate) static PART: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\A(?<dir>(?:[^/]+/)*)(?<file>[^/]*)\z"));
/// A resolved target's path as a part name (Part 2, §6.2.2.2), less the leading slash: non-empty
/// segments, with no `\` and no escaped `/`, `\` or unreserved character, so `folded` writes each
/// part's equivalent names as one; `Url` resolved an escaped dot segment (`%2e`) as a dot, as Annex
/// A's preprocessing does.
pub(crate) static ITEM: LazyLock<Regex> = LazyLock::new(|| {
    let escaped = r"%(?:[01][0-9a-f]|2[0-9a-c]|3[a-f]|40|5[bde]|60|7[b-df]|[89a-f][0-9a-f])";
    let segment = format!(r"(?:[^/%\\]|{escaped})+");
    compile(&format!(r"(?i)\A/(?<item>{segment}(?:/{segment})*)\z"))
});
/// A run of escaped non-ASCII octets (RFC 3986 §2.1), which a part name holds unescaped (§7.3.5).
pub(crate) static NON_ASCII: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?:%[89a-fA-F][0-9a-fA-F])+"));

/// A character of private use, a symbol font's typed as text: nothing without its font.
pub(crate) static PRIVATE: LazyLock<Regex> = LazyLock::new(|| compile(r"\p{Private_Use}"));
/// A prefix of a `Requires` (Part 3, §7.6): names apart by XML's white space.
pub(crate) static PREFIX: LazyLock<Regex> = LazyLock::new(|| compile(r"[^ \t\r\n]+"));

/// What a document's text escapes wherever it stands (CommonMark §2.4), so none of it reads as
/// this Markdown's own: `\`, so each backslash written escapes; `[`, which opens a link or
/// a mark of the reader's own; `|`, which parts a GFM table's cells.
const INLINE: &str = r"[\\\[|]";
/// A CommonMark line ending (§2.1: `\n`, `\r` or both), with the white space around it.
const BREAK: &str = r"(?<break>\s*[\r\n]\s*)";
/// What a paragraph's text escapes: `INLINE`, and each line's leading marker of a block (§4, §5:
/// a heading, setext underline, thematic break, quote, list item, code fence or HTML block), a line
/// begun as `BREAK` ends one. A list's marker is one only before a space or the line's end (§5.2),
/// so a number a line opens with stays as written: `601-202-303`, `30-001`, `12.05.1985`, `+48`.
pub(crate) static FLOW: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r"(?mR){INLINE}|^(?<lead> {{0,3}})(?<marker>[#=*_>`~<]|[+-](?:[ \t-]|$))|^(?<number> {{0,3}}[0-9]{{1,9}})(?<delimiter>[.)](?:[ \t]|$))"
    ))
});
/// What right after an image's `[image n]` would make it a link (§6.3) or a link's definition (§4.7).
pub(crate) static AFTER_IMAGE: LazyLock<Regex> = LazyLock::new(|| compile(r"\A[(:]"));
/// What a GFM cell's text escapes, `INLINE`, and the line breaks it parts once its row holds it
/// on one line.
pub(crate) static CELL: LazyLock<Regex> = LazyLock::new(|| compile(&format!(r"{INLINE}|{BREAK}")));
/// What an image's text given for a GFM cell escapes: the pipes and line breaks that would end its
/// cell or row.
pub(crate) static LABEL: LazyLock<Regex> = LazyLock::new(|| compile(&format!(r"\||{BREAK}")));

/// [MS-DOC] §2.5.1: a Word 97 FIB's read fields at their fixed offsets, `fcClx`/`lcbClx` 34th,
/// whatever its `nFib`; it matches no file Word 6 or 95 writes in practice.
pub(crate) static FIB: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    compile_bytes(
        r"(?s-u)\A\xEC\xA5.{8}(?<flags>.{2}).{20}\x0E\x00.{28}\x16\x00.{12}(?<text>.{4})(?<footnotes>.{4})(?<headers>.{4}).{4}(?<comments>.{4})(?<endnotes>.{4})(?<boxes>.{4})(?<header_boxes>.{4}).{46}.{264}(?<clx_at>.{4})(?<clx_size>.{4})",
    )
});
/// §2.9.38: a Clx's `Prc`, which formatting fills; `cbGrpprl` bytes follow.
pub(crate) static CLX_PRC: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| compile_bytes(r"(?s-u)\A\x01(?<size>.{2})"));
/// §2.9.178: a Clx's `Pcdt`, whose `lcb` bytes are the `PlcPcd`.
pub(crate) static CLX_PCDT: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| compile_bytes(r"(?s-u)\A\x02(?<size>.{4})"));
