//! Sums, sides and ageing, from Tally's rows. Pure functions: every figure the assistant
//! gives was added up here, exactly, and what could not be determined is named and not
//! counted as zero.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::amount::{add, Money, Quantity};
use crate::error::TallyError;
use crate::model::{key, Bill, Entry, Group, Ledger, Line, StockItem, Voucher, VoucherType};

fn plus(sum: &mut Decimal, value: Decimal) -> Result<(), TallyError> {
    *sum = add(*sum, value).ok_or(TallyError::BrokenAnswer("an impossible amount"))?;
    Ok(())
}

fn sum(values: impl IntoIterator<Item = Decimal>) -> Result<Decimal, TallyError> {
    let mut total = Decimal::ZERO;
    for value in values {
        plus(&mut total, value)?;
    }
    Ok(total)
}

/// Tally's own groups, which keep their identity when renamed.
pub mod known {
    /// Customers.
    pub const DEBTORS: &str = "Sundry Debtors";
    /// Suppliers.
    pub const CREDITORS: &str = "Sundry Creditors";
    /// Taxes collected and paid, GST among them.
    pub const TAXES: &str = "Duties & Taxes";
    /// The groups whose balance is the year's income and expense.
    pub const REVENUE: [&str; 6] = [
        "Sales Accounts",
        "Purchase Accounts",
        "Direct Incomes",
        "Direct Expenses",
        "Indirect Incomes",
        "Indirect Expenses",
    ];
}

/// The tree of account groups.
pub struct Tree<'a> {
    groups: HashMap<String, &'a Group>,
}

impl<'a> Tree<'a> {
    /// From Tally's groups.
    pub fn new(groups: &'a [Group]) -> Self {
        Self {
            groups: groups.iter().map(|g| (key(&g.name), g)).collect(),
        }
    }

    /// `group` and the ones above it, innermost first. A loop ends it.
    pub fn chain(&self, group: Option<&str>) -> Vec<&'a Group> {
        let mut out: Vec<&Group> = Vec::new();
        let mut next = group.map(key);
        while let Some(found) = next.and_then(|k| self.groups.get(&k).copied()) {
            if out.iter().any(|g| std::ptr::eq(*g, found)) {
                break;
            }
            out.push(found);
            next = found.parent.as_deref().map(key);
        }
        out
    }

    /// Whether `ledger` is somewhere under the group Tally ships as `reserved`.
    pub fn under(&self, ledger: &Ledger, reserved: &str) -> bool {
        self.chain(ledger.parent.as_deref())
            .iter()
            .any(|g| g.reserved.as_deref() == Some(reserved))
    }

    /// Whether `ledger` is income or expense.
    pub fn is_revenue(&self, ledger: &Ledger) -> bool {
        let chain = self.chain(ledger.parent.as_deref());
        chain.iter().any(|g| {
            g.reserved
                .as_deref()
                .is_some_and(|r| known::REVENUE.contains(&r))
        }) || chain.last().is_some_and(|g| g.revenue == Some(true))
    }

    /// The group called `name`, by its name now or the one Tally ships it under.
    pub fn find(&self, name: &str) -> Option<&'a Group> {
        let wanted = key(name);
        self.groups.get(&wanted).copied().or_else(|| {
            self.groups
                .values()
                .copied()
                .find(|g| g.reserved.as_deref().map(key).as_deref() == Some(wanted.as_str()))
        })
    }

    /// The names of groups which contain every word of `text`, in order.
    pub fn matching(&self, text: &str) -> Vec<&'a Group> {
        let mut out: Vec<&Group> = self
            .groups
            .values()
            .copied()
            .filter(|g| has_words(&g.name, text))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

/// Whether `name` holds every word of `text`, whatever the case.
fn has_words(name: &str, text: &str) -> bool {
    let name = key(name);
    let text = key(text);
    !text.is_empty() && text.split(' ').all(|word| name.contains(word))
}

