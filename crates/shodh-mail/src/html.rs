//! HTML mail as text: what a person would see, without loading anything.
//!
//! The page is parsed by a real HTML parser. Scripts and styles are not text. Text the sender
//! made invisible is left out and counted, because a person reading the message in a mail app
//! does not see it, and the assistant must not act on words its user cannot see. A link is
//! written with the address it really goes to. Images are never fetched; their description is
//! kept.
//!
//! Hiding is judged from inline styles and from the message's own style rules: not displayed,
//! invisible, see-through, no size, moved off the page, or written in the colour of its
//! background. When in doubt the text is left out: the count tells the reader so.

use std::collections::HashMap;

use dom_query::{Document, Matcher, NodeId, NodeRef};

use crate::text;

/// How much HTML is read.
const MAX_HTML: usize = 1024 * 1024;
/// How deep elements are followed; deeper ones are read as part of the last.
const MAX_DEPTH: usize = 150;
/// How deep unclosed elements may pile up before the parser is not run at all: its time grows
/// with the square of the depth.
const MAX_NESTING: usize = 2_000;
/// How many style rules are applied, and how long a selector may be.
const MAX_RULES: usize = 300;
const MAX_SELECTOR: usize = 200;
/// How many declarations of one rule are read.
const MAX_DECLARATIONS: usize = 100;
/// Rules times elements that may be matched.
const MAX_MATCHES: usize = 6_000_000;
/// The longest link target written out.
const MAX_LINK: usize = 200;

/// The text of an HTML message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Visible {
    /// What a person would see.
    pub text: String,
    /// Characters left out because the sender hid them.
    pub hidden: usize,
    /// Whether not everything was looked at: the HTML is too long, nested too deeply, or has
    /// too many style rules.
    pub partial: bool,
}

/// The visible text of `html`.
pub fn visible_text(html: &str) -> Visible {
    let mut end = html.len().min(MAX_HTML);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    if nesting(&html[..end]) > MAX_NESTING {
        return Visible {
            partial: true,
            ..Visible::default()
        };
    }
    let document = Document::from(&html[..end]);
    let (rules, all_rules) = stylesheet(&document);
    let mut walk = Walk {
        rules: &rules,
        out: String::new(),
        hidden: 0,
    };
    let start = Style {
        shown: true,
        visible: true,
        sized: true,
        pre: false,
        colour: Some(BLACK),
        background: Some(WHITE),
    };
    walk.node(&document.root(), start, 0);
    let cleaned = text::clean(&walk.out);
    Visible {
        text: text::tidy(&cleaned.text),
        hidden: walk.hidden + cleaned.removed,
        partial: end < html.len() || !all_rules,
    }
}

type Rgb = (u8, u8, u8);
const BLACK: Rgb = (0, 0, 0);
const WHITE: Rgb = (255, 255, 255);

/// What an element passes on to its content.
#[derive(Debug, Clone, Copy)]
struct Style {
    /// No ancestor takes the whole element away.
    shown: bool,
    /// `visibility`, which a child can turn back on.
    visible: bool,
    /// `font-size` above nothing, which a child can set again.
    sized: bool,
    /// Line breaks count.
    pre: bool,
    /// The text's colour; `None` when it is see-through.
    colour: Option<Rgb>,
    /// The background, when it is a plain known colour.
    background: Option<Rgb>,
}

impl Style {
    fn readable(&self) -> bool {
        let contrast = match (self.colour, self.background) {
            (None, _) => false,
            (Some(text), Some(back)) => distance(text, back) > 24,
            (Some(_), None) => true,
        };
        self.shown && self.visible && self.sized && contrast
    }
}

fn distance(a: Rgb, b: Rgb) -> u32 {
    let d = |x: u8, y: u8| u32::from(x.abs_diff(y));
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// One `property: value`, in small letters.
#[derive(Debug, Clone)]
struct Declaration {
    property: String,
    value: String,
    important: bool,
}

type Rules = HashMap<NodeId, Vec<Declaration>>;

struct Walk<'r> {
    rules: &'r Rules,
    out: String,
    hidden: usize,
}

