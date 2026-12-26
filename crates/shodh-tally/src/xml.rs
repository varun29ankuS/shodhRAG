//! Tally's answers, read row by row.
//!
//! They are close to XML: a reserved name carries a character XML forbids (`&#4; Primary`),
//! raw control characters appear, prefixes are not declared, and the charset is whatever
//! the request had, usually without a byte-order mark. A strict parser refuses them; a
//! lenient one lets a cut-off answer pass for a short one. This reader takes the known
//! oddities and nothing else: a `DOCTYPE` or an entity of its own is refused, depth is
//! bounded, and an answer must close its `ENVELOPE`.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::error::TallyError;
use crate::request::Shape;

/// How Tally marks a name of its own (`Primary`, `Not Applicable`).
pub(crate) const RESERVED: char = '\u{4}';

/// Tally's deepest answers nest about a dozen levels.
const MAX_DEPTH: usize = 40;

/// An element of a row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    /// Its name, in capitals.
    pub name: String,
    attributes: Vec<(String, String)>,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn new(start: &BytesStart<'_>) -> Result<Self, TallyError> {
        let mut attributes = Vec::new();
        for attribute in start.attributes().with_checks(false) {
            let attribute = attribute.map_err(|_| BROKEN)?;
            attributes.push((
                attribute.key.0.to_ascii_uppercase(),
                unescape(&attribute.value)?,
            ));
        }
        Ok(Self {
            name: start.name().0.to_ascii_uppercase(),
            attributes,
            ..Self::default()
        })
    }

    /// The element's own text.
    pub fn text(&self) -> &str {
        self.text.trim()
    }

    /// An attribute, when Tally sent it.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The first child called `name`.
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Every child called `name`.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The text of the child called `name`; `None` when Tally did not send it, which is
    /// not the same as empty.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.child(name).map(Node::text)
    }
}

const BROKEN: TallyError = TallyError::BrokenAnswer("not well formed");

/// The answer's bytes as text. `charset` is what its header names, if anything.
pub fn decode(bytes: &[u8], charset: Option<&str>) -> Result<String, TallyError> {
    let named = charset.unwrap_or_default().to_ascii_lowercase();
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Ok(String::from_utf8_lossy(rest).into_owned());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    // Without a mark: XML begins with a character of ASCII, whose other half is zero.
    match bytes {
        [_, 0, ..] => utf16(bytes, u16::from_le_bytes),
        [0, _, ..] => utf16(bytes, u16::from_be_bytes),
        _ if named.contains("utf-16") && !bytes.is_empty() && !bytes.starts_with(b"<") => {
            utf16(bytes, u16::from_le_bytes)
        }
        _ => Ok(String::from_utf8_lossy(bytes).into_owned()),
    }
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Result<String, TallyError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(TallyError::BrokenAnswer("cut short"));
    }
    let units = bytes.chunks_exact(2).map(|pair| unit([pair[0], pair[1]]));
    Ok(char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect())
}

/// One reference (`amp`, `#4`), without its `&` and `;`.
fn reference(name: &str) -> Result<Option<char>, TallyError> {
    let Some(number) = name.strip_prefix('#') else {
        return match name {
            "amp" => Ok(Some('&')),
            "lt" => Ok(Some('<')),
            "gt" => Ok(Some('>')),
            "quot" => Ok(Some('"')),
            "apos" => Ok(Some('\'')),
            _ => Err(TallyError::BrokenAnswer("an unknown entity")),
        };
    };
    let code = match number.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => number.parse(),
    }
    .map_err(|_| BROKEN)?;
    // Characters that do not exist are left out; the reserved mark is kept.
    Ok(char::from_u32(code))
}