/// The ledger a name means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named<'a> {
    /// This one.
    One(&'a Ledger),
    /// Any of these.
    Several(Vec<&'a Ledger>),
    /// None.
    Nothing,
}

/// Finds a ledger by its name, or by words of it when only one ledger has them.
pub fn ledger_named<'a>(ledgers: &'a [Ledger], text: &str) -> Named<'a> {
    let wanted = key(text);
    if let Some(exact) = ledgers.iter().find(|l| key(&l.name) == wanted) {
        return Named::One(exact);
    }
    let found = ledgers_with(ledgers, text);
    match found.as_slice() {
        [] => Named::Nothing,
        [one] => Named::One(*one),
        _ => Named::Several(found),
    }
}

/// The ledgers whose name has every word of `text`.
pub fn ledgers_with<'a>(ledgers: &'a [Ledger], text: &str) -> Vec<&'a Ledger> {
    ledgers
        .iter()
        .filter(|l| has_words(&l.name, text))
        .collect()
}

/// A ledger's row of the trial balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The ledger.
    pub name: String,
    /// The group it is in.
    pub group: Option<String>,
    /// At the start of the period; `None` is not determined.
    pub opening: Option<Decimal>,
    /// Debits, zero or negative.
    pub debit: Option<Decimal>,
    /// Credits, zero or positive.
    pub credit: Option<Decimal>,
    /// At the end of the period.
    pub closing: Option<Decimal>,
    /// The balance on the last day, as the ledger itself shows it.
    pub balance: Option<Decimal>,
    /// The balance's foreign amount, as Tally writes it.
    pub foreign: Option<String>,
    /// Tally sent the row without any figure.
    pub blank: bool,
    /// Its figures are stated and do not add up, as with a stock ledger whose closing
    /// value was typed in.
    pub uneven: bool,
}

impl Row {
    /// From Tally's ledger. An empty amount is nil only when the row adds up with it.
    pub fn new(ledger: &Ledger) -> Self {
        let cells = [
            &ledger.opening,
            &ledger.debit,
            &ledger.credit,
            &ledger.closing,
        ];
        let stated = cells.map(|c| c.as_ref().and_then(Money::stated));
        let readable = cells
            .iter()
            .all(|c| matches!(c, Some(Money::Stated { .. } | Money::Empty)));
        let [opening, debit, credit, closing] = stated.map(Option::unwrap_or_default);
        let adds_up = readable && add(opening, debit).and_then(|s| add(s, credit)) == Some(closing);
        let blank = readable && stated.iter().all(Option::is_none);
        let [opening, debit, credit, closing] = if adds_up {
            [opening, debit, credit, closing].map(Some)
        } else {
            stated
        };
        let balance = match &ledger.balance {
            Some(Money::Stated { base, .. }) => Some(*base),
            // Empty: nil when the trial balance says so too.
            Some(Money::Empty) if adds_up => closing.filter(Decimal::is_zero),
            _ => None,
        };
        Self {
            name: ledger.name.clone(),
            group: ledger.parent.clone(),
            opening,
            debit,
            credit,
            closing,
            balance,
            foreign: ledger
                .balance
                .as_ref()
                .and_then(Money::foreign)
                .map(str::to_string),
            blank,
            uneven: !adds_up && stated.iter().all(Option::is_some),
        }
    }

    /// What moved in the period.
    pub fn movement(&self) -> Option<Decimal> {
        add(self.debit?, self.credit?)
    }
}

/// A sum, and what is missing from it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Total {
    /// The sum of what is determined.
    pub sum: Decimal,
    /// How many figures it has.
    pub counted: usize,
    /// What could not be determined.
    pub missing: Vec<String>,
}

impl Total {
    fn of<'a>(
        items: impl IntoIterator<Item = (&'a str, Option<Decimal>)>,
    ) -> Result<Self, TallyError> {
        let mut total = Self::default();
        for (name, value) in items {
            match value {
                Some(value) => {
                    plus(&mut total.sum, value)?;
                    total.counted += 1;
                }
                None => total.missing.push(name.to_string()),
            }
        }
        Ok(total)
    }
}

/// Ledgers with their totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Balances {
    /// Each ledger.
    pub rows: Vec<Row>,
    /// Balances on the last day.
    pub balance: Total,
    /// Movement of the period: for income and expense, what was earned or spent in it.
    pub movement: Total,
}

