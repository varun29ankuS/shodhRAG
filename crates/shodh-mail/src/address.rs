//! People in a message: a display name and the address it stands for.

use serde::{Deserialize, Serialize};

use crate::text;
use crate::MailError;

/// The longest address (RFC 5321).
const MAX_ADDRESS: usize = 254;
/// The longest display name kept.
const MAX_NAME: usize = 120;

/// A display name and an address. The name is whatever the sender typed; the address is what
/// counts, so [`Person::shown`] always has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// The display name, or empty.
    #[serde(default)]
    pub name: String,
    /// The address, as written in the message.
    pub address: String,
}

impl Person {
    /// A person as read from a message: both parts on one line, cleaned and cut.
    pub(crate) fn received(name: Option<&str>, address: Option<&str>) -> Self {
        Self {
            name: text::one_line(name.unwrap_or_default(), MAX_NAME),
            address: text::one_line(address.unwrap_or_default(), MAX_ADDRESS),
        }
    }

    /// `Name <address>`, or the address alone.
    pub fn shown(&self) -> String {
        if self.name.is_empty() || self.name == self.address {
            self.address.clone()
        } else {
            format!("{} <{}>", self.name, self.address)
        }
    }

    /// Whether the display name shows another address than the real one: the oldest trick of a
    /// forged sender.
    pub fn name_shows_another_address(&self) -> bool {
        self.name
            .split(|c: char| c.is_whitespace() || "<>()[]\"',;:".contains(c))
            .any(|word| {
                word.split_once('@')
                    .is_some_and(|(user, domain)| !user.is_empty() && domain.contains('.'))
                    && !word.eq_ignore_ascii_case(&self.address)
            })
    }

    /// Whether both are the same mailbox (letter case aside).
    pub fn same_address(&self, other: &str) -> bool {
        self.address.eq_ignore_ascii_case(other)
    }
}

/// Read one recipient: `asha@example.com` or `Asha Rao <asha@example.com>`.
///
/// Only plain-letter addresses are taken: a look-alike letter from another script in an
/// address cannot be told apart by eye.
pub fn parse_recipient(value: &str) -> Result<Person, MailError> {
    let invalid = |why: &str| MailError::Invalid(format!("That is not a usable address: {why}."));
    let value = value.trim();
    if value.chars().any(char::is_control) {
        return Err(invalid("it has a line break or control character"));
    }
    let (name, address) = match value.strip_suffix('>').and_then(|v| v.rsplit_once('<')) {
        Some((name, address)) => (name.trim().trim_matches('"').trim(), address.trim()),
        None => ("", value),
    };
    if name.contains(['<', '>']) {
        return Err(invalid("give one address at a time"));
    }
    check_address(address)?;
    let cleaned = text::one_line(name, MAX_NAME);
    Ok(Person {
        name: cleaned,
        address: address.to_string(),
    })
}

/// Whether `address` is a complete, plain-letter address.
pub fn check_address(address: &str) -> Result<(), MailError> {
    let invalid = |why: &str| MailError::Invalid(format!("That is not a usable address: {why}."));
    if !address.is_ascii() {
        return Err(invalid("only plain English letters are supported in it"));
    }
    if address.len() > MAX_ADDRESS {
        return Err(invalid("it is too long"));
    }
    let Some((user, domain)) = address.rsplit_once('@') else {
        return Err(invalid("it has no @"));
    };
    let user_ok = !user.is_empty()
        && user.len() <= 64
        && !user.starts_with('.')
        && !user.ends_with('.')
        && !user.contains("..")
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~.".contains(&b));
    if !user_ok || !valid_domain(domain) {
        return Err(invalid("check its spelling"));
    }
    // What the sending library accepts is what was checked here.
    address
        .parse::<lettre::Address>()
        .map(|_| ())
        .map_err(|_| invalid("check its spelling"))
}

/// Whether `domain` is a host name with at least two labels.
pub fn valid_domain(domain: &str) -> bool {
    domain.len() <= 253
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The part after the `@`, in small letters.
pub fn domain_of(address: &str) -> Option<String> {
    address
        .rsplit_once('@')
        .map(|(_, domain)| domain.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients_are_read_with_and_without_a_name() {
        assert_eq!(
            parse_recipient(" asha@example.com ").unwrap().address,
            "asha@example.com"
        );
        let person = parse_recipient("\"Asha Rao\" <asha@example.com>").unwrap();
        assert_eq!(
            (person.name.as_str(), person.address.as_str()),
            ("Asha Rao", "asha@example.com")
        );
        let person = parse_recipient("आशा राव <asha@example.com>").unwrap();
        assert_eq!(person.name, "आशा राव");
    }

    #[test]
    fn anything_that_could_add_a_header_or_a_second_recipient_is_refused() {
        for bad in [
            "asha@example.com\r\nBcc: spy@example.net",
            "asha@example.com\nBcc: spy@example.net",
            "Asha\r\nBcc: spy@example.net <asha@example.com>",
            "asha@example.com, spy@example.net",
            "a@example.com <b@example.com> <c@example.com>",
            "asha@example.com>",
            "asha example.com",
            "asha@localhost",
            "asha@exam ple.com",
            "\u{430}sha@example.com",
            "asha@ex\u{430}mple.com",
            "@example.com",
            "asha@.example.com",
            "",
        ] {
            assert!(parse_recipient(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn a_name_that_shows_another_address_is_noticed() {
        let forged = Person {
            name: "ceo@company.example (urgent)".into(),
            address: "x91@mailer.example.net".into(),
        };
        assert!(forged.name_shows_another_address());
        assert_eq!(
            forged.shown(),
            "ceo@company.example (urgent) <x91@mailer.example.net>"
        );
        let honest = Person {
            name: "asha@example.com".into(),
            address: "Asha@example.com".into(),
        };
        assert!(!honest.name_shows_another_address());
    }
}