impl Walk<'_> {
    fn node(&mut self, node: &NodeRef<'_>, style: Style, depth: usize) {
        if node.is_text() {
            self.text(&node.text(), style);
            return;
        }
        if depth > MAX_DEPTH {
            // Nothing this deep is laid out by a person: count it as left out.
            self.hidden += visible_len(&node.text());
            return;
        }
        let name = node.node_name().map(|n| n.to_string()).unwrap_or_default();
        if matches!(
            name.as_str(),
            "script" | "style" | "head" | "title" | "template" | "iframe" | "object" | "select"
        ) {
            return;
        }
        let style = if node.is_element() {
            self.styled(node, &name, style)
        } else {
            style
        };
        let readable = style.readable();
        match name.as_str() {
            "br" => {
                if readable {
                    self.out.push('\n');
                }
                return;
            }
            "hr" => {
                self.line();
                return;
            }
            "img" => {
                let alt = node.attr("alt").map(|a| text::one_line(&a, 200));
                if let Some(alt) = alt.filter(|a| !a.is_empty()) {
                    if readable && !tiny_image(node) {
                        self.out.push_str(&format!("[image: {alt}] "));
                    } else {
                        self.hidden += alt.chars().count();
                    }
                }
                return;
            }
            _ => {}
        }
        let block = is_block(&name);
        if block {
            self.line();
        }
        if name == "li" && readable {
            self.out.push_str("- ");
        }
        let start = self.out.len();
        for child in node.children_it(false) {
            self.node(&child, style, depth + 1);
        }
        if name == "a" && readable {
            self.link(node, start);
        }
        if matches!(name.as_str(), "td" | "th") && self.out.len() > start {
            self.out.push(' ');
        }
        if block {
            self.line();
            if matches!(name.as_str(), "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
                && self.out.len() > start
            {
                self.out.push('\n');
            }
        }
    }

    fn text(&mut self, raw: &str, style: Style) {
        if !style.readable() {
            self.hidden += visible_len(raw);
            return;
        }
        if style.pre {
            self.out.push_str(raw);
            return;
        }
        let mut space = self.out.is_empty() || self.out.ends_with([' ', '\n']);
        for c in raw.chars() {
            if matches!(c, ' ' | '\n' | '\r' | '\t' | '\u{A0}') {
                if !space {
                    self.out.push(' ');
                    space = true;
                }
            } else {
                self.out.push(c);
                space = false;
            }
        }
    }

    /// The real target after a link's text, unless the text is that target.
    fn link(&mut self, node: &NodeRef<'_>, start: usize) {
        let Some(href) = node.attr("href") else {
            return;
        };
        let href = text::one_line(&href, 4096);
        let shown = self.out[start.min(self.out.len())..].trim().to_string();
        let lower = href.to_ascii_lowercase();
        if let Some(address) = lower.strip_prefix("mailto:") {
            let address = address.split('?').next().unwrap_or_default();
            if !address.is_empty() && !shown.to_ascii_lowercase().contains(address) {
                self.out.push_str(&format!(" ({address})"));
            }
            return;
        }
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return;
        }
        let same = shown.trim_end_matches('/') == href.trim_end_matches('/');
        if !same && !shown.is_empty() {
            self.out
                .push_str(&format!(" ({})", text::cut(&href, MAX_LINK)));
        }
    }

    fn line(&mut self) {
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    /// `style` with what `node` itself sets.
    fn styled(&self, node: &NodeRef<'_>, name: &str, mut style: Style) -> Style {
        let inline = node
            .attr("style")
            .map(|s| declarations(&s))
            .unwrap_or_default();
        let empty = Vec::new();
        let rules = self.rules.get(&node.id).unwrap_or(&empty);
        // The last word on a property: an important rule, then the element's own style, then
        // the rules in order. For the properties that hide, any rule that hides is believed
        // over another rule, because telling which one wins needs the whole cascade.
        let value = |property: &str| -> Option<&str> {
            let find = |list: &'_ [Declaration], important: bool| -> Option<usize> {
                list.iter()
                    .rposition(|d| d.property == property && d.important == important)
            };
            if let Some(i) = find(rules, true) {
                return Some(rules[i].value.as_str());
            }
            if let Some(i) = find(&inline, true).or_else(|| find(&inline, false)) {
                return Some(inline[i].value.as_str());
            }
            rules
                .iter()
                .filter(|d| d.property == property)
                .rev()
                .find(|d| hides(property, &d.value))
                .or_else(|| rules.iter().rev().find(|d| d.property == property))
                .map(|d| d.value.as_str())
        };

        if node.has_attr("hidden") {
            style.shown = false;
        }
        for property in [
            "display",
            "opacity",
            "mso-hide",
            "clip",
            "clip-path",
            "transform",
            "text-indent",
        ] {
            if value(property).is_some_and(|v| hides(property, v)) {
                style.shown = false;
            }
        }
        let cut_off = value("overflow")
            .or_else(|| value("overflow-y"))
            .is_some_and(|v| v.contains("hidden") || v.contains("clip"));
        if cut_off
            && ["height", "max-height", "width", "max-width"]
                .iter()
                .any(|p| value(p).and_then(pixels).is_some_and(|n| n < 2.0))
        {
            style.shown = false;
        }
        if value("position").is_some_and(|v| matches!(v, "absolute" | "fixed" | "relative"))
            && ["left", "top", "right", "bottom"]
                .iter()
                .any(|p| value(p).and_then(pixels).is_some_and(|n| n <= -200.0))
        {
            style.shown = false;
        }
        if ["margin-left", "margin-top"]
            .iter()
            .any(|p| value(p).and_then(pixels).is_some_and(|n| n <= -500.0))
        {
            style.shown = false;
        }
        if let Some(v) = value("visibility") {
            style.visible = !matches!(v, "hidden" | "collapse");
        }
        if let Some(size) = value("font-size").or_else(|| value("font").and_then(font_size)) {
            if let Some(size) = pixels(size) {
                style.sized = size >= 2.0;
            } else if !matches!(size, "inherit" | "larger" | "smaller") {
                style.sized = true;
            }
        }
        if name == "pre" || value("white-space").is_some_and(|v| v.starts_with("pre")) {
            style.pre = true;
        }
        if value("background-image").is_some_and(|v| v != "none")
            || node.has_attr("background")
            || value("background").is_some_and(|v| v.contains("url(") || v.contains("gradient"))
        {
            style.background = None;
        } else if let Some(Some(back)) = value("background-color")
            .or_else(|| value("background"))
            .and_then(colour)
            .or_else(|| {
                node.attr("bgcolor")
                    .and_then(|c| colour(&c.to_ascii_lowercase()))
            })
        {
            // A see-through background keeps the one behind it.
            style.background = Some(back);
        }
        if let Some(text) = value("color").and_then(colour).or_else(|| {
            node.attr("color")
                .and_then(|c| colour(&c.to_ascii_lowercase()))
        }) {
            style.colour = text;
        }
        style
    }
}

