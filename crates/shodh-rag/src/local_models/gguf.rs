//! What a GGUF file says about itself, read from its header without loading it:
//! enough to tell a chat model that can call tools from any other file.
//!
//! Format: <https://github.com/ggml-org/ggml/blob/master/docs/gguf.md>. The file
//! is the person's own and is not trusted: every length is checked, and only
//! the few values used are kept.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// Why a file cannot be used as a model.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GgufError {
    #[error("The file can't be read: {0}")]
    Unreadable(String),
    #[error("This isn't a GGUF model file")]
    NotGguf,
    #[error("The file is damaged or incomplete")]
    Damaged,
    #[error("This file isn't a chat model")]
    NotChat,
    #[error("This model can't use tools, so it can't search your library")]
    NoTools,
    #[error("Pick the first part of this model (the file ending in 00001-of-{0:05})")]
    LaterPart(u64),
}

/// A chat model that can call tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatModel {
    /// The name the file gives itself, if any.
    pub name: Option<String>,
}

const MAX_ENTRIES: u64 = 100_000;
const MAX_KEY: u64 = 64 * 1024;
/// The longest text kept (chat templates are tens of kilobytes).
const MAX_TEXT: u64 = 4 * 1024 * 1024;
const MAX_NAME_CHARS: usize = 60;

const STRING: u32 = 8;
const ARRAY: u32 = 9;

