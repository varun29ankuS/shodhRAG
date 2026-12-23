//! The whole path against a real mail server (Postfix and Dovecot in a container), with real
//! certificate checks. CI's `mail server` step starts it and runs these by name; they need
//! `SHODH_TEST_MAIL_HOST` and fail without it.

use std::time::Duration;

use chrono::NaiveDate;
use shodh_mail::address::parse_recipient;
use shodh_mail::client::MailClient;
use shodh_mail::compose::{build, File, Outgoing, Ready};
use shodh_mail::imap::{Hits, MessageRef, Place, Query};
use shodh_mail::settings::{Credential, Server, Settings};
use shodh_mail::{message, MailError, RefusedRecipient};

const PASSWORD: &str = "test pass \"wörd\" \\1";

fn host() -> String {
    std::env::var("SHODH_TEST_MAIL_HOST").expect("SHODH_TEST_MAIL_HOST names the test mail server")
}

fn settings(user: &str, starttls: bool) -> Settings {
    let host = host();
    let address = format!("{user}@shodh.test");
    Settings {
        user: address.clone(),
        address,
        imap: if starttls {
            Server::starttls(&host, 143)
        } else {
            Server::tls(&host, 993)
        },
        smtp: if starttls {
            Server::starttls(&host, 587)
        } else {
            Server::tls(&host, 465)
        },
    }
}

fn client(user: &str) -> MailClient {
    MailClient::new(settings(user, false), Credential::Password(PASSWORD.into()))
}

fn letter(to: &[&str], bcc: &[&str], subject: &str, text: &str, files: Vec<File>) -> Ready {
    let people = |list: &[&str]| list.iter().map(|a| parse_recipient(a).unwrap()).collect();
    let draft = Outgoing {
        to: people(to),
        bcc: people(bcc),
        subject: subject.into(),
        text: text.into(),
        ..Outgoing::default()
    };
    build(
        &parse_recipient("Ravi <ravi@shodh.test>").unwrap(),
        &draft,
        files,
    )
    .unwrap()
}

/// A subject no other test (or earlier run) uses.
fn unique(name: &str) -> String {
    format!("{name} {}", uuid::Uuid::new_v4().simple())
}