/// Adds up `ledgers`.
pub fn balances<'a>(ledgers: impl IntoIterator<Item = &'a Ledger>) -> Result<Balances, TallyError> {
    let rows: Vec<Row> = ledgers.into_iter().map(Row::new).collect();
    Ok(Balances {
        balance: Total::of(rows.iter().map(|r| (r.name.as_str(), r.balance)))?,
        movement: Total::of(rows.iter().map(|r| (r.name.as_str(), r.movement())))?,
        rows,
    })
}

/// A top group's line of the trial balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupLine {
    /// The group, or the ledger that is in none.
    pub name: String,
    /// The debit balances under it, zero or negative.
    pub debit: Decimal,
    /// The credit balances under it.
    pub credit: Decimal,
    /// How many ledgers.
    pub ledgers: usize,
}

/// The trial balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialBalance {
    /// By top group, in Tally's order of names.
    pub groups: Vec<GroupLine>,
    /// Each ledger.
    pub rows: Vec<Row>,
    /// All debit balances, negative.
    pub debit: Decimal,
    /// All credit balances.
    pub credit: Decimal,
    /// What is missing for the two to be equal: a difference in the opening balances, or
    /// undetermined ledgers.
    pub difference: Decimal,
    /// Ledgers whose closing is not determined.
    pub missing: Vec<String>,
}

/// Adds up the closing balances.
pub fn trial_balance(ledgers: &[Ledger], tree: &Tree<'_>) -> Result<TrialBalance, TallyError> {
    let mut lines: BTreeMap<String, GroupLine> = BTreeMap::new();
    let (mut debit, mut credit) = (Decimal::ZERO, Decimal::ZERO);
    let mut missing = Vec::new();
    let rows: Vec<Row> = ledgers.iter().map(Row::new).collect();
    for (ledger, row) in ledgers.iter().zip(&rows) {
        let top = tree
            .chain(ledger.parent.as_deref())
            .last()
            .map_or(ledger.name.as_str(), |g| g.name.as_str())
            .to_string();
        let line = lines.entry(top.clone()).or_insert(GroupLine {
            name: top,
            debit: Decimal::ZERO,
            credit: Decimal::ZERO,
            ledgers: 0,
        });
        line.ledgers += 1;
        match row.closing {
            Some(value) if value < Decimal::ZERO => {
                plus(&mut line.debit, value)?;
                plus(&mut debit, value)?;
            }
            Some(value) => {
                plus(&mut line.credit, value)?;
                plus(&mut credit, value)?;
            }
            None => missing.push(row.name.clone()),
        }
    }
    Ok(TrialBalance {
        groups: lines.into_values().collect(),
        rows,
        debit,
        credit,
        difference: sum([debit, credit])?,
        missing,
    })
}

/// Who owes whom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Others owe the company.
    Receivable,
    /// The company owes others.
    Payable,
}

impl Side {
    /// Turns Tally's sign so that what is owed on this side is positive.
    fn owed(self, value: Decimal) -> Decimal {
        match self {
            Self::Receivable => -value,
            Self::Payable => value,
        }
    }
}

/// Where a bill's age begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// The bill's date: how long it has been open.
    BillDate,
    /// The due date: how long it is overdue.
    DueDate,
}

/// A bill, with its ages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgedBill {
    /// Its name.
    pub reference: String,
    /// Its date.
    pub date: NaiveDate,
    /// When it is due; `None` when Tally gives no date.
    pub due: Option<NaiveDate>,
    /// What is left of it, positive.
    pub pending: Option<Decimal>,
    /// Days since its date.
    pub age: i64,
    /// Days past its due date; negative before it.
    pub overdue: Option<i64>,
}

impl AgedBill {
    /// Its age on `basis`.
    pub fn days(&self, basis: Basis) -> Option<i64> {
        match basis {
            Basis::BillDate => Some(self.age),
            Basis::DueDate => self.overdue,
        }
    }
}

/// What a party is to the company, by its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Under Sundry Debtors.
    Customer,
    /// Under Sundry Creditors.
    Supplier,
    /// Anywhere else.
    Other,
}

