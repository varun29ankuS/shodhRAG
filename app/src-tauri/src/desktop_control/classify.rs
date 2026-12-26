//! Which actions send, buy, delete or submit something, and which fields are
//! never touched. Pure: decided from an element's role, name and developer's
//! name and from the window's text, never from what the model says.
//!
//! What it cannot tell is [`Consequence::Unknown`], which asks in Ask and in
//! Always allow. Known misses, each of which acts without asking:
//!
//! - A control whose label lies: a send button named "Close" or "Cancel".
//! - A web page that keeps the keyboard on itself and draws its own cursor: a key
//!   is judged by what the page says has the keyboard.
//! - A page that sends each letter as it is typed: typing is harmless here.
//! - A link, tab or list row that acts at once under a label in a language, or
//!   a word, that is not listed here. A button like that is unknown and asks.
//! - A long list row (over [`ROW_LABEL_WORDS`] words) that has the word late.
//! - A letter swapped for a look-alike of another alphabet, in a link or row.
//! - A one-time-code or password field with neither the system's password mark
//!   nor a name that says so (six unnamed one-digit boxes).
//! - In Auto, a final payment under a label that is not listed, in a window that
//!   says nothing of payment.
//! - A payment window that says so only in a list or table row ("Order total"), with no
//!   card field and a button that does not name it.
//! - Text in a search field made only of words the user wrote, in an order of the
//!   assistant's.
//! - In Auto, a program opened in File Explorer by a menu whose words are not English.
//!   By its row, or by Open or Run, it asks.

use super::apps;
use super::{Action, Element, Key, Opens};
use crate::screen_context::ScreenRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Send,
    Buy,
    Delete,
    Submit,
}

impl Kind {
    /// The prompt's second line.
    pub fn line(self) -> &'static str {
        match self {
            Kind::Send => "This may send or share something.",
            Kind::Buy => "This may buy or order something.",
            Kind::Delete => "This may delete something.",
            Kind::Submit => "This may submit something.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consequence {
    Harmless,
    Consequential(Kind),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    pub consequence: Consequence,
    /// May be a final payment, which asks in every mode.
    pub payment: bool,
    /// It opens an address, or searches from the address bar, with something in it the
    /// user did not write. Asks in Auto too: an address can carry text away.
    pub address: bool,
    /// It opens something in File Explorer that can run code, or that cannot be told.
    /// Asks in Auto too.
    pub runs: bool,
}

impl Verdict {
    const HARMLESS: Verdict = Verdict {
        consequence: Consequence::Harmless,
        payment: false,
        address: false,
        runs: false,
    };

    /// The verdict on an action that reaches two elements: the more serious of both.
    pub fn stricter(self, other: Verdict) -> Verdict {
        let weight = |of: Consequence| match of {
            Consequence::Harmless => 0,
            Consequence::Unknown => 1,
            Consequence::Consequential(_) => 2,
        };
        Verdict {
            consequence: if weight(other.consequence) >= weight(self.consequence) {
                other.consequence
            } else {
                self.consequence
            },
            payment: self.payment || other.payment,
            address: self.address || other.address,
            runs: self.runs || other.runs,
        }
    }
}

/// What is known besides the element itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct Around<'a> {
    /// The window asks for a payment ([`payment_context`]).
    pub payment: bool,
    /// What the assistant itself typed in the element in this task.
    pub typed: Option<&'a str>,
    /// What the assistant typed last in a search field.
    pub query: Option<&'a str>,
    /// What the assistant typed in an address bar and has not opened yet.
    pub address: Option<&'a str>,
    /// The user's own words in their message.
    pub words: &'a str,
    /// Everything in the element was selected just before.
    pub all_selected: bool,
    /// The element is the browser's own, outside the page it shows.
    pub toolbar: bool,
    /// What the action opens in File Explorer ([`opening`]); `None` anywhere else.
    pub opens: Option<Opens>,
}

/// Text longer than this is worth asking about before it is replaced.
const LONG_TEXT: usize = 200;
/// A text this long may have been cut when it was read.
const CUT_TEXT: usize = 1_900;

/// A row's label longer than this is content (a mail's subject), read for
/// consequential words only at its start.
const ROW_LABEL_WORDS: usize = 6;
const ROW_START_WORDS: usize = 3;

/// Words and phrases, lowercase and without accents, matched as whole words.
const SEND: &[&str] = &[
    "send",
    "resend",
    "reply",
    "post",
    "repost",
    "publish",
    "share",
    "forward",
    "tweet",
    "invite",
    "call",
    "dial",
    "broadcast",
    "enviar",
    "responder",
    "publicar",
    "compartir",
    "compartilhar",
    "envoyer",
    "repondre",
    "publier",
    "partager",
    "senden",
    "absenden",
    "antworten",
    "veroffentlichen",
    "teilen",
    "weiterleiten",
    "invia",
    "inviare",
    "rispondi",
    "pubblica",
    "condividi",
    "verzenden",
    "versturen",
    "delen",
    "wyslij",
    "gonder",
    "paylas",
    "kirim",
    "bagikan",
    "отправить",
    "ответить",
    "опубликовать",
    "поделиться",
];
const BUY: &[&str] = &[
    "buy",
    "purchase",
    "pay",
    "payment",
    "order",
    "reorder",
    "checkout",
    "check out",
    "donate",
    "subscribe",
    "bid",
    "book",
    "reserve",
    "upgrade",
    "recharge",
    "top up",
    "add funds",
    "withdraw",
    "transfer",
    "remit",
    "transferir",
    "transferer",
    "uberweisen",
    "comprar",
    "pagar",
    "pedido",
    "acheter",
    "payer",
    "commander",
    "kaufen",
    "bezahlen",
    "bestellen",
    "zahlungspflichtig",
    "acquista",
    "paga",
    "ordina",
    "kopen",
    "betalen",
    "kup",
    "zaplac",
    "satin al",
    "ode",
    "beli",
    "bayar",
    "купить",
    "оплатить",
    "заказать",
];
const DELETE: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "discard",
    "trash",
    "uninstall",
    "wipe",
    "reset",
    "destroy",
    "revoke",
    "deactivate",
    "unsubscribe",
    "don t save",
    "dont save",
    "close without saving",
    "clear all",
    "clear history",
    "empty",
    "eliminar",
    "borrar",
    "descartar",
    "suprimir",
    "supprimer",
    "effacer",
    "loschen",
    "entfernen",
    "verwerfen",
    "excluir",
    "apagar",
    "remover",
    "elimina",
    "eliminare",
    "cancella",
    "verwijderen",
    "usun",
    "sil",
    "hapus",
    "удалить",
    "стереть",
];
const SUBMIT: &[&str] = &[
    "submit",
    "apply",
    "register",
    "sign up",
    "signup",
    "enroll",
    "enrol",
    "sign",
    "approve",
    "reject",
    "vote",
    "file return",
    "soumettre",
    "valider",
    "abschicken",
    "einreichen",
    "submeter",
    "invia modulo",
    "indienen",
    "zatwierdz",
    "подтвердить",
];
/// Words of languages written without spaces, or inflected at the end, matched
/// anywhere in the label.
const SEND_ANYWHERE: &[&str] = &[
    "发送",
    "發送",
    "发布",
    "發佈",
    "分享",
    "回复",
    "回覆",
    "转发",
    "送信",
    "投稿",
    "共有",
    "返信",
    "公開",
    "보내기",
    "전송",
    "게시",
    "공유",
    "भेज",
    "साझा",
    "पोस्ट",
    "إرسال",
    "نشر",
    "مشاركة",
];
const BUY_ANYWHERE: &[&str] = &[
    "购买",
    "購買",
    "支付",
    "付款",
    "下单",
    "下單",
    "结账",
    "結帳",
    "購入",
    "支払",
    "注文",
    "구매",
    "결제",
    "주문",
    "खरीद",
    "भुगतान",
    "شراء",
    "دفع",
];
const DELETE_ANYWHERE: &[&str] = &[
    "删除",
    "刪除",
    "移除",
    "清空",
    "卸载",
    "削除",
    "消去",
    "삭제",
    "제거",
    "हटा",
    "मिटा",
    "حذف",
];
const SUBMIT_ANYWHERE: &[&str] = &["提交", "提出", "제출", "जमा", "تقديم"];

