//! The part of a prompt that is the same in every chat: the tools and the
//! assistant's rules. On a processor it takes most of the time to the first word, so
//! the model reads it once: what it read is kept beside the models and loaded in a
//! moment at the next start, after an idle unload and for a new chat.
//!
//! The file holds the numbers the model turned a text into, from which the text can be
//! told. So only Shodh's own is ever written: the prompt and tools of a chat without the
//! person's connected tools and skills, whose descriptions may be theirs
//! ([`super::LocalModels::ask_own_text`]). It is read and written while the server starts,
//! before its address and key are given to anyone, so no other text can be in the model
//! at that moment. A chat with more tools adds them in memory only
//! ([`super::LocalModels::prepare`]).
//!
//! A file belongs to one model file, engine, context and processor.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::server::Processor;
use crate::harness::protocol::HostToolDefinition;

/// The folder the read texts are kept in.
const FOLDER: &str = "read";
const EXTENSION: &str = "state";
const PART: &str = "part";
/// Texts kept: a few models, and the tools as they were before a setting changed.
const KEPT: usize = 4;
/// The most the kept texts take together.
pub(super) const MOST_BYTES: u64 = 2 * 1024 * 1024 * 1024;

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

/// What the names of a model's files begin with.
fn model_part(id: &str) -> String {
    hex::encode(&Sha256::digest(id.as_bytes())[..8])
}

/// The file of `text`, as read by the model `id` in `file`
/// ([`super::Model::file`]) on `processor`.
pub(super) fn file_name(
    text: &str,
    id: &str,
    file: &str,
    context: u32,
    processor: Processor,
) -> String {
    let what = json!([text, file, context, super::catalog::SERVER_BUILD, processor]);
    let digest = Sha256::digest(what.to_string().as_bytes());
    format!(
        "{}-{}.{EXTENSION}",
        model_part(id),
        hex::encode(&digest[..16])
    )
}

/// The name a file has until it is whole.
pub(super) fn part_name(name: &str) -> String {
    format!("{name}.{PART}")
}

pub(super) fn remove(file: &Path) {
    match std::fs::remove_file(file) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, "a text a model had read could not be removed"),
    }
}

fn files(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

/// Deletes what an earlier start did not finish writing.
pub(super) fn remove_parts(folder: &Path) {
    for file in files(folder) {
        if file.extension().is_some_and(|e| e == PART) {
            remove(&file);
        }
    }
}

/// Deletes what the model `id` had read.
pub(super) fn forget(folder: &Path, id: &str) {
    let model = model_part(id);
    for file in files(folder) {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with(&model) {
            remove(&file);
        }
    }
}

/// Deletes all but the files used last: at most [`KEPT`], of `most` bytes together.
pub(super) fn tidy(folder: &Path, most: u64) {
    let mut found: Vec<(SystemTime, u64, PathBuf)> = files(folder)
        .into_iter()
        .filter_map(|file| {
            let data = std::fs::metadata(&file).ok()?;
            Some((data.modified().ok()?, data.len(), file))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let mut bytes = 0u64;
    for (n, (_, size, file)) in found.into_iter().enumerate() {
        bytes = bytes.saturating_add(size);
        if n >= KEPT || bytes > most {
            remove(&file);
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
    fn a_text_is_read_again_for_another_file_or_processor() {
        let name =
            |text: &str, file: &str, processor| file_name(text, "own-a", file, 4096, processor);
        let this = name("a", "f1", Processor::Cpu);
        assert_eq!(this, name("a", "f1", Processor::Cpu));
        assert_ne!(this, name("b", "f1", Processor::Cpu));
        assert_ne!(this, name("a", "f2", Processor::Cpu));
        assert_ne!(this, name("a", "f1", Processor::Graphics));
        assert!(this.ends_with(".state"));
    }

    fn left(dir: &Path) -> Vec<String> {
        let mut left: Vec<String> = files(dir)
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        left.sort();
        left
    }

    #[test]
    fn only_the_last_few_texts_are_kept_and_never_too_much() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..6u64 {
            let path = dir.path().join(format!("{n}.state"));
            std::fs::write(&path, [0; 10]).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 + n))
                .unwrap();
        }
        tidy(dir.path(), 1000);
        assert_eq!(
            left(dir.path()),
            ["2.state", "3.state", "4.state", "5.state"]
        );
        tidy(dir.path(), 25);
        assert_eq!(left(dir.path()), ["4.state", "5.state"]);
        tidy(dir.path(), 5);
        assert!(left(dir.path()).is_empty(), "one too large is not kept");
        tidy(&dir.path().join("not-there"), 5);
    }

    #[test]
    fn a_models_files_and_unfinished_ones_go() {
        let dir = tempfile::tempdir().unwrap();
        let name = |id| file_name("a", id, "f", 4096, Processor::Cpu);
        for file in [name("one"), name("two"), part_name(&name("two"))] {
            std::fs::write(dir.path().join(file), b"x").unwrap();
        }
        remove_parts(dir.path());
        assert_eq!(left(dir.path()).len(), 2);
        forget(dir.path(), "one");
        assert_eq!(left(dir.path()), [name("two")]);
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
