//! Symbol fonts' characters as Unicode's, a section of what `w:sym` names (ECMA-376 Part 1, §17.3.3.30).

/// What stands for a character no table here gives a meaning, so it is seen to be there.
pub(crate) const UNKNOWN: char = char::REPLACEMENT_CHARACTER;

/// Adobe's Symbol encoding from 0x20, sixteen a row (unicode.org, MAPPINGS/VENDORS/ADOBE/symbol.txt), its
/// private-use pieces as Unicode's (VENDORS/APPLE/SYMBOL.TXT).
const SYMBOL: [&str; 14] = [
    " !∀#∃%&∋()∗+,−./",
    "0123456789:;<=>?",
    "≅ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟ",
    "ΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_",
    "\u{FFFD}αβχδεφγηιϕκλμνο",
    "πθρστυϖωξψζ{|}∼\u{FFFD}",
    "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}",
    "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}",
    "€ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓",
    "°±″≥×∝∂•÷≠≡≈…⏐⎯↵",
    "ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉",
    "∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓",
    "◊〈®©™∑⎛⎜⎝⎡⎢⎣⎧⎨⎩⎪",
    "\u{FFFD}〉∫⌠⎮⌡⎞⎟⎠⎤⎥⎦⎫⎬⎭\u{FFFD}",
];

/// Wingdings from 0x20, sixteen a row, as Unicode 7.0 took it in (L2/11-052).
const WINGDINGS: [&str; 14] = [
    " 🖉✂✁👓🕭🕮🕯🕿✆🖂🖃📪📫📬📭",
    "🗀🗁🗎🗏🗐🗄⏳🖮🖰🖲🖳🖴🖫🖬✇✍",
    "🖎✌🖏👍👎☜☞☝🖗🖐☺😐☹💣🕱🏳",
    "🏱✈☼🌢❄🕆✞🕈✠✡☪☯🕉☸♈♉",
    "♊♋♌♍♎♏♐♑♒♓🙰🙵⚫🔾◼🞏",
    "🞐❑❒🞟⧫◆❖🞙⌧⮹⌘🏵🏶🙶🙷\u{FFFD}",
    "🄋➀➁➂➃➄➅➆➇➈➉🄌➊➋➌➍",
    "➎➏➐➑➒➓🙢🙠🙡🙣🙞🙜🙝🙟∙•",
    "⬝⭘🞆🞈🞊🞋🔿▪🞎🟁🟅★🟋🟏🟓🟑",
    "⯐⌖⯎⯏⯑✪✰🕐🕑🕒🕓🕔🕕🕖🕗🕘",
    "🕙🕚🕛⮰⮱⮲⮳⮴⮵⮶⮷🙪🙫🙕🙔🙗",
    "🙖🙐🙑🙒🙓⌫⌦⮘⮚⮙⮛⮈⮊⮉⮋🡨",
    "🡪🡩🡫🡬🡭🡯🡮🡸🡺🡹🡻🡼🡽🡿🡾⇦",
    "⇨⇧⇩⬄⇳⬁⬀⬃⬂🢬🢭🗶✓🗷🗹\u{FFFD}",
];

/// The character `code` names in `font`: Word writes a symbol font's own at 0xF000 on.
pub(crate) fn read(font: &str, code: u32) -> char {
    let read = match (font.to_ascii_lowercase().as_str(), code) {
        ("symbol", 0x20..=0xFF | 0xF020..=0xF0FF) => held(&SYMBOL, code & 0xFF),
        ("wingdings", 0x20..=0xFF | 0xF020..=0xF0FF) => held(&WINGDINGS, code & 0xFF),
        // Theirs have no table here, and another font's private use says nothing without the font.
        (
            "webdings" | "wingdings 2" | "wingdings 3" | "zapfdingbats" | "itc zapf dingbats"
            | "monotype sorts" | "mt extra" | "marlett",
            _,
        )
        | (_, 0xE000..=0xF8FF) => None,
        _ => char::from_u32(code).filter(|read| !read.is_control()),
    };
    read.unwrap_or(UNKNOWN)
}

fn held(table: &[&str; 14], code: u32) -> Option<char> {
    let place = code.checked_sub(0x20)? as usize;
    table[place / 16].chars().nth(place % 16)
}
