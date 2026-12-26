//! Linked calendars over time, against a real HTTP server.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Asia::Kolkata;

use super::agenda::{days, local};
use super::expand::expand;
use super::feed::FeedError;
use super::feeds::{Feeds, Held, Secrets};
use super::tests::{answer, client, file, secret, serve};

#[derive(Default)]
struct Memory(Mutex<Vec<(String, String)>>);

impl Memory {
    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<(String, String)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Secrets for Memory {
    fn load(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self
            .entries()
            .iter()
            .find(|(k, _)| k == id)
            .map(|(_, v)| v.clone()))
    }
    fn store(&self, id: &str, address: &str) -> Result<(), String> {
        self.remove(id)?;
        self.entries().push((id.into(), address.into()));
        Ok(())
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        self.entries().retain(|(k, _)| k != id);
        Ok(())
    }
}

fn event(title: &str) -> String {
    file(&format!(
        "BEGIN:VEVENT\nDTSTART:20260601T090000Z\nDURATION:PT1H\nUID:e\nSUMMARY:{title}\nEND:VEVENT"
    ))
}

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, hour, minute, 0)
        .single()
        .expect("a time")
}

fn titles(held: &Held) -> Vec<String> {
    expand(&held.calendar, at(0, 0), at(23, 0), &Utc)
        .occurrences
        .iter()
        .map(|o| o.details.title.clone())
        .collect()
}

/// The server's answers in order, the last one repeated.
fn script(answers: Vec<Vec<u8>>) -> impl Fn(&str) -> Vec<u8> + Send + Sync + 'static {
    let next = AtomicUsize::new(0);
    move |_| {
        let i = next.fetch_add(1, Ordering::SeqCst);
        answers[i.min(answers.len() - 1)].clone()
    }
}

#[tokio::test]
async fn a_linked_calendar_outlives_failures_restarts_and_is_forgotten_whole() {
    let (server, received) = serve(script(vec![
        answer("200 OK", "etag: \"1\"\r\n", &event("First")),
        answer("503 Service Unavailable", "", ""),
        answer("200 OK", "", "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n"),
        answer("304 Not Modified", "", ""),
        answer("200 OK", "etag: \"2\"\r\n", &event("Second")),
        answer("404 Not Found", "", ""),
    ]))
    .await;
    let requests = || received.lock().unwrap_or_else(|e| e.into_inner()).len();
    let dir = tempfile::tempdir().expect("a folder");
    let secrets = Arc::new(Memory::default());
    let open = || Feeds::with_client(dir.path(), secrets.clone(), client(server));
    let quarter = Duration::minutes(15);

    let feeds = open();
    let checked = feeds.check(&secret()).await.expect("a calendar");
    assert_eq!(checked.calendar.name.as_deref(), Some("Work"));
    // Looking at a calendar keeps nothing.
    assert!(secrets.entries().is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).expect("a folder").count(), 0);
    feeds
        .keep("id-1", &secret(), checked, at(9, 0))
        .await
        .expect("kept");
    assert_eq!(
        feeds.linked_as(vec!["id-1".into()], &secret()).await,
        Ok(Some("id-1".into()))
    );

    // Asked again too soon: no request.
    feeds.refresh("id-1", quarter, at(9, 14)).await;
    assert_eq!(requests(), 1);

    // The service fails, then answers with half a file: the first copy stays, and says why.
    for (minute, error) in [(15, FeedError::Busy), (30, FeedError::Damaged)] {
        let held = feeds.refresh("id-1", quarter, at(9, minute)).await;
        assert_eq!(titles(&held), ["First"]);
        assert_eq!(held.freshness.error, Some(error));
        assert_eq!(held.freshness.updated, Some(at(9, 0)));
    }
    assert_eq!(requests(), 3);

    // A new start of the app reads the copy without a request.
    let feeds = open();
    let held = feeds.held("id-1").await;
    assert_eq!(titles(&held), ["First"]);
    assert_eq!(held.freshness.error, Some(FeedError::Damaged));
    assert_eq!(requests(), 3);

    // Not changed: current again, and the ETag was sent.
    let held = feeds.refresh("id-1", quarter, at(10, 0)).await;
    assert_eq!(
        (held.freshness.error, held.freshness.updated),
        (None, Some(at(10, 0)))
    );
    assert!(received.lock().unwrap_or_else(|e| e.into_inner())[3].contains("if-none-match: \"1\""));

    let held = feeds.refresh("id-1", quarter, at(11, 0)).await;
    assert_eq!(titles(&held), ["Second"]);
    let held = feeds.refresh("id-1", Duration::zero(), at(11, 0)).await;
    assert_eq!(held.freshness.error, Some(FeedError::AddressRefused));
    assert_eq!(titles(&held), ["Second"]);

    // The address is in the password store and in no file.
    for entry in std::fs::read_dir(dir.path()).expect("a folder") {
        let text = std::fs::read_to_string(entry.expect("a file").path()).expect("text");
        assert!(
            !text.contains("s3cret") && !text.contains("calendar.example"),
            "{text}"
        );
    }
    assert_eq!(secrets.entries().len(), 1);

    feeds.forget("id-1").await.expect("forgotten");
    assert!(secrets.entries().is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).expect("a folder").count(), 0);
    assert!(titles(&feeds.held("id-1").await).is_empty());
}

