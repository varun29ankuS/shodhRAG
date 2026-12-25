use super::*;
use serde::Deserialize;
use serde_json::Value;

/// Friday 11 December 2026, at noon on this computer.
fn noon(day: NaiveDate) -> DateTime<Utc> {
    Local
        .from_local_datetime(&day.and_hms_opt(12, 0, 0).unwrap())
        .earliest()
        .unwrap()
        .with_timezone(&Utc)
}

#[derive(Deserialize)]
struct Table {
    today: NaiveDate,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    tasks: Vec<Value>,
    #[serde(default)]
    links: Vec<(String, String, String)>,
    #[serde(default)]
    projects: Vec<Value>,
    #[serde(default)]
    waits: Vec<Wait>,
    #[serde(default)]
    duplicates: Vec<(String, String)>,
    want: Vec<Want>,
}

#[derive(Deserialize)]
struct Wait {
    task: String,
    run: String,
    days: i64,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Want {
    task: String,
    rule: Rule,
    fix: Option<Fix>,
    reason: String,
}

fn text(value: &Value, name: &str) -> Option<String> {
    value[name].as_str().map(str::to_string)
}

/// A task of the table: its id is its key, and what it leaves out is as for a new one.
fn task(row: &Value, now: DateTime<Utc>) -> TodoItem {
    let id = text(row, "id").unwrap();
    let closed = row["closedDaysAgo"]
        .as_i64()
        .map(|days| (now - TimeDelta::days(days)).to_rfc3339());
    let mut task: TodoItem = serde_json::from_value(json!({
        "id": id, "title": id, "key": id, "createdAt": "", "updatedAt": "",
    }))
    .unwrap();
    task.title = text(row, "title").unwrap_or(task.title);
    task.status = text(row, "status").unwrap_or(task.status);
    task.due_date = text(row, "dueDate");
    task.project_id = text(row, "projectId");
    task.parent_id = text(row, "parentId");
    task.completed_at = closed;
    task
}

fn link(from: &str, kind: &str, to: &str) -> TaskLinkView {
    TaskLinkView {
        from: from.to_string(),
        kind: kind.to_string(),
        to: to.to_string(),
        from_key: from.to_string(),
        from_title: from.to_string(),
        to_key: to.to_string(),
        to_title: to.to_string(),
    }
}

fn project(row: &Value) -> ProjectSummary {
    ProjectSummary {
        id: text(row, "id").unwrap(),
        workspace_id: "w".to_string(),
        name: text(row, "name").unwrap(),
        description: String::new(),
        status: text(row, "status").unwrap(),
        lead: None,
        target_date: text(row, "targetDate"),
        archived_at: text(row, "archivedAt"),
        created_at: String::new(),
        updated_at: String::new(),
        counts: Default::default(),
    }
}

#[test]
fn review_rules_match_the_fixture_table() {
    let table: Table = serde_json::from_str(include_str!("fixtures/tasks.json")).unwrap();
    let now = noon(table.today);
    let mut seen: HashSet<Rule> = HashSet::new();
    for case in table.cases {
        let tasks: Vec<TodoItem> = case.tasks.iter().map(|row| task(row, now)).collect();
        let links: Vec<TaskLinkView> = case
            .links
            .iter()
            .map(|(from, kind, to)| link(from, kind, to))
            .collect();
        let projects: Vec<ProjectSummary> = case.projects.iter().map(project).collect();
        let waits: Vec<RepeatWait> = case
            .waits
            .iter()
            .map(|w| RepeatWait {
                task_id: w.task.clone(),
                run_id: w.run.clone(),
                since: now - TimeDelta::days(w.days),
            })
            .collect();
        let rules = Rules::new(Facts {
            tasks: &tasks,
            links: &links,
            projects: &projects,
            waits: &waits,
            duplicates: &case.duplicates,
            now,
            today: table.today,
        });
        let findings = rules.findings();
        for found in &findings {
            assert_eq!(
                rules
                    .check(found.rule, &found.task_id, found.other_id.as_deref())
                    .as_ref(),
                Some(found),
                "{}: its own rule says the same again",
                case.name
            );
            seen.insert(found.rule);
        }
        let got: Vec<Want> = findings
            .into_iter()
            .map(|f| Want {
                task: f.task_id,
                rule: f.rule,
                fix: f.fix,
                reason: f.reason,
            })
            .collect();
        assert_eq!(got, case.want, "{}", case.name);
    }
    assert_eq!(seen.len(), RULES.len(), "every rule has a case");
}

/// The key of `rule` for the first task, or `None` when it no longer holds.
fn key_of(rule: Rule, tasks: &[TodoItem], links: &[TaskLinkView]) -> Option<String> {
    let today = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
    let facts = Facts {
        tasks,
        links,
        projects: &[],
        waits: &[],
        duplicates: &[],
        now: noon(today),
        today,
    };
    let other = tasks.get(1).map(|t| t.id.as_str());
    Rules::new(facts)
        .check(rule, &tasks[0].id, other)
        .map(|f| f.value_key)
}

#[test]
fn a_findings_key_follows_the_facts_that_fired_it() {
    let now = Utc::now();
    let row = |id: &str, title: &str, due: &str| {
        task(
            &json!({"id": id, "title": title, "dueDate": due, "projectId": "p"}),
            now,
        )
    };
    let mut tasks = vec![
        row("a", "Run the baselines", "2026-12-09"),
        row("b", "Run baselines", "2026-12-20"),
    ];
    let overdue = key_of(Rule::Overdue, &tasks, &[]);
    let duplicate = key_of(Rule::Duplicate, &tasks, &[]);
    assert!(overdue.is_some() && duplicate.is_some());

    tasks[0].description = "More to say".to_string();
    tasks[0].priority = "high".to_string();
    assert_eq!(key_of(Rule::Overdue, &tasks, &[]), overdue);
    tasks[0].title = "  run the BASELINES ".to_string();
    assert_eq!(key_of(Rule::Duplicate, &tasks, &[]), duplicate);

    tasks[1].title = "Run ablations".to_string();
    assert_ne!(key_of(Rule::Duplicate, &tasks, &[]), duplicate);
    tasks[0].due_date = Some("2026-12-08".to_string());
    let moved = key_of(Rule::Overdue, &tasks, &[]);
    assert!(moved.is_some());
    assert_ne!(moved, overdue, "another due date is another fact");

    let links = [link("b", "blocks", "a")];
    let blocked = key_of(Rule::DueBeforeBlocker, &tasks, &links);
    assert!(blocked.is_some());
    tasks[1].due_date = Some("2026-12-21".to_string());
    assert_ne!(key_of(Rule::DueBeforeBlocker, &tasks, &links), blocked);
}

#[test]
fn a_moved_due_date_is_written_as_it_was_at_the_same_local_time() {
    let day = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
    assert_eq!(on_day("2026-12-09", day).unwrap(), "2026-12-14");
    assert_eq!(on_day("2026-12-09T17:30", day).unwrap(), "2026-12-14T17:30");
    assert_eq!(
        on_day("2026-12-09 17:30:05", day).unwrap(),
        "2026-12-14 17:30:05"
    );
    let at = |d: u32| {
        Local
            .with_ymd_and_hms(2026, 12, d, 17, 30, 0)
            .earliest()
            .unwrap()
    };
    let utc = |d: u32| {
        at(d)
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    };
    assert_eq!(on_day(&utc(9), day).unwrap(), utc(14));
    let offset = |d: u32| at(d).to_rfc3339_opts(SecondsFormat::Secs, false);
    assert_eq!(on_day(&offset(9), day).unwrap(), offset(14));
}

#[test]
fn counts_read_in_rule_order() {
    let rules = [
        Rule::RepeatWaiting,
        Rule::Overdue,
        Rule::Duplicate,
        Rule::Overdue,
    ];
    assert_eq!(
        counts(&rules, ", "),
        "2 overdue, 1 duplicate, 1 waiting on you"
    );
    assert_eq!(counts(&[], ", "), "");
}
