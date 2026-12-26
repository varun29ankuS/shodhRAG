//! Calendar files as real services write them, checked against dates worked out by hand from
//! the zones' published rules, and RFC 5545's own examples.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use chrono_tz::{America::New_York, Asia::Kolkata, Europe::Berlin};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::address::{AddressError, SecretAddress};
use super::expand::{expand, merge_busy, Moment, Window};
use super::feed::{fetch, restricted, FeedError, Fetch, Validators};
use super::parse::{parse, Calendar};
use super::zone::Zone;
use crate::harness::web::client::testing::FakeResolver;
use crate::harness::web::client::{
    HttpRequest, HttpResponse, HttpTransport, ReqwestTransport, SafeClient, WebError,
};

pub(super) fn file(body: &str) -> String {
    let text = format!(
        "BEGIN:VCALENDAR\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\nVERSION:2.0\n\
         CALSCALE:GREGORIAN\nMETHOD:PUBLISH\nX-WR-CALNAME:Work\nX-WR-TIMEZONE:Asia/Kolkata\n\
         {}\nEND:VCALENDAR\n",
        body.trim()
    );
    text.replace('\n', "\r\n")
}

fn read(body: &str) -> Calendar {
    parse(&file(body)).expect("a readable calendar")
}

fn utc(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .expect("a moment")
        .with_timezone(&Utc)
}

fn window(calendar: &Calendar, from: &str, to: &str) -> Window {
    expand(calendar, utc(from), utc(to), &Kolkata)
}

/// Starts in the window: `2026-03-10T13:00Z` or `2026-03-10`.
fn starts(calendar: &Calendar, from: &str, to: &str) -> Vec<String> {
    let window = window(calendar, from, to);
    assert!(window.complete);
    window.occurrences.iter().map(|o| shown(o.start)).collect()
}

fn shown(moment: Moment) -> String {
    match moment {
        Moment::Day(day) => day.to_string(),
        Moment::At(at) => at.format("%Y-%m-%dT%H:%MZ").to_string(),
    }
}

/// `title start` of every occurrence in the window.
fn titled(calendar: &Calendar, from: &str, to: &str) -> Vec<String> {
    window(calendar, from, to)
        .occurrences
        .iter()
        .map(|o| format!("{} {}", o.details.title, shown(o.start)))
        .collect()
}

#[test]
fn a_weekly_meeting_keeps_its_wall_time_when_clocks_change() {
    // New York moves its clocks forward on 8 March 2026.
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;TZID=America/New_York:20260224T090000\n\
         DTEND;TZID=America/New_York:20260224T093000\nRRULE:FREQ=WEEKLY;BYDAY=TU\n\
         UID:weekly@google.com\nSUMMARY:Stand-up\nEND:VEVENT",
    );
    assert_eq!(calendar.name.as_deref(), Some("Work"));
    assert_eq!(
        starts(&calendar, "2026-02-20T00:00:00Z", "2026-03-20T00:00:00Z"),
        [
            "2026-02-24T14:00Z",
            "2026-03-03T14:00Z",
            "2026-03-10T13:00Z",
            "2026-03-17T13:00Z"
        ]
    );
}

#[test]
fn a_time_the_clock_change_skips_moves_forward_and_a_repeated_one_is_the_first() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;TZID=America/New_York:20260307T023000\nDURATION:PT15M\n\
         RRULE:FREQ=DAILY;COUNT=3\nUID:skip\nSUMMARY:Backup\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART;TZID=America/New_York:20261101T013000\nDURATION:PT15M\n\
         UID:twice\nSUMMARY:Night shift\nEND:VEVENT",
    );
    assert_eq!(
        starts(&calendar, "2026-03-01T00:00:00Z", "2026-03-20T00:00:00Z"),
        [
            "2026-03-07T07:30Z",
            "2026-03-08T07:30Z",
            "2026-03-09T06:30Z"
        ]
    );
    assert_eq!(
        starts(&calendar, "2026-10-30T00:00:00Z", "2026-11-05T00:00:00Z"),
        ["2026-11-01T05:30Z"]
    );
}

