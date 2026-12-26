//! What a read keeps, in what order, and within what budget. Pure: no
//! platform calls, so every rule here is tested on every OS.
//!
//! - Blocked apps (password managers and the user's own list) and private
//!   browsing windows are never read ([`block_reason`], asked before any
//!   walk or capture).
//! - Password fields, elements off the screen, elements without text and
//!   elements without a size are dropped ([`keep`]); a password field's value
//!   never reaches the output, whatever its text.
//! - The kept elements are put in reading order ([`reading_order`]) and cut
//!   to the text budget ([`fit_budget`]): the selection first, then the
//!   focused element and its neighbours, then the rest in reading order.

use super::{ElementHandle, RawElement, ReadOutcome, ScreenElement};

/// Apps never read, whatever the user's list says (it can only add):
/// password managers, Apple's own (Keychain Access, and Passwords from
/// macOS 15) among them.
pub const DEFAULT_BLOCKED_APPS: [&str; 12] = [
    "1Password",
    "Bitwarden",
    "KeePass",
    "KeePassXC",
    "LastPass",
    "Dashlane",
    "Keychain Access",
    "Passwords",
    "Proton Pass",
    "NordPass",
    "Enpass",
    "Keeper",
];

/// Window titles of private browsing windows (Edge, Chrome, Firefox).
pub const PRIVATE_TITLE_MARKERS: [&str; 3] = ["InPrivate", "Incognito", "Private Browsing"];

/// Fewer words than this in the accessibility tree: the window is read by
/// OCR instead (Chromium and Electron apps often expose a thin tree until an
/// assistive client has asked once).
pub const MIN_ACCESSIBLE_WORDS: usize = 30;

/// A text kept from an element cut to the budget is at least this long;
/// a shorter remainder is left for the next elements.
const MIN_CUT_CHARS: usize = 200;

/// Lowercase words of `text`, split at anything not a letter or digit.
fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether the app named `app` is the app `blocked` names: the blocked name
/// (letters and digits only, any case) starts at a word of the app's name.
/// "1Password" blocks "1Password 8" and "1password.exe"; "Teams" blocks
/// "Microsoft Teams"; "Pass" does not block "Bypass Tool".
pub(crate) fn app_matches(app: &str, blocked: &str) -> bool {
    let needle: String = words_of(blocked).concat();
    if needle.is_empty() {
        return false;
    }
    let words = words_of(app);
    (0..words.len()).any(|start| words[start..].concat().starts_with(&needle))
}

/// Why the window may not be read, if it may not: its app is blocked
/// (the defaults, then `user_blocked`), or its title marks a private window.
pub fn block_reason(app: &str, title: &str, user_blocked: &[String]) -> Option<ReadOutcome> {
    let blocked = DEFAULT_BLOCKED_APPS
        .iter()
        .copied()
        .chain(user_blocked.iter().map(String::as_str))
        .any(|name| app_matches(app, name));
    if blocked {
        return Some(ReadOutcome::Blocked {
            app: app.to_string(),
        });
    }
    let title = title.to_lowercase();
    if PRIVATE_TITLE_MARKERS
        .iter()
        .any(|marker| title.contains(&marker.to_lowercase()))
    {
        return Some(ReadOutcome::PrivateWindow {
            app: app.to_string(),
        });
    }
    None
}

/// Whether an element is kept: not a password field, on the screen, with
/// text and a size.
pub fn keep(el: &RawElement) -> bool {
    !el.is_password && !el.is_offscreen && !el.bounds.is_empty() && !el.text().is_empty()
}