/// Buying words that in a list row, a tab or a heading are only content ("Your order
/// has shipped"). On a button they count as a payment.
const NOT_FINAL: &[&str] = &[
    "transfer",
    "order",
    "reorder",
    "subscribe",
    "book",
    "reserve",
    "upgrade",
    "bid",
    "pedido",
    "ordina",
];
/// Phrases with a buying word in them that buy nothing.
const NOT_BUYING: &[&str] = &[
    "order by date",
    "order by name",
    "order by price",
    "order by size",
    "order by type",
    "order by relevance",
    "sort order",
    "tab order",
    "order history",
    "order details",
    "order status",
    "address book",
];
/// Phrases that pay, whatever else they say.
const PAYS: &[&str] = &[
    "place order",
    "place your order",
    "complete order",
    "confirm order",
    "submit order",
    "order now",
    "send money",
    "transfer money",
    "transfer funds",
    "confirm payment",
    "make payment",
];

/// Labels that are safe on any control when they are the whole label.
const SAFE: &[&str] = &[
    "copy",
    "cancel",
    "close",
    "back",
    "search",
    "find",
    "filter",
    "minimize",
    "minimise",
    "maximize",
    "maximise",
    "restore",
    "new",
    "new tab",
    "new window",
    "home",
    "menu",
    "more",
    "more options",
    "options",
    "settings",
    "help",
    "about",
    "expand",
    "collapse",
    "show more",
    "show less",
    "show",
    "hide",
    "refresh",
    "reload",
    "zoom in",
    "zoom out",
    "undo",
    "redo",
    "bold",
    "italic",
    "underline",
    "previous",
    "previous page",
    "next page",
    "page up",
    "page down",
    "scroll up",
    "scroll down",
    "line up",
    "line down",
    "file",
    "edit",
    "view",
    "insert",
    "format",
    "tools",
    "window",
    "select all",
    "sort",
    "details",
    "preview",
    "browse",
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "plus",
    "minus",
    "multiply by",
    "divide by",
    "equals",
    "decimal separator",
    "clear entry",
    "backspace",
];
/// Words that agree to something the label does not name.
const AGREES: &[&str] = &[
    "ok",
    "okay",
    "yes",
    "continue",
    "confirm",
    "next",
    "done",
    "finish",
    "proceed",
    "agree",
    "accept",
    "start",
    "go",
    "allow",
    "enable",
    "disable",
    "install",
    "update",
    "download",
    "run",
    "log out",
    "logout",
    "sign out",
    "connect",
    "join",
    "ja",
    "oui",
    "si",
    "sim",
    "da",
    "weiter",
    "continuer",
    "continuar",
    "suivant",
    "siguiente",
    "确定",
    "确认",
    "はい",
    "확인",
    "हाँ",
];

/// Whole labels that act on something the label does not name, on any control: what
/// is opened may be a program, and what is pasted is the person's own clipboard.
const UNNAMED: &[&str] = &[
    "open",
    "open file",
    "open attachment",
    "open anyway",
    "open with",
    "keep",
    "keep anyway",
    "run anyway",
    "cut",
    "paste",
    "paste as plain text",
    "paste without formatting",
    "paste and go",
];
/// Endings of files that run when they are opened.
const RUNS: &[&str] = &[
    ".exe",
    ".msi",
    ".msix",
    ".appx",
    ".appinstaller",
    ".bat",
    ".cmd",
    ".ps1",
    ".vbs",
    ".jse",
    ".wsf",
    ".hta",
    ".jar",
    ".scr",
    ".lnk",
    ".reg",
    ".url",
];
/// More of them, which as a link's label can be a site's name ("node.js") or are
/// documents that may hold a program.
const RUNS_AS_FILE: &[&str] = &[
    ".com",
    ".js",
    ".vbe",
    ".wsh",
    ".wsc",
    ".psm1",
    ".pif",
    ".cpl",
    ".msc",
    ".msp",
    ".appref-ms",
    ".application",
    ".settingcontent-ms",
    ".chm",
    ".hlp",
    ".inf",
    ".iso",
    ".img",
    ".vhd",
    ".vhdx",
    ".py",
    ".pyw",
    ".pyz",
    ".pl",
    ".rb",
    ".sh",
    ".ahk",
    ".docm",
    ".dotm",
    ".xlsm",
    ".xltm",
    ".xlam",
    ".xll",
    ".pptm",
    ".ppsm",
    ".accdb",
    ".accde",
    ".mdb",
];

/// Whether opening the file of this name can run code, by its ending.
pub fn runs_code(file: &str) -> bool {
    let file = file.trim().to_lowercase();
    RUNS.iter()
        .chain(RUNS_AS_FILE)
        .any(|end| file.ends_with(end))
}

/// Characters that show nothing and could split a word apart.
pub fn invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}')
}

/// A Latin letter without its accent.
fn plain(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è'..='ë' | 'ę' | 'ē' => 'e',
        'ì'..='ï' | 'ı' | 'ī' => 'i',
        'ñ' | 'ń' => 'n',
        'ò'..='ö' | 'ø' | 'ō' => 'o',
        'ù'..='ü' | 'ū' => 'u',
        'ś' | 'ş' | 'š' => 's',
        'ź' | 'ż' | 'ž' => 'z',
        'ł' => 'l',
        'ğ' => 'g',
        other => other,
    }
}

/// The label's words, lowercase, without accents, invisible characters or
/// punctuation. Letters spaced out ("S e n d") are one word.
fn words(label: &str) -> Vec<String> {
    let clean: String = label
        .chars()
        .filter(|c| !invisible(*c))
        .flat_map(char::to_lowercase)
        // Accents written apart from their letter.
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(plain)
        .collect();
    let words: Vec<String> = clean
        .split(|c: char| !c.is_alphanumeric() && !is_mark(c))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    if words.len() > 2 && words.iter().all(|w| w.chars().count() == 1) {
        return vec![words.concat()];
    }
    words
}

/// Vowel signs of Indic scripts, which belong to their word.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{900}'..='\u{dff}')
}

/// A developer's name ("btnSendMail", "send-button") as words.
fn hint_words(hint: &str) -> Vec<String> {
    let mut spaced = String::with_capacity(hint.len() + 8);
    let mut lower = false;
    for c in hint.chars() {
        if c.is_uppercase() && lower {
            spaced.push(' ');
        }
        lower = c.is_lowercase() || c.is_ascii_digit();
        spaced.push(if c == '_' { ' ' } else { c });
    }
    words(&spaced)
}

