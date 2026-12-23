//! Tally's rows as types. A field Tally did not send stays unknown; nothing is filled in.

use chrono::NaiveDate;

use crate::amount::{Money, Quantity};
use crate::date::{from_compact, from_report, Mode};
use crate::error::TallyError;
use crate::request::{CompanyName, Period, Request};
use crate::xml::{rows, Node, RESERVED};

/// The most rows of one answer.
const MAX_ROWS: usize = 400_000;
/// The most characters kept of a narration.
const MAX_NARRATION: usize = 300;

/// A name or text for people: without control characters and the ones that turn text
/// around, on one line. The mark on Tally's own names is dropped too.
pub fn clean(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}')
        })
        .collect();
    text.trim().to_string()
}

/// How names are compared: Tally ignores case.
pub fn key(name: &str) -> String {
    clean(name)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A text element; `None` when it is absent, empty or Tally's own `Not Applicable`.
fn text(node: &Node, name: &str) -> Option<String> {
    let value = node.value(name)?;
    if value.starts_with(RESERVED) {
        return None;
    }
    Some(clean(value)).filter(|v| !v.is_empty())
}

fn flag(node: &Node, name: &str) -> Option<bool> {
    match node.value(name)?.to_ascii_lowercase().as_str() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn money(node: &Node, name: &str) -> Option<Money> {
    node.value(name).map(Money::parse)
}

fn date(node: &Node, name: &str) -> Option<NaiveDate> {
    node.value(name).and_then(from_compact)
}

/// A master's name: its attribute, which is there in every release seen, else the element.
fn name(node: &Node) -> Result<String, TallyError> {
    let raw = node
        .attribute("NAME")
        .or_else(|| node.value("NAME"))
        .unwrap_or_default();
    let name = clean(raw);
    if name.is_empty() {
        return Err(TallyError::BrokenAnswer("a row without a name"));
    }
    Ok(name)
}

/// The rows of `answer`, which must all be called `kind`.
fn all<T>(
    request: &Request,
    answer: &str,
    kind: &str,
    mut read: impl FnMut(&Node) -> Result<T, TallyError>,
) -> Result<Vec<T>, TallyError> {
    let mut out = Vec::new();
    rows(answer, request.shape(), |node| {
        if node.name != kind {
            return Err(TallyError::BrokenAnswer("rows of another kind"));
        }
        if out.len() >= MAX_ROWS {
            return Err(TallyError::TooLarge);
        }
        out.push(read(&node)?);
        Ok(())
    })?;
    Ok(out)
}

/// A company open in Tally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Company {
    /// Its name, as Tally wants it back.
    pub name: CompanyName,
    /// What tells it from another of the same name: Tally's GUID, or its name when Tally
    /// sent none.
    pub id: String,
    /// The first day of its books.
    pub books_from: Option<NaiveDate>,
    /// The first day of its first financial year: the day its years begin.
    pub year_begins: Option<NaiveDate>,
    /// The date of its last voucher.
    pub last_voucher: Option<NaiveDate>,
    /// The symbol or name of its currency.
    pub currency: String,
    /// Tally's counters of changed vouchers and masters.
    pub counters: Option<(String, String)>,
}

/// The open companies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Companies {
    /// Each of them.
    pub list: Vec<Company>,
    /// How this Tally is licensed.
    pub mode: Mode,
}

pub(crate) fn companies(request: &Request, answer: &str) -> Result<Companies, TallyError> {
    let mut modes = Vec::new();
    let list = all(request, answer, "COMPANY", |node| {
        modes.push(flag(node, "EDUMODE"));
        let raw = node
            .attribute("NAME")
            .or_else(|| node.value("NAME"))
            .unwrap_or_default();
        Ok(CompanyName::from_tally(raw).map(|name| Company {
            id: text(node, "GUID").unwrap_or_else(|| format!("name:{}", name.as_str())),
            books_from: date(node, "BOOKSFROM"),
            year_begins: date(node, "STARTINGFROM"),
            last_voucher: date(node, "LASTVOUCHERDATE"),
            currency: text(node, "CURRENCYNAME").unwrap_or_default(),
            counters: text(node, "ALTVCHID").zip(text(node, "ALTMSTID")),
            name,
        }))
    })?;
    let mode = match modes.first() {
        Some(Some(first)) if modes.iter().all(|m| *m == Some(*first)) => {
            if *first {
                Mode::Education
            } else {
                Mode::Licensed
            }
        }
        _ => Mode::Unknown,
    };
    Ok(Companies {
        list: list.into_iter().flatten().collect(),
        mode,
    })
}