/// A party with something open. Amounts are positive when owed on the side asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Party {
    /// Its ledger.
    pub name: String,
    /// Customer or supplier.
    pub kind: Kind,
    /// Its bills, oldest first; with a filter, only those that pass it.
    pub bills: Vec<AgedBill>,
    /// The sum of those bills.
    pub billed: Decimal,
    /// Its ledger's whole balance.
    pub balance: Option<Decimal>,
    /// What of the balance is in no bill at all: negative is money received (or paid)
    /// that is not set against any bill.
    pub on_account: Option<Decimal>,
    /// Whether its bills are tracked; without that nothing can be aged.
    pub bill_wise: Option<bool>,
}

/// Bills of one range of age.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    /// First day of the range; `None` for bills not due yet.
    pub from: Option<i64>,
    /// Last day; `None` for the open end.
    pub to: Option<i64>,
    /// Their sum.
    pub sum: Decimal,
    /// How many.
    pub bills: usize,
}

/// What is open on one side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outstanding {
    /// Each party with bills (that pass the filter), largest first.
    pub parties: Vec<Party>,
    /// Customers (or suppliers) with a balance on this side and no bill to age.
    pub unaged: Vec<Party>,
    /// The sum of the bills.
    pub billed: Decimal,
    /// The bills by age.
    pub buckets: Vec<Bucket>,
    /// Bills whose age or amount Tally did not give, by party.
    pub unclear: Vec<String>,
    /// Whether a bill's own counter shows that Tally used the date asked for.
    pub date_confirmed: bool,
}

/// What to look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aging {
    /// Receivable or payable.
    pub side: Side,
    /// The day the ages are counted to.
    pub as_of: NaiveDate,
    /// From when.
    pub basis: Basis,
    /// Only bills older than this many days.
    pub older_than: Option<i64>,
}

/// The upper ends of the usual ranges.
const RANGES: [i64; 4] = [30, 60, 90, 180];