async fn wait_for(client: &MailClient, query: &Query) -> Hits {
    for _ in 0..60 {
        let hits = client.search(&Place::Inbox, query, 10).await.unwrap();
        if hits.total > 0 {
            return hits;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("the message did not arrive: {query:?}");
}

fn subject(text: &str) -> Query {
    Query {
        subject: Some(text.into()),
        ..Query::default()
    }
}

#[tokio::test]
#[ignore = "needs the test mail server"]
async fn live_both_ways_of_encrypting_sign_in_and_a_wrong_password_is_told() {
    for starttls in [false, true] {
        let good = MailClient::new(
            settings("asha", starttls),
            Credential::Password(PASSWORD.into()),
        );
        good.check()
            .await
            .unwrap_or_else(|e| panic!("starttls {starttls}: {e:?}"));
        good.disconnect().await;
        let bad = settings("asha", starttls);
        let wrong = Credential::Password("not it".into());
        assert_eq!(
            MailClient::new(bad.clone(), wrong.clone()).check().await,
            Err(MailError::WrongPassword)
        );
        assert_eq!(
            shodh_mail::smtp::check(&bad.smtp, &bad.user, &wrong).await,
            Err(MailError::WrongPassword)
        );
    }
}

#[tokio::test]
#[ignore = "needs the test mail server"]
async fn live_a_trusted_certificate_for_another_name_is_refused() {
    let mut other = settings("asha", false);
    // The same server by its address: the certificate is trusted, but not for this name.
    other.imap.host = "127.0.0.1".into();
    other.smtp.host = "127.0.0.1".into();
    let credential = Credential::Password(PASSWORD.into());
    assert_eq!(
        MailClient::new(other.clone(), credential.clone())
            .check()
            .await,
        Err(MailError::NotSecure)
    );
    assert_eq!(
        shodh_mail::smtp::check(&other.smtp, &other.user, &credential).await,
        Err(MailError::NotSecure)
    );
}

#[tokio::test]
#[ignore = "needs the test mail server"]
async fn live_what_arrives_is_what_was_approved_and_reading_leaves_it_unread() {
    let name = unique("बिल invoice");
    let file = File {
        name: "बिल.pdf".into(),
        content: (0..=255).cycle().take(100_000).collect(),
    };
    let ready = letter(
        &["Asha <asha@shodh.test>"],
        &["meera@shodh.test"],
        &name,
        "नमस्ते,\n.\n..\nend",
        vec![file.clone()],
    );
    client("ravi").send(&ready).await.unwrap();

    for user in ["asha", "meera"] {
        let reader = client(user);
        let hits = wait_for(&reader, &subject(&name)).await;
        assert_eq!(hits.total, 1);
        let found = &hits.messages[0];
        assert!(!found.seen);
        assert_eq!(found.headers.subject, name);
        let raw = reader.read_whole(&found.at).await.unwrap();
        assert!(
            raw.ends_with(&ready.bytes),
            "{user} got other bytes than were approved"
        );
        assert!(!String::from_utf8_lossy(&raw)
            .to_ascii_lowercase()
            .contains("\nbcc:"));
        let read = message::read(&reader.read(&found.at).await.unwrap().bytes, true);
        assert_eq!(read.body, ready.shown.text);
        assert_eq!(read.attachments[0].name, "बिल.pdf");
        let (_, content) = message::attachment(&raw, 1).unwrap();
        assert_eq!(content, file.content);
        // Listed, read in part, read whole: still unread, on a new connection too.
        reader.disconnect().await;
        let again = client(user)
            .search(&Place::Inbox, &subject(&name), 1)
            .await
            .unwrap();
        assert!(
            !again.messages[0].seen,
            "reading marked the message as read"
        );
    }
}

#[tokio::test]
#[ignore = "needs the test mail server"]
async fn live_a_refused_recipient_stops_the_whole_message() {
    let name = unique("refused");
    let ready = letter(
        &["asha@shodh.test", "nobody-here@shodh.test"],
        &[],
        &name,
        "x",
        Vec::new(),
    );
    assert_eq!(
        client("ravi").send(&ready).await,
        Err(MailError::RecipientRefused(RefusedRecipient::new(
            "nobody-here@shodh.test"
        )))
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        client("asha")
            .search(&Place::Inbox, &subject(&name), 1)
            .await
            .unwrap()
            .total,
        0
    );
}

#[tokio::test]
#[ignore = "needs the test mail server"]
async fn live_searches_find_by_every_field_and_script() {
    let name = unique("searchable");
    let ready = letter(
        &["asha@shodh.test"],
        &[],
        &name,
        "कल सुबह मिलते हैं",
        Vec::new(),
    );
    client("ravi").send(&ready).await.unwrap();
    let asha = client("asha");
    wait_for(&asha, &subject(&name)).await;
    let base = subject(&name);
    let day = |d: &str| d.parse::<NaiveDate>().ok();
    let count = |q: Query| {
        let asha = &asha;
        async move { asha.search(&Place::Inbox, &q, 5).await.unwrap().total }
    };
    assert_eq!(
        count(Query {
            text: Some("सुबह".into()),
            ..base.clone()
        })
        .await,
        1
    );
    assert_eq!(
        count(Query {
            from: Some("ravi@shodh.test".into()),
            ..base.clone()
        })
        .await,
        1
    );
    assert_eq!(
        count(Query {
            from: Some("meera".into()),
            ..base.clone()
        })
        .await,
        0
    );
    assert_eq!(
        count(Query {
            to: Some("asha".into()),
            unread: true,
            ..base.clone()
        })
        .await,
        1
    );
    assert_eq!(
        count(Query {
            since: day("2020-01-01"),
            ..base.clone()
        })
        .await,
        1
    );
    assert_eq!(
        count(Query {
            before: day("2020-01-01"),
            ..base.clone()
        })
        .await,
        0
    );
    assert_eq!(
        count(Query {
            text: Some("शाम".into()),
            ..base
        })
        .await,
        0
    );
    let all = asha
        .search(&Place::Inbox, &Query::default(), 1)
        .await
        .unwrap();
    assert!(all.total >= 1 && all.messages.len() == 1);
    assert_eq!(
        asha.search(&Place::Named("No such folder".into()), &Query::default(), 1)
            .await,
        Err(MailError::NoSuchFolder)
    );
}

#[tokio::test]
#[ignore = "needs the test mail server"]
async fn live_drafts_and_sent_copies_are_added_once_and_nothing_else_changes() {
    let name = unique("draft");
    let ready = letter(&["asha@shodh.test"], &[], &name, "later", Vec::new());
    let ravi = client("ravi");
    ravi.save_draft(&ready).await.unwrap();
    assert_eq!(
        ravi.search(&Place::Drafts, &subject(&name), 5)
            .await
            .unwrap()
            .total,
        1
    );
    ravi.keep_sent_copy(&ready).await.unwrap();
    ravi.keep_sent_copy(&ready).await.unwrap();
    let sent = ravi.search(&Place::Sent, &subject(&name), 5).await.unwrap();
    assert_eq!(sent.total, 1, "a second copy was added");
    assert_eq!(
        ravi.read_whole(&sent.messages[0].at).await.unwrap(),
        ready.bytes
    );
    // Saving a draft sends nothing.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        client("asha")
            .search(&Place::Inbox, &subject(&name), 1)
            .await
            .unwrap()
            .total,
        0
    );
    let gone = MessageRef {
        validity: sent.messages[0].at.validity.wrapping_add(1),
        ..sent.messages[0].at.clone()
    };
    assert!(matches!(
        ravi.read(&gone).await,
        Err(MailError::NoSuchMessage)
    ));
}

#[tokio::test]
#[ignore = "needs the test mail server"]
async fn live_a_cancelled_call_leaves_a_usable_client() {
    let asha = client("asha");
    let query = Query {
        text: Some("x".into()),
        ..Query::default()
    };
    for wait in [0, 1, 5, 20, 80] {
        let work = asha.search(&Place::Inbox, &query, 50);
        let _ = tokio::time::timeout(Duration::from_millis(wait), work).await;
    }
    asha.folders().await.unwrap();
}
