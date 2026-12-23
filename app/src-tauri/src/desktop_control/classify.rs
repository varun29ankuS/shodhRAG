//! Which actions send, buy, delete or submit something, and which fields are
//! never touched. Pure: decided from an element's role, name and developer's
//! name and from the window's text, never from what the model says.
//!
//! What it cannot tell is [`Consequence::Unknown`], which asks in Ask and in
//! Always allow. Known misses, each of which acts without asking:
//!
//! - A control whose label lies: a send button named "Search" or "Cancel".
//! - A link, tab or list row that acts at once under a label in a language, or
//!   a word, that is not listed here. A button like that is unknown and asks.
//! - A long list row (over [`ROW_LABEL_WORDS`] words) that has the word late.
//! - A letter swapped for a look-alike of another alphabet, in a link or row.
//! - A one-time-code or password field with neither the system's password mark
//!   nor a name that says so (six unnamed one-digit boxes).
//! - In Auto, a final payment in a window that says nothing of payment.

use super::{Action, Element, Key};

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
}

impl Verdict {
    const HARMLESS: Verdict = Verdict {
        consequence: Consequence::Harmless,
        payment: false,
    };
}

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
    "transfer",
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

/// Buying words that may also mean something that costs nothing.
const NOT_FINAL: &[&str] = &[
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
    "open",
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
    "copy",
    "cut",
    "paste",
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
    if has_any(words, BUY) || has_any(words, PAYS) || contains_any(words, BUY_ANYWHERE) {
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

fn pays(words: &[String]) -> bool {
    has_any(words, PAYS)
        || contains_any(words, BUY_ANYWHERE)
        || BUY
            .iter()
            .any(|phrase| !NOT_FINAL.contains(phrase) && has(words, phrase))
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
    if SAFE.contains(&words.join(" ").as_str()) {
        return Consequence::Harmless;
    }
    if words.len() <= 3 && has_any(&words, AGREES) {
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
fn searches(el: &Element) -> bool {
    let words = words(&el.name);
    has_any(
        &words,
        &[
            "search",
            "find",
            "filter",
            "address bar",
            "address and search bar",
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

/// What `action` on `el` does, in a window whose text speaks of payment or not
/// ([`payment_context`]).
pub fn classify(action: &Action, el: &Element, payment_window: bool) -> Verdict {
    let consequence = match action {
        // Text in a field is not sent by typing it.
        Action::SetText(_) | Action::Scroll(_) => return Verdict::HARMLESS,
        // A closed menu, list or split only opens.
        Action::Press if el.can.expand && !el.can.invoke && !is_row(&el.role) => {
            return Verdict::HARMLESS
        }
        Action::Press => press(&el.role, &el.name, &el.hint),
        Action::Choose(option) => match option {
            Some(option) => match press("list item", option, "") {
                Consequence::Harmless => press("combo box", &el.name, ""),
                other => other,
            },
            None => press(&el.role, &el.name, &el.hint),
        },
        Action::Key(key) => key_press(*key, el),
    };
    let label = match action {
        Action::Choose(Some(option)) => format!("{} {option}", el.name),
        _ => el.name.clone(),
    };
    let payment = consequence != Consequence::Harmless && (payment_window || pays(&words(&label)));
    Verdict {
        consequence,
        payment,
    }
}

fn key_press(key: Key, el: &Element) -> Consequence {
    let field = matches!(
        el.role.as_str(),
        "edit" | "document" | "spinner" | "combo box"
    );
    match key {
        Key::Enter if el.role == "edit" && searches(el) => Consequence::Harmless,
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
        Key::Save => Consequence::Unknown,
        _ => Consequence::Harmless,
    }
}

/// Whether the window asks for a payment: a card field, or a short line or a
/// title that says so.
pub fn payment_context(title: &str, elements: &[Element]) -> bool {
    let names = elements.iter().map(|el| el.name.as_str());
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
            native: None,
        }
    }

    fn pressed(role: &str, name: &str) -> Consequence {
        classify(&Action::Press, &element(role, name), false).consequence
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
            classify(&Action::Press, &icon, false).consequence,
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
            assert_eq!(classify(&action, &el, true), Verdict::HARMLESS);
        }
        let mut menu = element("menu item", "Arrange");
        menu.can = Patterns {
            expand: true,
            ..Patterns::default()
        };
        assert_eq!(classify(&Action::Press, &menu, false), Verdict::HARMLESS);
    }

    #[test]
    fn known_misses_stay_written_down() {
        // A lying label, and an unlisted word on a link: see the module's list.
        assert_eq!(pressed("button", "Search"), Consequence::Harmless);
        assert_eq!(pressed("link", "Whakakorea"), Consequence::Harmless);
        assert_eq!(
            pressed("list item", "All of your saved photos will now be erased"),
            Consequence::Harmless
        );
    }

    #[test]
    fn keys_are_judged_by_where_they_land() {
        let at = |key, role: &str, name: &str| {
            classify(&Action::Key(key), &element(role, name), false).consequence
        };
        assert_eq!(at(Key::Enter, "edit", "Search"), Consequence::Harmless);
        assert_eq!(
            at(Key::Enter, "edit", "Address and search bar"),
            Consequence::Harmless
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
        let pays = |label: &str, window| {
            classify(&Action::Press, &element("button", label), window).payment
        };
        for label in [
            "Pay ₹4,200",
            "Buy now",
            "Place your order",
            "支付",
            "Donate",
            "Transfer funds",
        ] {
            assert!(pays(label, false), "{label}");
        }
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
            false,
        );
        assert_eq!(chosen.consequence, Consequence::Consequential(Kind::Delete));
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
