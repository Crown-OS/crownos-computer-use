//! Read-only observations. Callers supply a fresh permission-checked PNG for each frame.

mod ocr;
mod watch;

pub use ocr::{Error, Reading, Word, recognize};
pub use watch::{Change, watch};
