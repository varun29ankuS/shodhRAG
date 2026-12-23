//! Sample statuses for the launch test's tour (`launch_probe.rs`): the connector pages in
//! states that would otherwise need someone's account. Nothing is saved or asked for.

use chrono::Utc;
use serde_json::{json, Value};
use shodh_rag::connectors::calendar::feed::FeedError;

use super::calendar::{
    CalendarStatus, CalendarView, Colour, LinkedCalendar, Problem, CALENDAR_STATUS_EVENT,
};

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
        _ => None,
    }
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