#[tokio::test]
async fn a_calendar_whose_address_is_gone_asks_for_it() {
    let (server, received) = serve(|_| answer("200 OK", "", &event("x"))).await;
    let dir = tempfile::tempdir().expect("a folder");
    let feeds = Feeds::with_client(dir.path(), Arc::new(Memory::default()), client(server));
    let held = feeds.refresh("nobody", Duration::zero(), at(9, 0)).await;
    assert_eq!(held.freshness.error, Some(FeedError::AddressMissing));
    assert!(received
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
}

#[tokio::test]
async fn an_agenda_is_in_local_time_and_ends_on_the_last_day() {
    let (server, _) = serve(|_| {
        answer(
            "200 OK",
            "",
            &file(
                "BEGIN:VEVENT\nDTSTART:20260601T160000Z\nDTEND:20260601T183000Z\nUID:late\nEND:VEVENT\n\
                 BEGIN:VEVENT\nDTSTART:20260601T160000Z\nDTEND:20260601T193000Z\nUID:past\nEND:VEVENT\n\
                 BEGIN:VEVENT\nDTSTART;VALUE=DATE:20260601\nDTEND;VALUE=DATE:20260604\nUID:days\nEND:VEVENT",
            ),
        )
    })
    .await;
    let dir = tempfile::tempdir().expect("a folder");
    let feeds = Feeds::with_client(dir.path(), Arc::new(Memory::default()), client(server));
    let checked = feeds.check(&secret()).await.expect("a calendar");
    let day = |d| NaiveDate::from_ymd_opt(2026, 6, d).expect("a date");
    let (from, to) = days(day(1), day(1), &Kolkata);
    assert_eq!((to - from).num_hours(), 24);
    let events: Vec<_> = expand(&checked.calendar, from, to, &Kolkata)
        .occurrences
        .iter()
        .map(|o| local(o, &Kolkata))
        .map(|e| (e.start, e.end, e.first_day, e.last_day))
        .collect();
    assert_eq!(
        events,
        [
            ("2026-06-01".into(), "2026-06-03".into(), day(1), day(3)),
            // Ends at midnight in India: on the 1st only.
            (
                "2026-06-01T21:30".into(),
                "2026-06-02T00:00".into(),
                day(1),
                day(1)
            ),
            (
                "2026-06-01T21:30".into(),
                "2026-06-02T01:00".into(),
                day(1),
                day(2)
            ),
        ] as [(String, String, NaiveDate, NaiveDate); 3]
    );
}
