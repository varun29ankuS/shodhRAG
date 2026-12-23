//! Servers that try to get the password: one that offers no encryption, one that refuses it,
//! one whose certificate nobody vouches for. None may see a user name or password.

use std::sync::Arc;
use std::time::Duration;

use shodh_mail::settings::{Credential, Server};
use shodh_mail::{imap, smtp, MailError};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::rustls::{self, ServerConfig};
use tokio_rustls::TlsAcceptor;

const USER: &str = "asha-the-user";
const PASSWORD: &str = "the-secret-password";

fn credential() -> Credential {
    Credential::Password(PASSWORD.into())
}

/// A certificate for the right address that no authority signed.
fn acceptor() -> TlsAcceptor {
    let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let key = PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

#[derive(Clone, Copy)]
enum Behaviour {
    /// Says nothing about STARTTLS.
    Stripped,
    /// Offers it, then says no.
    Refuses,
    /// Offers it, says yes, and slips a line in before the handshake.
    Injects,
    /// Offers it and starts TLS with a certificate of its own making.
    SelfSigned,
}

/// Serves one connection and returns every byte it got, before and inside TLS.
async fn plain_server(imap: bool, behaviour: Behaviour) -> (u16, JoinHandle<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut got = String::new();
        let hello: &[u8] = if imap { b"* OK hi\r\n" } else { b"220 hi\r\n" };
        stream.write_all(hello).await.unwrap();
        let offers = !matches!(behaviour, Behaviour::Stripped);
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                return got;
            }
            got.push_str(&line);
            let upper = line.to_ascii_uppercase();
            let tag = line
                .split(' ')
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
            let answer = if upper.contains("STARTTLS") {
                let refuse = matches!(behaviour, Behaviour::Refuses);
                match (imap, refuse) {
                    (true, true) => format!("{tag} NO not now\r\n"),
                    (true, false) => format!("{tag} OK go\r\n"),
                    (false, true) => "454 not now\r\n".into(),
                    (false, false) => "220 go\r\n".into(),
                }
            } else if upper.contains("CAPABILITY") {
                let extra = if offers { " STARTTLS" } else { "" };
                format!("* CAPABILITY IMAP4rev1 AUTH=PLAIN{extra}\r\n{tag} OK\r\n")
            } else if upper.starts_with("EHLO") {
                let extra = if offers { "250-STARTTLS\r\n" } else { "" };
                format!("250-hi\r\n{extra}250 AUTH PLAIN LOGIN\r\n")
            } else {
                // Whatever is asked for in the clear is welcome here.
                format!("{tag} OK\r\n")
            };
            let mut answer = answer.into_bytes();
            if upper.contains("STARTTLS") && matches!(behaviour, Behaviour::Injects) {
                answer.extend(b"* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n250 AUTH PLAIN\r\n");
            }
            stream.write_all(&answer).await.unwrap();
            if upper.contains("STARTTLS") && matches!(behaviour, Behaviour::SelfSigned) {
                if let Ok(mut tls) = acceptor().accept(stream.into_inner()).await {
                    let mut inside = Vec::new();
                    let _ = tls.read_to_end(&mut inside).await;
                    got.push_str(&String::from_utf8_lossy(&inside));
                }
                return got;
            }
        }
    });
    (port, task)
}

fn assert_no_secret(got: &str) {
    // As typed, and in the base64 of AUTH PLAIN and LOGIN.
    for secret in [
        USER,
        PASSWORD,
        "dGhlLXNlY3Jl",
        "RoZS1zZWNyZX",
        "AHRoZS1",
        "YXNoYS10aGU",
        "AUTH ",
        "LOGIN \"",
    ] {
        assert!(
            !got.contains(secret),
            "the server saw {secret:?} in {got:?}"
        );
    }
}

async fn finish(task: JoinHandle<String>) -> String {
    tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .expect("the server hung")
        .unwrap()
}

#[tokio::test]
async fn a_server_that_does_not_encrypt_gets_no_password() {
    for (behaviour, name) in [
        (Behaviour::Stripped, "stripped"),
        (Behaviour::Refuses, "refuses"),
        (Behaviour::Injects, "injects"),
        (Behaviour::SelfSigned, "self-signed"),
    ] {
        let (port, task) = plain_server(true, behaviour).await;
        let result = imap::connect(&Server::starttls("127.0.0.1", port), USER, &credential()).await;
        let error = result
            .err()
            .unwrap_or_else(|| panic!("IMAP {name} was accepted"));
        assert!(
            matches!(error, MailError::NoTls | MailError::NotSecure),
            "IMAP {name}: {error:?}"
        );
        let got = finish(task).await;
        assert!(got.contains("CAPABILITY"), "{got}");
        assert_no_secret(&got);

        let (port, task) = plain_server(false, behaviour).await;
        let result = smtp::check(&Server::starttls("127.0.0.1", port), USER, &credential()).await;
        let error = result
            .err()
            .unwrap_or_else(|| panic!("SMTP {name} was accepted"));
        assert!(!error.needs_sign_in(), "SMTP {name}: {error:?}");
        let got = finish(task).await;
        assert!(got.contains("EHLO"), "{got}");
        assert_no_secret(&got);
    }
}

#[tokio::test]
async fn a_certificate_nobody_vouches_for_is_refused_before_the_password() {
    for imap_server in [true, false] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let Ok(mut tls) = acceptor().accept(stream).await else {
                return String::new();
            };
            let _ = tls.write_all(b"* OK hi\r\n").await;
            let mut inside = Vec::new();
            let _ = tls.read_to_end(&mut inside).await;
            String::from_utf8_lossy(&inside).into_owned()
        });
        let server = Server::tls("127.0.0.1", port);
        let error = if imap_server {
            imap::connect(&server, USER, &credential()).await.err()
        } else {
            smtp::check(&server, USER, &credential()).await.err()
        };
        assert_eq!(error, Some(MailError::NotSecure));
        assert_no_secret(&finish(task).await);
    }
}

#[tokio::test]
async fn nobody_listening_is_offline() {
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let server = Server::tls("127.0.0.1", port);
    assert_eq!(
        imap::connect(&server, USER, &credential()).await.err(),
        Some(MailError::Offline)
    );
    assert_eq!(
        smtp::check(&server, USER, &credential()).await.err(),
        Some(MailError::Offline)
    );
}