/// Puts elements in reading order: rows from top to bottom (an element
/// starts a new row when its top is more than half the median element
/// height below the row's first element), each row left to right.
pub fn reading_order(els: &mut [RawElement]) {
    if els.len() < 2 {
        return;
    }
    let mut heights: Vec<f64> = els
        .iter()
        .map(|e| e.bounds.height)
        .filter(|h| *h > 0.0)
        .collect();
    heights.sort_by(f64::total_cmp);
    let median = heights.get(heights.len() / 2).copied().unwrap_or(1.0);
    let tolerance = median / 2.0;
    els.sort_by(|a, b| {
        a.bounds
            .y
            .total_cmp(&b.bounds.y)
            .then(a.bounds.x.total_cmp(&b.bounds.x))
    });
    // Sorted by top, each row is a run of the slice: sort each run by left edge.
    let mut start = 0;
    while start < els.len() {
        let top = els[start].bounds.y;
        let end = start
            + els[start..]
                .iter()
                .take_while(|e| e.bounds.y - top <= tolerance)
                .count();
        els[start..end].sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x));
        start = end;
    }
}

/// `text` cut to at most `max` characters (on a character boundary).
fn cut(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// [`fit_budget`], keeping each output element's live handle (same order as
/// the elements), for the store.
pub fn fit_budget_with_handles(
    selection: Option<&str>,
    els: Vec<RawElement>,
    max_chars: usize,
) -> (
    Option<String>,
    Vec<ScreenElement>,
    Vec<Option<ElementHandle>>,
) {
    let mut left = max_chars;
    let selection = selection.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        let kept = cut(s, left).to_string();
        left -= kept.chars().count();
        kept
    });

    let mut kept: Vec<RawElement> = els.into_iter().filter(keep).collect();
    reading_order(&mut kept);
    let texts: Vec<String> = kept.iter().map(RawElement::text).collect();

    // Priority: the focused element, its neighbours nearest first while they
    // fit in half of what is left, then everything else in reading order.
    let mut priority: Vec<usize> = Vec::with_capacity(kept.len());
    if let Some(focus) = kept.iter().position(|e| e.is_focused) {
        let mut near: Vec<usize> = (0..kept.len()).filter(|&i| i != focus).collect();
        let at = kept[focus].bounds;
        near.sort_by(|&a, &b| {
            kept[a]
                .bounds
                .distance_to(&at)
                .total_cmp(&kept[b].bounds.distance_to(&at))
        });
        priority.push(focus);
        let mut share = left / 2;
        for i in near {
            let n = texts[i].chars().count();
            if n > share {
                break;
            }
            share -= n;
            priority.push(i);
        }
    }
    let mut chosen = vec![false; kept.len()];
    for &i in &priority {
        chosen[i] = true;
    }
    priority.extend((0..kept.len()).filter(|&i| !chosen[i]));

    let mut text_of: Vec<Option<String>> = vec![None; kept.len()];
    for i in priority {
        if left == 0 {
            break;
        }
        let n = texts[i].chars().count();
        if n <= left {
            left -= n;
            text_of[i] = Some(texts[i].clone());
        } else if left >= MIN_CUT_CHARS {
            let part = cut(&texts[i], left).to_string();
            left -= part.chars().count();
            text_of[i] = Some(part);
        }
    }

    let mut elements = Vec::new();
    let mut handles = Vec::new();
    for (el, text) in kept.into_iter().zip(text_of) {
        if let Some(text) = text {
            elements.push(ScreenElement {
                id: format!("e{}", elements.len() + 1),
                role: el.role,
                text,
                bounds: el.bounds,
            });
            handles.push(el.handle);
        }
    }
    (selection, elements, handles)
}

/// The read's selection and elements within `max_chars` characters of text
/// in all: the selection first (as it is, cut only past the budget), then the
/// focused element and its neighbours by distance, then reading order. The
/// output is in reading order with ids `e1..eN` assigned after the cut.
/// Password fields and the other elements [`keep`] drops never appear.
#[cfg_attr(not(test), allow(dead_code))] // the read keeps handles: `fit_budget_with_handles`
pub fn fit_budget(
    selection: Option<&str>,
    els: Vec<RawElement>,
    max_chars: usize,
) -> (Option<String>, Vec<ScreenElement>) {
    let (selection, elements, _) = fit_budget_with_handles(selection, els, max_chars);
    (selection, elements)
}