#[test]
fn an_end_given_in_utc_counts_in_the_events_own_zone() {
    // 3 November 2026 at 09:00 in New York is 14:00 UTC: clocks went back on the 1st.
    let rule = |until: &str| {
        read(&format!(
            "BEGIN:VEVENT\nDTSTART;TZID=America/New_York:20261020T090000\nDURATION:PT1H\n\
             RRULE:FREQ=WEEKLY;UNTIL={until}\nUID:u\nSUMMARY:Class\nEND:VEVENT"
        ))
    };
    let all = [
        "2026-10-20T13:00Z",
        "2026-10-27T13:00Z",
        "2026-11-03T14:00Z",
    ];
    let (from, to) = ("2026-10-01T00:00:00Z", "2026-12-01T00:00:00Z");
    assert_eq!(starts(&rule("20261103T140000Z"), from, to), all);
    assert_eq!(starts(&rule("20261103T135959Z"), from, to), all[..2]);
    // A day counts to its end.
    assert_eq!(starts(&rule("20261103"), from, to), all);
}

#[test]
fn moved_cancelled_added_and_excluded_occurrences() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;TZID=Europe/Berlin:20260601T100000\n\
         DTEND;TZID=Europe/Berlin:20260601T110000\nRRULE:FREQ=DAILY;COUNT=6\n\
         EXDATE;TZID=Europe/Berlin:20260602T100000\nRDATE;TZID=Europe/Berlin:20260610T150000\n\
         UID:series\nSEQUENCE:3\nSUMMARY:Review\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART;TZID=Europe/Berlin:20260603T160000\n\
         DTEND;TZID=Europe/Berlin:20260603T180000\n\
         RECURRENCE-ID;TZID=Europe/Berlin:20260603T100000\nUID:series\nSEQUENCE:0\n\
         SUMMARY:Review (long)\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20260604T080000Z\nRECURRENCE-ID:20260604T080000Z\n\
         UID:series\nSTATUS:CANCELLED\nSUMMARY:Review\nEND:VEVENT",
    );
    assert_eq!(
        titled(&calendar, "2026-06-01T00:00:00Z", "2026-07-01T00:00:00Z"),
        [
            "Review 2026-06-01T08:00Z",
            "Review (long) 2026-06-03T14:00Z",
            "Review 2026-06-05T08:00Z",
            "Review 2026-06-06T08:00Z",
            "Review 2026-06-10T13:00Z",
        ]
    );
}

#[test]
fn two_series_changed_at_the_same_moment_keep_their_own_changes() {
    let series = |uid: &str, title: &str, moved: &str| {
        format!(
            "BEGIN:VEVENT\nDTSTART:20260601T090000Z\nDTEND:20260601T100000Z\n\
             RRULE:FREQ=DAILY;COUNT=2\nUID:{uid}\nSUMMARY:{title}\nEND:VEVENT\n\
             BEGIN:VEVENT\nDTSTART:{moved}\nDURATION:PT1H\nRECURRENCE-ID:20260602T090000Z\n\
             UID:{uid}\nSUMMARY:{title} moved\nEND:VEVENT\n"
        )
    };
    let calendar = read(&format!(
        "{}{}",
        series("a", "A", "20260602T120000Z"),
        series("b", "B", "20260602T150000Z")
    ));
    let mut found = titled(&calendar, "2026-06-01T00:00:00Z", "2026-06-10T00:00:00Z");
    found.sort();
    assert_eq!(
        found,
        [
            "A 2026-06-01T09:00Z",
            "A moved 2026-06-02T12:00Z",
            "B 2026-06-01T09:00Z",
            "B moved 2026-06-02T15:00Z"
        ]
    );
}

