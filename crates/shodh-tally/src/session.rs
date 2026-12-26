//! A consistent look at one company, and what is remembered of it for a few minutes.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDate};

use crate::client::{Client, Limits};
use crate::date::{months, year_start, Mode};
use crate::error::TallyError;
use crate::model::{
    self, Bill, Companies, Company, Group, Ledger, Line, StockItem, Voucher, VoucherType,
};
use crate::request::{Period, Request};
use crate::xml;

/// How long an answer is remembered.
const KEPT_FOR: Duration = Duration::from_secs(5 * 60);
/// How many answers are.
const KEPT: usize = 24;
/// How much of Tally's text they may come from, together.
const KEPT_BYTES: usize = 48 * 1024 * 1024;
/// The longest period of vouchers one question reads.
const MAX_MONTHS: usize = 12;

/// Rows of one kind.
#[derive(Clone)]
enum Kept {
    Groups(Arc<Vec<Group>>),
    VoucherTypes(Arc<Vec<VoucherType>>),
    Ledgers(Arc<Vec<Ledger>>),
    Vouchers(Arc<Vec<Voucher>>),
    Bills(Arc<Vec<Bill>>),
    Statement(Arc<Vec<Line>>),
    StockItems(Arc<Vec<StockItem>>),
}

struct Entry {
    company: String,
    counters: (String, String),
    request: Request,
    at: Instant,
    read_at: DateTime<Local>,
    bytes: usize,
    rows: Kept,
}

#[derive(Default)]
struct Cache {
    /// Oldest first.
    entries: VecDeque<Entry>,
}

impl Cache {
    fn find(&mut self, company: &Company, request: &Request) -> Option<(Kept, DateTime<Local>)> {
        self.entries.retain(|e| e.at.elapsed() < KEPT_FOR);
        let counters = company.counters.as_ref()?;
        self.entries
            .iter()
            .find(|e| e.company == company.id && e.counters == *counters && e.request == *request)
            .map(|e| (e.rows.clone(), e.read_at))
    }

    /// Without Tally's counters nothing would say that an entry is out of date, so nothing
    /// is kept.
    fn keep(&mut self, company: &Company, request: Request, bytes: usize, rows: Kept) {
        let Some(counters) = company.counters.clone() else {
            return;
        };
        self.entries
            .retain(|e| e.company != company.id || e.counters == counters);
        if bytes > KEPT_BYTES {
            return;
        }
        self.entries.push_back(Entry {
            company: company.id.clone(),
            counters,
            request,
            at: Instant::now(),
            read_at: Local::now(),
            bytes,
            rows,
        });
        while self.entries.len() > KEPT
            || self.entries.iter().map(|e| e.bytes).sum::<usize>() > KEPT_BYTES
        {
            self.entries.pop_front();
        }
    }
}

/// The Tally on this computer.
#[derive(Clone)]
pub struct Tally {
    client: Client,
    cache: Arc<Mutex<Cache>>,
}

impl Tally {
    /// Tally's server on `port` of this computer. Nothing is sent yet.
    pub fn new(port: u16) -> Result<Self, TallyError> {
        Self::with_limits(port, Limits::default())
    }

    /// With other limits.
    pub fn with_limits(port: u16, limits: Limits) -> Result<Self, TallyError> {
        Ok(Self {
            client: Client::new(port, limits)?,
            cache: Arc::default(),
        })
    }

    /// Forgets every answer.
    pub fn forget(&self) {
        self.remembered().entries.clear();
    }

