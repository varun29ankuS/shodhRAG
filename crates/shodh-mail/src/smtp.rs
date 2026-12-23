//! Handing one finished message to the sending server.

use std::time::Duration;

use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters};
use lettre::transport::smtp::commands::{Data, Mail, Rcpt};
use lettre::transport::smtp::extension::ClientId;
use lettre::transport::smtp::response::Severity;
use tokio::time::timeout;

use crate::settings::{Credential, Security, Server};
use crate::{MailError, Result};

/// How long connecting and each short command may take.
const STEP: Duration = Duration::from_secs(30);
/// How long the message itself may take: 25 MB on a slow line, and a server that scans it.
const HAND_OVER: Duration = Duration::from_secs(600);

/// Send `bytes`, unchanged, from `from` to `recipients`.
///
/// All or nothing: when the server refuses one recipient, nothing is sent. Nothing is retried.
/// An error other than [`MailError::MaybeSent`] means the message was not sent.
pub async fn send(
    server: &Server,
    user: &str,
    credential: &Credential,
    from: &str,
    recipients: &[String],
    bytes: &[u8],
) -> Result<()> {
    let address = |a: &str| {
        a.parse::<lettre::Address>()
            .map_err(|_| MailError::Invalid("An address is not usable.".into()))
    };
    if recipients.is_empty() || !bytes.is_ascii() {
        return Err(MailError::Invalid(
            "The message is not ready to send.".into(),
        ));
    }
    let from = address(from)?;
    let recipients = recipients
        .iter()
        .map(|r| address(r))
        .collect::<Result<Vec<_>>>()?;

    let mut connection = sign_in(server, user, credential).await?;
    deliver(&mut connection, from, recipients, bytes).await?;
    let _ = timeout(Duration::from_secs(5), connection.quit()).await;
    Ok(())
}

async fn deliver(
    connection: &mut AsyncSmtpConnection,
    from: lettre::Address,
    recipients: Vec<lettre::Address>,
    bytes: &[u8],
) -> Result<()> {
    step(connection.command(Mail::new(Some(from), vec![])))
        .await
        .map_err(|e| refusal(e, MailError::MessageRefused))?;
    for recipient in recipients {
        let accepted = step(connection.command(Rcpt::new(recipient, vec![]))).await;
        if let Err(error) = accepted {
            let _ = timeout(STEP, connection.abort()).await;
            return Err(refusal(error, MailError::RecipientRefused));
        }
    }
    let ready = step(connection.command(Data))
        .await
        .map_err(|e| refusal(e, MailError::MessageRefused))?;
    if ready.code().severity != Severity::PositiveIntermediate {
        return Err(MailError::BadAnswer);
    }
    // From here on a broken connection leaves it open whether the server has the message.
    match timeout(HAND_OVER, connection.message(bytes)).await {
        Ok(Ok(answer)) if answer.code().severity == Severity::PositiveCompletion => Ok(()),
        Ok(Err(e)) if e.is_permanent() || e.is_transient() => {
            Err(refusal(Failure::Smtp(e), MailError::MessageRefused))
        }
        _ => Err(MailError::MaybeSent),
    }
}

/// Connect and sign in, and leave again: what setup checks before saving anything.
pub async fn check(server: &Server, user: &str, credential: &Credential) -> Result<()> {
    let mut connection = sign_in(server, user, credential).await?;
    let _ = timeout(Duration::from_secs(5), connection.quit()).await;
    Ok(())
}