/// An account group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Its name now.
    pub name: String,
    /// The name Tally ships it under, kept when it is renamed; `None` for the company's own.
    pub reserved: Option<String>,
    /// The group above; `None` at the top.
    pub parent: Option<String>,
    /// Whether it belongs to the profit and loss.
    pub revenue: Option<bool>,
}

fn reserved(node: &Node) -> Option<String> {
    node.attribute("RESERVEDNAME")
        .map(clean)
        .filter(|n| !n.is_empty())
}

pub(crate) fn groups(request: &Request, answer: &str) -> Result<Vec<Group>, TallyError> {
    all(request, answer, "GROUP", |node| {
        Ok(Group {
            name: name(node)?,
            reserved: reserved(node),
            parent: text(node, "PARENT"),
            revenue: flag(node, "ISREVENUE"),
        })
    })
}

/// A voucher type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoucherType {
    /// Its name now.
    pub name: String,
    /// The name Tally ships it under; `None` for the company's own.
    pub reserved: Option<String>,
    /// The type it is made from.
    pub parent: Option<String>,
}

pub(crate) fn voucher_types(
    request: &Request,
    answer: &str,
) -> Result<Vec<VoucherType>, TallyError> {
    all(request, answer, "VOUCHERTYPE", |node| {
        Ok(VoucherType {
            name: name(node)?,
            reserved: reserved(node),
            parent: text(node, "PARENT"),
        })
    })
}

/// A ledger: its movement in the period asked for and its balance at the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    /// Its name.
    pub name: String,
    /// The name Tally ships it under (`Profit & Loss A/c`).
    pub reserved: Option<String>,
    /// Its group; `None` for the one ledger that has none, `Profit & Loss A/c`.
    pub parent: Option<String>,
    /// Whether its bills are tracked one by one.
    pub bill_wise: Option<bool>,
    /// The party's GSTIN.
    pub gstin: Option<String>,
    /// The currency it is kept in, by the name of the currency's master.
    pub currency: Option<String>,
    /// Its balance on the period's last day.
    pub balance: Option<Money>,
    /// Trial balance: at the start of the period.
    pub opening: Option<Money>,
    /// Trial balance: debits of the period.
    pub debit: Option<Money>,
    /// Trial balance: credits of the period.
    pub credit: Option<Money>,
    /// Trial balance: at the end of the period.
    pub closing: Option<Money>,
}

pub(crate) fn ledgers(request: &Request, answer: &str) -> Result<Vec<Ledger>, TallyError> {
    all(request, answer, "LEDGER", |node| {
        Ok(Ledger {
            name: name(node)?,
            reserved: reserved(node),
            parent: text(node, "PARENT"),
            bill_wise: flag(node, "ISBILLWISEON"),
            gstin: text(node, "PARTYGSTIN"),
            currency: text(node, "CURRENCYNAME"),
            balance: money(node, "CLOSINGBALANCE"),
            opening: money(node, "TBALOPENING"),
            debit: money(node, "DEBITTOTALS"),
            credit: money(node, "CREDITTOTALS"),
            closing: money(node, "TBALCLOSING"),
        })
    })
}

/// One line of a voucher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The ledger.
    pub ledger: String,
    /// The amount, negative for a debit.
    pub amount: Money,
}