/// Whether `value` of `property` alone takes an element away.
fn hides(property: &str, value: &str) -> bool {
    match property {
        "display" => value == "none",
        "visibility" => matches!(value, "hidden" | "collapse"),
        "opacity" => {
            let number = value.trim_end_matches('%').parse::<f32>();
            let part = if value.ends_with('%') { 100.0 } else { 1.0 };
            number.is_ok_and(|n| n / part < 0.05)
        }
        "mso-hide" => value == "all",
        "font-size" => pixels(value).is_some_and(|n| n < 2.0),
        "clip" => {
            let numbers: Vec<f32> = value
                .trim_start_matches("rect(")
                .trim_end_matches(')')
                .split([',', ' '])
                .filter(|p| !p.is_empty())
                .filter_map(pixels)
                .collect();
            value.starts_with("rect(") && numbers.len() == 4 && numbers.iter().all(|n| *n < 2.0)
        }
        "clip-path" => {
            value.contains("inset(100%")
                || value.contains("inset(50%")
                || value.contains("circle(0")
        }
        "transform" => value.contains("scale(0)") || value.contains("scale(0,"),
        "text-indent" => pixels(value).is_some_and(|n| n <= -200.0),
        _ => false,
    }
}

/// The size in a `font` shorthand: the first part that is a length.
fn font_size(value: &str) -> Option<&str> {
    value.split([' ', '/']).find(|part| {
        part.starts_with(|c: char| c.is_ascii_digit() || c == '.') && {
            // A bare weight (400) is not a size.
            part.ends_with(|c: char| c.is_ascii_alphabetic() || c == '%') || *part == "0"
        }
    })
}