#[test]
fn an_occurrence_moved_into_or_out_of_the_window_is_placed_where_it_went() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART:20260105T090000Z\nDURATION:PT1H\nRRULE:FREQ=MONTHLY\n\
         UID:m\nSUMMARY:Board\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20260620T090000Z\nDURATION:PT1H\nRECURRENCE-ID:20260505T090000Z\n\
         UID:m\nSUMMARY:Board late\nEND:VEVENT",
    );
    assert_eq!(
        titled(&calendar, "2026-05-01T00:00:00Z", "2026-06-01T00:00:00Z"),
        Vec::<String>::new()
    );
    assert_eq!(
        titled(&calendar, "2026-06-01T00:00:00Z", "2026-07-01T00:00:00Z"),
        ["Board 2026-06-05T09:00Z", "Board late 2026-06-20T09:00Z"]
    );
}

#[test]
fn a_change_to_this_and_later_occurrences() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;TZID=Europe/Berlin:20260601T100000\nDURATION:PT1H\n\
         RRULE:FREQ=WEEKLY;COUNT=4\nUID:s\nSUMMARY:Old\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART;TZID=Europe/Berlin:20260616T113000\nDURATION:PT2H\n\
         RECURRENCE-ID;RANGE=THISANDFUTURE;TZID=Europe/Berlin:20260615T100000\nUID:s\n\
         SUMMARY:New\nEND:VEVENT",
    );
    assert_eq!(
        titled(&calendar, "2026-06-01T00:00:00Z", "2026-07-01T00:00:00Z"),
        [
            "Old 2026-06-01T08:00Z",
            "Old 2026-06-08T08:00Z",
            "New 2026-06-16T09:30Z",
            "New 2026-06-23T09:30Z"
        ]
    );
}

#[test]
fn whole_days_are_the_same_date_everywhere_and_end_on_the_day_before_dtend() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;VALUE=DATE:20260810\nDTEND;VALUE=DATE:20260813\nUID:trip\n\
         TRANSP:TRANSPARENT\nSUMMARY:Trip\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART;VALUE=DATE:20240229\nRRULE:FREQ=YEARLY\nUID:leap\n\
         SUMMARY:Leap day\nEND:VEVENT",
    );
    // The last day only: 12 August in India.
    let last = window(&calendar, "2026-08-11T18:30:00Z", "2026-08-12T18:30:00Z");
    let trip = last.occurrences.first().expect("still on");
    let day = |d| Moment::Day(NaiveDate::from_ymd_opt(2026, 8, d).expect("a date"));
    assert_eq!((trip.start, trip.end), (day(10), day(13)));
    assert!(!trip.details.busy);
    // The day after it.
    assert!(
        window(&calendar, "2026-08-12T18:30:00Z", "2026-08-13T18:30:00Z")
            .occurrences
            .is_empty()
    );
    assert_eq!(
        starts(&calendar, "2024-01-01T00:00:00Z", "2033-01-01T00:00:00Z"),
        ["2024-02-29", "2026-08-10", "2028-02-29", "2032-02-29"]
    );
}

#[test]
fn a_first_date_the_rule_does_not_give_still_happens_and_is_counted() {
    // Wednesday, then Mondays and Fridays: four in all.
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART:20260107T100000Z\nDURATION:PT1H\n\
         RRULE:FREQ=WEEKLY;BYDAY=MO,FR;COUNT=4\nUID:c\nSUMMARY:Gym\nEND:VEVENT",
    );
    assert_eq!(
        starts(&calendar, "2026-01-01T00:00:00Z", "2026-03-01T00:00:00Z"),
        [
            "2026-01-07T10:00Z",
            "2026-01-09T10:00Z",
            "2026-01-12T10:00Z",
            "2026-01-16T10:00Z"
        ]
    );
}