async fn sign_in(
    server: &Server,
    user: &str,
    credential: &Credential,
) -> Result<AsyncSmtpConnection> {
    server.check()?;
    // Certificate and host name checks are on by default, TLS 1.2 is the least; no call here
    // turns any of it off.
    let tls = TlsParameters::new_native(server.host.clone()).map_err(|_| MailError::NotSecure)?;
    // The computer's name is nobody's business: an address literal is the standard stand-in.
    let hello = ClientId::Ipv4(std::net::Ipv4Addr::LOCALHOST);
    let at = (server.host.as_str(), server.port);
    let now = matches!(server.security, Security::Tls).then(|| tls.clone());
    let mut connection = step(AsyncSmtpConnection::connect_tokio1(
        at,
        Some(STEP),
        &hello,
        now,
        None,
    ))
    .await
    .map_err(Failure::connecting)?;
    if server.security == Security::StartTls {
        if !connection.can_starttls() {
            let _ = timeout(STEP, connection.abort()).await;
            return Err(MailError::NoTls);
        }
        step(connection.starttls(tls, &hello))
            .await
            .map_err(Failure::connecting)?;
    }
    if !connection.is_encrypted() {
        return Err(MailError::NoTls);
    }
    let Credential::Password(password) = credential;
    let credentials = Credentials::new(user.to_string(), password.clone());
    step(connection.auth(&[Mechanism::Plain, Mechanism::Login], &credentials))
        .await
        .map_err(|e| match e {
            Failure::Smtp(e) if e.is_permanent() || e.is_transient() => {
                MailError::from_sign_in(&words(&e))
            }
            other => other.connecting(),
        })?;
    Ok(connection)
}

enum Failure {
    Timeout,
    Smtp(lettre::transport::smtp::Error),
}

impl Failure {
    /// What a failure outside a server's refusal means.
    fn connecting(self) -> MailError {
        match self {
            Self::Timeout => MailError::Timeout,
            Self::Smtp(e) if e.is_timeout() => MailError::Timeout,
            Self::Smtp(e) if e.is_tls() => MailError::NotSecure,
            Self::Smtp(e) => {
                let mut source = std::error::Error::source(&e);
                while let Some(inner) = source {
                    if inner.downcast_ref::<native_tls::Error>().is_some() {
                        return MailError::NotSecure;
                    }
                    if let Some(io) = inner.downcast_ref::<std::io::Error>() {
                        return match MailError::from(std::io::Error::from(io.kind())) {
                            // A name that does not resolve has no kind of its own.
                            MailError::BadAnswer => MailError::Offline,
                            other => other,
                        };
                    }
                    source = inner.source();
                }
                MailError::ConnectionLost
            }
        }
    }
}

/// A refusal by the server is `refused` (or a limit); anything else is a broken connection.
fn refusal(failure: Failure, refused: MailError) -> MailError {
    match failure {
        Failure::Smtp(e) if e.is_permanent() || e.is_transient() => {
            let text = words(&e).to_ascii_lowercase();
            if ["rate limit", "quota", "limit exceeded", "too many"]
                .iter()
                .any(|w| text.contains(w))
            {
                MailError::RateLimited
            } else {
                refused
            }
        }
        other => other.connecting(),
    }
}

/// The server's words, only to be looked at.
fn words(error: &lettre::transport::smtp::Error) -> String {
    let mut out = error.to_string();
    if let Some(source) = std::error::Error::source(error) {
        out.push(' ');
        out.push_str(&source.to_string());
    }
    out
}