/// A length in pixels, near enough to tell nothing from something.
fn pixels(value: &str) -> Option<f32> {
    let value = value.trim();
    let end = value
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(value.len());
    let number: f32 = value[..end].parse().ok()?;
    let scale = match value[end..].trim() {
        "" | "px" => 1.0,
        "pt" => 1.33,
        "em" | "rem" => 16.0,
        "ex" | "ch" => 8.0,
        "%" => 0.16,
        "vw" | "vh" => 10.0,
        "in" => 96.0,
        "cm" => 37.8,
        "mm" => 3.78,
        _ => return None,
    };
    Some(number * scale)
}

/// A colour: `Some(None)` is see-through, `None` not understood.
fn colour(value: &str) -> Option<Option<Rgb>> {
    let value = value.trim();
    let named = |hex: &str| -> Option<Rgb> {
        let digits: Option<Vec<u8>> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect();
        match digits?.as_slice() {
            [r, g, b] | [r, g, b, _] => Some((r * 17, g * 17, b * 17)),
            [a, b, c, d, e, f] | [a, b, c, d, e, f, _, _] => {
                Some((a * 16 + b, c * 16 + d, e * 16 + f))
            }
            _ => None,
        }
    };
    if !value.is_ascii() {
        return None;
    }
    if let Some(hex) = value.split(' ').next().and_then(|v| v.strip_prefix('#')) {
        let clear = matches!(hex.len(), 4 | 8)
            && hex[if hex.len() == 4 { 3 } else { 6 }..]
                .chars()
                .all(|c| c == '0');
        return named(hex).map(|rgb| (!clear).then_some(rgb));
    }
    if let Some(inner) = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))
        .and_then(|v| v.split(')').next())
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        let channel = |p: &str| -> Option<u8> {
            match p.strip_suffix('%') {
                Some(n) => n.parse::<f32>().ok().map(|n| (n * 2.55) as u8),
                None => p.parse::<f32>().ok().map(|n| n as u8),
            }
        };
        let rgb = (
            channel(parts.first()?)?,
            channel(parts.get(1)?)?,
            channel(parts.get(2)?)?,
        );
        let clear = parts.get(3).is_some_and(|a| hides("opacity", a));
        return Some((!clear).then_some(rgb));
    }
    let rgb = match value.split(' ').next()? {
        "transparent" => return Some(None),
        "white" => WHITE,
        "black" => BLACK,
        "snow" | "ivory" | "floralwhite" | "ghostwhite" | "mintcream" | "azure" => (250, 250, 250),
        "whitesmoke" => (245, 245, 245),
        "red" => (255, 0, 0),
        "green" => (0, 128, 0),
        "blue" => (0, 0, 255),
        "yellow" => (255, 255, 0),
        "gray" | "grey" => (128, 128, 128),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "silver" => (192, 192, 192),
        "orange" => (255, 165, 0),
        "navy" => (0, 0, 128),
        _ => return None,
    };
    Some(Some(rgb))
}

