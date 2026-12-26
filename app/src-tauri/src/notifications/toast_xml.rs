//! What a Windows toast says and what a click on it hands back, as text, so
//! it is tested on every platform (see `win_toast.rs`).

use super::center::{payload, Action};
use super::Toast;

/// The class Windows calls for a click on a toast (its CLSID). Fixed: the
/// uninstaller removes it by this name (`windows/installer-hooks.nsh`).
pub const ACTIVATOR: &str = "6F1C2A7E-9B54-4E0B-A3D7-58C0E4B1D92A";

/// The toast's content (the `ToastGeneric` template). One with buttons stays
/// on screen for the longer of the two times Windows has.
pub fn toast_xml(toast: &Toast<'_>) -> String {
    let duration = if toast.actions.is_empty() {
        ""
    } else {
        " duration=\"long\""
    };
    let mut xml = format!(
        "<toast launch=\"{}\"{duration}><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual>",
        escape(&payload(toast.key, None)),
        escape(toast.title),
        escape(toast.body),
    );
    if !toast.actions.is_empty() {
        xml.push_str("<actions>");
        for action in toast.actions {
            // Review brings the window forward; Done and Snooze do not.
            let activation = match action {
                Action::Review => "foreground",
                Action::Done | Action::Snooze => "background",
            };
            xml.push_str(&format!(
                "<action content=\"{}\" arguments=\"{}\" activationType=\"{activation}\"/>",
                escape(action.label()),
                escape(&payload(toast.key, Some(action.id()))),
            ));
        }
        xml.push_str("</actions>");
    }
    xml.push_str("</toast>");
    xml
}

/// `text` inside an element or a quoted attribute. Characters XML 1.0 cannot
/// hold are left out: with one, Windows refuses the whole toast.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_toast_has_no_buttons_and_its_text_is_escaped() {
        let xml = toast_xml(&Toast {
            key: "0123456789abcdef",
            title: "R&D \"plan\"",
            body: "<actions/>\u{0}\u{7} it's",
            actions: &[],
        });
        assert_eq!(
            xml,
            "<toast launch=\"0123456789abcdef\"><visual><binding template=\"ToastGeneric\">\
             <text>R&amp;D &quot;plan&quot;</text><text>&lt;actions/&gt; it&apos;s</text>\
             </binding></visual></toast>"
        );
    }

    #[test]
    fn a_button_hands_back_the_key_and_its_name() {
        let toast = |actions| {
            toast_xml(&Toast {
                key: "0123456789abcdef",
                title: "t",
                body: "b",
                actions,
            })
        };
        let xml = toast(&[Action::Done, Action::Snooze]);
        assert!(xml.contains("duration=\"long\""), "{xml}");
        assert!(xml.contains(
            "<action content=\"Done\" arguments=\"0123456789abcdef:done\" activationType=\"background\"/>\
             <action content=\"Snooze 10 min\" arguments=\"0123456789abcdef:snooze\" activationType=\"background\"/>"
        ), "{xml}");
        assert!(toast(&[Action::Review])
            .contains("arguments=\"0123456789abcdef:review\" activationType=\"foreground\""));
    }

    #[test]
    fn the_uninstaller_removes_the_class() {
        let hooks = include_str!("../../windows/installer-hooks.nsh");
        assert!(hooks.contains(&format!("Software\\Classes\\CLSID\\{{{ACTIVATOR}}}")));
        let config = include_str!("../../tauri.conf.json");
        assert!(config.contains("windows/installer-hooks.nsh"));
    }
}