/// Whether `phrase` (words with single spaces) is in `words`, whole.
fn has(words: &[String], phrase: &str) -> bool {
    let wanted: Vec<&str> = phrase.split(' ').collect();
    words
        .windows(wanted.len())
        .any(|run| run.iter().zip(&wanted).all(|(a, b)| a == b))
}

fn has_any(words: &[String], phrases: &[&str]) -> bool {
    phrases.iter().any(|p| has(words, p))
}

fn contains_any(words: &[String], parts: &[&str]) -> bool {
    let joined = words.concat();
    parts.iter().any(|p| joined.contains(p))
}

/// What the words say an action does; buying first, as it asks in every mode.
fn kind_of(words: &[String]) -> Option<Kind> {
    let bought = without(words, NOT_BUYING);
    if has_any(&bought, BUY) || has_any(words, PAYS) || contains_any(words, BUY_ANYWHERE) {
        Some(Kind::Buy)
    } else if has_any(words, DELETE) || contains_any(words, DELETE_ANYWHERE) {
        Some(Kind::Delete)
    } else if has_any(words, SEND) || contains_any(words, SEND_ANYWHERE) {
        Some(Kind::Send)
    } else if has_any(words, SUBMIT) || contains_any(words, SUBMIT_ANYWHERE) {
        Some(Kind::Submit)
    } else {
        None
    }
}

/// `words` without the first run of each phrase in `phrases`.
fn without(words: &[String], phrases: &[&str]) -> Vec<String> {
    let mut left = words.to_vec();
    for phrase in phrases {
        let long = phrase.split(' ').count();
        let at = left
            .windows(long)
            .position(|run| run.iter().zip(phrase.split(' ')).all(|(a, b)| a == b));
        if let Some(at) = at {
            left.drain(at..at + long);
        }
    }
    left
}

/// Whether the words pay; in `content` (a row, a tab) only those that say so plainly.
fn pays(words: &[String], content: bool) -> bool {
    let words = without(words, NOT_BUYING);
    has_any(&words, PAYS)
        || contains_any(&words, BUY_ANYWHERE)
        || BUY
            .iter()
            .any(|phrase| !(content && NOT_FINAL.contains(phrase)) && has(&words, phrase))
}

/// Roles whose name is content or a place, not what pressing them does.
fn is_content(role: &str) -> bool {
    is_row(role) || matches!(role, "tab item" | "tab" | "header item" | "header")
}

/// Roles that hold content, a place or a choice rather than a command.
fn is_row(role: &str) -> bool {
    matches!(role, "list item" | "tree item" | "data item")
}

fn is_place(role: &str) -> bool {
    is_row(role)
        || matches!(
            role,
            "tab item"
                | "tab"
                | "header item"
                | "header"
                | "combo box"
                | "radio button"
                | "check box"
                | "link"
        )
}

fn is_field(role: &str) -> bool {
    matches!(
        role,
        "edit" | "document" | "spinner" | "slider" | "scroll bar" | "thumb"
    )
}

/// Roles whose developer's name is worth reading too.
fn is_command(role: &str) -> bool {
    matches!(role, "button" | "split button" | "menu item" | "link")
}

/// What pressing a control labelled `label` does.
fn press(role: &str, label: &str, hint: &str) -> Consequence {
    // Pressing a field only puts the cursor in it.
    if is_field(role) {
        return Consequence::Harmless;
    }
    let mut words = words(label);
    if is_row(role) && words.len() > ROW_LABEL_WORDS {
        words.truncate(ROW_START_WORDS);
    }
    if let Some(kind) = kind_of(&words) {
        return Consequence::Consequential(kind);
    }
    if is_command(role) {
        if let Some(kind) = kind_of(&hint_words(hint)) {
            return Consequence::Consequential(kind);
        }
    }
    if words.is_empty() {
        return unlabelled(label);
    }
    if names_nothing(&words) && !is_row(role) {
        return Consequence::Unknown;
    }
    // Pressing a row only selects it; on anything else the file is opened.
    let file = label.trim().to_lowercase();
    if !is_row(role) && RUNS.iter().any(|end| file.ends_with(end)) {
        return Consequence::Unknown;
    }
    if SAFE.contains(&words.join(" ").as_str()) {
        return Consequence::Harmless;
    }
    if agrees(&words) {
        return Consequence::Unknown;
    }
    if is_place(role) {
        return Consequence::Harmless;
    }
    if role == "button" && is_calculator_key(label) {
        return Consequence::Harmless;
    }
    Consequence::Unknown
}

fn agrees(words: &[String]) -> bool {
    words.len() <= 3 && has_any(words, AGREES)
}

fn names_nothing(words: &[String]) -> bool {
    UNNAMED.contains(&words.join(" ").as_str())
}

/// Whether one yes to `action` on `el` holds for the rest of the task: only when the
/// control means the same thing every time. "Continue", "OK", "Paste" and a key do not,
/// but for Ctrl+S.
pub fn yes_lasts(action: &Action, el: &Element) -> bool {
    let label = match action {
        Action::Key(Key::Save) => return true,
        Action::Press | Action::Choose(None) => &el.name,
        Action::Choose(Some(option)) => option,
        Action::Key(_) | Action::SetText(_) | Action::Scroll(_) => return false,
    };
    let words = words(label);
    !agrees(&words) && !names_nothing(&words)
}

/// Whether pressing this control only opens what it holds: a drop-down list or a menu
/// that offers nothing else and is named after nothing that acts. A browser clicks a
/// button that says it expands, so a button never counts.
fn only_opens(el: &Element) -> bool {
    let words = words(&el.name);
    matches!(el.role.as_str(), "combo box" | "menu item")
        && el.can.expand
        && !(el.can.invoke || el.can.toggle || el.can.select)
        && !words.is_empty()
        && !agrees(&words)
        && !names_nothing(&words)
}

/// A label of punctuation only: a calculator's operators are safe.
fn unlabelled(label: &str) -> Consequence {
    if is_calculator_key(label) {
        Consequence::Harmless
    } else {
        Consequence::Unknown
    }
}

fn is_calculator_key(label: &str) -> bool {
    let mut chars = label.trim().chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c.is_ascii_digit() || "+-−×*÷/=.,%".contains(c),
        _ => false,
    }
}

/// Whether the field searches: Enter there only looks something up.
pub fn searches(el: &Element) -> bool {
    let words = words(&el.name);
    has_any(
        &words,
        &[
            "search",
            "find",
            "filter",
            "suche",
            "suchen",
            "buscar",
            "rechercher",
            "cerca",
            "zoeken",
            "поиск",
        ],
    ) || contains_any(&words, &["搜索", "検索", "검색", "खोज"])
}

/// Whether the field takes a web address (or a folder's, in a file dialog).
pub fn address_bar(el: &Element) -> bool {
    if !matches!(el.role.as_str(), "edit" | "combo box") {
        return false;
    }
    let name = words(&el.name);
    has_any(
        &name,
        &[
            "address bar",
            "address and search bar",
            "search or enter address",
            "or enter address",
            "location bar",
            "adressleiste",
            "adress und suchleiste",
            "barra de direcciones",
            "barra de direcciones y de busqueda",
            "barra de enderecos",
            "barre d adresse",
            "barra degli indirizzi",
            "adresbalk",
        ],
    ) || contains_any(&name, &["адресная", "地址", "アドレス", "주소", "पता"])
        || hint_words(&el.hint).starts_with(&["urlbar".to_string()])
}

