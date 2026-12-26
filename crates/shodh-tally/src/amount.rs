//! Amounts as Tally writes them, and as people in India read them.

use rust_decimal::Decimal;

/// The longest amount read; Tally's longest, with a foreign currency and its rate, is
/// under a hundred characters.
const MAX_CHARS: usize = 200;

/// What an amount element says. **Empty is not zero**: Tally leaves an amount empty both
/// for nothing and where it has not worked it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Money {
    /// A figure in the company's own currency, negative for a debit.
    Stated {
        /// The figure.
        base: Decimal,
        /// The foreign amount it came from, as Tally writes it (`-$100.00`).
        foreign: Option<String>,
    },
    /// The element is there without text.
    Empty,
    /// There is text that is not an amount in the company's currency.
    Unclear,
}

impl Money {
    /// Reads an amount: `-1234.50`, or a foreign one with its value in the company's
    /// currency, `-$100.00 @ ₹ 86/$ = -₹ 8600.00`.
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() {
            return Self::Empty;
        }
        if text.chars().count() > MAX_CHARS {
            return Self::Unclear;
        }
        let stated = match text.rsplit_once('=') {
            Some((left, right)) => with_symbol(right).map(|base| (base, Some(foreign_part(left)))),
            None => plain(text).map(|base| (base, None)),
        };
        match stated {
            Some((base, foreign)) => Self::Stated { base, foreign },
            None => Self::Unclear,
        }
    }

    /// The figure, when there is one.
    pub fn stated(&self) -> Option<Decimal> {
        match self {
            Self::Stated { base, .. } => Some(*base),
            _ => None,
        }
    }

    /// The foreign amount behind the figure.
    pub fn foreign(&self) -> Option<&str> {
        match self {
            Self::Stated { foreign, .. } => foreign.as_deref(),
            _ => None,
        }
    }
}

fn foreign_part(left: &str) -> String {
    left.split('@').next().unwrap_or(left).trim().to_string()
}

/// `-1234.50` and nothing else: no grouping, exponent or symbol.
fn plain(text: &str) -> Option<Decimal> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
    let all = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !all(whole) || !all(part) {
        return None;
    }
    Decimal::from_str_exact(text).ok()
}

/// `-₹ 8600.00`: a sign, a currency symbol without digits, a plain amount.
fn with_symbol(text: &str) -> Option<Decimal> {
    let text = text.trim();
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let at = rest.find(|c: char| c.is_ascii_digit() || c == '-')?;
    let (symbol, number) = rest.split_at(at);
    if symbol.chars().count() > 12 || symbol.contains(char::is_numeric) {
        return None;
    }
    let value = plain(number)?;
    match (negative, value.is_sign_negative()) {
        (true, true) => None,
        (true, false) => Some(-value),
        _ => Some(value),
    }
}

/// A quantity with its unit, `-50.000 Kgs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quantity {
    /// One number and its unit.
    Stated {
        /// How many.
        number: Decimal,
        /// Of what.
        unit: String,
    },
    /// The element is empty.
    Empty,
    /// Something else, such as a compound unit (`2 Box 5 Nos`), as written.
    Unclear(String),
}

impl Quantity {
    /// Reads a quantity.
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() {
            return Self::Empty;
        }
        let (number, unit) = text.split_once(' ').unwrap_or((text, ""));
        match plain(number) {
            Some(number) if !unit.contains(|c: char| c.is_ascii_digit()) => Self::Stated {
                number,
                unit: unit.trim().to_string(),
            },
            _ => Self::Unclear(text.chars().take(MAX_CHARS).collect()),
        }
    }

    /// The number, when there is one.
    pub fn number(&self) -> Option<Decimal> {
        match self {
            Self::Stated { number, .. } => Some(*number),
            _ => None,
        }
    }

    /// As people read it.
    pub fn shown(&self) -> String {
        match self {
            Self::Stated { number, unit } => format!("{number} {unit}").trim_end().to_string(),
            Self::Empty => "not given".into(),
            Self::Unclear(text) => text.clone(),
        }
    }
}

/// The currency a company keeps its books in, for writing amounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Currency {
    symbol: String,
    western: bool,
}

impl Currency {
    /// From the symbol or name the company gives it; rupees when it gives none.
    pub fn new(name: &str) -> Self {
        let name = name.trim();
        let bare = name.trim_end_matches('.').to_lowercase();
        if name.is_empty()
            || name.contains('₹')
            || ["rs", "inr", "re", "rupee", "rupees"].contains(&bare.as_str())
        {
            return Self {
                symbol: "₹".into(),
                western: false,
            };
        }
        Self {
            symbol: name.chars().take(6).collect(),
            western: true,
        }
    }

    /// The amount without its sign: `₹12,34,567.00`.
    pub fn amount(&self, value: Decimal) -> String {
        let value = value.abs();
        let places = value.normalize().scale().max(2);
        let text = format!("{value:.*}", places as usize);
        let (whole, part) = text.split_once('.').unwrap_or((text.as_str(), "00"));
        let gap = if self.symbol.chars().all(char::is_alphabetic) {
            " "
        } else {
            ""
        };
        format!(
            "{}{gap}{}.{part}",
            self.symbol,
            grouped(whole, self.western)
        )
    }

    /// With the sign in front, for a figure that is a plain sum.
    pub fn signed(&self, value: Decimal) -> String {
        if value < Decimal::ZERO {
            format!("-{}", self.amount(value))
        } else {
            self.amount(value)
        }
    }