/// Puts the bills of one side by party and age. `receivable` and `payable` are Tally's two
/// lists: both are needed to know what of a balance is in no bill.
pub fn outstanding(
    ask: Aging,
    receivable: &[Bill],
    payable: &[Bill],
    ledgers: &[Ledger],
    tree: &Tree<'_>,
) -> Result<Outstanding, TallyError> {
    let mut date_confirmed = false;
    let mut in_bills: HashMap<String, Option<Decimal>> = HashMap::new();
    for bill in receivable.iter().chain(payable) {
        if let (Some(due), Some(days @ 1..)) = (bill.due, bill.overdue) {
            let used = due
                .checked_add_signed(chrono::TimeDelta::try_days(days).unwrap_or_default())
                .ok_or(TallyError::BrokenAnswer("a bill's dates"))?;
            if used != ask.as_of {
                return Err(TallyError::PeriodNotApplied { used });
            }
            date_confirmed = true;
        }
        let total = in_bills
            .entry(key(&bill.party))
            .or_insert(Some(Decimal::ZERO));
        *total = total
            .zip(bill.pending.stated())
            .and_then(|(a, b)| add(a, b));
    }

    let by_name: HashMap<String, &Ledger> = ledgers.iter().map(|l| (key(&l.name), l)).collect();
    let party = |name: &str, bills: Vec<AgedBill>| -> Result<Party, TallyError> {
        let ledger = by_name.get(&key(name)).copied();
        let balance = ledger.and_then(|l| Row::new(l).balance);
        let billed_in_all = in_bills
            .get(&key(name))
            .copied()
            .unwrap_or(Some(Decimal::ZERO));
        let on_account = balance
            .zip(billed_in_all)
            .and_then(|(all, billed)| all.checked_sub(billed));
        Ok(Party {
            name: ledger.map_or_else(|| name.to_string(), |l| l.name.clone()),
            kind: match ledger {
                Some(l) if tree.under(l, known::DEBTORS) => Kind::Customer,
                Some(l) if tree.under(l, known::CREDITORS) => Kind::Supplier,
                _ => Kind::Other,
            },
            billed: sum(bills.iter().filter_map(|b| b.pending))?,
            bills,
            balance: balance.map(|b| ask.side.owed(b)),
            on_account: on_account.map(|b| ask.side.owed(b)),
            bill_wise: ledger.and_then(|l| l.bill_wise),
        })
    };

    let mut buckets: Vec<Bucket> = Vec::new();
    if ask.basis == Basis::DueDate {
        buckets.push(bucket(None, Some(0)));
    }
    let mut from = i64::from(ask.basis == Basis::DueDate);
    for to in RANGES {
        buckets.push(bucket(Some(from), Some(to)));
        from = to + 1;
    }
    buckets.push(bucket(Some(from), None));

    let mut unclear = Vec::new();
    let mut open: BTreeMap<String, (String, Vec<AgedBill>)> = BTreeMap::new();
    let mut billed = Decimal::ZERO;
    let bills = match ask.side {
        Side::Receivable => receivable,
        Side::Payable => payable,
    };
    for bill in bills {
        let days = |from: NaiveDate| (ask.as_of - from).num_days();
        let aged = AgedBill {
            reference: bill.reference.clone(),
            date: bill.date,
            due: bill.due,
            pending: bill.pending.stated().map(|v| ask.side.owed(v)),
            age: days(bill.date),
            overdue: bill.due.map(days),
        };
        let (Some(age), Some(pending)) = (aged.days(ask.basis), aged.pending) else {
            unclear.push(bill.party.clone());
            continue;
        };
        if ask.older_than.is_some_and(|limit| age <= limit) {
            continue;
        }
        plus(&mut billed, pending)?;
        if let Some(bucket) = buckets
            .iter_mut()
            .find(|b| b.from.is_none_or(|from| age >= from) && b.to.is_none_or(|to| age <= to))
        {
            plus(&mut bucket.sum, pending)?;
            bucket.bills += 1;
        }
        open.entry(key(&bill.party))
            .or_insert_with(|| (bill.party.clone(), Vec::new()))
            .1
            .push(aged);
    }

    let mut parties = Vec::with_capacity(open.len());
    for (name, mut bills) in open.into_values() {
        bills.sort_by_key(|b| b.date);
        parties.push(party(&name, bills)?);
    }
    parties.sort_by(|a, b| b.billed.cmp(&a.billed).then_with(|| a.name.cmp(&b.name)));

    let home = match ask.side {
        Side::Receivable => known::DEBTORS,
        Side::Payable => known::CREDITORS,
    };
    let mut unaged = Vec::new();
    for ledger in ledgers {
        if in_bills.contains_key(&key(&ledger.name)) || !tree.under(ledger, home) {
            continue;
        }
        let found = party(&ledger.name, Vec::new())?;
        if found.balance.is_none_or(|b| b > Decimal::ZERO) {
            unaged.push(found);
        }
    }
    unaged.sort_by(|a, b| b.balance.cmp(&a.balance).then_with(|| a.name.cmp(&b.name)));
    unclear.sort();
    unclear.dedup();
    Ok(Outstanding {
        parties,
        unaged,
        billed,
        buckets,
        unclear,
        date_confirmed,
    })
}

fn bucket(from: Option<i64>, to: Option<i64>) -> Bucket {
    Bucket {
        from,
        to,
        sum: Decimal::ZERO,
        bills: 0,
    }
}

/// The eight types of voucher that businesses speak of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Class {
    /// Sales.
    Sales,
    /// Purchase.
    Purchase,
    /// Money in.
    Receipt,
    /// Money out.
    Payment,
    /// Between cash and bank.
    Contra,
    /// Journal.
    Journal,
    /// Credit note.
    CreditNote,
    /// Debit note.
    DebitNote,
    /// Posts to the accounts, and is none of the above (payroll).
    Other,
    /// Posts nothing: orders, delivery and receipt notes, memoranda, stock movements.
    Silent,
}

impl Class {
    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sales => "Sales",
            Self::Purchase => "Purchase",
            Self::Receipt => "Receipt",
            Self::Payment => "Payment",
            Self::Contra => "Contra",
            Self::Journal => "Journal",
            Self::CreditNote => "Credit Note",
            Self::DebitNote => "Debit Note",
            Self::Other => "Other",
            Self::Silent => "Does not post",
        }
    }

    fn of_reserved(name: &str) -> Self {
        const NAMED: [Class; 8] = [
            Class::Sales,
            Class::Purchase,
            Class::Receipt,
            Class::Payment,
            Class::Contra,
            Class::Journal,
            Class::CreditNote,
            Class::DebitNote,
        ];
        const SILENT: [&str; 17] = [
            "Memorandum",
            "Reversing Journal",
            "Sales Order",
            "Purchase Order",
            "Delivery Note",
            "Receipt Note",
            "Rejections In",
            "Rejections Out",
            "Material In",
            "Material Out",
            "Job Work In Order",
            "Job Work Out Order",
            "Physical Stock",
            "Stock Journal",
            "Manufacturing Journal",
            "Attendance",
            "Quotation",
        ];
        NAMED
            .into_iter()
            .find(|c| c.name() == name)
            .unwrap_or(if SILENT.contains(&name) {
                Self::Silent
            } else {
                Self::Other
            })
    }
}