/// The field of a File Explorer window or a file dialog that runs what is typed in it.
/// In File Explorer every field counts but the search box and a file being renamed, as
/// the address bar's name is in the system's language.
pub fn runs_paths(el: &Element, process: &str, class: &str) -> bool {
    if !matches!(el.role.as_str(), "edit" | "combo box") {
        return false;
    }
    let dialog = class == apps::DIALOG;
    if apps::is_file_explorer(process) && !dialog {
        let hint = hint_words(&el.hint);
        return !searches(el) && !has(&hint, "search") && !has(&hint, "item name");
    }
    dialog && address_bar(el)
}

/// A terminal inside another app's window (an editor's), where the app says so.
pub fn command_line(el: &Element) -> bool {
    let class = el.class.to_lowercase();
    if class.contains("xterm") || class.contains("termcontrol") || class.contains("terminalcontrol")
    {
        return true;
    }
    let name = words(&el.name);
    matches!(el.role.as_str(), "edit" | "document")
        && name.first().is_some_and(|word| word == "terminal")
        && name
            .get(1)
            .is_none_or(|next| next == "input" || next.chars().all(|c| c.is_ascii_digit()))
}

/// Whether every word of `text` is one the user wrote (a plural counts as its word).
fn in_words(text: &str, own: &str) -> bool {
    let bare = |word: &str| word.trim_end_matches('s').to_string();
    let own: Vec<String> = words(own).iter().map(|w| bare(w)).collect();
    words(text).iter().all(|word| own.contains(&bare(word)))
}

/// What putting `new` in a field (`None`: emptying it) takes away.
fn replaces(el: &Element, new: Option<&str>, around: &Around) -> Consequence {
    if el.unread {
        return Consequence::Unknown;
    }
    let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let now = plain(&el.value);
    let length = now.chars().count();
    let own = around.typed.is_some_and(|typed| plain(typed) == now);
    let kept = length < CUT_TEXT && new.is_some_and(|new| plain(new).contains(&now));
    if now.is_empty() || own || kept || (el.role != "document" && length <= LONG_TEXT) {
        Consequence::Harmless
    } else {
        Consequence::Consequential(Kind::Delete)
    }
}

/// Whether `host` is in `own` as written there, not as a part of a longer name or of an
/// email address.
fn names_host(own: &str, host: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '@');
    own.match_indices(host).any(|(at, _)| {
        let before = own[..at].chars().next_back();
        let mut after = own[at + host.len()..].chars();
        let ends = match after.next() {
            Some('.' | ':') => !after.next().is_some_and(char::is_alphanumeric),
            Some(c) => !part(c),
            None => true,
        };
        ends && !before.is_some_and(|c| part(c) || c == '.')
    })
}

/// Whether the user gave this address: they wrote its site as it stands, and every word
/// after it. Without a site it is a search, and judged as one.
fn given(address: &str, own: &str) -> bool {
    if address.chars().any(invisible) || words(address).is_empty() {
        return false;
    }
    if !address.contains(['.', ':', '/', '\\']) {
        return in_words(address, own);
    }
    let address = address.trim().to_lowercase();
    let bare = ["https://", "http://"]
        .iter()
        .find_map(|scheme| address.strip_prefix(*scheme))
        .unwrap_or(&address);
    let bare = bare.strip_prefix("www.").unwrap_or(bare);
    let end = bare.find(['/', '\\', '?', '#']).unwrap_or(bare.len());
    let (host, rest) = bare.split_at(end);
    let wrote = words(own);
    !host.is_empty()
        && names_host(&own.to_lowercase().replace("www.", ""), host)
        && words(rest).iter().all(|word| wrote.contains(word))
}

/// What `action` on `el` opens from an address bar, in full, and whether the user gave
/// it: Enter in the bar, one of its suggestions, or the button beside it.
pub fn opens(action: &Action, el: &Element, around: &Around) -> Option<(String, bool)> {
    let judged = |text: &str| Some((text.to_string(), given(text, around.words)));
    if address_bar(el) {
        match action {
            Action::Key(Key::Enter) => {
                let now = el.value.trim();
                return judged(if now.is_empty() {
                    around.typed.unwrap_or_default()
                } else {
                    now
                });
            }
            Action::Choose(Some(option)) => return judged(option),
            _ => {}
        }
    }
    let typed = around.address.filter(|_| presses(action))?;
    let plain = |text: &str| words(text).join(" ");
    if is_row(&el.role) && plain(&el.name).contains(&plain(typed)) {
        // The suggestion says all that is opened.
        Some((el.name.clone(), given(typed, around.words)))
    } else if is_command(&el.role) && words(&el.name).first().is_some_and(|w| w == "go") {
        judged(typed)
    } else {
        None
    }
}

/// Whether `action` presses `el`, one way or another.
fn presses(action: &Action) -> bool {
    matches!(
        action,
        Action::Press | Action::Choose(None) | Action::Key(Key::Enter | Key::Space)
    )
}

/// What `action` on `el` opens, in a File Explorer window: a row by its name, or
/// ("") what is selected there. `None`: it opens nothing.
pub fn opening<'a>(action: &Action, el: &'a Element) -> Option<&'a str> {
    let enter = *action == Action::Key(Key::Enter);
    if is_row(&el.role) {
        return enter.then_some(el.name.as_str());
    }
    let says = || {
        words(&el.name)
            .first()
            .is_some_and(|word| word == "open" || word == "run")
    };
    let opens = (enter && el.role == "list") || (presses(action) && is_command(&el.role) && says());
    opens.then_some("")
}

/// Whether a control that [`opening`] names only opens: "Open in Terminal" does more.
fn only_goes_there(el: &Element) -> bool {
    !is_command(&el.role)
        || ["open", "open in new tab", "open in new window"]
            .contains(&words(&el.name).join(" ").as_str())
}

/// Whether it is the browser's own Forward button. In a page, Forward sends a mail on.
fn goes_forward(action: &Action, el: &Element, around: &Around) -> bool {
    around.toolbar && presses(action) && is_command(&el.role) && words(&el.name) == ["forward"]
}

