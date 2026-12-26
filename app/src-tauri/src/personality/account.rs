//! The user's first name, from their account on this computer. It is read when it is wanted
//! and never written down. In doubt there is none: "Admin" is nobody's name.

use crate::app_settings::MAX_NAME_CHARS;

/// Names of accounts, computers and roles, and the titles before a name.
const NOBODY: &str = "\
    account acer admin administrator apple asus company computer debian default defaultuser \
    dell demo desktop dev developer dr employee family fedora guest home hp info kids laptop \
    lenovo linux local localuser mac macbook microsoft mr mrs ms msi my new office owner pc \
    personal prof public root samsung school shri smt sony staff student support sysadmin \
    system temp test tester toshiba ubuntu unknown user username vm windows work";

/// The first name of the account this app runs in. The system may take a while to say the
/// first time (it can ask a company's directory), so not on the UI thread.
pub(super) fn first_name() -> Option<String> {
    let shown = crate::connectors::slack::os_display_name();
    first_name_in(&shown.or_else(account_name)?)
}

/// Where the system keeps no name of the person, that of the account.
#[cfg(windows)]
fn account_name() -> Option<String> {
    std::env::var("USERNAME").ok()
}

#[cfg(not(windows))]
fn account_name() -> Option<String> {
    None
}

/// The first word of `shown`, if a person could be called that.
fn first_name_in(shown: &str) -> Option<String> {
    let word = shown.split_whitespace().next()?;
    let length = word.chars().count();
    let joined = |c: char| matches!(c, '-' | '\'' | '\u{2019}');
    let fits = (2..=MAX_NAME_CHARS).contains(&length)
        && word.chars().all(|c| is_of_a_name(c) || joined(c))
        && word.starts_with(char::is_alphabetic)
        && !word.ends_with(joined);
    let lower = word.to_lowercase();
    if !fits || NOBODY.split_whitespace().any(|nobody| nobody == lower) {
        return None;
    }
    if word != lower {
        return Some(word.to_string());
    }
    let mut letters = word.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

/// A letter of any script, or a sign that is part of how it is written: an accent, and the
/// nukta, virama and joiners of the Indian scripts, which are not letters to Unicode.
fn is_of_a_name(c: char) -> bool {
    c.is_alphabetic()
        || matches!(c, '\u{300}'..='\u{36f}' | '\u{200c}' | '\u{200d}')
        // Each of these scripts has 128 places, the two signs at the same ones.
        || (matches!(c, '\u{900}'..='\u{d7f}') && matches!(u32::from(c) % 0x80, 0x3c | 0x4d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_word_of_a_persons_name_is_what_they_are_called() {
        for (shown, name) in [
            ("Asha Rao", "Asha"),
            ("  ravi  kumar ", "Ravi"),
            ("asha", "Asha"),
            ("Anne-Marie Rao", "Anne-Marie"),
            ("D'Souza", "D'Souza"),
            ("आशा राव", "आशा"),
            ("कृष्णा", "कृष्णा"),
            ("ரவி", "ரவி"),
            ("Élodie", "Élodie"),
            ("élodie", "Élodie"),
        ] {
            assert_eq!(first_name_in(shown).as_deref(), Some(name), "{shown}");
        }
    }

    #[test]
    fn what_may_not_be_a_name_is_none() {
        for shown in [
            "",
            "   ",
            "A",
            "A. Rao",
            "Admin",
            "ADMINISTRATOR",
            "user",
            "Owner",
            "Guest",
            "root",
            "test",
            "pc",
            "Laptop",
            "Desktop",
            "computer",
            "Home",
            "Office",
            "ubuntu",
            "Dr Asha Rao",
            "Asha7",
            "asha.rao",
            "asha@example.com",
            "Rao, Asha",
            "-Asha",
            "Asha-",
            "\"Asha\"",
            "९९",
            "Abcdefghijklmnopqrstuvwxyz",
        ] {
            assert_eq!(first_name_in(shown), None, "{shown}");
        }
    }

    #[test]
    fn a_name_keeps_to_what_a_prompt_may_hold() {
        use crate::app_settings::{PersonalityLevel, PersonalityPrefs};
        for shown in ["Anne-Marie", "कृष्णा", "O\u{2019}Neil"] {
            let name = first_name_in(shown).unwrap();
            let kept = PersonalityPrefs::new(PersonalityLevel::Light, &name, "").name();
            assert_eq!(kept, name);
        }
    }
}
