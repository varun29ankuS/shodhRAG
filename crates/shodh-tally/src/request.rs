//! Every question Shodh can put to Tally.
//!
//! Tally's server also takes imports, which create, alter and delete. Here that cannot be
//! said: [`Request`] is the only thing [`crate::client::Client`] sends, each variant is an
//! export with fixed fields, and [`Request::body`] writes one constant header. What varies
//! is typed dates and the company's name, which exists only as Tally's own list gave it
//! ([`CompanyName`]) and is escaped. Words from a person or a model never go in: names are
//! looked up in the answers.

use chrono::NaiveDate;

use crate::date::compact;

/// A company's name exactly as Tally listed it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompanyName(String);

impl CompanyName {
    /// `None` for a name that could not be sent back unchanged.
    pub(crate) fn from_tally(name: &str) -> Option<Self> {
        let sendable = !name.trim().is_empty()
            && name.chars().count() <= 300
            && !name.contains(|c: char| c.is_control() || c == '\u{FFFD}');
        sendable.then(|| Self(name.to_string()))
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The first and last day of a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Period {
    /// First day.
    pub from: NaiveDate,
    /// Last day.
    pub to: NaiveDate,
}

/// One request to Tally: an export, always.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Request {
    /// Whether Tally's server is there (`GET /status`).
    Status,
    /// The open companies, and how Tally is licensed.
    Companies,
    /// The account groups.
    Groups(CompanyName),
    /// The voucher types.
    VoucherTypes(CompanyName),
    /// The ledgers with their movement in a period and their balance at its end.
    Ledgers(CompanyName, Period),
    /// The vouchers dated in a period.
    Vouchers(CompanyName, Period),
    /// Tally's Bills Receivable.
    BillsReceivable(CompanyName, Period),
    /// Tally's Bills Payable.
    BillsPayable(CompanyName, Period),
    /// Tally's Profit and Loss.
    ProfitAndLoss(CompanyName, Period),
    /// Tally's Balance Sheet.
    BalanceSheet(CompanyName, Period),
    /// The stock items with their quantity and value at the period's end.
    StockItems(CompanyName, Period),
}

/// A collection of Tally's and the fields asked of it.
struct Collection {
    name: &'static str,
    of: &'static str,
    fetch: &'static str,
    more: &'static str,
}

const COMPANIES: Collection = Collection {
    name: "ShodhCompanies",
    of: "Company",
    fetch: "NAME,GUID,STARTINGFROM,BOOKSFROM,LASTVOUCHERDATE,CURRENCYNAME,ALTVCHID,ALTMSTID",
    more: "<COMPUTE>EduMode : $$LicenseInfo:IsEducationalMode</COMPUTE>",
};
const GROUPS: Collection = Collection {
    name: "ShodhGroups",
    of: "Group",
    fetch: "NAME,PARENT,ISREVENUE",
    more: "",
};
const VOUCHER_TYPES: Collection = Collection {
    name: "ShodhVoucherTypes",
    of: "VoucherType",
    fetch: "NAME,PARENT",
    more: "",
};
const LEDGERS: Collection = Collection {
    name: "ShodhLedgers",
    of: "Ledger",
    fetch: "NAME,PARENT,ISBILLWISEON,PARTYGSTIN,CURRENCYNAME,CLOSINGBALANCE,TBALOPENING,DEBITTOTALS,CREDITTOTALS,TBALCLOSING",
    more: "",
};
const VOUCHERS: Collection = Collection {
    name: "ShodhVouchers",
    of: "Voucher",
    fetch: "DATE,VOUCHERTYPENAME,VOUCHERNUMBER,REFERENCE,PARTYLEDGERNAME,PARTYGSTIN,NARRATION,ISCANCELLED,ISOPTIONAL,ISPOSTDATED,ALLLEDGERENTRIES.LEDGERNAME,ALLLEDGERENTRIES.AMOUNT",
    more: "<FILTERS>ShodhPeriod</FILTERS>",
};
const STOCK_ITEMS: Collection = Collection {
    name: "ShodhStockItems",
    of: "StockItem",
    fetch: "NAME,PARENT,BASEUNITS,CLOSINGBALANCE,CLOSINGVALUE",
    more: "",
};

/// What an answer's rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `ENVELOPE/BODY/DATA/COLLECTION/<row>`, after a header with a status.
    Collection,
    /// A report's lines, directly in `ENVELOPE`, without a header.
    Report,
}

impl Request {
    /// How the answer to it is laid out.
    pub fn shape(&self) -> Shape {
        match self {
            Self::BillsReceivable(..)
            | Self::BillsPayable(..)
            | Self::ProfitAndLoss(..)
            | Self::BalanceSheet(..) => Shape::Report,
            _ => Shape::Collection,
        }
    }

