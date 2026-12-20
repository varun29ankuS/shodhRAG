//! Screen context: text read from what is on the user's screen, locally.
//!
//! [`ocr`] reads text with its position from an image in memory; pasted
//! images use it, and reading a window falls back to it when the window's
//! accessibility tree carries too little text.

pub mod ocr;