#[test]
fn rules_from_the_standard_give_the_dates_the_standard_lists() {
    let dates = |rule: &str, start: &str| -> Vec<String> {
        let calendar = read(&format!(
            "BEGIN:VEVENT\nDTSTART;TZID=America/New_York:{start}T090000\nDURATION:PT1H\n\
             RRULE:{rule}\nUID:rfc\nSUMMARY:x\nEND:VEVENT"
        ));
        let found = expand(
            &calendar,
            utc("1997-01-01T00:00:00Z"),
            utc("1998-03-01T00:00:00Z"),
            &New_York,
        );
        assert!(found.complete);
        found
            .occurrences
            .iter()
            .map(|o| {
                o.start
                    .instant(&New_York)
                    .with_timezone(&New_York)
                    .format("%m-%d %H")
                    .to_string()
            })
            .collect()
    };
    // The week's first day matters.
    assert_eq!(
        dates(
            "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO",
            "19970805"
        ),
        ["08-05 09", "08-10 09", "08-19 09", "08-24 09"]
    );
    assert_eq!(
        dates(
            "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
            "19970805"
        ),
        ["08-05 09", "08-17 09", "08-19 09", "08-31 09"]
    );
    // The second to last weekday of the month.
    assert_eq!(
        dates(
            "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-2;COUNT=4",
            "19970929"
        ),
        ["09-29 09", "10-30 09", "11-27 09", "12-30 09"]
    );
    // The third to last day of the month.
    assert_eq!(
        dates("FREQ=MONTHLY;BYMONTHDAY=-3;COUNT=5", "19970928"),
        ["09-28 09", "10-29 09", "11-28 09", "12-29 09", "01-29 09"]
    );
    // Every Friday the 13th, after a first date that is not one.
    assert_eq!(
        dates("FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13", "19970902"),
        ["09-02 09", "02-13 09"]
    );
}

#[test]
fn starting_late_in_a_long_series_gives_the_same_dates_as_walking_it() {
    for rule in [
        "FREQ=DAILY",
        "FREQ=DAILY;INTERVAL=3",
        "FREQ=DAILY;BYDAY=MO,WE,FR;BYMONTH=1,6,12",
        "FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,SU;WKST=SU",
        "FREQ=WEEKLY;INTERVAL=3;BYDAY=MO,FR",
        "FREQ=HOURLY;INTERVAL=7",
        "FREQ=MONTHLY;BYDAY=-1FR",
    ] {
        let calendar = read(&format!(
            "BEGIN:VEVENT\nDTSTART;TZID=Europe/Berlin:20230103T100000\nDURATION:PT30M\n\
             RRULE:{rule}\nUID:long\nSUMMARY:x\nEND:VEVENT"
        ));
        let walked: Vec<String> = starts(&calendar, "2023-01-01T00:00:00Z", "2026-07-15T00:00:00Z")
            .into_iter()
            .filter(|at| at.as_str() >= "2026-06-01")
            .collect();
        assert!(!walked.is_empty(), "{rule}");
        assert_eq!(
            starts(&calendar, "2026-06-01T00:00:00Z", "2026-07-15T00:00:00Z"),
            walked,
            "{rule}"
        );
    }
}

/// An Outlook export: a zone only this file knows, with rules since 1601.
const OUTLOOK: &str = "BEGIN:VTIMEZONE\nTZID:Customized Time Zone 7\nBEGIN:STANDARD\n\
    DTSTART:16010101T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\n\
    RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10\nEND:STANDARD\nBEGIN:DAYLIGHT\n\
    DTSTART:16010101T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\n\
    RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3\nEND:DAYLIGHT\nEND:VTIMEZONE\n";

#[test]
fn a_zone_the_file_defines_is_followed_like_the_real_one() {
    let calendar = read(&format!(
        "{OUTLOOK}BEGIN:VEVENT\nDTSTART;TZID=Customized Time Zone 7:20260301T100000\n\
         DTEND;TZID=Customized Time Zone 7:20260301T110000\nRRULE:FREQ=MONTHLY\n\
         UID:040000008200E00074C5B7101A82E008\nSUMMARY:Abstimmung\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART;TZID=Customized Time Zone 7:20260329T023000\nDURATION:PT5M\n\
         UID:gap\nSUMMARY:Gap\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART;TZID=Customized Time Zone 7:20261025T023000\nDURATION:PT5M\n\
         UID:twice\nSUMMARY:Twice\nEND:VEVENT"
    ));
    let zone = |y, m, d, h, min| {
        Berlin
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .earliest()
            .expect("a time in Berlin")
            .with_timezone(&Utc)
            .format("%Y-%m-%dT%H:%MZ")
            .to_string()
    };
    let found = titled(&calendar, "2026-03-01T00:00:00Z", "2026-12-15T00:00:00Z");
    let months: Vec<String> = (3..=12)
        .map(|m| format!("Abstimmung {}", zone(2026, m, 1, 10, 0)))
        .collect();
    for month in &months {
        assert!(found.contains(month), "{month} in {found:?}");
    }
    assert!(
        found.contains(&"Gap 2026-03-29T01:30Z".to_string()),
        "{found:?}"
    );
    assert!(
        found.contains(&format!("Twice {}", zone(2026, 10, 25, 2, 30))),
        "{found:?}"
    );
    assert_eq!(found.len(), months.len() + 2);
}

