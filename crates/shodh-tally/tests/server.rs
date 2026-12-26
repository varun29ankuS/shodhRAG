//! How the connection behaves: one request at a time, limits, and answers that look right
//! and are not.

mod support;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use shodh_tally::books::{self, Aging, Basis, Side, Tree};
use shodh_tally::client::Limits;
use shodh_tally::date::Mode;
use shodh_tally::request::Period;
use shodh_tally::{Tally, TallyError};
use support::{FakeTally, Manners, COMPANY, COMPANY_ID, OTHER, OTHER_ID};
use tokio::net::TcpListener;

fn day(month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, month, day).unwrap()
}

fn period(to: NaiveDate) -> Period {
    Period {
        from: day(4, 1),
        to,
    }
}

async fn tally(manners: Manners) -> (FakeTally, Tally) {
    let server = FakeTally::start(manners).await;
    let tally = Tally::new(server.port).unwrap();
    (server, tally)
}

async fn ledgers(tally: &Tally, period: Period) -> Result<usize, TallyError> {
    let (rows, _) = tally
        .consistent(COMPANY_ID, |r| async move { r.ledgers(period).await })
        .await?;
    Ok(rows.len())
}

#[tokio::test]
async fn setting_up_names_what_is_there() {
    let (server, tally) = tally(Manners::default()).await;
    assert_eq!(tally.check().await, Ok(()));
    let open = tally.companies().await.unwrap();
    assert_eq!(open.mode, Mode::Licensed);
    let names: Vec<_> = open.list.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, [COMPANY, OTHER]);
    assert_eq!(open.list[0].last_voucher, Some(day(8, 5)));

    for (status, expected) in [
        (
            "<RESPONSE>Tally.ERP 9 Server is Running</RESPONSE>",
            TallyError::TooOld,
        ),
        (
            "<html><body>It works</body></html>",
            TallyError::OtherProgram,
        ),
        (
            "<RESPONSE>Printer is ready</RESPONSE>",
            TallyError::OtherProgram,
        ),
        ("", TallyError::OtherProgram),
        // Another program, or one that sends the caller elsewhere.
        (
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n",
            TallyError::OtherProgram,
        ),
        (
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
            TallyError::OtherProgram,
        ),
        ("HTTP/9 what\r\n\r\n", TallyError::OtherProgram),
    ] {
        server.change(|m| m.status = status.into());
        assert_eq!(tally.check().await, Err(expected), "{status}");
    }

    server.change(|m| m.open.clear());
    assert_eq!(tally.companies().await, Err(TallyError::NoCompany));
}

#[tokio::test]
async fn a_closed_port_says_so() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let tally = Tally::new(port).unwrap();
    assert_eq!(tally.check().await, Err(TallyError::NotRunning));
    assert_eq!(tally.companies().await, Err(TallyError::NotRunning));
}

#[tokio::test]
async fn a_company_that_was_closed_is_missed() {
    let (server, tally) = tally(Manners::default()).await;
    server.change(|m| {
        m.open.remove(0);
    });
    assert_eq!(
        ledgers(&tally, period(day(7, 31))).await,
        Err(TallyError::CompanyClosed)
    );
    // Another company under the same name is another company.
    server.change(|m| m.open = vec![(COMPANY, OTHER_ID)]);
    assert_eq!(
        ledgers(&tally, period(day(7, 31))).await,
        Err(TallyError::CompanyClosed)
    );
    server.change(|m| m.open = vec![(COMPANY, COMPANY_ID), (COMPANY, OTHER_ID)]);
    assert!(matches!(
        ledgers(&tally, period(day(7, 31))).await,
        Err(TallyError::BadRequest(_))
    ));
}

#[tokio::test]
async fn education_mode_refuses_a_date_tally_would_ignore() {
    for says in ["Yes", ""] {
        let (server, tally) = tally(Manners {
            edu_field: says,
            widens: true,
            ..Manners::default()
        })
        .await;
        assert_eq!(
            ledgers(&tally, period(day(6, 30))).await,
            Err(TallyError::DateNotTaken {
                asked: day(6, 30),
                nearest: vec![day(6, 2), day(7, 1)],
            })
        );
        assert_eq!(server.count("ShodhLedgers"), 0, "nothing was asked");
        assert_eq!(ledgers(&tally, period(day(7, 31))).await, Ok(16));
        // Vouchers have literal bounds, which it takes.
        let (parts, _) = tally
            .consistent(COMPANY_ID, |r| async move {
                r.vouchers(period(day(6, 30))).await
            })
            .await
            .unwrap();
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), 5);
    }
}

/// A Tally that says it is licensed and still answers for another date: its own overdue
/// counters give it away.
#[tokio::test]
async fn bills_as_of_another_date_are_refused() {
    let (_server, tally) = tally(Manners {
        widens: true,
        ..Manners::default()
    })
    .await;
    let as_of = day(7, 30);
    let ((receivable, payable), _) = tally
        .consistent(COMPANY_ID, |r| async move { r.bills(period(as_of)).await })
        .await
        .unwrap();
    let ask = Aging {
        side: Side::Receivable,
        as_of,
        basis: Basis::DueDate,
        older_than: None,
    };
    assert_eq!(
        books::outstanding(ask, &receivable, &payable, &[], &Tree::new(&[])),
        Err(TallyError::PeriodNotApplied { used: day(8, 5) })
    );
}

