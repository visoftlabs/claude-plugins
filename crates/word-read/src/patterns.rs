//! `word-read`'s grammar: which Word format a file's name says it holds.

use grammar::compile;
use regex::Regex;
use std::sync::LazyLock;

/// A Word file's extension, either case: a Word 97–2003 file's `.doc`, a package's `.docx`.
pub(crate) static WORD: LazyLock<Regex> = LazyLock::new(|| compile(r"(?i)\.doc(?<package>x)?\z"));
