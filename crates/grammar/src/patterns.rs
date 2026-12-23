//! The grammar the check digits read: one base-36 symbol.

use crate::compile;
use regex::Regex;
use std::sync::LazyLock;

/// A base-36 symbol: an ASCII digit or letter of either case, as base 36 reads both alike.
pub static ALNUM: LazyLock<Regex> = LazyLock::new(|| compile(r"[0-9A-Za-z]"));
