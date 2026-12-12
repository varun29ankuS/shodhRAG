//! Core memories: the standing context put in front of the questions of a scope, selected
//! by kind and not only by similarity.
//!
//! Recall admits a memory only when its cosine similarity to the question reaches the
//! relevance gate ([`super::DEFAULT_MIN_SIMILARITY`]). The user's rules ("keep answers
//! short") are close to no particular question, so the gate would leave them out; a fact
//! about one topic ("my advisor is Dr. Rao") is irrelevant to most questions, so putting it
//! in front of every one only invites it into answers that are not about it. The core is
//! therefore in two parts, both of current memories (not superseded, archived, expired or
//! forgotten) visible from the run's scope (its own and global ones: a workspace chat never
//! sees another workspace's):
//!
//! - **Always included** ([`select`]), read with filtered queries (no vector search, no
//!   search models):
//!   - the user's rules and who they are: `Preference`s (what they require or avoid),
//!     `Person` facts about the user (subject `person:self`), `Note`s in the user's own
//!     words (extractor `user`) that are instructions to Shodh ("Keep answers short", "From
//!     now on, cite the pages": [`is_instruction`]), and any pinned memory of the core's
//!     kinds, ranked pinned first, then by strength weighted by importance (as recall weighs
//!     it);
//!   - in a workspace's chats, the workspace's decisions: of the current `Decision`s made
//!     (status `made`, or none stated; never `proposed` or `reversed`) whose scope is the
//!     workspace itself (a global decision is recalled when relevant, never always
//!     included), those superseded by a newer decision on the same topic are dropped first
//!     ([`super::recall::without_superseded`]), then the [`CORE_DECISIONS`] newest are
//!     kept, newest first, after the rules.
//! - **When relevant** ([`relevant`]): `Project`s and the user's own `Note`s that state a
//!   fact, kept only when their similarity to the question reaches the relevance gate.
//!   Without the search models (not installed, or not ready in time) they are left out,
//!   and the answer says memory was not ready.
//!
//! Everything included shares [`CORE_MAX_ITEMS`] and the block's [`CORE_MAX_CHARS`]
//! ([`render_core_counted`]): the rules first, so a long list of decisions never pushes a
//! rule out. Being included is not use: like every injected memory it is reinforced only
//! when the answer used it ([`super::MemoryService::record_answer_use`]).

use std::collections::{HashMap, HashSet};

use shodh_ontology::{ExtractorKind, RawValue};

use super::recall::{
    fits_alone, injectable, keyless_current, prefer_workspace, render_block, without_superseded,
};
use super::{memory_source_prefixes, MemoryResult, MemoryService, RecalledMemory};
use crate::statements::{identity_tokens, Scope, StatementQuery, StoredStatement, SELF_ENTITY_ID};

/// Most core memories put in front of one question.
pub const CORE_MAX_ITEMS: usize = 20;

/// Most characters of the core block (≈ 375 tokens), on top of the recalled memories'
/// [`super::MAX_INJECTION_CHARS`].
pub const CORE_MAX_CHARS: usize = 1_500;

/// Most decisions of a workspace always included in its chats' questions.
pub const CORE_DECISIONS: usize = 5;

/// Title of the core block.
pub const CORE_BLOCK_TITLE: &str = "What you always keep in mind about the user (may be outdated)";

/// Always included whatever their subject or origin: the user's rules.
const RULE_CLASSES: [&str; 1] = ["Preference"];

/// Included when relevant to the question.
const CONTEXT_CLASSES: [&str; 1] = ["Project"];

/// Kept only when the user wrote or approved its words: a rule when it is an instruction,
/// else context.
const NOTE_CLASS: &str = "Note";

/// Always included when it is about the user.
const PERSON_CLASS: &str = "Person";

/// A workspace's decisions ([`CORE_DECISIONS`]).
const DECISION_CLASS: &str = "Decision";

/// First words of a note that tells Shodh how to answer ("Keep answers short", "Never use
/// bullet points"), as the user typed it in Settings or asked Shodh to remember it.
const INSTRUCTION_WORDS: [&str; 31] = [
    "always", "never", "keep", "use", "cite", "answer", "reply", "respond", "write", "avoid",
    "don't", "dont", "do", "please", "include", "show", "give", "call", "address", "format",
    "mention", "skip", "stop", "be", "add", "put", "list", "quote", "explain", "prefer", "prefers",
];

/// Openings of a standing instruction ("From now on, ...").
const INSTRUCTION_OPENINGS: [&str; 4] =
    ["from now on", "going forward", "in future", "in the future"];

/// Whether a note's text is an instruction to Shodh about its answers (it opens with an
/// imperative such as "keep", "always" or "never", or with "from now on"), rather than a
/// fact about one topic.
pub fn is_instruction(text: &str) -> bool {
    let lower = text.trim().to_lowercase().replace('\u{2019}', "'");
    if INSTRUCTION_OPENINGS
        .iter()
        .any(|opening| lower.starts_with(opening))
    {
        return true;
    }
    lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .find(|w| !w.is_empty())
        .is_some_and(|first| INSTRUCTION_WORDS.contains(&first))
}

