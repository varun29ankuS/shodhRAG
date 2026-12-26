//! Sample statuses for the launch test's tour (`launch_probe.rs`): the connector pages in
//! states that would otherwise need someone's account. Nothing is saved or asked for.

use chrono::Utc;
use serde_json::{json, Value};
use shodh_rag::connectors::calendar::feed::FeedError;

use shodh_rag::connectors::zotero::api::{Library, ZoteroError};
use shodh_rag::connectors::zotero::kept::{Counts, FileState};
use shodh_rag::connectors::zotero::paper::Part;
use shodh_rag::connectors::zotero::sync::SyncError;

use super::calendar::{
    CalendarStatus, CalendarView, Colour, LinkedCalendar, Problem, CALENDAR_STATUS_EVENT,
};
use super::zotero::{ChosenLibrary, Trouble, ZoteroStatus, ZOTERO_STATUS_EVENT};

/// The status each connector's page shows in the scene `view`, by its event; `None` for any
/// other view, which shows this computer's own.
pub fn statuses(view: &str) -> Option<Value> {
    let sample = |event: &str, status: Value| Some(json!({ event: status }));
    match view {
        "connector-calendar-setup" => sample(CALENDAR_STATUS_EVENT, json!(calendars(&[]))),
        "connector-calendar" => sample(
            CALENDAR_STATUS_EVENT,
            json!(calendars(&[
                ("Work", Colour::Blue, "calendar.google.com", Some(10), None),
                ("Family", Colour::Green, "outlook.live.com", None, None),
            ])),
        ),
        "connector-calendar-error" => sample(
            CALENDAR_STATUS_EVENT,
            json!(calendars(&[(
                "Work",
                Colour::Blue,
                "calendar.google.com",
                None,
                Some(FeedError::AddressRefused),
            )])),
        ),
        "connector-zotero-setup" => sample(ZOTERO_STATUS_EVENT, json!(zotero(false, None))),
        "connector-zotero" => sample(ZOTERO_STATUS_EVENT, json!(zotero(true, None))),
        "connector-zotero-error" => sample(
            ZOTERO_STATUS_EVENT,
            json!(zotero(true, Some(SyncError::Zotero(ZoteroError::Off)))),
        ),
        _ => None,
    }
}

fn zotero(connected: bool, problem: Option<SyncError>) -> ZoteroStatus {
    let mut status = ZoteroStatus {
        libraries: Vec::new(),
        counts: Counts::default(),
        updated: None,
        progress: None,
        problem: problem.map(Into::into),
        trouble: Vec::new(),
    };
    if connected {
        status.libraries.push(ChosenLibrary {
            library: Library::Mine,
            name: String::new(),
            part: Part::Whole,
        });
        status.counts = Counts {
            papers: 128,
            read: 117,
            not_downloaded: 1,
            ..Counts::default()
        };
        status.updated = Some(Utc::now());
        status.trouble.push(Trouble {
            paper: "Attention Is All You Need".into(),
            file: "Vaswani et al. - 2017 - Attention Is All You Need.pdf".into(),
            link: "zotero://select/library/items/SAMPLE01".into(),
            state: FileState::NotDownloaded,
        });
    }
    status
}

type SampleCalendar<'a> = (&'a str, Colour, &'a str, Option<u16>, Option<FeedError>);

fn calendars(samples: &[SampleCalendar]) -> CalendarStatus {
    CalendarStatus {
        local_only: false,
        calendars: samples
            .iter()
            .map(
                |(name, colour, host, remind_minutes, problem)| CalendarView {
                    calendar: LinkedCalendar {
                        id: format!("sample-{}", name.to_lowercase()),
                        name: name.to_string(),
                        colour: *colour,
                        host: host.to_string(),
                        remind_minutes: *remind_minutes,
                    },
                    updated: Some(Utc::now()),
                    problem: problem.map(|kind| Problem {
                        kind,
                        text: kind.to_string(),
                    }),
                    unread: 0,
                },
            )
            .collect(),
    }
}