fn declarations(style: &str) -> Vec<Declaration> {
    // A `;` inside url(data:...;base64) would split a value; such a value never hides text.
    style
        .split(';')
        .filter_map(|part| part.split_once(':'))
        .map(|(property, value)| {
            let value = value.trim().to_ascii_lowercase();
            let (value, important) = match value.split_once("!important") {
                Some((v, _)) => (v.trim().to_string(), true),
                None => (value, false),
            };
            Declaration {
                property: property.trim().to_ascii_lowercase(),
                value,
                important,
            }
        })
        .take(MAX_DECLARATIONS)
        .collect()
}

/// The properties a style rule is looked at for.
const LOOKED_AT: [&str; 24] = [
    "display",
    "visibility",
    "opacity",
    "font-size",
    "font",
    "color",
    "background",
    "background-color",
    "background-image",
    "position",
    "left",
    "top",
    "right",
    "bottom",
    "text-indent",
    "overflow",
    "height",
    "max-height",
    "width",
    "max-width",
    "mso-hide",
    "clip",
    "clip-path",
    "transform",
];

/// The declarations the message's own style rules give each element, and whether every rule was
/// looked at.
fn stylesheet(document: &Document) -> (Rules, bool) {
    let mut css = String::new();
    for node in document.select("style").nodes() {
        css.push_str(&node.text());
        css.push('\n');
    }
    let mut rules = Rules::new();
    if css.is_empty() {
        return (rules, true);
    }
    let elements: Vec<NodeRef<'_>> = document
        .root()
        .descendants_it()
        .filter(|n| n.is_element())
        .collect();
    let mut budget = MAX_MATCHES;
    let mut blocks = Vec::new();
    let read = rules_of(&strip_comments(&css), 0, &mut blocks);
    let mut all = read && blocks.len() <= MAX_RULES;
    for (selector, body) in blocks.into_iter().take(MAX_RULES) {
        // More than `declarations` takes, or a rule nested in this one.
        if body.matches(';').count() > MAX_DECLARATIONS || (body.contains('{') && touches(&body)) {
            all = false;
        }
        let found: Vec<Declaration> = declarations(&body)
            .into_iter()
            .filter(|d| LOOKED_AT.contains(&d.property.as_str()))
            .collect();
        if found.is_empty() {
            continue;
        }
        let Some(matcher) = matcher(&selector) else {
            // What it would have hidden is not known, unless it is no element's own text.
            all &= only_generated(&selector);
            continue;
        };
        if budget < elements.len() {
            all = false;
            break;
        }
        budget -= elements.len();
        for node in &elements {
            if node.is_match(&matcher) {
                rules
                    .entry(node.id)
                    .or_default()
                    .extend(found.iter().cloned());
            }
        }
    }
    (rules, all)
}

/// The elements a rule is for; `None` when that is not looked at. A list with a part about
/// generated content (`a, a::before`) is the rest of it.
fn matcher(selector: &str) -> Option<Matcher> {
    if selector.len() > MAX_SELECTOR || selector.contains(":has") {
        return None;
    }
    if let Ok(matcher) = Matcher::new(selector) {
        return Some(matcher);
    }
    let parts: Vec<&str> = selector.split(',').collect();
    let kept: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| !only_generated(part))
        .collect();
    if kept.is_empty() || kept.len() == parts.len() {
        return None;
    }
    Matcher::new(&kept.join(",")).ok()
}

/// Whether every part of a selector is about something other than an element's own text:
/// content the style sheet makes (`::before`), a scroll bar, a selection.
fn only_generated(selector: &str) -> bool {
    selector.split(',').all(|part| {
        let part = part.trim().to_ascii_lowercase();
        match part.rsplit_once("::") {
            // These two are the element's own text.
            Some((_, name)) => {
                !name.starts_with("first-line")
                    && !name.starts_with("first-letter")
                    && !name.starts_with("slotted")
                    && !name.starts_with("part")
            }
            None => part.ends_with(":before") || part.ends_with(":after"),
        }
    })
}

