//! Tasks of one project whose titles say the same, by the installed search model. The
//! model is loaded only for a title not read yet that has another to be compared with;
//! nothing is ever downloaded.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use shodh_rag::embeddings::e5::{E5Mode, E5_DIMENSION, E5_DIR};
use shodh_rag::engine::store::parse_instant;
use shodh_rag::review_similarity::{cosine, DUPLICATE_SIMILARITY};
use tauri::{AppHandle, Manager};

use super::rules::{comparable, linked_pairs, plain_title};
use super::store::{sha_hex, DuplicatesSkipped, ReviewStore, TitleVector};
use super::{blocking, Loaded};
use crate::calendar_store::{is_closed, TodoItem};
use crate::rag_commands::RagState;

/// Most open issues of a project whose titles are compared.
const MAX_IN_PROJECT: usize = 500;

/// Reads titles with the search model.
#[async_trait]
pub(crate) trait TitleModel: Send + Sync {
    /// A vector of [`E5_DIMENSION`] for each title, or `None` when the search models are
    /// not installed.
    async fn embed(&self, titles: Vec<String>) -> Result<Option<Vec<Vec<f32>>>, String>;
}

/// The app's search model, shared with search: loaded when first needed, dropped when
/// idle.
pub(crate) struct AppTitles {
    pub app: AppHandle,
}

#[async_trait]
impl TitleModel for AppTitles {
    async fn embed(&self, titles: Vec<String>) -> Result<Option<Vec<Vec<f32>>>, String> {
        let Some(rag) = self.app.try_state::<RagState>().map(|s| s.rag.clone()) else {
            return Ok(None);
        };
        let embedder = rag.read().await.embedder_handle();
        blocking(move || {
            if !embedder.available() {
                return Ok(None);
            }
            let Some(model) = embedder.get() else {
                return Ok(None);
            };
            titles
                .iter()
                .map(|title| model.embed_with_mode(title, E5Mode::Query))
                .collect::<Result<Vec<_>, _>>()
                .map(Some)
                .map_err(|e| format!("{e:#}"))
        })
        .await
    }
}

/// What the check found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Duplicates {
    /// (newer id, older id): each newer task with the older one most like it.
    pub pairs: Vec<(String, String)>,
    pub skipped: Option<DuplicatesSkipped>,
    /// What was not checked, for the run's summary.
    pub note: Option<String>,
}

/// The projects to compare, each as its open tasks that have another to be compared with,
/// and the names of those with too many.
fn groups(loaded: &Loaded) -> (Vec<Vec<&TodoItem>>, Vec<String>) {
    let mut by_project: BTreeMap<&str, Vec<&TodoItem>> = BTreeMap::new();
    for task in loaded.tasks.iter().filter(|t| !is_closed(&t.status)) {
        if let Some(project) = task.project_id.as_deref() {
            by_project.entry(project).or_default().push(task);
        }
    }
    let linked = linked_pairs(&loaded.links);
    let (mut groups, mut too_many) = (Vec::new(), Vec::new());
    for (project, tasks) in by_project {
        if tasks.len() > MAX_IN_PROJECT {
            let name = loaded.projects.iter().find(|p| p.id == project);
            too_many.push(name.map_or_else(|| "a project".to_string(), |p| p.name.clone()));
            continue;
        }
        let paired: Vec<&TodoItem> = tasks
            .iter()
            .copied()
            .filter(|a| tasks.iter().any(|b| comparable(a, b, &linked)))
            .collect();
        if !paired.is_empty() {
            groups.push(paired);
        }
    }
    (groups, too_many)
}

/// Looks for tasks that say the same within each project. Titles read before are not read
/// again until they change.
pub(super) async fn find(
    store: &ReviewStore,
    model: &dyn TitleModel,
    loaded: &Loaded,
    now: DateTime<Utc>,
) -> Result<Duplicates, String> {
    let (groups, too_many) = groups(loaded);
    let mut found = Duplicates::default();
    if !too_many.is_empty() {
        found.skipped = Some(DuplicatesSkipped::TooMany);
        found.note = Some(format!(
            "Duplicates not checked in {}: more than {MAX_IN_PROJECT} open issues.",
            too_many.join(", ")
        ));
    }
    if groups.is_empty() {
        return Ok(found);
    }
    let kept = store.clone();
    let mut vectors = blocking(move || kept.title_vectors(E5_DIR, E5_DIMENSION)).await?;
    let mut unread: Vec<(String, String)> = Vec::new();
    for task in groups.iter().flatten() {
        let title = plain_title(&task.title);
        let sha = sha_hex(&title);
        if vectors.get(&task.id).is_none_or(|v| v.title_sha != sha) {
            vectors.remove(&task.id);
            unread.push((task.id.clone(), title));
        }
    }
    if !unread.is_empty() {
        let titles = unread.iter().map(|(_, title)| title.clone()).collect();
        let not_checked = |why: &str| Duplicates {
            pairs: Vec::new(),
            skipped: Some(DuplicatesSkipped::NoModels),
            note: Some(format!("Duplicates not checked: {why}.")),
        };
        let read = match model.embed(titles).await {
            Ok(Some(read)) => read,
            Ok(None) => return Ok(not_checked("search models not installed")),
            Err(e) => {
                // The rest of the review stands without it.
                tracing::warn!(error = %e, "the review could not compare titles");
                return Ok(not_checked("the search model did not run"));
            }
        };
        let fresh: Vec<TitleVector> = unread
            .into_iter()
            .zip(read)
            .map(|((task_id, title), vector)| TitleVector {
                task_id,
                title_sha: sha_hex(&title),
                vector,
            })
            .collect();
        vectors.extend(fresh.iter().map(|v| (v.task_id.clone(), v.clone())));
        let kept = store.clone();
        blocking(move || kept.keep_title_vectors(E5_DIR, &fresh, now)).await?;
    }
    found.pairs = alike(&groups, loaded, &vectors);
    Ok(found)
}

/// Each task with the older one most like it, when they are alike enough.
fn alike(
    groups: &[Vec<&TodoItem>],
    loaded: &Loaded,
    vectors: &HashMap<String, TitleVector>,
) -> Vec<(String, String)> {
    let linked = linked_pairs(&loaded.links);
    let mut pairs = Vec::new();
    for group in groups {
        let mut oldest_first: Vec<&TodoItem> = group.clone();
        oldest_first.sort_by_cached_key(|t| (parse_instant(&t.created_at), t.id.clone()));
        for (i, newer) in oldest_first.iter().enumerate() {
            let Some(own) = vectors.get(&newer.id) else {
                continue;
            };
            let mut best: Option<(f32, &TodoItem)> = None;
            for older in oldest_first[..i].iter().copied() {
                if !comparable(newer, older, &linked) {
                    continue;
                }
                let Some(other) = vectors.get(&older.id) else {
                    continue;
                };
                let score = cosine(&own.vector, &other.vector);
                if score >= DUPLICATE_SIMILARITY && best.is_none_or(|(most, _)| score > most) {
                    best = Some((score, older));
                }
            }
            if let Some((_, older)) = best {
                pairs.push((newer.id.clone(), older.id.clone()));
            }
        }
    }
    pairs
}

#[cfg(test)]
#[path = "duplicates_tests.rs"]
mod tests;