    fn remembered(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether TallyPrime answers on the port: for setting up, and to name what is wrong.
    pub async fn check(&self) -> Result<(), TallyError> {
        let answer = self.client.send(Request::Status).await?;
        let line = xml::status_line(&answer).ok_or(TallyError::OtherProgram)?;
        let line = line.to_lowercase();
        if line.contains("tallyprime") {
            Ok(())
        } else if line.contains("tally") {
            Err(TallyError::TooOld)
        } else {
            Err(TallyError::OtherProgram)
        }
    }

    /// The companies open in Tally now.
    pub async fn companies(&self) -> Result<Companies, TallyError> {
        let answer = self.client.send(Request::Companies).await?;
        let found = model::companies(&Request::Companies, &answer)?;
        if found.list.is_empty() {
            return Err(TallyError::NoCompany);
        }
        Ok(found)
    }

    /// Runs `read` on the company with this id, and once more when somebody changed the
    /// books meanwhile, so that the figures of one answer belong together.
    pub async fn consistent<T, F, Answer>(
        &self,
        id: &str,
        read: F,
    ) -> Result<(T, Arc<Reading>), TallyError>
    where
        F: Fn(Arc<Reading>) -> Answer,
        Answer: Future<Output = Result<T, TallyError>>,
    {
        let mut open = self.companies().await?;
        for _ in 0..2 {
            let reading = Arc::new(self.reading(&open, id)?);
            let result = read(reading.clone()).await;
            let settled = matches!(&result, Err(e) if e.is_connection())
                || !reading.state().asked
                || reading.company.counters.is_none();
            if settled {
                return result.map(|value| (value, reading));
            }
            open = self.companies().await?;
            let now = open.list.iter().find(|c| c.id == id);
            if now.map(|c| &c.counters) == Some(&reading.company.counters) {
                return result.map(|value| (value, reading));
            }
        }
        Err(TallyError::BooksMoved)
    }

    fn reading(&self, open: &Companies, id: &str) -> Result<Reading, TallyError> {
        let company = open
            .list
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or(TallyError::CompanyClosed)?;
        // Tally picks by name: two open companies of one name cannot be told apart.
        if open.list.iter().filter(|c| c.name == company.name).count() > 1 {
            return Err(TallyError::BadRequest(
                "Two companies of the same name are open in Tally. Close one of them.".into(),
            ));
        }
        Ok(Reading {
            tally: self.clone(),
            company,
            mode: open.mode,
            state: Mutex::new(State {
                asked: false,
                read_at: Local::now(),
            }),
        })
    }
}

struct State {
    /// Whether Tally was asked anything, or all of it was remembered.
    asked: bool,
    /// When the oldest figure was read.
    read_at: DateTime<Local>,
}

/// One company while a question is answered.
pub struct Reading {
    tally: Tally,
    /// The company.
    pub company: Company,
    /// How Tally is licensed.
    pub mode: Mode,
    state: Mutex<State>,
}

impl Reading {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The time of the oldest figure used.
    pub fn read_at(&self) -> DateTime<Local> {
        self.state().read_at
    }

    /// From the start of the financial year `to` is in (or of the books) to `to`.
    pub fn year_to(&self, to: NaiveDate) -> Period {
        let start = year_start(to, self.company.year_begins);
        let from = match self.company.books_from {
            Some(books) if books > start && books <= to => books,
            _ => start,
        };
        Period { from, to }
    }

    /// Refuses a period whose ends Tally would ignore, and one the wrong way round.
    pub fn check_period(&self, period: &Period) -> Result<(), TallyError> {
        if period.from > period.to {
            return Err(TallyError::BadRequest(
                "The period's first day is after its last.".into(),
            ));
        }
        for asked in [period.from, period.to] {
            if !self.mode.takes(asked) {
                return Err(TallyError::DateNotTaken {
                    asked,
                    nearest: self.mode.nearest(asked),
                });
            }
        }
        Ok(())
    }

    async fn ask(
        &self,
        request: Request,
        parse: impl FnOnce(&Request, &str) -> Result<Kept, TallyError>,
    ) -> Result<Kept, TallyError> {
        let known = self.tally.remembered().find(&self.company, &request);
        if let Some((rows, read_at)) = known {
            let mut state = self.state();
            state.read_at = state.read_at.min(read_at);
            return Ok(rows);
        }
        self.state().asked = true;
        let answer = self.tally.client.send(request.clone()).await?;
        let rows = parse(&request, &answer)?;
        self.tally
            .remembered()
            .keep(&self.company, request, answer.len(), rows.clone());
        Ok(rows)
    }

    /// The account groups.
    pub async fn groups(&self) -> Result<Arc<Vec<Group>>, TallyError> {
        let request = Request::Groups(self.company.name.clone());
        let rows = self
            .ask(request, |r, a| {
                Ok(Kept::Groups(Arc::new(model::groups(r, a)?)))
            })
            .await?;
        match rows {
            Kept::Groups(rows) => Ok(rows),
            _ => Err(MIXED),
        }
    }

    /// The voucher types.
    pub async fn voucher_types(&self) -> Result<Arc<Vec<VoucherType>>, TallyError> {
        let request = Request::VoucherTypes(self.company.name.clone());
        let rows = self
            .ask(request, |r, a| {
                Ok(Kept::VoucherTypes(Arc::new(model::voucher_types(r, a)?)))
            })
            .await?;
        match rows {
            Kept::VoucherTypes(rows) => Ok(rows),
            _ => Err(MIXED),
        }
    }

