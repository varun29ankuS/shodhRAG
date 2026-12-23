//! The part of a prompt that is the same in every chat: the tools and the
//! assistant's rules. On a processor it takes most of the time to the first word, so
//! the model reads it once: what it read is kept beside the models and loaded in a
//! moment at the next start, after an idle unload and for a new chat.
//!
//! Only Shodh's own text is kept, never a question, an answer or a document. The file
//! holds the numbers the model turned that text into, and belongs to one model, engine
//! and processor.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::server::Processor;
use crate::harness::protocol::HostToolDefinition;

/// The folder the read texts are kept in.
const FOLDER: &str = "read";
const EXTENSION: &str = "state";
/// Texts kept: a few models, and the tools as they were before a setting changed.
const KEPT: usize = 4;

/// The fixed text of a chat.
#[derive(Debug, Clone, PartialEq)]
pub struct Prefix {
    system: String,
    tools: Vec<Value>,
}

impl Prefix {
    /// `system`: the system prompt up to what differs between chats. `tools`: as the
    /// session offers them.
    pub fn new(system: &str, tools: &[HostToolDefinition]) -> Self {
        Self {
            system: system.trim().to_string(),
            tools: tools.iter().map(function).collect(),
        }
    }

    /// Asks the server for the chat's text in the model's own format.
    pub(super) fn template_request(&self) -> Value {
        json!({
            "messages": [
                {"role": "system", "content": self.system},
                {"role": "user", "content": "Hi"},
            ],
            "tools": self.tools,
        })
    }

    /// The fixed text in the model's format, cut from the server's answer to
    /// [`Prefix::template_request`]. It ends with a whole line: more text after a
    /// line's end does not change how the line is split into tokens. `None` when the
    /// format changes the text.
    pub(super) fn cut(&self, answer: &Value) -> Option<String> {
        let text = answer["prompt"].as_str()?;
        let end = text.find(&self.system)? + self.system.len();
        let end = text[..end].rfind('\n')? + 1;
        Some(text[..end].to_string())
    }
}

/// A tool as the agent runtime sends it to an OpenAI-compatible server.
fn function(tool: &HostToolDefinition) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
        },
    })
}

/// Where the texts models have read are kept.
pub(super) fn folder(root: &Path) -> PathBuf {
    root.join(FOLDER)
}

/// The file of `text`, as read by the model in `model` (`size` bytes) on `processor`.
pub(super) fn file_name(
    text: &str,
    model: &Path,
    size: u64,
    context: u32,
    processor: Processor,
) -> String {
    let what = json!([
        text,
        model.file_name().map(|n| n.to_string_lossy()),
        size,
        context,
        super::catalog::SERVER_BUILD,
        processor,
    ]);
    let digest = Sha256::digest(what.to_string().as_bytes());
    format!("{}.{EXTENSION}", hex::encode(&digest[..16]))
}

/// Deletes all but the files used last.
pub(super) fn tidy(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, file) in files.into_iter().skip(KEPT) {
        if let Err(e) = std::fs::remove_file(&file) {
            tracing::debug!(error = %e, "an old text could not be removed");
        }
    }
}

/// How far the model is with a prompt, from a line of the server's log:
/// `slot ... | prompt processing, n_tokens = 512, progress = 0.21, t = ...`.
pub(super) fn progress(line: &str) -> Option<f32> {
    let (_, rest) = line.split_once("prompt processing, ")?;
    let (_, rest) = rest.split_once("progress = ")?;
    let value: f32 = rest.split(',').next()?.trim().parse().ok()?;
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixed_text_ends_with_a_line_and_holds_nothing_else() {
        let prefix = Prefix::new(
            "You are Shodh.\n- Rule one.\n- Rule two.\n",
            &[HostToolDefinition {
                name: "search_documents".into(),
                label: "Search".into(),
                description: "Searches.".into(),
                parameters: json!({"type": "object"}),
                load_mode: crate::harness::protocol::ToolLoadMode::Essential,
            }],
        );
        let request = prefix.template_request();
        assert_eq!(
            request["tools"][0]["function"]["name"],
            json!("search_documents")
        );
        assert!(!request.to_string().contains("label"));
        let answer = json!({"prompt": "<tools>…</tools>\nYou are Shodh.\n- Rule one.\n- Rule two.<end>\n<user>Hi"});
        assert_eq!(
            prefix.cut(&answer).as_deref(),
            Some("<tools>…</tools>\nYou are Shodh.\n- Rule one.\n")
        );
        assert_eq!(prefix.cut(&json!({"prompt": "something else"})), None);
        assert_eq!(prefix.cut(&json!({"error": "no"})), None);
    }

    #[test]
    fn a_text_is_read_again_for_another_model_or_processor() {
        let name = |text: &str, model: &str, processor| {
            file_name(text, Path::new(model), 5, 4096, processor)
        };
        let this = name("a", "/m/a.gguf", Processor::Cpu);
        assert_eq!(this, name("a", "/m/a.gguf", Processor::Cpu));
        assert_ne!(this, name("b", "/m/a.gguf", Processor::Cpu));
        assert_ne!(this, name("a", "/m/b.gguf", Processor::Cpu));
        assert_ne!(this, name("a", "/m/a.gguf", Processor::Graphics));
        assert!(this.ends_with(".state"));
    }

    #[test]
    fn only_the_last_few_texts_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..6u64 {
            let file = std::fs::File::create(dir.path().join(format!("{n}.state"))).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 + n))
                .unwrap();
        }
        tidy(dir.path());
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["2.state", "3.state", "4.state", "5.state"]);
        tidy(&dir.path().join("not-there"));
    }

    #[test]
    fn the_log_says_how_far_the_model_has_read() {
        assert_eq!(
            progress("0.12.345.678 I slot print_timings: id  0 | task 3 | prompt processing, n_tokens =   1024, progress = 0.42, t =   4.10 s / 249.75 tokens per second"),
            Some(0.42)
        );
        assert_eq!(progress("srv  update_slots: all slots are idle"), None);
        assert_eq!(progress("prompt processing, progress = x"), None);
    }
}