/// A voucher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Voucher {
    /// Its date.
    pub date: NaiveDate,
    /// The name of its type.
    pub kind: String,
    /// Its number.
    pub number: Option<String>,
    /// The supplier's invoice number, or another reference.
    pub reference: Option<String>,
    /// The party, as the voucher names it.
    pub party: Option<String>,
    /// The party's GSTIN.
    pub gstin: Option<String>,
    /// What was typed as its narration, cut when long.
    pub narration: Option<String>,
    /// Cancelled: it keeps its number and nothing else.
    pub cancelled: bool,
    /// Optional: it posts nothing until it is made regular.
    pub optional: bool,
    /// Post-dated.
    pub post_dated: bool,
    /// Its lines.
    pub entries: Vec<Entry>,
}

pub(crate) fn vouchers(
    request: &Request,
    answer: &str,
    period: &Period,
) -> Result<Vec<Voucher>, TallyError> {
    all(request, answer, "VOUCHER", |node| {
        let date = date(node, "DATE").ok_or(TallyError::BrokenAnswer("a voucher's date"))?;
        // Tally widens a period it does not take, in silence.
        if date < period.from || date > period.to {
            return Err(TallyError::PeriodNotApplied { used: date });
        }
        let mut entries = Vec::new();
        for line in node.all("ALLLEDGERENTRIES.LIST") {
            // A cancelled voucher and a stock journal have a list with nothing in it.
            if let Some(ledger) = text(line, "LEDGERNAME") {
                entries.push(Entry {
                    ledger,
                    amount: money(line, "AMOUNT").unwrap_or(Money::Empty),
                });
            }
        }
        Ok(Voucher {
            date,
            kind: text(node, "VOUCHERTYPENAME")
                .ok_or(TallyError::BrokenAnswer("a voucher's type"))?,
            number: text(node, "VOUCHERNUMBER"),
            reference: text(node, "REFERENCE"),
            party: text(node, "PARTYLEDGERNAME"),
            gstin: text(node, "PARTYGSTIN"),
            narration: text(node, "NARRATION").map(|n| {
                if n.chars().count() > MAX_NARRATION {
                    let mut cut: String = n.chars().take(MAX_NARRATION).collect();
                    cut.push('…');
                    cut
                } else {
                    n
                }
            }),
            cancelled: flag(node, "ISCANCELLED") == Some(true),
            optional: flag(node, "ISOPTIONAL") == Some(true),
            post_dated: flag(node, "ISPOSTDATED") == Some(true),
            entries,
        })
    })
}

/// A bill that is not settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bill {
    /// The party's ledger.
    pub party: String,
    /// The bill's name.
    pub reference: String,
    /// Its date.
    pub date: NaiveDate,
    /// When it is due.
    pub due: Option<NaiveDate>,
    /// What is left of it, negative for a debit (the party owes).
    pub pending: Money,
    /// How many days Tally counts it overdue, from the date Tally used.
    pub overdue: Option<i64>,
}

/// Bills come as a run of siblings: `BILLFIXED`, `BILLCL`, `BILLDUE`, `BILLOVERDUE`.
pub(crate) fn bills(
    request: &Request,
    answer: &str,
    as_of: NaiveDate,
) -> Result<Vec<Bill>, TallyError> {
    const ODD: TallyError = TallyError::BrokenAnswer("a bill's lines");
    let mut out: Vec<Bill> = Vec::new();
    // Which of the three parts after `BILLFIXED` the last bill has.
    let mut parts = [true; 3];
    rows(answer, request.shape(), |node| {
        if node.name == "BILLFIXED" {
            if parts != [true; 3] {
                return Err(ODD);
            }
            if out.len() >= MAX_ROWS {
                return Err(TallyError::TooLarge);
            }
            parts = [false; 3];
            let date = node
                .value("BILLDATE")
                .and_then(|d| from_report(d, as_of))
                .ok_or(TallyError::BrokenAnswer("a bill's date"))?;
            out.push(Bill {
                party: text(&node, "BILLPARTY")
                    .ok_or(TallyError::BrokenAnswer("a bill's party"))?,
                reference: text(&node, "BILLREF").unwrap_or_default(),
                date,
                due: None,
                pending: Money::Empty,
                overdue: None,
            });
            return Ok(());
        }
        let part = match node.name.as_str() {
            "BILLCL" => 0,
            "BILLDUE" => 1,
            "BILLOVERDUE" => 2,
            _ => return Err(ODD),
        };
        let bill = out.last_mut().ok_or(ODD)?;
        if std::mem::replace(&mut parts[part], true) {
            return Err(ODD);
        }
        match part {
            0 => bill.pending = Money::parse(node.text()),
            1 => bill.due = from_report(node.text(), as_of),
            _ => bill.overdue = node.text().parse().ok(),
        }
        Ok(())
    })?;
    if parts != [true; 3] {
        return Err(ODD);
    }
    Ok(out)
}