fn unescape(text: &str) -> Result<String, TallyError> {
    if !text.contains('&') {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let (name, after) = after.split_once(';').ok_or(BROKEN)?;
        out.extend(reference(name)?);
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

/// What an answer says about itself, outside its rows.
#[derive(Default)]
struct Outside {
    status: String,
    error: String,
    response: String,
    collection: bool,
    header: bool,
}

/// Hands each row of `text` to `each`. When this returns an error, the rows already handed
/// over are not an answer.
pub fn rows(
    text: &str,
    shape: Shape,
    mut each: impl FnMut(Node) -> Result<(), TallyError>,
) -> Result<(), TallyError> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().expand_empty_elements = true;
    // The elements open outside a row, and those of the row being read.
    let mut path: Vec<String> = Vec::new();
    let mut open: Vec<Node> = Vec::new();
    let mut outside = Outside::default();
    let mut closed = false;
    loop {
        match reader.read_event().map_err(|_| BROKEN)? {
            Event::Start(start) => {
                if closed || path.len() + open.len() >= MAX_DEPTH {
                    return Err(BROKEN);
                }
                let node = Node::new(&start)?;
                if !open.is_empty() || in_rows(&path, shape, &outside, &node.name) {
                    open.push(node);
                } else {
                    if path.is_empty() && !["ENVELOPE", "RESPONSE"].contains(&node.name.as_str()) {
                        return Err(TallyError::BrokenAnswer("not Tally's"));
                    }
                    path.push(node.name);
                    outside.collection |= is(&path, &["ENVELOPE", "BODY", "DATA", "COLLECTION"]);
                    outside.header |= is(&path, &["ENVELOPE", "HEADER"]);
                }
            }
            Event::End(_) => {
                if let Some(node) = open.pop() {
                    match open.last_mut() {
                        Some(parent) => parent.children.push(node),
                        None => each(node)?,
                    }
                } else {
                    path.pop();
                    closed = path.is_empty();
                }
            }
            Event::Text(piece) => put(&mut open, &path, &mut outside, &piece),
            Event::CData(piece) => put(&mut open, &path, &mut outside, &piece),
            Event::GeneralRef(name) => {
                if let Some(c) = reference(&name)? {
                    put(&mut open, &path, &mut outside, c.encode_utf8(&mut [0; 4]));
                }
            }
            Event::DocType(_) => return Err(TallyError::BrokenAnswer("a document type")),
            Event::Eof => break,
            _ => {}
        }
    }
    if !closed {
        return Err(TallyError::BrokenAnswer("cut short"));
    }
    verdict(shape, &outside)
}

fn is(path: &[String], wanted: &[&str]) -> bool {
    path.len() == wanted.len() && path.iter().zip(wanted).all(|(a, b)| a == b)
}

/// Whether an element that begins at `path` is a row.
fn in_rows(path: &[String], shape: Shape, outside: &Outside, name: &str) -> bool {
    match shape {
        Shape::Collection => is(path, &["ENVELOPE", "BODY", "DATA", "COLLECTION"]),
        // A report has no header; an answer with one is a refusal.
        Shape::Report => is(path, &["ENVELOPE"]) && !outside.header && name != "HEADER",
    }
}

fn put(open: &mut [Node], path: &[String], outside: &mut Outside, text: &str) {
    if let Some(node) = open.last_mut() {
        node.text.push_str(text);
        return;
    }
    let kept = match path.last().map(String::as_str) {
        Some("RESPONSE") if path.len() == 1 => &mut outside.response,
        Some("STATUS") if is(path, &["ENVELOPE", "HEADER", "STATUS"]) => &mut outside.status,
        Some("LINEERROR") => &mut outside.error,
        _ => return,
    };
    if kept.len() < 1000 {
        kept.push_str(text);
    }
}

fn verdict(shape: Shape, outside: &Outside) -> Result<(), TallyError> {
    if !outside.response.trim().is_empty() {
        return Err(TallyError::Refused);
    }
    let error = outside.error.trim();
    if error.to_ascii_lowercase().contains("svcurrentcompany") {
        return Err(TallyError::CompanyClosed);
    }
    let refused = match shape {
        Shape::Collection => outside.status.trim() != "1",
        Shape::Report => outside.header,
    };
    if refused || !error.is_empty() {
        return Err(TallyError::Refused);
    }
    if shape == Shape::Collection && !outside.collection {
        return Err(TallyError::BrokenAnswer("no collection"));
    }
    Ok(())
}

/// What `GET /status` says: a line in a `RESPONSE`.
pub fn status_line(text: &str) -> Option<String> {
    let mut reader = Reader::from_str(text);
    let mut inside = false;
    let mut line = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) if !inside && e.name().0.eq_ignore_ascii_case("RESPONSE") => {
                inside = true;
            }
            Event::Text(t) if inside => line.push_str(&t),
            Event::End(_) if inside => return Some(line.trim().to_string()),
            Event::Decl(_) => {}
            Event::Text(t) if t.trim().is_empty() => {}
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, shape: Shape) -> Result<Vec<Node>, TallyError> {
        let mut out = Vec::new();
        rows(text, shape, |node| {
            out.push(node);
            Ok(())
        })?;
        Ok(out)
    }

    fn collection(rows: &str) -> String {
        format!("<ENVELOPE><HEADER><VERSION>1</VERSION><STATUS>1</STATUS></HEADER><BODY><DESC><CMPINFO><LEDGER>7</LEDGER></CMPINFO></DESC><DATA><COLLECTION>{rows}</COLLECTION></DATA></BODY></ENVELOPE>")
    }

    #[test]
    fn rows_come_from_the_collection_and_not_from_the_counters() {
        let found = read(
            &collection("<LEDGER NAME=\"A &amp; B\"><PARENT>&#4; Primary</PARENT><X/></LEDGER>"),
            Shape::Collection,
        )
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].attribute("NAME"), Some("A & B"));
        assert_eq!(found[0].value("PARENT"), Some("\u{4} Primary"));
        assert_eq!(found[0].value("X"), Some(""));
        assert_eq!(found[0].value("Y"), None);
    }

    #[test]
    fn control_characters_and_undeclared_prefixes_are_tallys_way() {
        let found = read(
            &collection("<GROUP><P>a\u{3}b</P><UDF:X>1</UDF:X></GROUP>"),
            Shape::Collection,
        )
        .unwrap();
        assert_eq!(found[0].value("P"), Some("a\u{3}b"));
        assert_eq!(found[0].value("UDF:X"), Some("1"));
    }

    #[test]
    fn an_answer_that_stops_early_is_no_answer() {
        let whole = collection("<LEDGER NAME=\"A\"/>");
        for cut in [whole.len() - 1, whole.len() - 11, whole.len() - 30] {
            assert!(matches!(
                read(&whole[..cut], Shape::Collection),
                Err(TallyError::BrokenAnswer(_))
            ));
        }
        assert!(read(&whole, Shape::Collection).is_ok());
    }

    #[test]
    fn entities_document_types_and_deep_nesting_are_refused() {
        let bomb = format!(
            "<!DOCTYPE a [<!ENTITY b \"bbbb\"><!ENTITY c \"&b;&b;\">]>{}",
            collection("<LEDGER>&c;</LEDGER>")
        );
        assert_eq!(
            read(&bomb, Shape::Collection),
            Err(TallyError::BrokenAnswer("a document type"))
        );
        assert_eq!(
            read(&collection("<LEDGER>&c;</LEDGER>"), Shape::Collection),
            Err(TallyError::BrokenAnswer("an unknown entity"))
        );
        let deep = format!("{}{}", "<A>".repeat(5000), "</A>".repeat(5000));
        assert!(read(&collection(&deep), Shape::Collection).is_err());
        assert!(read(&deep, Shape::Report).is_err());
        assert!(read("<html><body>Hello</body></html>", Shape::Report).is_err());
        assert!(read("", Shape::Report).is_err());
    }

    #[test]
    fn a_refusal_is_told_from_an_answer() {
        let closed = "<ENVELOPE><HEADER><VERSION>1</VERSION><STATUS>0</STATUS></HEADER><BODY><DATA><LINEERROR>Could not set &apos;SVCurrentCompany&apos; to &apos;X&apos;</LINEERROR></DATA></BODY></ENVELOPE>";
        for shape in [Shape::Collection, Shape::Report] {
            assert_eq!(read(closed, shape), Err(TallyError::CompanyClosed));
            assert_eq!(
                read(
                    "<RESPONSE>Unknown Request, cannot be processed</RESPONSE>",
                    shape
                ),
                Err(TallyError::Refused)
            );
            assert_eq!(
                read(
                    "<ENVELOPE><HEADER><STATUS>0</STATUS></HEADER><BODY><DATA/></BODY></ENVELOPE>",
                    shape
                ),
                Err(TallyError::Refused)
            );
        }
        assert_eq!(
            read(
                "<ENVELOPE><HEADER><STATUS>1</STATUS></HEADER><BODY><DATA/></BODY></ENVELOPE>",
                Shape::Collection
            ),
            Err(TallyError::BrokenAnswer("no collection"))
        );
        assert_eq!(read("<ENVELOPE></ENVELOPE>", Shape::Report), Ok(vec![]));
    }

    #[test]
    fn every_charset_tally_answers_in_reads_the_same() {
        let text = "<ENVELOPE>नमस्ते ₹</ENVELOPE>";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let marked = [&[0xFF, 0xFE][..], &le].concat();
        for bytes in [text.as_bytes(), &le, &be, &marked] {
            assert_eq!(decode(bytes, None).unwrap(), text);
        }
        assert!(decode(&le[..le.len() - 1], None).is_err());
        // Bytes that are neither: replaced, never a panic.
        assert!(decode(&[b'<', 0xFF, b'>'], None)
            .unwrap()
            .contains('\u{FFFD}'));
        assert_eq!(decode(&[], Some("utf-16")).unwrap(), "");
    }

    #[test]
    fn the_status_line_is_read_and_a_web_page_is_not_one() {
        assert_eq!(
            status_line("<RESPONSE>TallyPrime Server is Running</RESPONSE>").as_deref(),
            Some("TallyPrime Server is Running")
        );
        assert_eq!(status_line("<!DOCTYPE html><html></html>"), None);
        assert_eq!(status_line("OK"), None);
        assert_eq!(status_line(""), None);
    }
}