/// Whether the tree carries too little text to answer from: fewer than
/// [`MIN_ACCESSIBLE_WORDS`] words in the elements [`keep`] keeps.
pub fn needs_ocr(els: &[RawElement]) -> bool {
    let words: usize = els
        .iter()
        .filter(|e| keep(e))
        .map(|e| e.text().split_whitespace().count())
        .sum();
    words < MIN_ACCESSIBLE_WORDS
}

/// The words of a read: its selection's and its elements'.
pub fn word_count(selection: Option<&str>, els: &[ScreenElement]) -> usize {
    selection.map_or(0, |s| s.split_whitespace().count())
        + els
            .iter()
            .map(|e| e.text.split_whitespace().count())
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_context::ScreenRect;

    fn el(text: &str, x: f64, y: f64) -> RawElement {
        RawElement {
            role: "text".into(),
            name: text.into(),
            value: String::new(),
            bounds: ScreenRect::new(x, y, 80.0, 20.0),
            is_password: false,
            is_offscreen: false,
            is_focused: false,
            handle: None,
        }
    }

    #[test]
    fn password_fields_are_dropped_even_with_text() {
        let mut password = el("Password", 10.0, 40.0);
        password.role = "edit".into();
        password.value = "hunter2".into();
        password.is_password = true;
        assert!(!keep(&password));
        let (selection, elements) =
            fit_budget(None, vec![el("Sign in", 10.0, 10.0), password], 2_000);
        assert_eq!(selection, None);
        assert_eq!(elements.len(), 1);
        let out = serde_json::to_string(&elements).unwrap();
        assert!(!out.contains("hunter2"), "{out}");
        assert!(!out.contains("Password"), "{out}");
    }

    #[test]
    fn offscreen_and_empty_elements_are_dropped() {
        let mut offscreen = el("Below the fold", 10.0, 900.0);
        offscreen.is_offscreen = true;
        let empty = el("   ", 10.0, 10.0);
        let mut flat = el("Zero height", 10.0, 50.0);
        flat.bounds.height = 0.0;
        assert!(!keep(&offscreen));
        assert!(!keep(&empty));
        assert!(!keep(&flat));
        assert!(keep(&el("Shown", 10.0, 10.0)));
        let (_, elements) = fit_budget(None, vec![offscreen, empty, flat], 2_000);
        assert!(elements.is_empty());
    }

    #[test]
    fn reading_order_is_rows_then_columns() {
        // Two rows; the first row's elements differ in top by a few pixels.
        let mut els = vec![
            el("right of row one", 200.0, 10.0),
            el("row two", 10.0, 50.0),
            el("left of row one", 10.0, 13.0),
        ];
        reading_order(&mut els);
        let order: Vec<String> = els.iter().map(RawElement::text).collect();
        assert_eq!(
            order,
            ["left of row one", "right of row one", "row two"].map(String::from)
        );
    }

    #[test]
    fn budget_keeps_selection_then_focus_first() {
        // 100 elements of 100 characters, 10,000 in all; the focused one is last.
        let mut els: Vec<RawElement> = (0..100)
            .map(|i| {
                el(
                    &format!("{i:03}{}", "x".repeat(97)),
                    10.0,
                    10.0 + 30.0 * i as f64,
                )
            })
            .collect();
        els[99].name = format!("FOCUSED{}", "y".repeat(93));
        els[99].is_focused = true;
        let selection = "Point 3: add the ablation.";
        let (kept_selection, elements) = fit_budget(Some(selection), els, 2_000);
        assert_eq!(kept_selection.as_deref(), Some(selection));
        assert!(
            elements.iter().any(|e| e.text.starts_with("FOCUSED")),
            "the focused element survives the cut"
        );
        let total: usize = selection.chars().count()
            + elements
                .iter()
                .map(|e| e.text.chars().count())
                .sum::<usize>();
        assert!(total <= 2_000, "{total}");
        // Ids are contiguous, in output order.
        for (i, e) in elements.iter().enumerate() {
            assert_eq!(e.id, format!("e{}", i + 1));
        }
        // Output is in reading order: tops never go up.
        assert!(elements.windows(2).all(|w| w[0].bounds.y <= w[1].bounds.y));
        // The focused element's neighbours come before far elements.
        assert!(elements.iter().any(|e| e.text.starts_with("098")));
    }

    #[test]
    fn budget_on_a_huge_tree_is_bounded() {
        let els: Vec<RawElement> = (0..50_000)
            .map(|i| el(&format!("row {i} of a long sheet"), 10.0, i as f64 * 20.0))
            .collect();
        let started = std::time::Instant::now();
        let (_, elements) = fit_budget(None, els, 20_000);
        let total: usize = elements.iter().map(|e| e.text.chars().count()).sum();
        assert!(total <= 20_000, "{total}");
        assert!(!elements.is_empty());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_long_selection_is_cut_to_the_budget() {
        let long = "word ".repeat(1_000);
        let (selection, elements) = fit_budget(Some(&long), vec![el("Submit", 1.0, 1.0)], 100);
        assert_eq!(selection.map(|s| s.chars().count()), Some(100));
        assert!(elements.is_empty());
    }

    #[test]
    fn blocked_apps_match_case_insensitively() {
        for app in [
            "1password.exe",
            "1Password 8",
            "KeePassXC",
            "Keychain Access",
            "Passwords",
            "Proton Pass",
            "NordPass.exe",
            "Enpass",
            "Keeper Password Manager",
        ] {
            assert!(
                matches!(
                    block_reason(app, "Vault", &[]),
                    Some(ReadOutcome::Blocked { .. })
                ),
                "{app}"
            );
        }
        for app in [
            "Google Chrome",
            "Bypass Tool",
            "Microsoft Word",
            "Zookeeper Studio",
        ] {
            assert!(block_reason(app, "Document", &[]).is_none(), "{app}");
        }
    }

    #[test]
    fn private_titles_are_detected() {
        assert!(matches!(
            block_reason("Microsoft Edge", "New Tab - InPrivate", &[]),
            Some(ReadOutcome::PrivateWindow { .. })
        ));
        assert!(matches!(
            block_reason("Google Chrome", "Paper (Incognito)", &[]),
            Some(ReadOutcome::PrivateWindow { .. })
        ));
        assert!(matches!(
            block_reason("Firefox", "Mozilla Firefox Private Browsing", &[]),
            Some(ReadOutcome::PrivateWindow { .. })
        ));
        assert!(block_reason("Firefox", "Reviewer 2 comments", &[]).is_none());
    }

    #[test]
    fn user_blocked_apps_apply() {
        let mine = vec!["Teams".to_string(), "  ".to_string()];
        assert!(matches!(
            block_reason("Microsoft Teams", "Chat", &mine),
            Some(ReadOutcome::Blocked { .. })
        ));
        assert!(block_reason("Slack", "general", &mine).is_none());
        // A blank entry blocks nothing.
        assert!(block_reason("Notepad", "notes", &mine).is_none());
    }

    #[test]
    fn thin_trees_need_ocr() {
        let words = |n: usize| vec![el(&vec!["word"; n].join(" "), 1.0, 1.0)];
        assert!(needs_ocr(&words(29)));
        assert!(!needs_ocr(&words(30)));
        // A password field's words do not count.
        let mut secret = el(&vec!["word"; 40].join(" "), 1.0, 1.0);
        secret.is_password = true;
        assert!(needs_ocr(&[secret]));
    }

    #[test]
    fn words_count_selection_and_elements() {
        let elements = vec![ScreenElement {
            id: "e1".into(),
            role: "text".into(),
            text: "three short words".into(),
            bounds: ScreenRect::new(0.0, 0.0, 1.0, 1.0),
        }];
        assert_eq!(word_count(Some("two words"), &elements), 5);
        assert_eq!(word_count(None, &[]), 0);
    }
}