#[test]
fn windows_names_are_known_and_an_unknown_zone_is_said_to_be_unknown() {
    assert_eq!(
        Zone::of_name("W. Europe Standard Time"),
        Some(Zone::Named(Berlin))
    );
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;TZID=India Standard Time:20260601T100000\nDURATION:PT1H\n\
         UID:in\nSUMMARY:India\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART;TZID=Office of the Moon:20260602T100000\nDURATION:PT1H\n\
         UID:moon\nSUMMARY:Moon\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20260603T100000\nDURATION:PT1H\nUID:f\nSUMMARY:Floating\n\
         END:VEVENT",
    );
    let found = window(&calendar, "2026-06-01T00:00:00Z", "2026-07-01T00:00:00Z");
    let seen: Vec<(String, bool)> = found
        .occurrences
        .iter()
        .map(|o| (shown(o.start), o.zone_unknown))
        .collect();
    assert_eq!(
        seen,
        [
            ("2026-06-01T04:30Z".to_string(), false),
            ("2026-06-02T04:30Z".to_string(), true),
            ("2026-06-03T04:30Z".to_string(), false),
        ]
    );
}

#[test]
fn outlooks_midnight_to_midnight_days_are_whole_days() {
    // Across Berlin's change to summer time: 47 hours.
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;TZID=W. Europe Standard Time:20260328T000000\n\
         DTEND;TZID=W. Europe Standard Time:20260330T000000\nUID:o\nSUMMARY:Messe\n\
         X-MICROSOFT-CDO-BUSYSTATUS:FREE\nX-MICROSOFT-CDO-ALLDAYEVENT:TRUE\nEND:VEVENT",
    );
    let found = window(&calendar, "2026-03-01T00:00:00Z", "2026-04-15T00:00:00Z");
    let event = found.occurrences.first().expect("one event");
    assert_eq!(
        (shown(event.start), shown(event.end)),
        ("2026-03-28".into(), "2026-03-30".into())
    );
    assert!(!event.details.busy);
}

#[test]
fn a_day_long_duration_is_a_calendar_day_and_an_end_is_elapsed_time() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART;TZID=America/New_York:20260307T120000\nDURATION:P1D\n\
         UID:d\nSUMMARY:On call\nEND:VEVENT",
    );
    let found = window(&calendar, "2026-03-01T00:00:00Z", "2026-03-20T00:00:00Z");
    // Noon to noon, across the change: 23 hours.
    assert_eq!(shown(found.occurrences[0].start), "2026-03-07T17:00Z");
    assert_eq!(shown(found.occurrences[0].end), "2026-03-08T16:00Z");
}

#[test]
fn a_cancelled_event_and_an_older_version_are_not_shown() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART:20260601T090000Z\nUID:x\nSEQUENCE:1\nSUMMARY:Old\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20260602T090000Z\nUID:x\nSEQUENCE:2\nSUMMARY:Newer\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20260603T090000Z\nRRULE:FREQ=DAILY\nUID:y\nSTATUS:CANCELLED\n\
         SUMMARY:Off\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20260604T090000Z\nUID:y\nRECURRENCE-ID:20260604T090000Z\n\
         SUMMARY:Off too\nEND:VEVENT",
    );
    assert_eq!(
        titled(&calendar, "2026-06-01T00:00:00Z", "2026-06-10T00:00:00Z"),
        ["Newer 2026-06-02T09:00Z"]
    );
}