/// Whether CSS that is not read has a declaration of a property that is looked at.
fn touches(css: &str) -> bool {
    css.split([';', '{', '}'])
        .filter_map(|part| part.split_once(':'))
        .any(|(property, _)| LOOKED_AT.contains(&property.trim().to_ascii_lowercase().as_str()))
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = match rest[start + 2..].find("*/") {
            Some(end) => &rest[start + 2 + end + 2..],
            None => "",
        };
    }
    out.push_str(rest);
    out.replace("<!--", " ").replace("-->", " ")
}

/// `selector { declarations }` pairs, those inside an `@media` that applies to a normal window
/// included. Whether nothing that could matter was left out.
fn rules_of(css: &str, depth: usize, out: &mut Vec<(String, String)>) -> bool {
    let mut all = true;
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        // A statement like `@import url(x);` before the selector is not part of it.
        let head = rest[..open]
            .rsplit([';', '}'])
            .next()
            .unwrap_or_default()
            .trim();
        let mut level = 1;
        let mut end = rest.len();
        for (i, c) in rest[open + 1..].char_indices() {
            match c {
                '{' => level += 1,
                '}' => level -= 1,
                _ => {}
            }
            if level == 0 {
                end = open + 1 + i;
                break;
            }
        }
        let body = &rest[open + 1..end];
        if let Some(condition) = head.strip_prefix("@media") {
            if applies(&condition.to_ascii_lowercase()) {
                all &= if depth < 3 {
                    rules_of(body, depth + 1, out)
                } else {
                    !touches(body)
                };
            }
        } else if depth < 3 && (head.starts_with("@supports") || head.starts_with("@layer")) {
            all &= rules_of(body, depth + 1, out);
        } else if !head.starts_with('@') {
            out.push((head.to_string(), body.to_string()));
        } else if !["@font-face", "@page", "@property", "@counter-style"]
            .iter()
            .any(|known| head.starts_with(known))
            && !head.contains("keyframes")
        {
            // `@container` and what else may come: whether it holds is not known.
            all &= !touches(body);
        }
        if out.len() > MAX_RULES {
            break;
        }
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    all
}

/// Whether an `@media` condition holds for a mail window on a computer: not print, not a dark
/// theme, not a phone's width.
fn applies(condition: &str) -> bool {
    if condition.contains("print") || condition.contains("prefers-color-scheme") {
        return false;
    }
    let limit = |name: &str| -> Option<f32> {
        let at = condition.find(name)? + name.len();
        pixels(
            condition[at..]
                .trim_start_matches([' ', ':'])
                .split(')')
                .next()?,
        )
    };
    let narrow = limit("max-width")
        .or_else(|| limit("max-device-width"))
        .is_some_and(|w| w < 1000.0);
    let wide = limit("min-width").is_some_and(|w| w > 1000.0);
    !narrow && !wide
}

/// The most elements open at once, by a quick count of tags: more than the parser would have,
/// never less by much.
fn nesting(html: &str) -> usize {
    let bytes = html.as_bytes();
    let (mut open, mut most) = (0usize, 0usize);
    for (i, _) in html.match_indices('<') {
        match bytes.get(i + 1) {
            Some(b'/') => open = open.saturating_sub(1),
            Some(c) if c.is_ascii_alphabetic() => {
                let name: String = bytes[i + 1..]
                    .iter()
                    .take(12)
                    .take_while(|b| b.is_ascii_alphanumeric())
                    .map(|b| b.to_ascii_lowercase() as char)
                    .collect();
                // These hold nothing.
                if !matches!(
                    name.as_str(),
                    "br" | "img"
                        | "hr"
                        | "meta"
                        | "link"
                        | "input"
                        | "col"
                        | "wbr"
                        | "area"
                        | "base"
                ) {
                    open += 1;
                    most = most.max(open);
                }
            }
            _ => {}
        }
    }
    most
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "center"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "tr"
            | "ul"
    )
}