    /// The XML to post; `None` for [`Request::Status`], which has none.
    pub fn body(&self) -> Option<String> {
        Some(match self {
            Self::Status => return None,
            Self::Companies => collection(&COMPANIES, None, None, ""),
            Self::Groups(company) => collection(&GROUPS, Some(company), None, ""),
            Self::VoucherTypes(company) => collection(&VOUCHER_TYPES, Some(company), None, ""),
            Self::Ledgers(company, period) => collection(&LEDGERS, Some(company), Some(period), ""),
            Self::StockItems(company, period) => {
                collection(&STOCK_ITEMS, Some(company), Some(period), "")
            }
            Self::Vouchers(company, period) => {
                // Literal dates: the period's own variables return nothing, without an
                // error, when Tally does not take one of them.
                let formula = format!(
                    "<SYSTEM TYPE=\"Formulae\" NAME=\"ShodhPeriod\">$Date &gt;= $$Date:\"{}\" AND $Date &lt;= $$Date:\"{}\"</SYSTEM>",
                    compact(period.from),
                    compact(period.to)
                );
                collection(&VOUCHERS, Some(company), Some(period), &formula)
            }
            Self::BillsReceivable(company, period) => report("Bills Receivable", company, period),
            Self::BillsPayable(company, period) => report("Bills Payable", company, period),
            Self::ProfitAndLoss(company, period) => report("Profit and Loss", company, period),
            Self::BalanceSheet(company, period) => report("Balance Sheet", company, period),
        })
    }
}

fn report(id: &'static str, company: &CompanyName, period: &Period) -> String {
    export("Data", id, Some(company), Some(period), "")
}

fn collection(
    asked: &Collection,
    company: Option<&CompanyName>,
    period: Option<&Period>,
    formula: &str,
) -> String {
    let tdl = format!(
        "<TDL><TDLMESSAGE>{formula}<COLLECTION NAME=\"{}\" ISMODIFY=\"No\"><TYPE>{}</TYPE><FETCH>{}</FETCH>{}</COLLECTION></TDLMESSAGE></TDL>",
        asked.name, asked.of, asked.fetch, asked.more
    );
    export("Collection", asked.name, company, period, &tdl)
}