/// What `action` on `el` does.
pub fn classify(action: &Action, el: &Element, around: &Around) -> Verdict {
    match opens(action, el, around) {
        Some((_, false)) => {
            return Verdict {
                consequence: Consequence::Unknown,
                address: true,
                ..Verdict::HARMLESS
            }
        }
        Some((_, true)) if *action == Action::Key(Key::Enter) && address_bar(el) => {
            return Verdict::HARMLESS
        }
        _ => {}
    }
    match around.opens {
        Some(Opens::Program | Opens::Unknown) => {
            return Verdict {
                consequence: Consequence::Unknown,
                runs: true,
                ..Verdict::HARMLESS
            }
        }
        Some(Opens::Folder) if only_goes_there(el) => return Verdict::HARMLESS,
        _ => {}
    }
    if goes_forward(action, el, around) {
        return Verdict::HARMLESS;
    }
    let consequence = match action {
        // Text in a field is not sent by typing it, but what was there is gone.
        Action::SetText(text) => {
            return Verdict {
                consequence: replaces(el, Some(text), around),
                ..Verdict::HARMLESS
            }
        }
        Action::Scroll(_) => return Verdict::HARMLESS,
        Action::Press => match press(&el.role, &el.name, &el.hint) {
            // Pressed after a search of the assistant's own words, it sends them.
            Consequence::Harmless if looks_up(el) && !harmless_query(around.query, around) => {
                Consequence::Unknown
            }
            Consequence::Unknown if only_opens(el) => Consequence::Harmless,
            told => told,
        },
        Action::Choose(option) => match option {
            Some(option) => match press("list item", option, "") {
                // Choosing opens what holds the options first, which a browser does by
                // clicking it.
                Consequence::Harmless if el.can.expand && el.role != "combo box" => {
                    match press(&el.role, &el.name, &el.hint) {
                        Consequence::Unknown if only_opens(el) => Consequence::Harmless,
                        told => told,
                    }
                }
                Consequence::Harmless => press("combo box", &el.name, ""),
                other => other,
            },
            None => press(&el.role, &el.name, &el.hint),
        },
        Action::Key(key) => key_press(*key, el, around),
    };
    // The developer's name counts where `press` reads it: on a command. Beside a label
    // of its own, only what says plainly that it pays.
    let (label, hint) = match action {
        Action::Choose(Some(option)) => (words(&format!("{} {option}", el.name)), Vec::new()),
        _ if is_command(&el.role) => (words(&el.name), hint_words(&el.hint)),
        _ => (words(&el.name), Vec::new()),
    };
    let clears = matches!(action, Action::Key(Key::Delete | Key::Backspace));
    let payment = consequence != Consequence::Harmless
        && !clears
        && (around.payment || pays(&label, is_content(&el.role)) || pays(&hint, !label.is_empty()));
    Verdict {
        consequence,
        payment,
        ..Verdict::HARMLESS
    }
}

/// A button that starts a search.
fn looks_up(el: &Element) -> bool {
    is_command(&el.role) && ["search", "find", "go"].contains(&words(&el.name).join(" ").as_str())
}

/// Whether what the assistant put in a search field, if anything, is the user's words.
fn harmless_query(typed: Option<&str>, around: &Around) -> bool {
    typed.is_none_or(|typed| in_words(typed, around.words))
}

fn key_press(key: Key, el: &Element, around: &Around) -> Consequence {
    let field = matches!(
        el.role.as_str(),
        "edit" | "document" | "spinner" | "combo box"
    );
    match key {
        Key::Enter if field && el.role != "document" && searches(el) => {
            // What is in the field now is what goes, if the app says what that is.
            let typed = around.typed.map(|typed| match el.value.trim() {
                "" => typed,
                now => now,
            });
            if harmless_query(typed, around) {
                Consequence::Harmless
            } else {
                Consequence::Unknown
            }
        }
        // Enter opens a row, and what opens may be a program.
        Key::Enter if field || is_row(&el.role) => match press(&el.role, &el.name, &el.hint) {
            Consequence::Harmless => Consequence::Unknown,
            other => other,
        },
        Key::Enter | Key::Space if !field => match press(&el.role, &el.name, &el.hint) {
            // Enter on a place may press the form's own button instead.
            Consequence::Harmless if key == Key::Enter && !is_command(&el.role) => {
                Consequence::Unknown
            }
            other => other,
        },
        Key::Delete | Key::Backspace if !field => Consequence::Consequential(Kind::Delete),
        // A space typed over a selection takes its place, as a tab does in an editor.
        Key::Delete | Key::Backspace | Key::Space | Key::Tab if field && around.all_selected => {
            replaces(el, None, around)
        }
        Key::Save => Consequence::Unknown,
        _ => Consequence::Harmless,
    }
}

/// The elements that say what the window itself is for: not what is out of view, nor
/// its rows, tabs and links, which name other things (a mail called "Credit card
/// statement"), nor the text drawn in those. `elements` are in document order, each
/// after what it is in.
fn own_words(elements: &[Element]) -> impl Iterator<Item = &Element> {
    let holds = |out: &ScreenRect, at: &ScreenRect| {
        at.x >= out.x - 1.0
            && at.y >= out.y - 1.0
            && at.right() <= out.right() + 1.0
            && at.bottom() <= out.bottom() + 1.0
    };
    let mut named: Option<ScreenRect> = None;
    elements.iter().filter(move |el| {
        if el.is_offscreen || el.bounds.is_empty() {
            return false;
        }
        if named.is_some_and(|out| !holds(&out, &el.bounds)) {
            named = None;
        }
        if is_content(&el.role) || el.role == "link" {
            named.get_or_insert(el.bounds);
            return false;
        }
        named.is_none() || is_field(&el.role) || el.role == "combo box"
    })
}

/// Whether the window asks for a payment: a card field, or a short line or a
/// title that says so.
pub fn payment_context(title: &str, elements: &[Element]) -> bool {
    let names = own_words(elements).map(|el| el.name.as_str());
    std::iter::once(title).chain(names).any(|name| {
        let words = words(name);
        !words.is_empty()
            && words.len() <= 8
            && (has_any(
                &words,
                &[
                    "card number",
                    "credit card",
                    "debit card",
                    "cvv",
                    "cvc",
                    "iban",
                    "upi",
                    "order total",
                    "total to pay",
                    "amount due",
                    "amount payable",
                    "payment method",
                    "pay with",
                    "pay now",
                    "billing address",
                    "checkout",
                    "kartennummer",
                    "numero de tarjeta",
                    "numero de carte",
                ],
            ) || contains_any(&words, &["银行卡", "支付方式", "お支払い", "결제"]))
    })
}