/// The class of each voucher type, by the name Tally ships its oldest ancestor under: a
/// type can be renamed, and a company makes its own.
pub fn classes(types: &[VoucherType]) -> HashMap<String, Class> {
    let by_name: HashMap<String, &VoucherType> = types.iter().map(|t| (key(&t.name), t)).collect();
    types
        .iter()
        .map(|kind| {
            let mut at = kind;
            // Bounded: a type is its own parent at the top.
            for _ in 0..20 {
                if at.reserved.is_some() {
                    break;
                }
                match at.parent.as_deref().and_then(|p| by_name.get(&key(p))) {
                    Some(parent) => at = parent,
                    None => break,
                }
            }
            let class = at
                .reserved
                .as_deref()
                .map_or(Class::Other, Class::of_reserved);
            (key(&kind.name), class)
        })
        .collect()
}

/// What to pick among the vouchers of a period.
#[derive(Debug, Clone, Default)]
pub struct Pick {
    /// Only vouchers with a line on this ledger.
    pub ledger: Option<String>,
    /// Only this class.
    pub class: Option<Class>,
    /// Only this number or reference.
    pub number: Option<String>,
}

/// A voucher picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked<'a> {
    /// The voucher.
    pub voucher: &'a Voucher,
    /// Its class.
    pub class: Class,
    /// The sum of its debit lines, positive; `None` when a line has no clear amount or the
    /// lines do not add up to zero.
    pub value: Option<Decimal>,
    /// The sum of its lines on the ledger asked for, in Tally's sign.
    pub on_ledger: Option<Decimal>,
    /// The sum of its lines on tax ledgers, positive.
    pub tax: Option<Decimal>,
}

/// The sum of one class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassTotal {
    /// The class.
    pub class: Class,
    /// How many vouchers.
    pub vouchers: usize,
    /// Their value, positive; taxes included.
    pub value: Decimal,
    /// Their lines on the ledger asked for, in Tally's sign.
    pub on_ledger: Decimal,
}

/// Vouchers picked and added up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vouchers<'a> {
    /// Those that count, by date.
    pub counted: Vec<Picked<'a>>,
    /// Sums by class.
    pub totals: Vec<ClassTotal>,
    /// Movement on the ledger asked for, in Tally's sign.
    pub on_ledger: Decimal,
    /// Vouchers picked that count nowhere, with why.
    pub left_out: Vec<(&'a Voucher, &'static str)>,
    /// How many counted ones have a value that is not determined.
    pub unclear: usize,
}