/// The one envelope there is.
fn export(
    kind: &'static str,
    id: &'static str,
    company: Option<&CompanyName>,
    period: Option<&Period>,
    tdl: &str,
) -> String {
    let company = company.map_or(String::new(), |c| {
        format!(
            "<SVCURRENTCOMPANY>{}</SVCURRENTCOMPANY>",
            escape(c.as_str())
        )
    });
    let period = period.map_or(String::new(), |p| {
        format!(
            "<SVFROMDATE TYPE=\"Date\">{}</SVFROMDATE><SVTODATE TYPE=\"Date\">{}</SVTODATE>",
            compact(p.from),
            compact(p.to)
        )
    });
    format!(
        "<ENVELOPE><HEADER><VERSION>1</VERSION><TALLYREQUEST>Export</TALLYREQUEST><TYPE>{kind}</TYPE><ID>{id}</ID></HEADER><BODY><DESC><STATICVARIABLES><SVEXPORTFORMAT>$$SysName:XML</SVEXPORTFORMAT>{company}{period}</STATICVARIABLES>{tdl}</DESC></BODY></ENVELOPE>"
    )
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::events::Event;
    use quick_xml::Reader;

    /// Every variant, for each of `names`. A new variant does not compile here until it is
    /// listed.
    fn every(names: &[&str]) -> Vec<Request> {
        let period = Period {
            from: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            to: NaiveDate::from_ymd_opt(2026, 4, 30).unwrap(),
        };
        let mut all = vec![Request::Status, Request::Companies];
        for name in names {
            let c = CompanyName::from_tally(name).unwrap();
            all.extend([
                Request::Groups(c.clone()),
                Request::VoucherTypes(c.clone()),
                Request::Ledgers(c.clone(), period),
                Request::Vouchers(c.clone(), period),
                Request::BillsReceivable(c.clone(), period),
                Request::BillsPayable(c.clone(), period),
                Request::ProfitAndLoss(c.clone(), period),
                Request::BalanceSheet(c.clone(), period),
                Request::StockItems(c, period),
            ]);
        }
        for request in &all {
            match request {
                Request::Status
                | Request::Companies
                | Request::Groups(..)
                | Request::VoucherTypes(..)
                | Request::Ledgers(..)
                | Request::Vouchers(..)
                | Request::BillsReceivable(..)
                | Request::BillsPayable(..)
                | Request::ProfitAndLoss(..)
                | Request::BalanceSheet(..)
                | Request::StockItems(..) => {}
            }
        }
        all
    }

    /// Element names, and the text of each by name, as an XML reader sees them.
    fn seen(body: &str) -> Vec<(String, String)> {
        let mut reader = Reader::from_str(body);
        let mut open: Vec<(String, String)> = Vec::new();
        let mut out = Vec::new();
        loop {
            match reader.read_event().unwrap() {
                Event::Start(e) => open.push((e.name().0.to_string(), String::new())),
                Event::End(_) => out.push(open.pop().unwrap()),
                Event::Text(t) => {
                    if let Some(last) = open.last_mut() {
                        last.1.push_str(&t);
                    }
                }
                Event::GeneralRef(r) => {
                    let text = quick_xml::escape::resolve_predefined_entity(&r).unwrap();
                    open.last_mut().unwrap().1.push_str(text);
                }
                Event::Eof => break,
                other => panic!("{other:?}"),
            }
        }
        assert!(open.is_empty());
        out
    }

    const HOSTILE: [&str; 5] = [
        "Sharma & Sons",
        "</SVCURRENTCOMPANY></STATICVARIABLES></DESC></BODY><HEADER><TALLYREQUEST>Import Data</TALLYREQUEST></HEADER>",
        "\"><IMPORTDATA><REQUESTDESC>",
        "$$SysName:X ]]> &amp; <!DOCTYPE a [<!ENTITY b \"c\">]>",
        "श्री ट्रेडर्स 'दिल्ली'",
    ];

    /// The whole of "read-only": whatever a company is called, each request is one export,
    /// with elements from this list and the three functions that only look something up.
    #[test]
    fn no_request_can_be_anything_but_an_export() {
        const ELEMENTS: [&str; 20] = [
            "ENVELOPE",
            "HEADER",
            "VERSION",
            "TALLYREQUEST",
            "TYPE",
            "ID",
            "BODY",
            "DESC",
            "STATICVARIABLES",
            "SVEXPORTFORMAT",
            "SVCURRENTCOMPANY",
            "SVFROMDATE",
            "SVTODATE",
            "TDL",
            "TDLMESSAGE",
            "COLLECTION",
            "FETCH",
            "COMPUTE",
            "SYSTEM",
            "FILTERS",
        ];
        let requests = every(&HOSTILE);
        assert_eq!(requests.len(), 2 + 9 * HOSTILE.len());
        for request in requests {
            let Some(body) = request.body() else {
                assert_eq!(request, Request::Status);
                continue;
            };
            let seen = seen(&body);
            let texts = |name: &str| -> Vec<&str> {
                seen.iter()
                    .filter(|(n, _)| n == name)
                    .map(|(_, t)| t.as_str())
                    .collect()
            };
            assert_eq!(texts("TALLYREQUEST"), ["Export"], "{body}");
            assert_eq!(texts("HEADER").len(), 1);
            for (name, text) in &seen {
                assert!(ELEMENTS.contains(&name.as_str()), "{name} in {body}");
                if name == "SVCURRENTCOMPANY" {
                    assert!(HOSTILE.contains(&text.as_str()), "{text}");
                    continue;
                }
                for call in text.split("$$").skip(1) {
                    assert!(
                        [
                            "SysName:XML",
                            "Date:\"2026",
                            "LicenseInfo:IsEducationalMode"
                        ]
                        .iter()
                        .any(|known| call.starts_with(known)),
                        "{call}"
                    );
                }
            }
            let lower = body.to_lowercase();
            for word in ["action=", "<voucher", "<ledger"] {
                assert!(!lower.contains(word), "{word} in {body}");
            }
        }
    }

    #[test]
    fn a_company_is_always_named_and_dates_are_literal() {
        let c = CompanyName::from_tally("A & B").unwrap();
        for request in every(&["A & B"]).into_iter().skip(2) {
            let body = request.body().unwrap();
            assert!(body.contains("<SVCURRENTCOMPANY>A &amp; B</SVCURRENTCOMPANY>"));
        }
        let day = |n| NaiveDate::from_ymd_opt(2026, 4, n).unwrap();
        let body = Request::Vouchers(
            c,
            Period {
                from: day(1),
                to: day(30),
            },
        )
        .body()
        .unwrap();
        assert!(
            body.contains("$Date &gt;= $$Date:\"20260401\" AND $Date &lt;= $$Date:\"20260430\"")
        );
        assert!(!body.contains("##"));
    }

    #[test]
    fn a_name_that_cannot_be_sent_back_unchanged_is_not_a_company() {
        for odd in ["", "  ", "A\u{4}B", "A\nB", "A\u{FFFD}"] {
            assert_eq!(CompanyName::from_tally(odd), None);
        }
    }
}