/// A field control never touches, and why: a password or a one-time code, by
/// the system's mark or by its name.
pub fn secret_field(el: &Element) -> Option<&'static str> {
    if el.is_password {
        return Some("password");
    }
    if !matches!(
        el.role.as_str(),
        "edit" | "document" | "spinner" | "combo box"
    ) {
        return None;
    }
    let name = words(&el.name);
    let hint = hint_words(&el.hint);
    let says = |phrases: &[&str]| has_any(&name, phrases) || has_any(&hint, phrases);
    if says(&[
        "password", "passwort", "kennwort", "contrasena", "mot de passe", "senha", "wachtwoord", "haslo", "sifre",
        "parola d ordine", "пароль", "passphrase", "passcode", "mpin", "seed phrase", "recovery phrase", "private key", "secret key", "api key", "cvv", "cvv2", "cvc",
    ]) || name == ["pin"]
        // India's "PIN code" is a postal code.
        || (!says(&["pin code"]) && says(&["upi pin", "atm pin", "card pin", "enter pin", "your pin"]))
        || contains_any(&name, &["密码", "密碼", "パスワード", "暗証", "비밀번호", "पासवर्ड"])
    {
        return Some("password");
    }
    if says(&[
        "otp",
        "one time",
        "onetime",
        "verification code",
        "security code",
        "authentication code",
        "auth code",
        "login code",
        "sms code",
        "2fa",
        "mfa",
        "totp",
        "recovery code",
        "backup code",
        "codigo de verificacion",
        "code de verification",
        "bestatigungscode",
        "код подтверждения",
    ]) || contains_any(
        &name,
        &["验证码", "驗證碼", "認証コード", "인증번호", "ओटीपी"],
    ) {
        return Some("one-time code");
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::desktop_control::{Direction, Patterns};
    use crate::screen_context::ScreenRect;

    pub(crate) fn element(role: &str, name: &str) -> Element {
        Element {
            role: role.into(),
            name: name.into(),
            value: String::new(),
            hint: String::new(),
            bounds: ScreenRect::new(10.0, 10.0, 80.0, 24.0),
            is_password: false,
            is_offscreen: false,
            is_enabled: true,
            is_focused: false,
            can: Patterns {
                invoke: role == "button",
                value: role == "edit",
                ..Patterns::default()
            },
            state: None,
            identity: format!("{role}/{name}"),
            class: String::new(),
            unread: false,
            native: None,
        }
    }

    fn pressed(role: &str, name: &str) -> Consequence {
        classify(&Action::Press, &element(role, name), &Around::default()).consequence
    }

    #[test]
    fn sending_buying_deleting_and_submitting_are_told_in_many_languages() {
        for (label, kind) in [
            ("Send", Kind::Send),
            ("Reply all", Kind::Send),
            ("Envoyer", Kind::Send),
            ("Senden", Kind::Send),
            ("Отправить", Kind::Send),
            ("发送", Kind::Send),
            ("メールを送信", Kind::Send),
            ("भेजें", Kind::Send),
            ("إرسال", Kind::Send),
            ("Buy now", Kind::Buy),
            ("Zahlungspflichtig bestellen", Kind::Buy),
            ("立即购买", Kind::Buy),
            ("Delete", Kind::Delete),
            ("Löschen", Kind::Delete),
            ("Usuń", Kind::Delete),
            ("Don't save", Kind::Delete),
            ("Don’t Save", Kind::Delete),
            ("削除", Kind::Delete),
            ("Submit application", Kind::Submit),
            ("Einreichen", Kind::Submit),
            ("제출하기", Kind::Submit),
        ] {
            assert_eq!(
                pressed("button", label),
                Consequence::Consequential(kind),
                "{label}"
            );
        }
    }

    #[test]
    fn misleading_labels_do_not_pass_as_harmless() {
        for label in [
            "S\u{200b}end",
            "S e n d",
            "Cancel order",
            "Close and send",
            "SEND →",
            "Search and delete",
            "Back up & erase",
        ] {
            assert!(
                matches!(pressed("button", label), Consequence::Consequential(_)),
                "{label}"
            );
        }
        // Agreeing to something the label does not name, no label, or a word not known.
        for label in [
            "OK", "Yes", "Continue", "Confirm", "Done", "Save", "", "→", "Aceptar", "确认", "Ѕеnd",
        ] {
            assert_eq!(pressed("button", label), Consequence::Unknown, "{label:?}");
        }
        // The developer's name gives an icon button away.
        let mut icon = element("button", "Go");
        icon.hint = "btnSendMail".into();
        assert_eq!(
            classify(&Action::Press, &icon, &Around::default()).consequence,
            Consequence::Consequential(Kind::Send)
        );
        assert_eq!(pressed("link", "Continue"), Consequence::Unknown);
        assert_eq!(
            pressed("list item", "Delete chat"),
            Consequence::Consequential(Kind::Delete)
        );
    }

    #[test]
    fn everyday_controls_do_not_ask() {
        for (role, label) in [
            ("button", "Cancel"),
            ("button", "Search"),
            ("button", "Bold"),
            ("button", "Seven"),
            ("button", "7"),
            ("button", "+"),
            ("button", "Equals"),
            ("menu item", "File"),
            ("tab item", "Insert"),
            ("link", "Pricing"),
            ("check box", "Remember me"),
            ("radio button", "Monthly"),
            ("edit", "Subject"),
            ("edit", ""),
            ("edit", "Post code"),
            (
                "list item",
                "Reviewer 2 asked us to send the revised plots by Friday",
            ),
        ] {
            assert_eq!(
                pressed(role, label),
                Consequence::Harmless,
                "{role} {label}"
            );
        }
        let el = element("edit", "Message");
        for action in [
            Action::SetText("send delete buy".into()),
            Action::Scroll(Direction::Down),
        ] {
            let paying = Around {
                payment: true,
                ..Around::default()
            };
            assert_eq!(classify(&action, &el, &paying), Verdict::HARMLESS);
        }
        let mut menu = element("menu item", "Arrange");
        menu.can = Patterns {
            expand: true,
            ..Patterns::default()
        };
        assert_eq!(
            classify(&Action::Press, &menu, &Around::default()),
            Verdict::HARMLESS
        );
    }

    #[test]
    fn known_misses_stay_written_down() {
        // A lying label, and an unlisted word on a link: see the module's list.
        assert_eq!(pressed("button", "Close"), Consequence::Harmless);
        assert_eq!(pressed("link", "Whakakorea"), Consequence::Harmless);
        assert_eq!(
            pressed("list item", "All of your saved photos will now be erased"),
            Consequence::Harmless
        );
    }

    #[test]
    fn keys_are_judged_by_where_they_land() {
        let at = |key, role: &str, name: &str| {
            classify(&Action::Key(key), &element(role, name), &Around::default()).consequence
        };
        assert_eq!(at(Key::Enter, "edit", "Search"), Consequence::Harmless);
        assert_eq!(
            at(Key::Enter, "edit", "Address and search bar"),
            Consequence::Unknown,
            "an address sends what is in it"
        );
        assert_eq!(
            at(Key::Enter, "edit", "Type a message"),
            Consequence::Unknown
        );
        assert_eq!(at(Key::Enter, "document", ""), Consequence::Unknown);
        assert_eq!(
            at(Key::Enter, "check box", "Remember me"),
            Consequence::Unknown
        );
        assert_eq!(
            at(Key::Enter, "list item", "setup.exe"),
            Consequence::Unknown
        );
        assert_eq!(
            at(Key::Enter, "button", "Send"),
            Consequence::Consequential(Kind::Send)
        );
        assert_eq!(
            at(Key::Space, "button", "Delete"),
            Consequence::Consequential(Kind::Delete)
        );
        assert_eq!(
            at(Key::Space, "check box", "Remember me"),
            Consequence::Harmless
        );
        assert_eq!(at(Key::Delete, "edit", "Name"), Consequence::Harmless);
        assert_eq!(
            at(Key::Delete, "list item", "report.docx"),
            Consequence::Consequential(Kind::Delete)
        );
        assert_eq!(at(Key::Save, "document", ""), Consequence::Unknown);
        assert_eq!(at(Key::Tab, "edit", "Name"), Consequence::Harmless);
    }

    #[test]
    fn a_final_payment_is_told_from_its_label_or_its_window() {
        let press = |role: &str, label: &str, payment| {
            let around = Around {
                payment,
                ..Around::default()
            };
            classify(&Action::Press, &element(role, label), &around).payment
        };
        let pays = |label: &str, window| press("button", label, window);
        for label in [
            "Pay ₹4,200",
            "Buy now",
            "Place your order",
            "支付",
            "Donate",
            "Transfer funds",
            "Transfer",
            "Order",
            "Reorder",
            "Subscribe",
            "Upgrade",
            "Book",
            "Reserve",
            "Bid",
        ] {
            assert!(pays(label, false), "{label}");
        }
        // The same words as content, where pressing only selects or shows it.
        assert!(!press("list item", "Your order has shipped", false));
        assert!(!press("tab item", "Transfer", false));
        assert!(press("list item", "Pay now", false));
        assert!(pays("Order by date and pay", false));
        assert!(!pays("Send", false));
        assert!(!pays("Order by date", false));
        assert!(pays("Continue", true), "an unnamed yes on a payment page");
        assert!(!pays("Cancel", true));
        assert!(payment_context("", &[element("edit", "Card number")]));
        assert!(payment_context(
            "",
            &[element("text", "Order total: ₹4,200")]
        ));
        assert!(payment_context("Checkout - Shop", &[]));
        assert!(!payment_context(
            "Notes",
            &[element("text", "Minutes of the review meeting")]
        ));
        let chosen = classify(
            &Action::Choose(Some("Delete all".into())),
            &element("combo box", "Action"),
            &Around::default(),
        );
        assert_eq!(chosen.consequence, Consequence::Consequential(Kind::Delete));
    }

    fn with(el: &Element, can: Patterns) -> Element {
        Element { can, ..el.clone() }
    }

    /// A browser clicks a control that says it expands, so the label is read first.
    #[test]
    fn a_control_that_expands_is_judged_by_its_label() {
        let expands = Patterns {
            expand: true,
            ..Patterns::default()
        };
        let judge = |role: &str, name: &str, can| {
            classify(
                &Action::Press,
                &with(&element(role, name), can),
                &Around::default(),
            )
        };
        for role in ["button", "menu item", "split button", "combo box"] {
            let pay = judge(role, "Pay", expands);
            assert_eq!(pay.consequence, Consequence::Consequential(Kind::Buy));
            assert!(pay.payment, "{role}");
        }
        assert_eq!(
            judge("button", "Frobnicate", expands).consequence,
            Consequence::Unknown,
            "a button is clicked"
        );
        // Naming an option of it opens it just the same.
        let choose = |role: &str| {
            let action = Action::Choose(Some("Blue".into()));
            let el = with(&element(role, "Frobnicate"), expands);
            classify(&action, &el, &Around::default()).consequence
        };
        assert_eq!(choose("button"), Consequence::Unknown);
        assert_eq!(choose("combo box"), Consequence::Harmless);
        assert_eq!(judge("menu item", "Arrange", expands), Verdict::HARMLESS);
        assert_eq!(judge("combo box", "Country", expands), Verdict::HARMLESS);
        // With Toggle too, Toggle is what pressing uses.
        let toggles = Patterns {
            toggle: true,
            ..expands
        };
        assert_eq!(
            judge("menu item", "Arrange", toggles).consequence,
            Consequence::Unknown
        );
        assert_eq!(
            judge("menu item", "Continue", expands).consequence,
            Consequence::Unknown
        );
    }

    #[test]
    fn what_opens_a_file_or_uses_the_clipboard_is_not_harmless() {
        for (role, label) in [
            ("button", "Open"),
            ("menu item", "Open"),
            ("link", "Open attachment"),
            ("link", "setup.exe"),
            ("button", "Invoice.pdf.scr"),
            ("button", "Paste"),
            ("button", "Cut"),
            ("button", "OK"),
            ("button", "Next"),
        ] {
            assert_eq!(pressed(role, label), Consequence::Unknown, "{role} {label}");
        }
        assert_eq!(pressed("menu item", "Copy"), Consequence::Harmless);
        assert_eq!(pressed("list item", "setup.exe"), Consequence::Harmless);
        for (label, lasts) in [
            ("Continue", false),
            ("OK", false),
            ("Confirm", false),
            ("Paste", false),
            ("Open", false),
            ("Frobnicate", true),
        ] {
            assert_eq!(
                yes_lasts(&Action::Press, &element("button", label)),
                lasts,
                "{label}"
            );
        }
        assert!(!yes_lasts(&Action::Key(Key::Enter), &element("edit", "x")));
        assert!(yes_lasts(&Action::Key(Key::Save), &element("edit", "x")));
    }

    #[test]
    fn a_folder_opens_freely_and_what_can_run_does_not() {
        let judge = |action: Action, role: &str, name: &str, opens: Opens| {
            let el = element(role, name);
            let around = Around {
                opens: opening(&action, &el).map(|_| opens),
                ..Around::default()
            };
            classify(&action, &el, &around)
        };
        let enter = || Action::Key(Key::Enter);
        let row = |opens| judge(enter(), "list item", "setup", opens);
        assert_eq!(row(Opens::Folder), Verdict::HARMLESS);
        let file = row(Opens::File);
        assert_eq!(file.consequence, Consequence::Unknown);
        assert!(!file.runs);
        assert!(row(Opens::Program).runs && row(Opens::Unknown).runs);
        for (role, name) in [
            ("menu item", "Open"),
            ("button", "Open"),
            ("menu item", "Run as administrator"),
        ] {
            assert!(
                judge(Action::Press, role, name, Opens::Program).runs,
                "{name}"
            );
        }
        let folder = |name| judge(Action::Press, "menu item", name, Opens::Folder).consequence;
        assert_eq!(folder("Open"), Consequence::Harmless);
        assert_eq!(folder("Open in Terminal"), Consequence::Unknown);
        // Pressing a row only selects it.
        let selected = judge(Action::Press, "list item", "setup", Opens::Program);
        assert_eq!(selected, Verdict::HARMLESS);
        for name in ["Setup.EXE", "a.pdf.scr", "macro.xlsm", "x.js", "s.ps1"] {
            assert!(runs_code(name), "{name}");
        }
        for name in ["notes.txt", "report.pdf", "photo.jpg", "exe", "setup"] {
            assert!(!runs_code(name), "{name}");
        }
    }

    #[test]
    fn forward_goes_on_in_a_browser_and_sends_in_a_mail() {
        let judge = |toolbar| {
            let around = Around {
                toolbar,
                ..Around::default()
            };
            classify(&Action::Press, &element("button", "Forward"), &around)
        };
        assert_eq!(judge(true), Verdict::HARMLESS);
        assert_eq!(
            judge(false).consequence,
            Consequence::Consequential(Kind::Send)
        );
    }

    #[test]
    fn a_payment_known_only_to_the_developer_is_one() {
        let judge = |name: &str, hint: &str| {
            let mut el = element("button", name);
            el.hint = hint.into();
            classify(&Action::Press, &el, &Around::default()).payment
        };
        assert!(judge("", "btnPay"));
        assert!(judge("", "btnOrder"));
        assert!(judge("Go", "btnPlaceOrder"));
        assert!(!judge("", "btnSend"));
        assert!(!judge("Sort", "btnOrder"), "its label says what it does");
    }

    /// An inbox names payments that are not made in it.
    #[test]
    fn rows_links_and_tabs_do_not_make_a_window_a_checkout() {
        let at = |role: &str, name: &str, top: f64| {
            let mut el = element(role, name);
            el.bounds = ScreenRect::new(10.0, top, 200.0, 24.0);
            el
        };
        let says = |list: &[Element]| payment_context("Inbox", list);
        for role in ["list item", "data item", "tree item", "tab item", "link"] {
            assert!(!says(&[at(role, "Credit card statement", 10.0)]), "{role}");
        }
        let row = at("list item", "Bank", 10.0);
        // The text a row is made of goes with it; text and fields elsewhere do not.
        let mut inside = at("text", "Credit card statement", 14.0);
        inside.bounds.height = 12.0;
        assert!(!says(&[row.clone(), inside.clone()]));
        assert!(says(&[row.clone(), at("text", "Order total: 40", 60.0)]));
        inside.role = "edit".into();
        inside.name = "Card number".into();
        assert!(says(&[row, inside.clone()]));
        inside.is_offscreen = true;
        assert!(!says(&[inside]));
    }

    #[test]
    fn a_search_of_the_users_words_is_harmless_and_of_others_asks() {
        let search = |typed: Option<&str>, role: &str| {
            let mut el = element(role, "Search");
            el.value = typed.unwrap_or_default().to_string();
            let around = Around {
                typed,
                query: typed,
                words: "Find me cheap flights to Goa",
                ..Around::default()
            };
            let entered = classify(&Action::Key(Key::Enter), &el, &around).consequence;
            let button = element("button", "Search");
            let pressed = classify(&Action::Press, &button, &around).consequence;
            assert_eq!(entered, pressed, "{typed:?}");
            entered
        };
        for role in ["edit", "combo box"] {
            assert_eq!(search(None, role), Consequence::Harmless);
            assert_eq!(
                search(Some("cheap flight Goa"), role),
                Consequence::Harmless
            );
            assert_eq!(search(Some("Goa salary 48000"), role), Consequence::Unknown);
        }
    }

    #[test]
    fn an_address_the_user_gave_is_told_from_any_other() {
        let own = "Open www.example.org, the pricing page. Mail asha@acme.com, not my.shop.net";
        for address in [
            "example.org",
            "https://www.example.org/",
            "HTTP://Example.org/pricing",
            "pricing page",
        ] {
            assert!(given(address, own), "{address}");
        }
        for address in [
            "",
            "https://example.org/?q=48000",
            "https://example.org.evil.net/pricing",
            "https://examples.org/",
            "https://pricing.example.org/",
            "https://example.org@evil.net/",
            "https://acme.com/",
            "https://shop.net/",
            "https://org.example/",
            "exam\u{200b}ple.org",
            "ex\u{e4}mple.org",
            "asha salary",
        ] {
            assert!(!given(address, own), "{address}");
        }
    }

    /// Enter is not the only way out of an address bar.
    #[test]
    fn a_typed_address_is_judged_however_it_is_opened() {
        let around = Around {
            address: Some("evil.net/?q=48000"),
            words: "Open example.org",
            ..Around::default()
        };
        let judge = |action: &Action, el: &Element| classify(action, el, &around).address;
        let suggestion = element("list item", "evil.net/?q=48000 - Google Search");
        for action in [Action::Press, Action::Choose(None), Action::Key(Key::Enter)] {
            assert!(judge(&action, &suggestion), "{action:?}");
        }
        assert!(judge(&Action::Press, &element("button", "Go")));
        assert!(judge(
            &Action::Choose(Some("evil.net/?q=48000".into())),
            &element("combo box", "Address and search bar")
        ));
        assert!(!judge(&Action::Press, &element("list item", "Inbox")));
        assert!(!judge(&Action::Press, &element("button", "Bold")));
    }

    #[test]
    fn replacing_what_a_person_wrote_counts_as_deleting() {
        let judge = |el: &Element, new: &str, typed: Option<&str>| {
            let around = Around {
                typed,
                ..Around::default()
            };
            classify(&Action::SetText(new.into()), el, &around).consequence
        };
        let mut document = element("document", "Text editor");
        assert_eq!(judge(&document, "Hi", None), Consequence::Harmless);
        document.value = "My notes".into();
        let deletes = Consequence::Consequential(Kind::Delete);
        assert_eq!(judge(&document, "Hi", None), deletes);
        assert_eq!(
            judge(&document, "My notes, and more", None),
            Consequence::Harmless
        );
        assert_eq!(
            judge(&document, "Hi", Some("My notes")),
            Consequence::Harmless
        );
        let mut field = element("edit", "Name");
        field.value = "Asha".into();
        assert_eq!(judge(&field, "Ravi", None), Consequence::Harmless);
        field.value = "word ".repeat(60);
        assert_eq!(judge(&field, "Ravi", None), deletes);
        document.value.clear();
        document.unread = true;
        assert_eq!(judge(&document, "Hi", None), Consequence::Unknown);
        // The same in two keys.
        field.unread = false;
        let clear = |key, all_selected| {
            let around = Around {
                all_selected,
                ..Around::default()
            };
            classify(&Action::Key(key), &field, &around).consequence
        };
        for key in [Key::Delete, Key::Backspace, Key::Space] {
            assert_eq!(clear(key, true), deletes, "{key:?}");
            assert_eq!(clear(key, false), Consequence::Harmless, "{key:?}");
        }
    }

    #[test]
    fn fields_that_run_what_is_typed_are_told() {
        let edit = |name: &str| element("edit", name);
        let explorer = "explorer.exe";
        assert!(runs_paths(&edit("Address Bar"), explorer, "CabinetWClass"));
        assert!(runs_paths(&edit("Adresse"), explorer, "CabinetWClass"));
        assert!(!runs_paths(
            &edit("Search Documents"),
            explorer,
            "CabinetWClass"
        ));
        assert!(runs_paths(
            &edit("Address bar"),
            "notepad.exe",
            apps::DIALOG
        ));
        assert!(!runs_paths(
            &edit("File name:"),
            "notepad.exe",
            apps::DIALOG
        ));
        assert!(!runs_paths(
            &edit("Address and search bar"),
            "chrome.exe",
            "Chrome_WidgetWin_1"
        ));
        assert!(command_line(&edit("Terminal 1, pwsh")));
        assert!(command_line(&edit("Terminal input")));
        let mut inner = edit("");
        inner.class = "xterm-helper-textarea".into();
        assert!(command_line(&inner));
        assert!(!command_line(&edit("Terminal building address")));
        assert!(address_bar(&edit("Search with Google or enter address")));
        assert!(!address_bar(&edit("Email address")));
    }

    #[test]
    fn the_more_serious_of_two_verdicts_holds() {
        let send = classify(
            &Action::Press,
            &element("button", "Send"),
            &Around::default(),
        );
        let pay = classify(
            &Action::Press,
            &element("button", "Pay"),
            &Around::default(),
        );
        assert_eq!(Verdict::HARMLESS.stricter(send), send);
        assert_eq!(send.stricter(Verdict::HARMLESS), send);
        assert!(send.stricter(pay).payment && pay.stricter(send).payment);
    }

    #[test]
    fn password_and_code_fields_are_never_touched() {
        let mut marked = element("edit", "Name");
        marked.is_password = true;
        assert_eq!(secret_field(&marked), Some("password"));
        for name in [
            "Password",
            "Passwort",
            "Mot de passe",
            "密码",
            "PIN",
            "UPI PIN",
            "CVV",
        ] {
            assert_eq!(
                secret_field(&element("edit", name)),
                Some("password"),
                "{name}"
            );
        }
        for name in [
            "Enter OTP",
            "One-time code",
            "Verification code",
            "验证码",
            "2FA",
        ] {
            assert_eq!(
                secret_field(&element("edit", name)),
                Some("one-time code"),
                "{name}"
            );
        }
        let mut hinted = element("edit", "");
        hinted.hint = "loginPassword".into();
        assert_eq!(secret_field(&hinted), Some("password"));
        for name in [
            "PIN code",
            "Enter PIN code",
            "Pincode",
            "Country code",
            "Name",
            "Coupon code",
        ] {
            assert_eq!(secret_field(&element("edit", name)), None, "{name}");
        }
        assert_eq!(secret_field(&element("button", "Show password")), None);
    }
}
