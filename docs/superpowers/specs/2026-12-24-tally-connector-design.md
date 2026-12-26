# Tally connector (design)

Date: 2026-12-24. Status: built on `feat/tally`. Code: `crates/shodh-tally/` (requests, HTTP, XML, books),
`crates/shodh-rag/src/connectors/tally/` (the assistant's tools), `app/src-tauri/src/connectors/tally.rs` (settings,
commands), `app/src/features/connectors/Tally*` (tile, setup, page).

## 1. What it does

Answers questions about the books open in TallyPrime on this computer: who owes money and for how long, what was bought
from whom, cash and bank, sales by month, stock. It reads. It cannot create, change or delete anything in Tally.
Reminders are drafted as text in the answer; sending waits for the email connector.

Not here: writing to Tally, a Tally on another computer, GST returns, payroll, cost centres, reorder levels.

## 2. Decisions

| Decision | Why |
|---|---|
| A crate of its own, `shodh-tally`, that knows nothing of Shodh. | It holds what faces odd bytes and the arithmetic; it builds and tests alone in a minute. |
| XML over HTTP, not JSON. | Tally documents JSON from release 7.0 only; XML works on every TallyPrime. |
| Read-only by construction: `Request` is a closed enum, the only thing `Client` can send. The envelope says `Export` in one constant; the only free text is the company's name, escaped, and it comes from Tally's own list. | No model text, TDL or import can be expressed. A party, voucher type or search word is never put in a formula: Shodh reads the period and filters in Rust. A test renders every request with hostile names, parses it back and checks this. |
| This computer only: `127.0.0.1` and a port. | See 3. |
| Sums, ageing and signs in Rust with `rust_decimal` (MIT, maintained, exact, checked). `quick-xml` (MIT, already in the lockfile) as a tokenizer: it expands no entities, and a `DOCTYPE` is refused. `reqwest` as elsewhere: no proxy, no redirects, no kept connections. | The model never adds up money. |
| Tools only in a chat of this app's window. Not on a phone, in Slack, Telegram, automations, side threads, Code, Creator or library sharing. A chat that used Tally is left out of `search_conversations` there, a phone can neither open nor continue it nor see its title, and its answers are not given to the memory learner. | The figures must not reach those places by a detour. |
| Works in Local-only mode. | Nothing leaves the computer: Tally is on it, and that mode allows only a model on it. |
| A neutral mark, not Tally's logo. | Tally's terms of use grant no rights in its marks and give no rule for others' use. |

## 3. A Tally on another computer: not in this version

Tally's server is plain HTTP without a password. Across a network anyone can read the books in passing, or answer in
Tally's place with false figures, and "Local-only" would no longer mean what it says. In a multi-user office each
computer normally runs its own TallyPrime (they share the licence and the data), so `127.0.0.1` covers it where Shodh and
Tally run on the same desk. If owners ask for it: a typed private address, off by default, with that said in one line.

## 4. The requests

| Request | Tally object | Source of the shape |
|---|---|---|
| `Status` | `GET /status` | observed by others |
| `Companies` | `Company` collection, licence mode | collection form official; fields observed |
| `Groups`, `VoucherTypes` | collections | official form; `RESERVEDNAME` observed |
| `Ledgers{from,to}` | `Ledger` collection: closing, opening, debit, credit, bill-wise, currency | official form and `CLOSINGBALANCE`; the other fields observed |
| `Vouchers{from,to}`, one month at most | `Voucher` collection, literal date bounds | tags official; the filter observed |
| `BillsReceivable`, `BillsPayable` `{from,to}` | reports by name | names official; row shape observed |
| `ProfitAndLoss`, `BalanceSheet` `{from,to}` | reports by name | names official; row shape observed |
| `StockItems{from,to}` | `StockItem` collection | official form; fields observed |

"Official" is help.tallysolutions.com. "Observed" is what an open-source project recorded from TallyPrime 7.1 and 7.2
(facts only; no code or captures were copied). Nothing here has met a real Tally yet.

The setup's path (Alt+Z, Configure, Client/Server configuration) is from Tally's synchronisation and ODBC help pages; its
XML page says F1, Settings, Advanced Configuration instead.

Requests go out as UTF-16 with a byte-order mark: in ASCII or UTF-8 Tally answers `?` for Indian scripts.

## 5. Not trusting an answer that looks right

- **The period.** Tally in education mode takes only day 1, 2 or 31 as a boundary and silently widens any other. In that
  mode, or when the mode is unknown, other days are refused with the nearest ones that work. Vouchers are checked by date
  in Rust. Bills: Tally's own overdue counter tells which date it used; if it disagrees the answer is refused.
- **Empty is not zero.** An empty amount counts as nil only where the ledger's own row adds up with it (opening + debit +
  credit = closing); otherwise it is "not determined" and named beside the total.
- **Foreign currency.** Tally writes `$100.00 @ ₹ 86/$ = ₹ 8600.00`. The rupee figure after `=` is used and the foreign
  one shown. Without that figure it is not determined.
- **Cross-checks.** Trial balance adds to zero or shows the difference; a profit is compared with the ledgers and stock;
  a party's vouchers with its ledger's movement; bills plus the on-account rest with its balance. A failed check is said.
- **The books move.** Tally's change counters are read before and after; if they moved, the answer is read once more,
  then refused.
- Cancelled and optional vouchers, orders and other types that do not post are left out of sums and counted. Post-dated
  vouchers inside the period count, as in Tally, and are marked.
- **Ageing** is by bill date or by due date, and the answer says which. Money on account is shown apart: it is not set
  against any bill.

## 6. Being a good guest

Tally does one thing at a time and freezes for its user on a large request. One request at a time; vouchers by month;
only needed fields; 90 s and 64 MB a request; no retries. Stopping the answer stops before the next request. Hanging up
does not stop Tally, so the place in the queue is held until it is done, and after a timeout Shodh asks `/status` first.

Cache: in memory only, 5 minutes, at most 24 answers, keyed by company, request and Tally's change counters, so an entry
in Tally makes it stale at once. Emptied on disconnect and exit. Nothing from Tally is written to disk but what the
person's chat keeps.

## 7. States

`not_running` (closed, server off or another port: all three look the same from outside, so one state with a three-line
check), `other_program`, `too_old`, `no_company`, `company_closed` (or waiting for its password: Tally does not say),
`busy`, `broken_answer`, and a note for education mode. Each has one button.

## 8. Privacy

Names and narrations are other people's text: every result is fenced and marks the chat as having seen outside content.
Setup says in one line that with a cloud model the figures go to that model. The audit log keeps the tool, the period and
the kind of question; never a party, a company, a search word or a figure. Tally's own error text is never repeated.
