//! What can go wrong, in the terms a person can act on.

use std::io;

/// The recipient a server refused, for the person's screen. Its printed form does not have the
/// address, so that a log cannot get it by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct RefusedRecipient(String);

impl RefusedRecipient {
    /// The one with this address.
    pub fn new(address: impl Into<String>) -> Self {
        Self(address.into())
    }

    /// The address. Not for logs.
    pub fn address(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RefusedRecipient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RefusedRecipient([REDACTED])")
    }
}

/// Why mail could not be read or sent. The words are for the person (and the assistant): no
/// server text, address or message content is in them, so they can be shown and logged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MailError {
    /// The server did not accept the user name and password.
    #[error("The mail server did not accept the password.")]
    WrongPassword,
    /// The account needs an app password instead of its normal one.
    #[error("This account needs an app password, not its normal password.")]
    AppPasswordNeeded,
    /// IMAP is switched off for the account.
    #[error("IMAP is off for this account.")]
    ImapOff,
    /// The account's administrator, or the provider, blocks this access.
    #[error("The account's administrator or provider blocks this access.")]
    Blocked,
    /// Too many sign-ins, connections or messages.
    #[error("The mail server is limiting this account. Try again later.")]
    RateLimited,
    /// The password has expired.
    #[error("The password has expired.")]
    Expired,
    /// No connection could be made.
    #[error("The mail server could not be reached.")]
    Offline,
    /// The server's name does not exist.
    #[error("There is no mail server with that name.")]
    NoSuchServer,
    /// The server took too long.
    #[error("The mail server took too long to answer.")]
    Timeout,
    /// TLS could not be started, or the certificate is not valid for the server.
    #[error("No secure connection: the server's certificate could not be verified.")]
    NotSecure,
    /// The server offers no TLS on this port. Nothing was sent to it.
    #[error("The server offers no encryption on this port, so no password was sent.")]
    NoTls,
    /// The connection ended in the middle.
    #[error("The connection to the mail server was lost.")]
    ConnectionLost,
    /// The server answered something that is not mail protocol, or more than allowed.
    #[error("The mail server sent an answer that could not be read.")]
    BadAnswer,
    /// The server refused a command.
    #[error("The mail server refused the request.")]
    Refused,
    /// The server cannot search for text outside English letters.
    #[error("This mail server cannot search for that script. Search by sender or date instead.")]
    SearchCharset,
    /// The folder does not exist in this mailbox.
    #[error("The mailbox has no such folder.")]
    NoSuchFolder,
    /// The message is gone, or its folder was rebuilt since it was found.
    #[error("That message is no longer there. Search again.")]
    NoSuchMessage,
    /// The message or attachment is over the size limit.
    #[error("That is larger than Shodh reads ({0} MB).")]
    TooLarge(u32),
    /// The server refused one of the recipients; nothing was sent.
    #[error("The server refused a recipient, so nothing was sent.")]
    RecipientRefused(RefusedRecipient),
    /// The server refused the message; nothing was sent.
    #[error("The server refused the message, so nothing was sent.")]
    MessageRefused,
    /// The connection broke after the whole message was handed over.
    #[error("The connection broke while sending. The message may have been sent: check Sent.")]
    MaybeSent,
    /// Something the caller passed is not usable, in words.
    #[error("{0}")]
    Invalid(String),
}

