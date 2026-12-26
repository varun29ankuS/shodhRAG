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

/// Reads one TLS record; its content.
async fn record(stream: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut head = [0; 5];
    stream.read_exact(&mut head).await.ok()?;
    let mut body = vec![0; usize::from(u16::from_be_bytes([head[3], head[4]]))];
    stream.read_exact(&mut body).await.ok()?;
    Some(body)
}

/// A server's answer to `hello` that settles on TLS 1.`minor`, with a cipher the client offers.
fn server_hello(hello: &[u8], minor: u8) -> Vec<u8> {
    // Type, length, version, random; then the session id and the ciphers, each with a length.
    let session = usize::from(hello[38]);
    let at = 39 + session;
    let ciphers = usize::from(u16::from_be_bytes([hello[at], hello[at + 1]]));
    let offered: Vec<u16> = hello[at + 2..at + 2 + ciphers]
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    // AES-CBC with SHA-1 exists in every version up to 1.2.
    let cipher = [0xc014, 0xc013, 0xc00a, 0xc009, 0x0035, 0x002f]
        .into_iter()
        .find(|c| offered.contains(c))
        .or_else(|| offered.iter().copied().find(|c| c >> 8 == 0xc0))
        .expect("no cipher for this test is offered");
    let mut body = vec![3, minor + 1];
    body.extend([7; 32]);
    body.push(0);
    body.extend(cipher.to_be_bytes());
    body.push(0);
    // Secure renegotiation, which a client may insist on.
    body.extend([0, 5, 0xff, 1, 0, 1, 0]);
    let mut out = vec![22, 3, minor + 1];
    out.extend(u16::try_from(body.len() + 4).unwrap().to_be_bytes());
    out.extend([2, 0, 0, u8::try_from(body.len()).unwrap()]);
    out.extend(body);
    out
}

/// What a client does with a server that settles on TLS 1.`minor`: whether it gives up at
/// once, and the error the caller gets.
async fn with_version(imap_server: bool, minor: u8) -> (bool, MailError) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let hello = record(&mut stream).await.unwrap();
        stream
            .write_all(&server_hello(&hello, minor))
            .await
            .unwrap();
        // A client that takes the version waits for the certificate.
        let next = tokio::time::timeout(Duration::from_secs(3), record(&mut stream)).await;
        next.is_ok()
    });
    let server = Server::tls("127.0.0.1", port);
    let error = if imap_server {
        imap::connect(&server, USER, &credential()).await.err()
    } else {
        smtp::check(&server, USER, &credential()).await.err()
    };
    (task.await.unwrap(), error.expect("it was accepted"))
}

#[tokio::test]
async fn tls_before_1_2_is_refused() {
    for imap_server in [true, false] {
        for old in [0, 1] {
            let (gave_up, error) = with_version(imap_server, old).await;
            assert!(gave_up, "TLS 1.{old} was taken (IMAP: {imap_server})");
            assert_eq!(error, MailError::NotSecure, "TLS 1.{old}");
        }
        // The same answer with 1.2 is not what is refused above.
        let (gave_up, _) = with_version(imap_server, 2).await;
        assert!(!gave_up, "TLS 1.2 was refused (IMAP: {imap_server})");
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