/// A line of the profit and loss or the balance sheet, as Tally words it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Its name.
    pub name: String,
    /// The amount in the inner column: a part of the line above.
    pub part: Money,
    /// The amount in the outer column.
    pub main: Money,
}

/// Statement lines come in pairs: a name, then its amounts.
pub(crate) fn statement(request: &Request, answer: &str) -> Result<Vec<Line>, TallyError> {
    const ODD: TallyError = TallyError::BrokenAnswer("a statement's lines");
    let (names, amounts, part) = match request {
        Request::BalanceSheet(..) => ("BSNAME", "BSAMT", "BSSUBAMT"),
        _ => ("DSPACCNAME", "PLAMT", "PLSUBAMT"),
    };
    let mut out = Vec::new();
    let mut waiting: Option<String> = None;
    rows(answer, request.shape(), |node| {
        if node.name == names {
            let holder = match names {
                "BSNAME" => node.child("DSPACCNAME").ok_or(ODD)?,
                _ => &node,
            };
            let name = text(holder, "DSPDISPNAME").ok_or(ODD)?;
            if waiting.replace(name).is_some() {
                return Err(ODD);
            }
        } else if node.name == amounts {
            out.push(Line {
                name: waiting.take().ok_or(ODD)?,
                part: money(&node, part).ok_or(ODD)?,
                main: money(&node, "BSMAINAMT").ok_or(ODD)?,
            });
        } else {
            return Err(ODD);
        }
        Ok(())
    })?;
    if waiting.is_some() {
        return Err(ODD);
    }
    Ok(out)
}

/// A stock item at the end of the period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockItem {
    /// Its name.
    pub name: String,
    /// Its stock group; `None` when it has none.
    pub group: Option<String>,
    /// Its unit.
    pub unit: Option<String>,
    /// How many are left.
    pub quantity: Option<Quantity>,
    /// Their value, negative (a debit) for stock held.
    pub value: Option<Money>,
}