    /// A total: the amount, and from a lakh up also in lakh or crore.
    pub fn total(&self, value: Decimal) -> String {
        let plain = self.signed(value);
        match self.short(value) {
            Some(short) => format!("{plain} ({short})"),
            None => plain,
        }
    }

    fn short(&self, value: Decimal) -> Option<String> {
        if self.western {
            return None;
        }
        let (lakh, crore) = (Decimal::from(100_000), Decimal::from(10_000_000));
        let (unit, name) = if value.abs() >= crore {
            (crore, "crore")
        } else if value.abs() >= lakh {
            (lakh, "lakh")
        } else {
            return None;
        };
        let scaled = value.checked_div(unit)?.round_dp(2).normalize();
        Some(format!("{scaled} {name}"))
    }
}

/// `12,34,567` in India, `1,234,567` elsewhere.
fn grouped(whole: &str, western: bool) -> String {
    let count = whole.len();
    let mut out = String::with_capacity(count + count / 2);
    for (index, digit) in whole.chars().enumerate() {
        let left = count - index;
        let comma = if western {
            left.is_multiple_of(3)
        } else {
            left == 3 || (left > 3 && left % 2 == 1)
        };
        if index > 0 && comma {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A balance for people: the amount and its side. Tally's debit is negative.
pub fn dr_cr(currency: &Currency, value: Decimal) -> String {
    let side = if value.is_zero() {
        ""
    } else if value.is_sign_negative() {
        " Dr"
    } else {
        " Cr"
    };
    format!("{}{side}", currency.amount(value))
}

/// Adds exactly; `None` when it does not fit.
pub(crate) fn add(sum: Decimal, value: Decimal) -> Option<Decimal> {
    sum.checked_add(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Decimal {
        Decimal::from_str_exact(text).unwrap()
    }

    #[test]
    fn plain_amounts_are_exact_and_nothing_else_passes() {
        assert_eq!(Money::parse(" -243900.00 ").stated(), Some(d("-243900.00")));
        assert_eq!(Money::parse("0.00").stated(), Some(Decimal::ZERO));
        assert_eq!(Money::parse("7").stated(), Some(d("7")));
        assert_eq!(Money::parse(""), Money::Empty);
        assert_eq!(Money::parse("  \n"), Money::Empty);
        for odd in [
            "1,234.00",
            "1e5",
            "$100.00",
            "--5",
            "12.",
            ".5",
            "NaN",
            "12 Dr",
            "₹ 5.00",
            "5-",
            "99999999999999999999999999999999999999",
        ] {
            assert_eq!(Money::parse(odd), Money::Unclear, "{odd}");
        }
    }

    #[test]
    fn a_foreign_amount_gives_its_value_in_the_companys_currency() {
        let money = Money::parse("-$100.00 @ ₹ 87/$ = -₹ 8700.00");
        assert_eq!(money.stated(), Some(d("-8700.00")));
        assert_eq!(money.foreign(), Some("-$100.00"));
        let money = Money::parse("$1000100.00 @ I₹ 86/$ = I₹ 86009641.25");
        assert_eq!(money.stated(), Some(d("86009641.25")));
        assert_eq!(
            Money::parse("€5.00 @ = ₹ 450.00").stated(),
            Some(d("450.00"))
        );
        for odd in ["$5 = ", "$5 = -₹ -5", "$5 = five", "$5 = ₹ 5 $"] {
            assert_eq!(Money::parse(odd), Money::Unclear, "{odd}");
        }
    }

    #[test]
    fn rupees_are_grouped_the_indian_way() {
        let inr = Currency::new("₹");
        for (value, text) in [
            ("0", "₹0.00"),
            ("999", "₹999.00"),
            ("1000", "₹1,000.00"),
            ("99999.5", "₹99,999.50"),
            ("100000", "₹1,00,000.00"),
            ("1234567.891", "₹12,34,567.891"),
            ("-123456789", "₹12,34,56,789.00"),
        ] {
            assert_eq!(inr.amount(d(value)), text);
        }
        assert_eq!(inr.total(d("-1250000")), "-₹12,50,000.00 (-12.5 lakh)");
        assert_eq!(inr.total(d("123456789")), "₹12,34,56,789.00 (12.35 crore)");
        assert_eq!(inr.total(d("99999")), "₹99,999.00");
        assert_eq!(Currency::new("Rs."), inr);
        assert_eq!(Currency::new("$").amount(d("1234567")), "$1,234,567.00");
        assert_eq!(Currency::new("USD").total(d("1234567")), "USD 1,234,567.00");
    }

    #[test]
    fn a_debit_is_negative_in_tally() {
        let inr = Currency::new("");
        assert_eq!(dr_cr(&inr, d("-500")), "₹500.00 Dr");
        assert_eq!(dr_cr(&inr, d("500")), "₹500.00 Cr");
        assert_eq!(dr_cr(&inr, Decimal::ZERO), "₹0.00");
    }

    #[test]
    fn quantities_keep_their_unit_and_odd_ones_their_words() {
        assert_eq!(
            Quantity::parse(" -50.000 Kgs"),
            Quantity::Stated {
                number: d("-50.000"),
                unit: "Kgs".into()
            }
        );
        assert_eq!(Quantity::parse("2 Box 5 Nos").number(), None);
        assert_eq!(Quantity::parse("2 Box 5 Nos").shown(), "2 Box 5 Nos");
        assert_eq!(Quantity::parse(""), Quantity::Empty);
    }
}