#[tokio::test]
async fn books_that_keep_moving_are_read_twice_and_then_refused() {
    let (server, tally) = tally(Manners::default()).await;
    server.change(|m| m.moving = true);
    assert_eq!(
        ledgers(&tally, period(day(7, 31))).await,
        Err(TallyError::BooksMoved)
    );
    assert_eq!(server.count("ShodhLedgers"), 2);
    server.change(|m| m.moving = false);
    assert_eq!(ledgers(&tally, period(day(7, 31))).await, Ok(16));
}

#[tokio::test]
async fn an_answer_is_remembered_until_the_books_change() {
    let (server, tally) = tally(Manners::default()).await;
    for _ in 0..3 {
        ledgers(&tally, period(day(7, 31))).await.unwrap();
    }
    assert_eq!(server.count("ShodhLedgers"), 1);
    ledgers(&tally, period(day(7, 30))).await.unwrap();
    assert_eq!(server.count("ShodhLedgers"), 2, "another period");
    // One new entry in Tally.
    server.change(|m| m.moving = true);
    let _ = ledgers(&tally, period(day(7, 31))).await;
    assert!(server.count("ShodhLedgers") > 2);
    server.change(|m| m.moving = false);
    ledgers(&tally, period(day(7, 31))).await.unwrap();
    let before = server.count("ShodhLedgers");
    tally.forget();
    ledgers(&tally, period(day(7, 31))).await.unwrap();
    assert_eq!(server.count("ShodhLedgers"), before + 1);
}

#[tokio::test]
async fn tally_never_has_two_requests_at_once() {
    let (server, tally) = tally(Manners::default()).await;
    let calls: Vec<_> = (1..=8)
        .map(|n| {
            let tally = tally.clone();
            tokio::spawn(async move { ledgers(&tally, period(day(7, n))).await })
        })
        .collect();
    for call in calls {
        assert_eq!(call.await.unwrap(), Ok(16));
    }
    assert_eq!(server.count("ShodhLedgers"), 8);
    assert_eq!(server.at_once.load(Ordering::SeqCst), 1);
}

/// Stopping an answer does not stop Tally, so the next request waits for it.
#[tokio::test]
async fn a_stopped_call_keeps_its_turn_until_tally_is_done() {
    let (server, tally) = tally(Manners {
        delay: Duration::from_millis(600),
        ..Manners::default()
    })
    .await;
    let stopped = tokio::time::timeout(Duration::from_millis(150), tally.companies()).await;
    assert!(stopped.is_err());
    let begun = Instant::now();
    tally.companies().await.unwrap();
    assert!(begun.elapsed() >= Duration::from_millis(300));
    assert_eq!(server.at_once.load(Ordering::SeqCst), 1);
    assert_eq!(server.count("ShodhCompanies"), 2);
}

#[tokio::test]
async fn after_no_answer_tally_is_asked_whether_it_is_free() {
    let server = FakeTally::start(Manners {
        delay: Duration::from_secs(30),
        ..Manners::default()
    })
    .await;
    let limits = Limits {
        answer: Duration::from_millis(200),
        ..Limits::default()
    };
    let tally = Tally::with_limits(server.port, limits).unwrap();
    assert_eq!(tally.companies().await, Err(TallyError::Busy));
    assert_eq!(server.count("GET /status"), 0);
    assert!(tally.companies().await.is_ok());
    assert_eq!(server.count("GET /status"), 1);
    assert!(tally.companies().await.is_ok());
    assert_eq!(server.count("GET /status"), 1, "only once");
}

#[tokio::test]
async fn too_much_or_garbage_is_no_answer() {
    let (server, tally) = tally(Manners {
        instead: Some(vec![b'x'; 200_000]),
        ..Manners::default()
    })
    .await;
    assert!(matches!(
        tally.companies().await,
        Err(TallyError::BrokenAnswer(_))
    ));
    let limits = Limits {
        bytes: 100_000,
        ..Limits::default()
    };
    let small = Tally::with_limits(server.port, limits).unwrap();
    assert_eq!(small.companies().await, Err(TallyError::TooLarge));

    // Cut in the middle, and more promised than sent.
    let whole: Vec<u8> = "<ENVELOPE><HEADER><STATUS>1</STATUS></HEADER><BODY>"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    server.change(|m| m.instead = Some(whole));
    assert_eq!(
        tally.companies().await,
        Err(TallyError::BrokenAnswer("cut short"))
    );
    server.change(|m| {
        m.instead = Some(b"HTTP/1.1 200 OK\r\nContent-Length: 5000\r\n\r\n<ENVELOPE>".to_vec());
    });
    assert_eq!(
        tally.companies().await,
        Err(TallyError::BrokenAnswer("cut short"))
    );
}

/// A client whose environment names a proxy still goes straight to Tally.
#[tokio::test]
async fn nothing_goes_through_a_proxy() {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    std::env::set_var("HTTP_PROXY", &address);
    std::env::set_var("http_proxy", &address);
    let (_server, tally) = tally(Manners::default()).await;
    assert_eq!(tally.check().await, Ok(()));
    assert!(tally.companies().await.is_ok());
    std::env::remove_var("HTTP_PROXY");
    std::env::remove_var("http_proxy");
}
