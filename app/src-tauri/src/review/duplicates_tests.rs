use std::sync::{Arc, Mutex};

use super::super::store::{FixField, Rule};
use super::super::tests::{env_at, env_with, friday, status, Env};
use super::*;
use crate::calendar_store::{NewTask, TaskPatch};
use crate::task_db::Actor;

/// Reads a title as the set of its words, without "the", and counts what it read.
#[derive(Default)]
struct Words(Mutex<Vec<String>>);

#[async_trait]
impl TitleModel for Words {
    async fn embed(&self, titles: Vec<String>) -> Result<Option<Vec<Vec<f32>>>, String> {
        let vectors = titles
            .iter()
            .map(|title| {
                let mut vector = vec![0.0; E5_DIMENSION];
                for word in title.split_whitespace().filter(|w| *w != "the") {
                    let place = usize::from_str_radix(&sha_hex(word)[..6], 16).unwrap();
                    vector[place % E5_DIMENSION] = 1.0;
                }
                vector
            })
            .collect();
        self.read().extend(titles);
        Ok(Some(vectors))
    }
}

impl Words {
    fn read(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A model that is installed and does not run.
struct Broken;

#[async_trait]
impl TitleModel for Broken {
    async fn embed(&self, _titles: Vec<String>) -> Result<Option<Vec<Vec<f32>>>, String> {
        Err("out of memory".to_string())
    }
}

async fn env() -> (Env, Arc<Words>) {
    let words = Arc::new(Words::default());
    (env_with(friday(), words.clone()).await, words)
}

fn add(e: &Env, title: &str, project: Option<&str>) -> String {
    e.calendar()
        .update(|d| {
            d.insert_task(NewTask {
                title: title.to_string(),
                workspace_id: Some("w".to_string()),
                project: project.map(str::to_string),
                ..NewTask::default()
            })
        })
        .unwrap()
        .id
}

/// The duplicates of the latest review, as (newer, older).
fn pairs(e: &Env) -> Vec<(String, String)> {
    e.findings()
        .into_iter()
        .map(|f| {
            assert_eq!(f.found.rule, Rule::Duplicate);
            assert_eq!(f.found.fix.unwrap().field, FixField::Duplicate);
            (f.found.task_id, f.found.other_id.unwrap())
        })
        .collect()
}

#[tokio::test]
async fn duplicates_pair_titles_within_a_project_only() {
    let (e, words) = env().await;
    let first = add(&e, "Run baselines", Some("Alpha"));
    let again = add(&e, "  Run the BASELINES ", Some("Alpha"));
    add(&e, "Run ablations", Some("Alpha"));
    // The same words in another project, in none, and as pairs already told apart.
    add(&e, "Run baselines", Some("Beta"));
    add(&e, "Run baselines", None);
    let related = add(&e, "Write intro", Some("Gamma"));
    let other = add(&e, "Write the intro", Some("Gamma"));
    let db = e.calendar().task_db().unwrap().clone();
    db.link(&related, "relates", &other, &Actor::user())
        .unwrap();
    let parent = add(&e, "Draft memo", Some("Delta"));
    let child = add(&e, "Draft the memo", Some("Delta"));
    let sub_issue = TaskPatch {
        parent_id: Some(Some(parent)),
        ..TaskPatch::default()
    };
    e.patch(&child, &sub_issue);
    e.tick_at(friday()).await;
    assert_eq!(pairs(&e), [(again, first)]);
    let mut read = words.read().clone();
    read.sort();
    assert_eq!(
        read,
        ["run ablations", "run baselines", "run the baselines"],
        "only titles with another to compare are read"
    );
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("1 suggestion (1 duplicate)")
    );
}

#[tokio::test]
async fn title_vectors_are_reused_until_the_title_changes() {
    let (e, words) = env().await;
    let first = add(&e, "Run baselines", Some("Alpha"));
    let second = add(&e, "Run ablations", Some("Alpha"));
    e.tick_at(friday()).await;
    assert_eq!(words.read().len(), 2);
    assert!(pairs(&e).is_empty());
    e.nine_on(12).await;
    assert_eq!(words.read().len(), 2, "nothing is read again");

    let renamed = TaskPatch {
        title: Some("Run the baselines".to_string()),
        ..TaskPatch::default()
    };
    e.patch(&second, &renamed);
    e.nine_on(13).await;
    assert_eq!(words.read().len(), 3, "the new title only");
    assert_eq!(pairs(&e), [(second.clone(), first)]);

    // With nothing left to compare, no title is read.
    e.patch(&second, &status("completed"));
    add(&e, "Draft memo", Some("Beta"));
    e.nine_on(14).await;
    assert_eq!(words.read().len(), 3);
}

#[tokio::test]
async fn missing_search_models_skip_duplicates_and_say_so() {
    let e = env_at(friday()).await;
    add(&e, "Run baselines", Some("Alpha"));
    e.tick_at(friday()).await;
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("No suggestions"),
        "one task has nothing to be compared with"
    );
    add(&e, "Run the baselines", Some("Alpha"));
    e.nine_on(12).await;
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("No suggestions. Duplicates not checked: search models not installed.")
    );
    let today = serde_json::to_value(e.review.today().await.unwrap()).unwrap();
    assert_eq!(today["duplicatesSkipped"], "no_models");
    assert_eq!(today["state"], "done");
}

#[tokio::test]
async fn a_model_that_does_not_run_costs_the_duplicates_only() {
    let e = env_with(friday(), Arc::new(Broken)).await;
    add(&e, "Run baselines", Some("Alpha"));
    add(&e, "Run the baselines", Some("Alpha"));
    e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    assert_eq!(e.findings().len(), 1);
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("1 suggestion (1 overdue). Duplicates not checked: the search model did not run.")
    );
}

#[tokio::test]
async fn a_project_with_too_many_open_issues_is_named_and_left_out() {
    let (e, words) = env().await;
    e.calendar()
        .update(|d| {
            for i in 0..=MAX_IN_PROJECT {
                d.insert_task(NewTask {
                    title: format!("Task {i}"),
                    workspace_id: Some("w".to_string()),
                    project: Some("Archive".to_string()),
                    ..NewTask::default()
                })?;
            }
            Ok(())
        })
        .unwrap();
    e.tick_at(friday()).await;
    assert!(words.read().is_empty());
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("No suggestions. Duplicates not checked in Archive: more than 500 open issues.")
    );
    let today = serde_json::to_value(e.review.today().await.unwrap()).unwrap();
    assert_eq!(today["duplicatesSkipped"], "too_many");
}