#[test]
fn an_occurrence_keeps_its_id_when_it_moves() {
    let body = |moved: &str| {
        read(&format!(
            "BEGIN:VEVENT\nDTSTART:20260601T090000Z\nRRULE:FREQ=DAILY;COUNT=2\nUID:i\nEND:VEVENT\n{moved}"
        ))
    };
    let id = |calendar: &Calendar| {
        window(calendar, "2026-06-02T00:00:00Z", "2026-06-03T00:00:00Z").occurrences[0]
            .id
            .clone()
    };
    let moved = body(
        "BEGIN:VEVENT\nDTSTART:20260602T170000Z\nRECURRENCE-ID:20260602T090000Z\nUID:i\nEND:VEVENT",
    );
    assert_eq!(id(&body("")), id(&moved));
}

#[test]
fn a_hostile_rule_costs_little_and_is_reported() {
    let endless = "BEGIN:VEVENT\nDTSTART:20000101T000000Z\nRRULE:FREQ=SECONDLY\nUID:s\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20000101T000000Z\nRRULE:FREQ=SECONDLY;COUNT=4000000000\nUID:c\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20000101T000000Z\nRRULE:FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30\nUID:n\nEND:VEVENT\n";
    let calendar = read(endless);
    let began = Instant::now();
    let found = window(&calendar, "2026-06-01T00:00:00Z", "2026-07-01T00:00:00Z");
    assert!(!found.complete);
    assert!(found.occurrences.len() <= 20_000);
    assert!(began.elapsed().as_secs() < 30, "{:?}", began.elapsed());
}

#[test]
fn a_rule_nobody_can_follow_leaves_the_first_date_and_is_counted() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART:20260601T090000Z\nRRULE:FREQ=FORTNIGHTLY\nUID:a\nSUMMARY:A\nEND:VEVENT\n\
         BEGIN:VEVENT\nDTSTART:20260602T090000Z\nRRULE:RSCALE=HEBREW;FREQ=YEARLY\nUID:b\nSUMMARY:B\nEND:VEVENT\n\
         BEGIN:VEVENT\nUID:c\nSUMMARY:No start\nEND:VEVENT",
    );
    assert_eq!(calendar.unread, 3);
    assert_eq!(
        titled(&calendar, "2026-01-01T00:00:00Z", "2028-01-01T00:00:00Z"),
        ["A 2026-06-01T09:00Z", "B 2026-06-02T09:00Z"]
    );
}

#[test]
fn what_an_event_says_is_read_as_plain_text() {
    let calendar = read(
        "BEGIN:VEVENT\nDTSTART:20260601T090000Z\nUID:t\n\
         SUMMARY:Budget\\, Q3\\; final\u{202e}\n\
         LOCATION:Room 4\\nThird floor\n\
         DESCRIPTION:<p>See <b>the draft</b></p><script>steal()</script><br>Bring num\n bers\n\
         X-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij\n\
         ORGANIZER;CN=Asha Rao:mailto:asha@example.com\n\
         ATTENDEE;CUTYPE=INDIVIDUAL;PARTSTAT=ACCEPTED;CN=Ben;X-NUM-GUESTS=0:mailto:ben@example.com\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:kim@example.com\nEND:VEVENT",
    );
    let found = window(&calendar, "2026-06-01T00:00:00Z", "2026-06-02T00:00:00Z");
    let details = &found.occurrences[0].details;
    assert_eq!(details.title, "Budget, Q3; final");
    assert_eq!(details.place, "Room 4 Third floor");
    assert!(details.description.contains("the draft"), "{details:?}");
    assert!(details.description.contains("Bring numbers"), "{details:?}");
    assert!(!details.description.contains("steal"), "{details:?}");
    assert_eq!(
        details.link.as_deref(),
        Some("https://meet.google.com/abc-defg-hij")
    );
    assert_eq!(details.people, ["Asha Rao", "Ben", "kim@example.com"]);
    assert!(details.busy);
}