pub(crate) fn stock_items(request: &Request, answer: &str) -> Result<Vec<StockItem>, TallyError> {
    all(request, answer, "STOCKITEM", |node| {
        Ok(StockItem {
            name: name(node)?,
            group: text(node, "PARENT"),
            unit: text(node, "BASEUNITS"),
            quantity: node
                .value("CLOSINGBALANCE")
                .map(|q| Quantity::parse(&clean(q))),
            value: money(node, "CLOSINGVALUE"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn asked() -> (CompanyName, Period) {
        (
            CompanyName::from_tally("A").unwrap(),
            Period {
                from: day(2026, 4, 1),
                to: day(2026, 7, 31),
            },
        )
    }

    #[test]
    fn a_bill_without_all_its_lines_is_refused() {
        let (c, p) = asked();
        let request = Request::BillsReceivable(c, p);
        let fixed = "<BILLFIXED><BILLDATE>1-May-26</BILLDATE><BILLREF>7</BILLREF><BILLPARTY>X</BILLPARTY></BILLFIXED>";
        let rest = "<BILLCL>-5.00</BILLCL><BILLDUE>1-May-26</BILLDUE><BILLOVERDUE>91</BILLOVERDUE>";
        let read = |rows: &str| {
            bills(
                &request,
                &format!("<ENVELOPE>{rows}</ENVELOPE>"),
                day(2026, 7, 31),
            )
        };
        let good = read(&format!("{fixed}{rest}{fixed}{rest}")).unwrap();
        assert_eq!(good.len(), 2);
        assert_eq!(good[0].overdue, Some(91));
        for odd in [
            fixed.to_string(),
            rest.to_string(),
            format!("{fixed}<BILLCL>-5.00</BILLCL>{fixed}{rest}"),
            format!("{fixed}<BILLCL>-5.00</BILLCL>{rest}"),
            format!("{fixed}{rest}<OTHER/>"),
        ] {
            assert!(read(&odd).is_err(), "{odd}");
        }
    }

    #[test]
    fn a_statements_names_and_amounts_must_pair() {
        let (c, p) = asked();
        let request = Request::ProfitAndLoss(c, p);
        let name = "<DSPACCNAME><DSPDISPNAME>Sales Accounts</DSPDISPNAME></DSPACCNAME>";
        let amount = "<PLAMT><PLSUBAMT></PLSUBAMT><BSMAINAMT>5.00</BSMAINAMT></PLAMT>";
        let read =
            |rows: String| statement(&request, &format!("<ENVELOPE>{rows}</ENVELOPE>")).is_ok();
        assert!(read(format!("{name}{amount}{name}{amount}")));
        assert!(!read(format!("{name}{name}{amount}{amount}")));
        assert!(!read(format!("{amount}{name}")));
        assert!(!read(format!("{name}{amount}{name}")));
    }

    #[test]
    fn a_voucher_outside_the_period_is_not_an_answer() {
        let (c, p) = asked();
        let request = Request::Vouchers(c, p);
        let answer = |date: &str| {
            format!("<ENVELOPE><HEADER><STATUS>1</STATUS></HEADER><BODY><DATA><COLLECTION><VOUCHER><DATE>{date}</DATE><VOUCHERTYPENAME>Sales</VOUCHERTYPENAME></VOUCHER></COLLECTION></DATA></BODY></ENVELOPE>")
        };
        assert!(vouchers(&request, &answer("20260731"), &p).is_ok());
        assert_eq!(
            vouchers(&request, &answer("20260801"), &p),
            Err(TallyError::PeriodNotApplied {
                used: day(2026, 8, 1)
            })
        );
        assert!(vouchers(&request, &answer(""), &p).is_err());
    }

    #[test]
    fn names_lose_what_could_disguise_them() {
        assert_eq!(clean("A\u{3}\u{202E}B\nC "), "AB C");
        assert_eq!(clean("\u{4} Primary"), "Primary");
        // The joiner Indian scripts need stays.
        assert_eq!(clean("क्\u{200d}ष"), "क्\u{200d}ष");
        assert_eq!(key(" Sharma   TRADERS "), "sharma traders");
    }

    #[test]
    fn an_unknown_licence_is_not_a_licence() {
        let answer = |rows: &str| {
            format!("<ENVELOPE><HEADER><STATUS>1</STATUS></HEADER><BODY><DATA><COLLECTION>{rows}</COLLECTION></DATA></BODY></ENVELOPE>")
        };
        let mode = |rows: &str| companies(&Request::Companies, &answer(rows)).unwrap().mode;
        assert_eq!(
            mode("<COMPANY NAME=\"A\"><EDUMODE>No</EDUMODE></COMPANY>"),
            Mode::Licensed
        );
        assert_eq!(
            mode("<COMPANY NAME=\"A\"><EDUMODE>Yes</EDUMODE></COMPANY>"),
            Mode::Education
        );
        assert_eq!(mode("<COMPANY NAME=\"A\"/>"), Mode::Unknown);
        assert_eq!(
            mode("<COMPANY NAME=\"A\"><EDUMODE>No</EDUMODE></COMPANY><COMPANY NAME=\"B\"/>"),
            Mode::Unknown
        );
    }
}
