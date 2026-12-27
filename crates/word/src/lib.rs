//! Word documents as text: a `.docx` (ECMA-376) as Markdown with its raster images, a `.doc`
//! (MS-DOC) as each subdocument's text.
// Rationale: no organisation publishes a Rust reader of ECMA-376 or MS-DOC.

pub mod doc;
pub mod docx;
mod field;
mod patterns;
mod symbol;