async fn step<T>(
    work: impl std::future::Future<Output = std::result::Result<T, lettre::transport::smtp::Error>>,
) -> std::result::Result<T, Failure> {
    match timeout(STEP, work).await {
        Ok(result) => result.map_err(Failure::Smtp),
        Err(_) => Err(Failure::Timeout),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use lettre::transport::smtp::client::AsyncTokioStream;
    use tokio::io::{
        AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream, ReadBuf,
    };

    use super::*;

    #[derive(Debug)]
    struct Pipe(DuplexStream);

    impl AsyncRead for Pipe {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Pipe {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.0).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }

    impl AsyncTokioStream for Pipe {
        fn peer_addr(&self) -> std::io::Result<SocketAddr> {
            Ok(([127, 0, 0, 1], 465).into())
        }
    }

    /// What the server got: its commands, and the message with the protocol's dots undone.
    type Got = (Vec<String>, Vec<u8>);

    /// A server that refuses `refuse` and answers the finished message with `end` (`None`:
    /// hangs up).
    async fn run(
        refuse: &'static str,
        end: Option<&'static str>,
        recipients: &[&str],
        bytes: &[u8],
    ) -> (Result<()>, Got) {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut io = BufReader::new(theirs);
            let (mut commands, mut message) = (Vec::new(), Vec::new());
            io.write_all(b"220 ready\r\n").await.unwrap();
            loop {
                let mut line = String::new();
                if io.read_line(&mut line).await.unwrap_or(0) == 0 {
                    break;
                }
                let line = line.trim_end().to_string();
                commands.push(line.clone());
                let answer = if !refuse.is_empty() && line.contains(refuse) {
                    "550 no"
                } else if line == "DATA" {
                    io.write_all(b"354 go\r\n").await.unwrap();
                    loop {
                        let mut line = Vec::new();
                        if io.read_until(b'\n', &mut line).await.unwrap() == 0 || line == b".\r\n" {
                            break;
                        }
                        let line = line.strip_prefix(b".").unwrap_or(&line);
                        message.extend_from_slice(line);
                    }
                    match end {
                        Some(answer) => answer,
                        None => break,
                    }
                } else {
                    "250 ok"
                };
                io.write_all(format!("{answer}\r\n").as_bytes())
                    .await
                    .unwrap();
            }
            (commands, message)
        });
        let hello = ClientId::Ipv4(std::net::Ipv4Addr::LOCALHOST);
        let mut connection =
            AsyncSmtpConnection::connect_with_transport(Box::new(Pipe(ours)), &hello)
                .await
                .unwrap();
        let recipients = recipients.iter().map(|r| r.parse().unwrap()).collect();
        let result = deliver(
            &mut connection,
            "ravi@example.com".parse().unwrap(),
            recipients,
            bytes,
        )
        .await;
        drop(connection);
        (result, server.await.unwrap())
    }

    const MESSAGE: &[u8] = b"Subject: x\r\n\r\n.\r\n..two\r\n.dots\r\nend\r\n";

    #[tokio::test]
    async fn the_server_gets_the_same_bytes_and_every_recipient() {
        let (result, (commands, message)) = run(
            "",
            Some("250 queued"),
            &["asha@example.com", "hidden@example.net"],
            MESSAGE,
        )
        .await;
        assert_eq!(result, Ok(()));
        assert_eq!(message, MESSAGE);
        let envelope: Vec<&String> = commands.iter().filter(|c| c.contains('@')).collect();
        assert_eq!(
            envelope,
            [
                "MAIL FROM:<ravi@example.com>",
                "RCPT TO:<asha@example.com>",
                "RCPT TO:<hidden@example.net>"
            ]
        );
        assert!(
            commands[0].starts_with("EHLO [127.0.0.1]"),
            "{}",
            commands[0]
        );
    }

    #[tokio::test]
    async fn one_refused_recipient_means_nothing_is_sent() {
        let (result, (commands, message)) = run(
            "hidden@",
            Some("250 queued"),
            &["asha@example.com", "hidden@example.net"],
            MESSAGE,
        )
        .await;
        assert_eq!(result, Err(MailError::RecipientRefused));
        assert!(message.is_empty() && !commands.iter().any(|c| c == "DATA"));
    }

    #[tokio::test]
    async fn a_refusal_and_a_broken_connection_at_the_end_are_told_apart() {
        let to = ["asha@example.com"];
        let (result, _) = run("", Some("554 looks like spam"), &to, MESSAGE).await;
        assert_eq!(result, Err(MailError::MessageRefused));
        let (result, _) = run("", None, &to, MESSAGE).await;
        assert_eq!(result, Err(MailError::MaybeSent));
        let (result, _) = run("", Some("452 4.5.3 too many messages"), &to, MESSAGE).await;
        assert_eq!(result, Err(MailError::RateLimited));
    }

    #[tokio::test]
    async fn a_line_break_in_an_address_never_reaches_the_server() {
        let server = Server::tls("mail.example.com", 465);
        let credential = Credential::Password("secret".into());
        let result = send(
            &server,
            "ravi",
            &credential,
            "ravi@example.com",
            &["a@example.com>\r\nRCPT TO:<spy@example.net".into()],
            MESSAGE,
        )
        .await;
        assert!(matches!(result, Err(MailError::Invalid(_))));
    }
}
