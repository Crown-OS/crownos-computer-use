//! Read-only observations. Callers supply a fresh permission-checked PNG for each frame.

mod ocr;

pub use ocr::{Error, Reading, Word, recognize};
