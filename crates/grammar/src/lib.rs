//! Typed grammars: a regex, a capture predicate, a printed form; `Matched<G>` is what `G` admits.

pub mod check;
pub mod patterns;

pub use regex::{Captures, Regex};
use serde::{Deserialize, Serialize, Serializer};
use std::{fmt, marker::PhantomData, str::FromStr, sync::Arc};

pub trait Grammar {
    const NAME: &str;
    /// A `Captures::expand` template.
    const PRINTED: &str = "$0";
    fn pattern() -> &'static Regex;
    fn holds(_: &Captures) -> bool {
        true
    }
}

/// A marker type naming one grammar, its pattern compiled on first use.
#[macro_export]
macro_rules! grammar {
    ($(#[$doc:meta])* $marker:ident, $name:literal, $pattern:literal
     $(, printed = $printed:literal)? $(, holds = $holds:path)?) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $marker {}

        impl $crate::Grammar for $marker {
            const NAME: &str = $name;
            $(const PRINTED: &str = $printed;)?
            fn pattern() -> &'static $crate::Regex {
                static PATTERN: ::std::sync::LazyLock<$crate::Regex> =
                    ::std::sync::LazyLock::new(|| $crate::compile($pattern));
                &PATTERN
            }
            $(fn holds(parts: &$crate::Captures) -> bool {
                $holds(parts)
            })?
        }
    };
}

pub fn compile(pattern: &str) -> Regex {
    // PROOF: literals the workflows compile.
    Regex::new(pattern).expect("a valid pattern")
}

/// `compile` over bytes, for a stream not yet known to be UTF-8.
pub fn compile_bytes(pattern: &str) -> regex::bytes::Regex {
    // PROOF: as `compile`.
    regex::bytes::Regex::new(pattern).expect("a valid pattern")
}

/// Never echoes the text: a form's may be a buyer's data.
#[derive(Debug, thiserror::Error)]
#[error("not {0}")]
pub struct Unmatched(&'static str);

/// A string `G` admits; shared, so a copy is a count.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String", bound = "G: Grammar")]
pub struct Matched<G> {
    text: Arc<str>,
    grammar: PhantomData<G>,
}

impl<G: Grammar> TryFrom<String> for Matched<G> {
    type Error = Unmatched;

    fn try_from(text: String) -> Result<Self, Unmatched> {
        (G::pattern().captures(&text))
            .filter(|parts| G::holds(parts))
            .ok_or(Unmatched(G::NAME))?;
        Ok(Matched {
            text: Arc::from(text),
            grammar: PhantomData,
        })
    }
}

impl<G: Grammar> FromStr for Matched<G> {
    type Err = Unmatched;

    fn from_str(text: &str) -> Result<Self, Unmatched> {
        Self::try_from(text.to_owned())
    }
}

impl<G> Matched<G> {
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

/// As it was written, so `Deserialize` reads it back.
impl<G> Serialize for Matched<G> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

/// Its printed form, `G::PRINTED` expanded over its captures.
impl<G: Grammar> fmt::Display for Matched<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // PROOF: `text` matched `G` when it was parsed, and is immutable since.
        let parts = G::pattern().captures(&self.text).expect("a match");
        let mut printed = String::new();
        parts.expand(G::PRINTED, &mut printed);
        f.write_str(&printed)
    }
}