/// Picks and adds up. `taxes` are the names (as [`key`]) of the tax ledgers.
pub fn vouchers<'a>(
    all: impl IntoIterator<Item = &'a Voucher>,
    pick: &Pick,
    classes: &HashMap<String, Class>,
    taxes: &std::collections::HashSet<String>,
) -> Result<Vouchers<'a>, TallyError> {
    let ledger = pick.ledger.as_deref().map(key);
    let number = pick.number.as_deref().map(key);
    let mut out = Vouchers {
        counted: Vec::new(),
        totals: Vec::new(),
        on_ledger: Decimal::ZERO,
        left_out: Vec::new(),
        unclear: 0,
    };
    let mut totals: BTreeMap<Class, ClassTotal> = BTreeMap::new();
    for voucher in all {
        let class = classes
            .get(&key(&voucher.kind))
            .copied()
            .unwrap_or(Class::Other);
        if pick.class.is_some_and(|c| c != class) {
            continue;
        }
        if let Some(number) = &number {
            let has = |text: &Option<String>| text.as_deref().map(key).as_ref() == Some(number);
            if !has(&voucher.number) && !has(&voucher.reference) {
                continue;
            }
        }
        let lines: Vec<&Entry> = match &ledger {
            Some(ledger) => {
                let lines: Vec<&Entry> = voucher
                    .entries
                    .iter()
                    .filter(|e| key(&e.ledger) == *ledger)
                    .collect();
                // A cancelled voucher has no lines left, only the party's name.
                let named = voucher.party.as_deref().map(key).as_ref() == Some(ledger);
                if lines.is_empty() && !(named && voucher.entries.is_empty()) {
                    continue;
                }
                lines
            }
            None => Vec::new(),
        };
        let why = if voucher.cancelled {
            Some("cancelled")
        } else if voucher.optional {
            Some("optional")
        } else if class == Class::Silent {
            Some("does not post")
        } else {
            None
        };
        if let Some(why) = why {
            out.left_out.push((voucher, why));
            continue;
        }
        let amounts: Option<Vec<Decimal>> =
            voucher.entries.iter().map(|e| e.amount.stated()).collect();
        let value = match amounts {
            Some(amounts) if !amounts.is_empty() && sum(amounts.iter().copied())?.is_zero() => {
                Some(-sum(amounts.into_iter().filter(|a| a.is_sign_negative()))?)
            }
            _ => None,
        };
        let on_ledger = lines
            .iter()
            .map(|e| e.amount.stated())
            .collect::<Option<Vec<Decimal>>>()
            .filter(|_| ledger.is_some())
            .map(sum)
            .transpose()?;
        let tax: Option<Vec<Decimal>> = voucher
            .entries
            .iter()
            .filter(|e| taxes.contains(&key(&e.ledger)))
            .map(|e| e.amount.stated())
            .collect();
        let tax = tax
            .filter(|t| !t.is_empty())
            .map(sum)
            .transpose()?
            .map(|t| t.abs());
        let total = totals.entry(class).or_insert(ClassTotal {
            class,
            vouchers: 0,
            value: Decimal::ZERO,
            on_ledger: Decimal::ZERO,
        });
        total.vouchers += 1;
        if let Some(value) = value {
            plus(&mut total.value, value)?;
        }
        if let Some(value) = on_ledger {
            plus(&mut total.on_ledger, value)?;
            plus(&mut out.on_ledger, value)?;
        }
        if value.is_none() || (ledger.is_some() && on_ledger.is_none()) {
            out.unclear += 1;
        }
        out.counted.push(Picked {
            voucher,
            class,
            value,
            on_ledger,
            tax,
        });
    }
    out.counted.sort_by_key(|p| p.voucher.date);
    out.totals = totals.into_values().collect();
    Ok(out)
}

/// How a figure compares with the same one worked out another way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// Equal.
    Agrees,
    /// Off by this much.
    Differs(Decimal),
    /// The other way could not be worked out.
    NotPossible,
}

impl Check {
    /// Compares two figures.
    pub fn of(one: Option<Decimal>, other: Option<Decimal>) -> Self {
        match one.zip(other).and_then(|(a, b)| a.checked_sub(b)) {
            None => Self::NotPossible,
            Some(d) if d.is_zero() => Self::Agrees,
            Some(d) => Self::Differs(d),
        }
    }
}

/// The profit and loss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfitAndLoss {
    /// Income less expense: positive is a profit. `None` when Tally gave no figure at all.
    pub net: Option<Decimal>,
    /// Against the income and expense ledgers' movement and the change in stock.
    pub check: Check,
}

