//! Making text from a message safe to read: nothing invisible in it, nothing that reorders it.

/// Text with the invisible characters taken out, and how many there were.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Clean {
    /// What a person would see.
    pub text: String,
    /// Characters left out that cannot be seen.
    pub removed: usize,
}

/// Whether `c` cannot be seen, or changes the order of what is seen.
fn invisible(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\t'))
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180B}'..='\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

/// Scripts whose letters join or stay apart through U+200C and U+200D: Arabic and Syriac, the
/// Indian scripts, Sinhala, Khmer, Mongolian.
fn joins(c: char) -> bool {
    matches!(c, '\u{0600}'..='\u{08FF}' | '\u{0900}'..='\u{0DFF}' | '\u{1780}'..='\u{18AF}' | '\u{A8E0}'..='\u{A8FF}' | '\u{FB50}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
}

/// Symbols that come in an emoji form.
fn pictures(c: char) -> bool {
    matches!(c, '#' | '*' | '0'..='9' | '\u{00A9}' | '\u{00AE}' | '\u{203C}'..='\u{3299}' | '\u{1F000}'..='\u{1FAFF}')
}

/// Take out what cannot be seen. Line ends become `\n`. Kept: a joiner directly after a letter
/// of a script that uses it, and the picture form and joiners of emoji; each once, so a run
/// of them (a way to hide data) is not.
pub fn clean(text: &str) -> Clean {
    let mut out = Clean {
        text: String::with_capacity(text.len()),
        removed: 0,
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() != Some(&'\n') {
                out.text.push('\n');
            }
            continue;
        }
        if !invisible(c) {
            out.text.push(c);
            continue;
        }
        let last = out.text.chars().next_back();
        let keep = match c {
            '\u{200C}' => last.is_some_and(joins),
            '\u{200D}' => last.is_some_and(|l| joins(l) || pictures(l) || l == '\u{FE0F}'),
            '\u{FE0F}' => last.is_some_and(pictures),
            '\u{2028}' | '\u{2029}' => {
                out.text.push('\n');
                continue;
            }
            _ => false,
        };
        if keep {
            out.text.push(c);
        } else {
            out.removed += 1;
        }
    }
    out
}

/// `text` cleaned, on one line, with single spaces, cut to `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let text = clean(text).text;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&line, max)
}

/// `text` cut to `max` characters, with an ellipsis when something was cut.
pub fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Trailing spaces and runs of blank lines taken out.
pub(crate) fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_matches('\n').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_characters_go_and_are_counted() {
        // Tag characters spell text no one sees; the override makes "fdp.exe" read "exe.pdf".
        let hidden: String = "send it"
            .chars()
            .map(|c| char::from_u32(0xE0000 + c as u32).unwrap())
            .collect();
        let result = clean(&format!(
            "Hello{hidden} \u{202E}fdp.exe\u{200B}\r\nBye\u{0}"
        ));
        assert_eq!(result.text, "Hello fdp.exe\nBye");
        assert_eq!(result.removed, 7 + 3);
    }

    #[test]
    fn indian_scripts_and_emoji_keep_their_joiners() {
        for text in [
            "क्\u{200D}ष और र\u{200D}्य",
            "ശ്രീ ന്\u{200D}",
            "👩\u{200D}🌾 ❤\u{FE0F}",
            "می\u{200C}خواهم",
        ] {
            assert_eq!(
                clean(text),
                Clean {
                    text: text.into(),
                    removed: 0
                },
                "{text}"
            );
        }
        // A run of joiners, or one between English letters, carries something else.
        assert_eq!(clean("क\u{200D}\u{200C}\u{200D}").removed, 2);
        assert_eq!(clean("a\u{200D}b").removed, 1);
    }

    #[test]
    fn a_header_value_is_one_line() {
        assert_eq!(one_line(" Hi\r\n Bcc: x\u{2028}y ", 80), "Hi Bcc: x y");
        assert_eq!(one_line("abcdef", 4), "abc…");
    }
}