    /// The ledgers, with their movement in `period` and balance at its end.
    pub async fn ledgers(&self, period: Period) -> Result<Arc<Vec<Ledger>>, TallyError> {
        self.check_period(&period)?;
        let request = Request::Ledgers(self.company.name.clone(), period);
        let rows = self
            .ask(request, |r, a| {
                Ok(Kept::Ledgers(Arc::new(model::ledgers(r, a)?)))
            })
            .await?;
        match rows {
            Kept::Ledgers(rows) => Ok(rows),
            _ => Err(MIXED),
        }
    }

    /// The vouchers dated in `period`, asked month by month.
    pub async fn vouchers(&self, period: Period) -> Result<Vec<Arc<Vec<Voucher>>>, TallyError> {
        if period.from > period.to {
            self.check_period(&period)?;
        }
        let parts = months(period.from, period.to);
        if parts.len() > MAX_MONTHS {
            return Err(TallyError::BadRequest(format!(
                "Vouchers can be read for at most {MAX_MONTHS} months at a time."
            )));
        }
        let mut out = Vec::with_capacity(parts.len());
        for (from, to) in parts {
            let part = Period { from, to };
            let request = Request::Vouchers(self.company.name.clone(), part);
            let rows = self
                .ask(request, |r, a| {
                    Ok(Kept::Vouchers(Arc::new(model::vouchers(r, a, &part)?)))
                })
                .await?;
            match rows {
                Kept::Vouchers(rows) => out.push(rows),
                _ => return Err(MIXED),
            }
        }
        Ok(out)
    }

    /// Bills not settled on `period.to`: receivable and payable.
    pub async fn bills(
        &self,
        period: Period,
    ) -> Result<(Arc<Vec<Bill>>, Arc<Vec<Bill>>), TallyError> {
        self.check_period(&period)?;
        let name = &self.company.name;
        let receivable = self
            .some_bills(Request::BillsReceivable(name.clone(), period), period.to)
            .await?;
        let payable = self
            .some_bills(Request::BillsPayable(name.clone(), period), period.to)
            .await?;
        Ok((receivable, payable))
    }

    async fn some_bills(
        &self,
        request: Request,
        as_of: NaiveDate,
    ) -> Result<Arc<Vec<Bill>>, TallyError> {
        let rows = self
            .ask(request, |r, a| {
                Ok(Kept::Bills(Arc::new(model::bills(r, a, as_of)?)))
            })
            .await?;
        match rows {
            Kept::Bills(rows) => Ok(rows),
            _ => Err(MIXED),
        }
    }

    /// Tally's Profit and Loss.
    pub async fn profit_and_loss(&self, period: Period) -> Result<Arc<Vec<Line>>, TallyError> {
        self.statement(
            Request::ProfitAndLoss(self.company.name.clone(), period),
            period,
        )
        .await
    }

    /// Tally's Balance Sheet.
    pub async fn balance_sheet(&self, period: Period) -> Result<Arc<Vec<Line>>, TallyError> {
        self.statement(
            Request::BalanceSheet(self.company.name.clone(), period),
            period,
        )
        .await
    }

    async fn statement(
        &self,
        request: Request,
        period: Period,
    ) -> Result<Arc<Vec<Line>>, TallyError> {
        self.check_period(&period)?;
        let rows = self
            .ask(request, |r, a| {
                Ok(Kept::Statement(Arc::new(model::statement(r, a)?)))
            })
            .await?;
        match rows {
            Kept::Statement(rows) => Ok(rows),
            _ => Err(MIXED),
        }
    }

    /// The stock items on `period.to`.
    pub async fn stock_items(&self, period: Period) -> Result<Arc<Vec<StockItem>>, TallyError> {
        self.check_period(&period)?;
        let request = Request::StockItems(self.company.name.clone(), period);
        let rows = self
            .ask(request, |r, a| {
                Ok(Kept::StockItems(Arc::new(model::stock_items(r, a)?)))
            })
            .await?;
        match rows {
            Kept::StockItems(rows) => Ok(rows),
            _ => Err(MIXED),
        }
    }
}

/// Each request is remembered with its own kind of rows, so this is never seen.
const MIXED: TallyError = TallyError::BrokenAnswer("rows of another kind");