/// Which part of the core a memory belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Always included.
    Rule,
    /// Included when relevant to the question.
    Context,
}

/// The part of the core `stored` belongs to, if any (pinned memories are always included,
/// whatever their part).
fn part_of(service: &MemoryService, stored: &StoredStatement) -> Option<Part> {
    let ontology = service.store().ontology();
    let class = stored.statement.class.as_str();
    let is_a = |ancestor: &str| class == ancestor || ontology.is_subclass_of(class, ancestor);
    if RULE_CLASSES.iter().any(|c| is_a(c)) {
        return Some(Part::Rule);
    }
    if CONTEXT_CLASSES.iter().any(|c| is_a(c)) {
        return Some(Part::Context);
    }
    if is_a(PERSON_CLASS) {
        let about_user = stored
            .statement
            .subject
            .as_ref()
            .is_some_and(|s| s.id == SELF_ENTITY_ID);
        return about_user.then_some(Part::Rule);
    }
    if is_a(NOTE_CLASS) {
        let users_words = stored
            .statement
            .provenance
            .as_ref()
            .is_some_and(|p| matches!(p.extractor.kind, ExtractorKind::User));
        if !users_words {
            return None;
        }
        let text = match stored.statement.properties.get("noteText") {
            Some(RawValue::Text(text)) => text.as_str(),
            _ => "",
        };
        return Some(if is_instruction(text) {
            Part::Rule
        } else {
            Part::Context
        });
    }
    None
}

/// The current memories of the core's kinds visible from `scope`, each with its part and
/// ranked pinned first, then by strength weighted by importance. Pinned ones are rules.
async fn candidates(
    service: &MemoryService,
    scope: &Scope,
) -> MemoryResult<Vec<(RecalledMemory, Vec<String>, Part)>> {
    let store = service.store();
    let ontology = store.ontology();
    let base = StatementQuery {
        scopes: scope.visible(),
        source_prefixes: memory_source_prefixes(),
        ..Default::default()
    };
    let mut classes: Vec<String> = RULE_CLASSES
        .iter()
        .chain(CONTEXT_CLASSES.iter())
        .map(|c| c.to_string())
        .collect();
    classes.push(NOTE_CLASS.to_string());
    let standing = store
        .query_all(&StatementQuery {
            classes,
            ..base.clone()
        })
        .await?;
    let about_user = store
        .query_all(&StatementQuery {
            classes: vec![PERSON_CLASS.to_string()],
            subject: Some(SELF_ENTITY_ID.to_string()),
            ..base
        })
        .await?;
    let now = store.now();
    let visible: HashSet<Scope> = scope.visible().into_iter().collect();
    let mut seen = HashSet::new();
    let found: Vec<(StoredStatement, Part)> = standing
        .into_iter()
        .chain(about_user)
        .filter(|s| seen.insert(s.id().to_string()))
        .filter(|s| s.is_current_at(now) && visible.contains(&s.scope))
        .filter_map(|s| part_of(service, &s).map(|part| (s, part)))
        .collect();
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let stored: Vec<StoredStatement> = found.iter().map(|(s, _)| s.clone()).collect();
    let states = service.states_of(&stored).await?;
    let mut ranked: Vec<(RecalledMemory, Vec<String>, Part)> = found
        .iter()
        .map(|(s, part)| {
            let state = states
                .get(s.id())
                .cloned()
                .unwrap_or_else(|| super::default_state(s));
            let record = service.record(s, &state);
            let tokens = ontology
                .validate(&s.statement)
                .map(|valid| identity_tokens(ontology, &valid))
                .unwrap_or_default();
            let part = if record.pinned { Part::Rule } else { *part };
            let recalled = RecalledMemory {
                score: record.strength * (0.8 + 0.2 * record.importance),
                relevance: 0.0,
                activation: record.strength,
                association: 0.0,
                memory: record,
            };
            (recalled, tokens, part)
        })
        .collect();
    ranked.sort_by(|a, b| core_order(&a.0, &b.0));
    // A memory too long for the block even alone could never be rendered; it must not
    // hold the places of the ones behind it (the rendered core is a prefix of this list).
    ranked.retain(|(m, _, _)| fits_alone(CORE_BLOCK_TITLE, m, CORE_MAX_CHARS));
    Ok(ranked)
}