/// Adds up Tally's lines and checks them against the ledgers.
pub fn profit_and_loss(
    lines: &[Line],
    ledgers: &[Ledger],
    tree: &Tree<'_>,
) -> Result<ProfitAndLoss, TallyError> {
    if lines.iter().any(|l| l.main == Money::Unclear) {
        return Ok(ProfitAndLoss {
            net: None,
            check: Check::NotPossible,
        });
    }
    let mains: Vec<Decimal> = lines.iter().filter_map(|l| l.main.stated()).collect();
    let net = if mains.is_empty() {
        None
    } else {
        Some(sum(mains)?)
    };
    let moved = balances(ledgers.iter().filter(|l| tree.is_revenue(l)))?.movement;
    // Stock is not in the ledgers: Tally adds what it is worth now and takes off what it
    // was worth. Both are debits, so negative.
    let stock = |name: &str| {
        lines
            .iter()
            .find(|l| l.name == name)
            .map_or(Some(Decimal::ZERO), |l| {
                if l.part == Money::Unclear {
                    return None;
                }
                l.part
                    .stated()
                    .or_else(|| l.main.stated())
                    .or(Some(Decimal::ZERO))
            })
    };
    let other = stock("Opening Stock")
        .zip(stock("Less: Closing Stock"))
        .and_then(|(opening, closing)| opening.checked_sub(closing))
        .and_then(|change| add(change, moved.sum))
        .filter(|_| moved.missing.is_empty() && moved.counted > 0);
    Ok(ProfitAndLoss {
        net,
        check: Check::of(net, other),
    })
}

/// The balance sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceSheet {
    /// What the company owns: the lines with a debit, positive.
    pub assets: Decimal,
    /// What it owes, its capital and its profit.
    pub liabilities: Decimal,
    /// How much more the liabilities are: a difference in the opening balances.
    pub difference: Decimal,
    /// Lines whose amount is not clear.
    pub missing: Vec<String>,
    /// Whether Tally gave any figure.
    pub any: bool,
}

/// Adds up the two sides.
pub fn balance_sheet(lines: &[Line]) -> Result<BalanceSheet, TallyError> {
    let mains: Vec<Decimal> = lines.iter().filter_map(|l| l.main.stated()).collect();
    let side = |debit: bool| {
        sum(mains
            .iter()
            .copied()
            .filter(|a| a.is_sign_negative() == debit))
    };
    let (assets, liabilities) = (-side(true)?, side(false)?);
    Ok(BalanceSheet {
        assets,
        liabilities,
        difference: sum([liabilities, -assets])?,
        missing: lines
            .iter()
            .filter(|l| l.main == Money::Unclear)
            .map(|l| l.name.clone())
            .collect(),
        any: !mains.is_empty(),
    })
}

/// A stock item for people: the value positive for stock held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stock {
    /// Its name.
    pub name: String,
    /// Its group.
    pub group: Option<String>,
    /// What is left.
    pub quantity: Option<Quantity>,
    /// What it is worth.
    pub value: Option<Decimal>,
}

/// Stock items with their total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockList {
    /// The items picked, the fewest left first.
    pub items: Vec<Stock>,
    /// The value of the items picked.
    pub value: Total,
    /// Items whose quantity could not be compared, by name.
    pub unclear: Vec<String>,
}

/// Picks items by words of their name or group, and with `at_most`, only those with that
/// many left or fewer.
pub fn stock(
    items: &[StockItem],
    words: Option<&str>,
    at_most: Option<Decimal>,
) -> Result<StockList, TallyError> {
    let mut picked = Vec::new();
    let mut unclear = Vec::new();
    for item in items {
        let named = words.is_none_or(|w| {
            has_words(&item.name, w) || item.group.as_deref().is_some_and(|g| has_words(g, w))
        });
        if !named {
            continue;
        }
        if let Some(limit) = at_most {
            // An item never stocked comes without a quantity: none is left of it, but that
            // is not said by Tally, so it is named apart.
            match item.quantity.as_ref().and_then(Quantity::number) {
                Some(left) if left <= limit => {}
                Some(_) => continue,
                None => {
                    unclear.push(item.name.clone());
                    continue;
                }
            }
        }
        picked.push(Stock {
            name: item.name.clone(),
            group: item.group.clone(),
            quantity: item.quantity.clone(),
            value: item.value.as_ref().and_then(Money::stated).map(|v| -v),
        });
    }
    picked.sort_by(|a, b| {
        let left = |s: &Stock| s.quantity.as_ref().and_then(Quantity::number);
        left(a).cmp(&left(b)).then_with(|| a.name.cmp(&b.name))
    });
    let value = Total::of(picked.iter().map(|s| (s.name.as_str(), s.value)))?;
    Ok(StockList {
        items: picked,
        value,
        unclear,
    })
}