#[test]
fn a_file_cut_short_is_not_a_calendar_with_fewer_events() {
    let whole = file("BEGIN:VEVENT\nDTSTART:20260601T090000Z\nUID:t\nEND:VEVENT");
    assert!(parse(&whole).is_ok());
    let cut = whole.split("END:VEVENT").next().expect("a start");
    assert!(parse(cut).is_err());
    assert!(parse("<html></html>").is_err());
}

#[test]
fn busy_times_join_up() {
    let at = |h: u32, m: u32| {
        Utc.with_ymd_and_hms(2026, 6, 1, h, m, 0)
            .single()
            .expect("a time")
    };
    assert_eq!(
        merge_busy(vec![
            (at(13, 0), at(14, 0)),
            (at(9, 0), at(10, 0)),
            (at(9, 30), at(9, 45)),
            (at(10, 0), at(11, 0)),
            (at(12, 0), at(12, 0)),
        ]),
        [(at(9, 0), at(11, 0)), (at(13, 0), at(14, 0))]
    );
}

#[test]
fn addresses_are_https_and_never_printed() {
    let secret =
        "webcal://calendar.google.com/calendar/ical/me%40example.com/private-0123abcd/basic.ics";
    let address = SecretAddress::parse(&format!("  {secret}\n")).expect("an address");
    assert_eq!(address.expose(), secret.replace("webcal", "https"));
    assert_eq!(address.host(), "calendar.google.com");
    let printed = format!("{address:?}");
    assert!(
        !printed.contains("0123abcd") && !printed.contains("example.com"),
        "{printed}"
    );
    for (pasted, error) in [
        ("", AddressError::Empty),
        ("my calendar", AddressError::NotAnAddress),
        ("ftp://example.com/a.ics", AddressError::NotAnAddress),
        ("http://example.com/a.ics", AddressError::NotSecure),
        ("https://me:pw@example.com/a.ics", AddressError::Credentials),
        (
            "https://calendar.google.com/calendar/u/0/r",
            AddressError::WebPage,
        ),
        (
            "https://outlook.live.com/calendar/0/view/month",
            AddressError::WebPage,
        ),
    ] {
        assert_eq!(SecretAddress::parse(pasted), Err(error), "{pasted}");
    }
}

/// Requests a server received: the request line and headers, lower-cased.
pub(super) type Received = Arc<Mutex<Vec<String>>>;

/// A real HTTP server that gives `answer(request)` to every request.
pub(super) async fn serve(
    answer: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static,
) -> (SocketAddr, Received) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port");
    let local = listener.local_addr().expect("an address");
    let received = Received::default();
    let log = received.clone();
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (log, answer) = (log.clone(), answer.clone());
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer).await {
                        Ok(n) if n > 0 => request.extend_from_slice(&buffer[..n]),
                        _ => return,
                    }
                }
                let request = String::from_utf8_lossy(&request).to_lowercase();
                log.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(request.clone());
                // The client may stop reading early; that is its right.
                let _ = stream.write_all(&answer(&request)).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (local, received)
}