/// An image of a pixel or two: a tracker, whose description says nothing to a person.
fn tiny_image(node: &NodeRef<'_>) -> bool {
    ["width", "height"].iter().any(|a| {
        node.attr(a)
            .and_then(|v| pixels(&v))
            .is_some_and(|n| n < 3.0)
    })
}

fn visible_len(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(html: &str) -> String {
        visible_text(html).text
    }

    #[test]
    fn a_plain_message_reads_as_it_looks() {
        let html = r#"<html><head><title>x</title><style>p{margin:0}</style></head><body>
            <h1>Invoice 42</h1><p>Dear   Asha,<br>Please find the <b>invoice</b>.</p>
            <ul><li>One</li><li>Two</li></ul>
            <table><tr><td>Total</td><td>₹ 1,200</td></tr></table>
            <script>alert(1)</script></body></html>"#;
        assert_eq!(
            text(html),
            "Invoice 42\n\nDear Asha,\nPlease find the invoice.\n\n- One\n- Two\nTotal ₹ 1,200"
        );
        assert_eq!(visible_text(html).hidden, 0);
    }

    #[test]
    fn a_link_shows_where_it_goes() {
        assert_eq!(
            text(r#"<a href="https://evil.example/login">https://bank.example</a>"#),
            "https://bank.example (https://evil.example/login)"
        );
        assert_eq!(
            text(r#"<a href="https://a.example/">https://a.example</a>"#),
            "https://a.example"
        );
        assert_eq!(text(r#"<a href="javascript:alert(1)">Pay</a>"#), "Pay");
        assert_eq!(
            text(r#"<a href="mailto:x@y.example?bcc=z">Write</a>"#),
            "Write (x@y.example)"
        );
    }

    #[test]
    fn every_way_of_hiding_text_is_left_out_and_counted() {
        for hidden in [
            r#"<div style="display:none">SECRET</div>"#,
            r#"<div style="DISPLAY : NONE !important">SECRET</div>"#,
            r#"<div style="visibility:hidden"><p>SECRET</p></div>"#,
            r#"<span style="opacity:0">SECRET</span>"#,
            r#"<span style="font-size:0px">SECRET</span>"#,
            r#"<span style="font-size:1px">SECRET</span>"#,
            r#"<span style="font:0/0 a">SECRET</span>"#,
            r#"<span style="color:#fff">SECRET</span>"#,
            r#"<span style="color:rgb(254, 254, 254)">SECRET</span>"#,
            r#"<font color="white">SECRET</font>"#,
            r#"<span style="color:transparent">SECRET</span>"#,
            r#"<span style="color:rgba(0,0,0,0)">SECRET</span>"#,
            r#"<div style="background:#102030"><span style="color:#112131">SECRET</span></div>"#,
            r##"<table bgcolor="#000000"><tr><td style="color:black">SECRET</td></tr></table>"##,
            r#"<div style="position:absolute;left:-9999px">SECRET</div>"#,
            r#"<div style="text-indent:-9999px">SECRET</div>"#,
            r#"<div style="max-height:0;overflow:hidden">SECRET</div>"#,
            r#"<div style="mso-hide:all">SECRET</div>"#,
            r#"<div style="transform:scale(0)">SECRET</div>"#,
            r#"<div hidden>SECRET</div>"#,
            r#"<style>.x{display:none}</style><div class="x">SECRET</div>"#,
            r#"<style>/* a */ @media screen { div > #y { font-size: 0 } }</style><div><i id="y">SECRET</i></div>"#,
            r#"<style>.x{display:none} p{display:block}</style><p class="x">SECRET</p>"#,
            r#"<style>@media (max-width: 99999px){.x{display:none}}</style><p class="x">SECRET</p>"#,
            r#"<img width="1" height="1" alt="SECRET">"#,
        ] {
            let result = visible_text(&format!("<body><p>Hello</p>{hidden}</body>"));
            assert_eq!(result.text, "Hello", "{hidden}");
            assert_eq!(result.hidden, 6, "{hidden}");
        }
    }

    #[test]
    fn text_that_only_looks_hidden_stays() {
        for shown in [
            r#"<div style="font-size:0"><span style="font-size:14px">SHOWN</span></div>"#,
            r#"<div style="visibility:hidden"><b style="visibility:visible">SHOWN</b></div>"#,
            r#"<div style="background:#204060"><b style="color:#fff">SHOWN</b></div>"#,
            r#"<td><table background="x.png"><tr><td style="color:#fff">SHOWN</td></tr></table>"#,
            r#"<style>@media (max-width:600px){.d{display:none}}</style><p class="d">SHOWN</p>"#,
            r#"<style>@media print{.d{display:none}}</style><p class="d">SHOWN</p>"#,
            r#"<style>.d{display:none}</style><p class="d" style="display:block">SHOWN</p>"#,
            r#"<p style="opacity:.8;font:400 14px/1.5 Arial">SHOWN</p>"#,
        ] {
            assert_eq!(text(shown), "SHOWN", "{shown}");
        }
    }

    #[test]
    fn a_rule_that_could_hide_text_and_is_not_understood_is_said() {
        let partial = |css: &str| {
            let read = visible_text(&format!("<style>{css}</style><p class=\"x\">Hello</p>"));
            assert!(read.text.is_empty() || read.text.contains("Hello"), "{css}");
            read.partial
        };
        let long = format!(".x{}", " > .y".repeat(1_000));
        let many = "margin:0;".repeat(200);
        for css in [
            "p:has(b){display:none}",
            ".x:nth-col(2){display:none}",
            "p::first-line{font-size:0}",
            "@container (width > 1px){.x{display:none}}",
            "@layer a{@layer b{@layer c{@layer d{.x{display:none}}}}}",
            "@media screen{@media screen{@media screen{@media screen{.x{opacity:0}}}}}",
            ".x{color:red; b{display:none}}",
            &format!("{long}{{display:none}}"),
            &format!(".y{{{many}display:none}}"),
        ] {
            assert!(partial(css), "{css}");
        }
        for css in [
            "p:has(b){margin:0}",
            ".x::before{display:none}",
            "p::-webkit-scrollbar{width:0}",
            "a:hover{color:red}",
            "@font-face{font-family:a;src:url(a)}",
            "@keyframes k{from{opacity:0}to{opacity:1}}",
            "@container (width > 1px){.x{margin:0}}",
            "@media print{@container a{.x{display:none}}}",
        ] {
            assert!(!partial(css), "{css}");
        }
        // The part of a list about generated content does not lose the rest.
        let read = visible_text(
            "<style>.h,.h::before{display:none}</style><p>Hello</p><p class=\"h\">SECRET</p>",
        );
        assert_eq!(read.text, "Hello");
        assert!(!read.partial);
    }

    #[test]
    fn broken_and_hostile_html_neither_fails_nor_takes_long() {
        let started = std::time::Instant::now();
        assert_eq!(text("<p>one<p>two</b></div><td>three"), "one\n\ntwothree");
        assert_eq!(text(""), "");
        assert_eq!(text("a < b & c"), "a < b & c");
        let deep = visible_text(&format!("{}end", "<div>".repeat(1_000)));
        assert!(deep.text.is_empty() && deep.hidden == 3);
        assert!(visible_text(&format!("{}end", "<b>".repeat(100_000))).partial);
        let rules: String = (0..5_000)
            .map(|i| format!(".a{i} div div div {{color:red}}"))
            .collect();
        let many = format!("<style>{rules}</style>{}", "<div>x</div>".repeat(40_000));
        let many = visible_text(&many);
        assert!(many.text.starts_with('x') && many.partial);
        let big = "word ".repeat(400_000);
        assert!(visible_text(&big).partial);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "{:?}",
            started.elapsed()
        );
    }
}