impl MailError {
    /// A short name, for settings and the activity log.
    pub fn code(&self) -> &'static str {
        match self {
            Self::WrongPassword => "wrong_password",
            Self::AppPasswordNeeded => "app_password_needed",
            Self::ImapOff => "imap_off",
            Self::Blocked => "blocked",
            Self::RateLimited => "rate_limited",
            Self::Expired => "expired",
            Self::Offline => "offline",
            Self::NoSuchServer => "no_such_server",
            Self::Timeout => "timeout",
            Self::NotSecure => "not_secure",
            Self::NoTls => "no_tls",
            Self::ConnectionLost => "connection_lost",
            Self::BadAnswer => "bad_answer",
            Self::Refused => "refused",
            Self::SearchCharset => "search_charset",
            Self::NoSuchFolder => "no_such_folder",
            Self::NoSuchMessage => "no_such_message",
            Self::TooLarge(_) => "too_large",
            Self::RecipientRefused(_) => "recipient_refused",
            Self::MessageRefused => "message_refused",
            Self::MaybeSent => "maybe_sent",
            Self::Invalid(_) => "invalid",
        }
    }

    /// Whether the saved sign-in itself needs the person (a new password, a setting at the
    /// provider), as opposed to a passing problem.
    pub fn needs_sign_in(&self) -> bool {
        matches!(
            self,
            Self::WrongPassword
                | Self::AppPasswordNeeded
                | Self::ImapOff
                | Self::Blocked
                | Self::Expired
        )
    }

    /// What a server's refusal of a sign-in means. `text` is its answer; it is only looked at.
    pub(crate) fn from_sign_in(text: &str) -> Self {
        let text = text.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
        if has(&[
            "application-specific password",
            "app password",
            "app-specific password",
            "5.7.9",
        ]) {
            Self::AppPasswordNeeded
        } else if has(&["administrator", "contactadmin", "disabled by admin"]) {
            Self::Blocked
        } else if has(&[
            "not enabled for imap",
            "imap access is disabled",
            "imap is disabled",
            "enable imap",
            "imap disabled",
        ]) {
            Self::ImapOff
        } else if has(&["expired"]) {
            Self::Expired
        } else if has(&[
            "too many",
            "rate limit",
            "overquota",
            "bandwidth limits",
            "try again later",
            "[limit]",
            "[unavailable]",
            "[inuse]",
            "4.7.0",
        ]) {
            Self::RateLimited
        } else if has(&["web browser", "webalert", "suspended", "locked", "blocked"]) {
            Self::Blocked
        } else {
            Self::WrongPassword
        }
    }

    /// The refusal of a command after signing in.
    pub(crate) fn from_refusal(text: &str) -> Self {
        let text = text.to_ascii_lowercase();
        if text.contains("badcharset") {
            Self::SearchCharset
        } else if ["overquota", "too many", "bandwidth limits", "[limit]"]
            .iter()
            .any(|w| text.contains(w))
        {
            Self::RateLimited
        } else {
            Self::Refused
        }
    }
}

impl From<io::Error> for MailError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut => Self::Timeout,
            io::ErrorKind::ConnectionRefused
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::AddrNotAvailable => Self::Offline,
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::NotConnected
            | io::ErrorKind::UnexpectedEof => Self::ConnectionLost,
            _ => Self::BadAnswer,
        }
    }
}

impl From<async_imap::error::Error> for MailError {
    fn from(error: async_imap::error::Error) -> Self {
        use async_imap::error::Error;
        // The library's own words can quote the server, so none of them is kept.
        match error {
            Error::Io(e) => e.into(),
            Error::No(text) | Error::Bad(text) => Self::from_refusal(&text),
            Error::ConnectionLost => Self::ConnectionLost,
            Error::Validate(_) => {
                Self::Invalid("That text cannot be sent to a mail server.".into())
            }
            _ => Self::BadAnswer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_refusals_are_told_apart() {
        for (text, want) in [
            (
                "[ALERT] Application-specific password required: https://support.google.com/accounts/answer/185833 (Failure)",
                MailError::AppPasswordNeeded,
            ),
            (
                "534-5.7.9 Application-specific password required.",
                MailError::AppPasswordNeeded,
            ),
            ("[AUTHENTICATIONFAILED] Invalid credentials (Failure)", MailError::WrongPassword),
            (
                "[ALERT] Your account is not enabled for IMAP use. Please visit your Gmail settings page and enable your account for IMAP access. (Failure)",
                MailError::ImapOff,
            ),
            (
                "[ALERT] IMAP access is disabled for your domain. Please contact your domain administrator",
                MailError::Blocked,
            ),
            ("[EXPIRED] Password has expired", MailError::Expired),
            ("[ALERT] Too many simultaneous connections. (Failure)", MailError::RateLimited),
            (
                "[WEBALERT https://accounts.google.com/signin/continue] Web login required.",
                MailError::Blocked,
            ),
            ("LOGIN failed.", MailError::WrongPassword),
        ] {
            assert_eq!(MailError::from_sign_in(text), want, "{text}");
        }
    }

    #[test]
    fn a_refused_recipient_is_not_in_what_is_logged() {
        let error = MailError::RecipientRefused(RefusedRecipient::new("asha@example.com"));
        let printed = format!("{error} {error:?} {}", error.code());
        assert!(!printed.contains("asha"), "{printed}");
        let MailError::RecipientRefused(who) = error else {
            unreachable!()
        };
        assert_eq!(who.address(), "asha@example.com");
    }

    #[test]
    fn a_library_error_that_quotes_the_server_does_not_reach_the_words() {
        let secret = "Dear Asha, the salary is";
        let errors = [
            async_imap::error::Error::No(secret.into()),
            async_imap::error::Error::Bad(secret.into()),
            async_imap::error::Error::Io(io::Error::other(secret)),
        ];
        for error in errors {
            let error = MailError::from(error);
            assert!(!format!("{error} {error:?}").contains("Asha"));
        }
    }
}
