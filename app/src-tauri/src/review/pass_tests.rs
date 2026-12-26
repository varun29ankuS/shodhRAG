use super::super::store::sha_hex;
use super::super::tests::{env_at, friday, Env};
use super::super::Look;
use super::*;

/// A question about an overdue task ("Write intro"), one it is the only finding of, and one
/// without a finding ("Draft memo"), and what each is called in it.
async fn question() -> (Env, Question, String, String) {
    let e = env_at(friday()).await;
    let intro = e.add("Write intro", Some("2026-12-08"));
    let memo = e.add("Draft memo", None);
    e.tick_at(friday()).await;
    let Look::Loaded(store, loaded) = e.review.look().await.unwrap() else {
        panic!("the tasks are there");
    };
    let dismissed = store.dismissed(friday()).unwrap();
    let question = Question::new(&e.findings(), &loaded, &dismissed, friday()).unwrap();
    let name = |id: &str| {
        let shown = question.tasks.iter().find(|s| s.task.id == id).unwrap();
        shown.name.clone()
    };
    let (intro, memo) = (name(&intro.id), name(&memo.id));
    (e, question, intro, memo)
}

#[tokio::test]
async fn the_question_holds_no_description_and_few_tasks() {
    let e = env_at(friday()).await;
    let late = e.add("Write intro", Some("2026-12-08"));
    e.calendar()
        .update(|d| {
            let patch = crate::calendar_store::TaskPatch {
                description: Some("Ask Asha about the grant".to_string()),
                ..Default::default()
            };
            d.patch_task(&late.id, &patch).map(|_| ())
        })
        .unwrap();
    for i in 0..70 {
        e.add(&format!("Task {i}"), Some("2026-12-30"));
    }
    e.add(&"long ".repeat(100), Some("2026-12-20"));
    e.tick_at(friday()).await;
    let Look::Loaded(store, loaded) = e.review.look().await.unwrap() else {
        panic!("the tasks are there");
    };
    let dismissed = store.dismissed(friday()).unwrap();
    let question = Question::new(&e.findings(), &loaded, &dismissed, friday()).unwrap();
    let prompt = question.prompt();
    assert_eq!(prompt.matches("\"title\":").count(), MAX_TASKS);
    assert!(!prompt.contains("grant"), "no description");
    assert!(prompt.contains("Overdue since Tue 8 Dec"));
    assert!(prompt.contains("\"due\":\"2026-12-08\""));
    assert_eq!(question.tasks[0].task.id, late.id, "a finding's task first");
    assert!(!prompt.contains(&"long ".repeat(50)), "a title is cut");
}

#[tokio::test]
async fn an_answer_is_read_and_what_it_was_not_asked_is_left_out() {
    let (e, question, _, _) = question().await;
    let key = e.findings()[0].found.fact_key();
    let reply = r#"Here it is:
```json
{"ranking": ["s1", "s9", 4], "words": {"s1": "  The draft\n waits on\u202e this ", "s9": "x"},
 "added": "none", "reasoning": "One is late."}
```"#;
    let answer = read_pass(reply, &question).unwrap();
    assert_eq!(answer.ranking, [key.clone()]);
    assert_eq!(answer.words, [(key, "The draft waits on this".to_string())]);
    assert!(answer.added.is_empty());
    assert_eq!(answer.reasoning.as_deref(), Some("One is late."));

    for unreadable in ["", "Sorry.", "}{", "{\"ranking\": [\"s1\"", "{}", "[1]"] {
        assert_eq!(read_pass(unreadable, &question), None, "{unreadable}");
    }
    // Words too long are cut, between characters; the rule's own words are no news.
    let long = json!({ "words": { "s1": "é".repeat(400) } }).to_string();
    let words = read_pass(&long, &question).unwrap().words.remove(0).1;
    assert_eq!(words.chars().count(), MAX_WORDS_CHARS);
    assert!(words.ends_with('…'));
    let same = json!({ "words": { "s1": "Overdue since Tue 8 Dec" } }).to_string();
    assert!(read_pass(&same, &question).unwrap().words.is_empty());
    let reasoning = json!({ "ranking": [], "reasoning": "a".repeat(9_000) }).to_string();
    let kept = read_pass(&reasoning, &question).unwrap().reasoning.unwrap();
    assert_eq!(kept.chars().count(), MAX_REASONING_CHARS);
}

#[tokio::test]
async fn added_suggestions_must_name_a_task_and_a_valid_fix() {
    let (_e, question, intro, memo) = question().await;
    let added = |items: Value| {
        read_pass(&json!({ "added": items }).to_string(), &question)
            .unwrap()
            .added
    };
    let item = |task: &str, field: &str, value: &str| json!({ "task": task, "field": field, "value": value, "reason": "It is small" });
    for (task, field, value) in [
        ("NOPE-1", "priority", "high"),
        // It has a finding already.
        (intro.as_str(), "priority", "high"),
        (memo.as_str(), "title", "Another title"),
        (memo.as_str(), "priority", "highest"),
        (memo.as_str(), "priority", "none"),
        (memo.as_str(), "status", "completed"),
        (memo.as_str(), "status", "canceled"),
        (memo.as_str(), "status", "pending"),
        (memo.as_str(), "due", "tomorrow"),
        (memo.as_str(), "due", "2026-12-10"),
        (memo.as_str(), "due", "2036-12-10"),
    ] {
        let found = added(json!([item(task, field, value)]));
        assert!(found.is_empty(), "{task} {field} {value}");
    }
    assert!(added(json!([{ "task": memo, "field": "priority", "value": "high" }])).is_empty());
    assert!(added(json!([3, null, "x", {}])).is_empty());

    for (field, value, wanted) in [
        ("due", "2026-12-14", FixField::Due),
        ("status", "in_progress", FixField::Status),
        ("priority", "high", FixField::Priority),
    ] {
        // Two about one task are one.
        let items = json!([item(&memo, field, value), item(&memo, "priority", "low")]);
        let found = added(items);
        assert_eq!(found.len(), 1);
        let fix = found[0].fix.as_ref().unwrap();
        assert_eq!((fix.field, fix.value.as_str()), (wanted, value));
        assert_eq!(found[0].rule, Rule::Model);
        assert_eq!(found[0].reason, "It is small");
    }
}

#[tokio::test]
async fn a_task_whose_suggestion_was_set_aside_gets_none_from_the_model() {
    let (e, _, _, memo) = question().await;
    let memo_id = e.calendar().load().unwrap().tasks;
    let memo_id = memo_id.iter().find(|t| t.title == "Draft memo").unwrap();
    let Look::Loaded(_, loaded) = e.review.look().await.unwrap() else {
        panic!("the tasks are there");
    };
    let aside = HashSet::from([(Rule::Overdue, memo_id.id.clone(), sha_hex("then"))]);
    let question = Question::new(&e.findings(), &loaded, &aside, friday()).unwrap();
    let reply = json!({ "added": [{
        "task": memo, "field": "priority", "value": "high", "reason": "It is small"
    }] });
    let answer = read_pass(&reply.to_string(), &question).unwrap();
    assert!(answer.added.is_empty());
}

#[test]
fn the_start_of_a_reply_is_cut_between_characters() {
    assert_eq!(start_of("short"), "short");
    let long = format!("a{}", "é".repeat(3_000));
    assert_eq!(start_of(&long).len(), MAX_REPLY_BYTES - 1);
}