/// The decisions of workspace `scope` always included in its chats' questions: current,
/// in the workspace's own scope, not superseded by a later decision on the same topic
/// visible there (the workspace's or a global one, made or reversed), and made (or with no
/// status); the [`CORE_DECISIONS`] newest of those, newest first. None outside a
/// workspace.
async fn decisions(service: &MemoryService, scope: &Scope) -> MemoryResult<Vec<RecalledMemory>> {
    if *scope == Scope::Global {
        return Ok(Vec::new());
    }
    let store = service.store();
    let now = store.now();
    let stored: Vec<StoredStatement> = store
        .query_all(&StatementQuery {
            classes: vec![DECISION_CLASS.to_string()],
            scopes: vec![scope.clone()],
            source_prefixes: memory_source_prefixes(),
            ..Default::default()
        })
        .await?
        .into_iter()
        .filter(|s| s.is_current_at(now) && s.scope == *scope)
        .collect();
    if stored.is_empty() {
        return Ok(Vec::new());
    }
    let found: Vec<RecalledMemory> = service
        .records(stored)
        .await?
        .into_iter()
        .map(|record| RecalledMemory {
            score: record.strength * (0.8 + 0.2 * record.importance),
            relevance: 0.0,
            activation: record.strength,
            association: 0.0,
            memory: record,
        })
        .collect();
    let visible = keyless_current(service, scope, &found).await?;
    let mut found: Vec<RecalledMemory> = without_superseded(found, &visible)
        .into_iter()
        .filter(|m| injectable(&m.memory))
        .filter(|m| fits_alone(CORE_BLOCK_TITLE, m, CORE_MAX_CHARS))
        .collect();
    found.sort_by(|a, b| {
        b.memory
            .valid_from
            .cmp(&a.memory.valid_from)
            .then_with(|| b.memory.created_at.cmp(&a.memory.created_at))
            .then_with(|| a.memory.id.cmp(&b.memory.id))
    });
    found.truncate(CORE_DECISIONS);
    Ok(found)
}

/// The core memories always included in the questions of `scope`, in order: the rules
/// (best first), then the workspace's decisions (newest first), at most
/// [`CORE_MAX_ITEMS`]. Read-only; needs no search models.
pub(super) async fn select(
    service: &MemoryService,
    scope: &Scope,
) -> MemoryResult<Vec<RecalledMemory>> {
    let rules: Vec<(RecalledMemory, Vec<String>)> = candidates(service, scope)
        .await?
        .into_iter()
        .filter(|(_, _, part)| *part == Part::Rule)
        .map(|(m, tokens, _)| (m, tokens))
        .collect();
    let mut kept = prefer_workspace(rules, scope);
    let rule_ids: HashSet<String> = kept.iter().map(|r| r.memory.id.clone()).collect();
    kept.extend(
        decisions(service, scope)
            .await?
            .into_iter()
            .filter(|d| !rule_ids.contains(&d.memory.id)),
    );
    kept.truncate(CORE_MAX_ITEMS);
    Ok(kept)
}

/// The core memories of `scope` that are included only when relevant (projects, facts in
/// the user's own words), kept when their similarity to `question` reaches the relevance
/// gate ([`super::DEFAULT_MIN_SIMILARITY`]), most similar first. Fails without the search
/// models.
pub(super) async fn relevant(
    service: &MemoryService,
    scope: &Scope,
    question: &str,
) -> MemoryResult<Vec<RecalledMemory>> {
    let context: Vec<(RecalledMemory, Vec<String>)> = candidates(service, scope)
        .await?
        .into_iter()
        .filter(|(_, _, part)| *part == Part::Context)
        .map(|(m, tokens, _)| (m, tokens))
        .collect();
    if context.is_empty() || question.trim().is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = context.iter().map(|(m, _)| m.memory.id.clone()).collect();
    let similarity: HashMap<String, f64> = service.store().similarities(question, &ids).await?;
    let gated: Vec<(RecalledMemory, Vec<String>)> = context
        .into_iter()
        .filter_map(|(mut m, tokens)| {
            let s = *similarity.get(&m.memory.id)?;
            (s >= super::DEFAULT_MIN_SIMILARITY).then(|| {
                m.relevance = s;
                (m, tokens)
            })
        })
        .collect();
    let mut kept = prefer_workspace(gated, scope);
    kept.sort_by(|a, b| {
        b.relevance
            .total_cmp(&a.relevance)
            .then_with(|| a.memory.id.cmp(&b.memory.id))
    });
    Ok(kept)
}

/// Pinned first, then by strength weighted by importance (as recall weighs it, so "Not
/// relevant" can demote a core memory), then by id (stable).
fn core_order(a: &RecalledMemory, b: &RecalledMemory) -> std::cmp::Ordering {
    b.memory
        .pinned
        .cmp(&a.memory.pinned)
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| a.memory.id.cmp(&b.memory.id))
}

/// The core block for `core` (best first) within [`CORE_MAX_CHARS`], and how many of
/// `core` (from the front) it holds. `None` when there is none.
pub fn render_core_counted(core: &[RecalledMemory]) -> Option<(String, usize)> {
    render_block(CORE_BLOCK_TITLE, core, CORE_MAX_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_are_told_from_facts() {
        for text in [
            "Keep answers short",
            "Never use bullet points in your answers.",
            "From now on, cite the page numbers.",
            "Always use British spelling when you answer",
            "Don\u{2019}t summarise unless I ask",
        ] {
            assert!(is_instruction(text), "{text}");
        }
        for text in [
            "My advisor is Dr. Rao",
            "I review papers on Fridays",
            "The deadline is Friday.",
            "Invoices go to Priya",
        ] {
            assert!(!is_instruction(text), "{text}");
        }
    }
}