pub(super) fn answer(status: &str, headers: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Carries requests for `https://calendar.example` to the local server over real HTTP. The
/// checks before it (scheme, address, redirects) are the shipped ones.
struct ToLocal(SocketAddr);

#[async_trait]
impl HttpTransport for ToLocal {
    async fn send(&self, mut request: HttpRequest) -> Result<HttpResponse, WebError> {
        assert_eq!(request.url.scheme(), "https");
        request.url.set_scheme("http").expect("http");
        request.url.set_port(Some(self.0.port())).expect("a port");
        request.connect_to = vec![self.0];
        ReqwestTransport.send(request).await
    }
}

pub(super) fn client(server: SocketAddr) -> SafeClient {
    let names = FakeResolver::default()
        .with("calendar.example", &["93.184.216.34"])
        .with("office.example", &["192.168.1.20"]);
    restricted(SafeClient::new(Arc::new(names), Arc::new(ToLocal(server))))
}

pub(super) fn secret() -> SecretAddress {
    SecretAddress::parse("https://calendar.example/ical/private-s3cret/basic.ics")
        .expect("an address")
}

#[tokio::test]
async fn a_feed_is_fetched_once_and_then_only_when_it_changed() {
    let (server, received) = serve(|request| {
        if request.contains("if-none-match: \"v1\"") {
            answer("304 Not Modified", "", "")
        } else {
            answer(
                "200 OK",
                "content-type: text/calendar\r\netag: \"v1\"\r\nlast-modified: Mon, 01 Jun 2026 00:00:00 GMT\r\n",
                &file(""),
            )
        }
    })
    .await;
    let Ok(Fetch::New { body, validators }) =
        fetch(&client(server), &secret(), &Validators::default()).await
    else {
        panic!("a calendar");
    };
    assert_eq!(body, file(""));
    assert_eq!(
        fetch(&client(server), &secret(), &validators).await,
        Ok(Fetch::Unchanged)
    );
    let received = received.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(received.len(), 2);
    assert!(received
        .iter()
        .all(|r| r.starts_with("get /ical/private-s3cret/basic.ics")));
    assert!(received[1].contains("if-modified-since: mon, 01 jun 2026 00:00:00 gmt"));
}

#[tokio::test]
async fn every_failure_has_its_own_words_and_none_holds_the_address() {
    for (reply, expected) in [
        (
            answer("404 Not Found", "", "gone"),
            FeedError::AddressRefused,
        ),
        (answer("403 Forbidden", "", ""), FeedError::AddressRefused),
        (answer("429 Too Many Requests", "", ""), FeedError::Busy),
        (answer("503 Service Unavailable", "", ""), FeedError::Busy),
        (
            answer(
                "200 OK",
                "content-type: text/html\r\n",
                "<html>Sign in</html>",
            ),
            FeedError::NotACalendar,
        ),
        // A server that says "not changed" about nothing.
        (answer("304 Not Modified", "", ""), FeedError::NotACalendar),
        (
            answer(
                "302 Found",
                "location: http://calendar.example/a.ics\r\n",
                "",
            ),
            FeedError::Blocked,
        ),
        (
            answer(
                "302 Found",
                "location: https://office.example/a.ics\r\n",
                "",
            ),
            FeedError::Blocked,
        ),
        (
            answer("302 Found", "location: https://127.0.0.1/a.ics\r\n", ""),
            FeedError::Blocked,
        ),
        (
            answer(
                "302 Found",
                "location: /ical/private-s3cret/basic.ics\r\n",
                "",
            ),
            FeedError::NotACalendar,
        ),
        (
            b"HTTP/1.1 200 OK\r\ncontent-length: 900\r\n\r\nBEGIN:VCALENDAR".to_vec(),
            FeedError::Offline,
        ),
    ] {
        let shown = String::from_utf8_lossy(&reply).into_owned();
        let (server, _) = serve(move |_| reply.clone()).await;
        let error = fetch(&client(server), &secret(), &Validators::default())
            .await
            .expect_err(&shown);
        assert_eq!(error, expected, "{shown}");
        assert!(!format!("{error} {error:?}").contains("s3cret"));
    }
}

#[tokio::test]
async fn a_feed_with_no_end_is_cut_off() {
    let (server, _) = serve(|_| {
        let mut reply = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\nBEGIN:VCALENDAR\r\n".to_vec();
        reply.resize(reply.len() + 21 * 1024 * 1024, b'x');
        reply
    })
    .await;
    assert_eq!(
        fetch(&client(server), &secret(), &Validators::default()).await,
        Err(FeedError::TooLarge)
    );
}

#[tokio::test]
async fn a_private_network_address_is_never_contacted() {
    let (server, received) = serve(|_| answer("200 OK", "", &file(""))).await;
    for address in [
        "https://office.example/a.ics",
        "https://127.0.0.1/a.ics",
        "https://localhost/a.ics",
        "https://169.254.169.254/latest",
    ] {
        let address = SecretAddress::parse(address).expect("an address");
        assert_eq!(
            fetch(&client(server), &address, &Validators::default()).await,
            Err(FeedError::Blocked)
        );
    }
    assert!(received
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
}