/// The bytes one value of a fixed-size type takes.
fn fixed_size(kind: u32) -> Option<u64> {
    match kind {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

struct Header<R> {
    input: R,
}

impl<R: Read + Seek> Header<R> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], GgufError> {
        let mut buffer = [0u8; N];
        self.input
            .read_exact(&mut buffer)
            .map_err(|_| GgufError::Damaged)?;
        Ok(buffer)
    }

    fn u32(&mut self) -> Result<u32, GgufError> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, GgufError> {
        self.bytes().map(u64::from_le_bytes)
    }

    fn text(&mut self, limit: u64) -> Result<String, GgufError> {
        let length = self.u64()?;
        if length > limit {
            return Err(GgufError::Damaged);
        }
        let mut bytes = Vec::new();
        let read = (&mut self.input)
            .take(length)
            .read_to_end(&mut bytes)
            .map_err(|_| GgufError::Damaged)?;
        if read as u64 != length {
            return Err(GgufError::Damaged);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn skip(&mut self, length: u64) -> Result<(), GgufError> {
        let offset = i64::try_from(length).map_err(|_| GgufError::Damaged)?;
        self.input
            .seek(SeekFrom::Current(offset))
            .map(|_| ())
            .map_err(|_| GgufError::Damaged)
    }

    fn skip_value(&mut self, kind: u32) -> Result<(), GgufError> {
        if let Some(size) = fixed_size(kind) {
            return self.skip(size);
        }
        match kind {
            STRING => {
                let length = self.u64()?;
                self.skip(length)
            }
            ARRAY => {
                let item = self.u32()?;
                let count = self.u64()?;
                if let Some(size) = fixed_size(item) {
                    return self.skip(count.checked_mul(size).ok_or(GgufError::Damaged)?);
                }
                if item != STRING {
                    return Err(GgufError::Damaged);
                }
                // Ends at the end of the file at the latest: each item's length
                // must be read.
                for _ in 0..count {
                    let length = self.u64()?;
                    self.skip(length)?;
                }
                Ok(())
            }
            _ => Err(GgufError::Damaged),
        }
    }
}

/// Check that the file at `path` is a chat model that can call tools.
pub fn read_chat_model(path: &Path) -> Result<ChatModel, GgufError> {
    let file = std::fs::File::open(path).map_err(|e| GgufError::Unreadable(e.to_string()))?;
    parse(BufReader::with_capacity(1 << 16, file))
}

fn parse(input: impl Read + Seek) -> Result<ChatModel, GgufError> {
    let mut header = Header { input };
    let magic: [u8; 4] = header.bytes().map_err(|_| GgufError::NotGguf)?;
    if &magic != b"GGUF" {
        return Err(GgufError::NotGguf);
    }
    // Version 1 had 32-bit lengths and is no longer read by llama.cpp.
    if !(2..=3).contains(&header.u32()?) {
        return Err(GgufError::Damaged);
    }
    let _tensors = header.u64()?;
    let entries = header.u64()?;
    if entries > MAX_ENTRIES {
        return Err(GgufError::Damaged);
    }

    let mut name = None;
    let mut architecture = None;
    let mut templates: Vec<String> = Vec::new();
    let mut part = 0u16;
    let mut parts = 1u16;
    for _ in 0..entries {
        let key = header.text(MAX_KEY)?;
        let kind = header.u32()?;
        match (key.as_str(), kind) {
            ("general.name", STRING) => name = Some(header.text(MAX_TEXT)?),
            ("general.architecture", STRING) => architecture = Some(header.text(MAX_TEXT)?),
            ("split.no", 2) => part = u16::from_le_bytes(header.bytes()?),
            ("split.count", 2) => parts = u16::from_le_bytes(header.bytes()?),
            (key, STRING) if key.starts_with("tokenizer.chat_template") => {
                templates.push(header.text(MAX_TEXT)?);
            }
            _ => header.skip_value(kind)?,
        }
    }
    if part > 0 {
        return Err(GgufError::LaterPart(u64::from(parts)));
    }
    // A vision add-on (`mmproj`) names the architecture `clip`.
    if architecture.as_deref().is_none_or(|a| a == "clip") || templates.is_empty() {
        return Err(GgufError::NotChat);
    }
    if !templates.iter().any(|t| t.contains("tools")) {
        return Err(GgufError::NoTools);
    }
    let name = name
        .map(|n| {
            n.chars()
                .filter(|c| !c.is_control())
                .take(MAX_NAME_CHARS)
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|n| !n.is_empty());
    Ok(ChatModel { name })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    fn text(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }

    /// A GGUF header with `strings` as its text values, after a token list and
    /// numbers a reader must step over.
    pub(crate) fn header(strings: &[(&str, &str)], split: Option<(u16, u16)>) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        let entries = 3 + strings.len() + if split.is_some() { 2 } else { 0 };
        out.extend((entries as u64).to_le_bytes());

        text(&mut out, "tokenizer.ggml.tokens");
        out.extend(ARRAY.to_le_bytes());
        out.extend(STRING.to_le_bytes());
        out.extend(2u64.to_le_bytes());
        text(&mut out, "a");
        text(&mut out, "bc");
        text(&mut out, "tokenizer.ggml.scores");
        out.extend(ARRAY.to_le_bytes());
        out.extend(6u32.to_le_bytes());
        out.extend(2u64.to_le_bytes());
        out.extend([0u8; 8]);
        text(&mut out, "llama.context_length");
        out.extend(4u32.to_le_bytes());
        out.extend(32_768u32.to_le_bytes());

        for (key, value) in strings {
            text(&mut out, key);
            out.extend(STRING.to_le_bytes());
            text(&mut out, value);
        }
        if let Some((part, parts)) = split {
            for (key, value) in [("split.no", part), ("split.count", parts)] {
                text(&mut out, key);
                out.extend(2u32.to_le_bytes());
                out.extend(value.to_le_bytes());
            }
        }
        out
    }

    pub(crate) const CHAT: [(&str, &str); 3] = [
        ("general.architecture", "llama"),
        ("general.name", "My model\n"),
        (
            "tokenizer.chat_template",
            "{% if tools %}{{ tools }}{% endif %}",
        ),
    ];

    fn read(bytes: Vec<u8>) -> Result<ChatModel, GgufError> {
        parse(Cursor::new(bytes))
    }

    #[test]
    fn a_chat_model_with_tools_is_accepted_with_its_name() {
        assert_eq!(
            read(header(&CHAT, None)),
            Ok(ChatModel {
                name: Some("My model".into())
            })
        );
        assert!(read(header(&CHAT, Some((0, 3)))).is_ok());
    }

    #[test]
    fn any_other_file_is_refused_with_the_reason() {
        assert_eq!(read(b"PK\x03\x04 a zip".to_vec()), Err(GgufError::NotGguf));
        assert_eq!(read(Vec::new()), Err(GgufError::NotGguf));
        assert_eq!(read(header(&CHAT[..2], None)), Err(GgufError::NotChat));
        let vision = [("general.architecture", "clip"), CHAT[2]];
        assert_eq!(read(header(&vision, None)), Err(GgufError::NotChat));
        let plain = [CHAT[0], ("tokenizer.chat_template", "{{ messages }}")];
        assert_eq!(read(header(&plain, None)), Err(GgufError::NoTools));
        assert_eq!(
            read(header(&CHAT, Some((1, 3)))),
            Err(GgufError::LaterPart(3))
        );
        assert!(GgufError::LaterPart(3)
            .to_string()
            .contains("00001-of-00003"));
    }

    #[test]
    fn a_cut_or_hostile_header_is_damaged_not_a_crash() {
        let whole = header(&CHAT, None);
        for cut in 8..whole.len() {
            assert_eq!(
                read(whole[..cut].to_vec()),
                Err(GgufError::Damaged),
                "cut at {cut}"
            );
        }
        // A text that claims to be longer than the file, or than memory.
        let mut huge = b"GGUF".to_vec();
        huge.extend(3u32.to_le_bytes());
        huge.extend(0u64.to_le_bytes());
        huge.extend(1u64.to_le_bytes());
        huge.extend(u64::MAX.to_le_bytes());
        assert_eq!(read(huge), Err(GgufError::Damaged));
    }
}
