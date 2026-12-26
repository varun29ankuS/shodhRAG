//! The figures against answers worked out by hand, over a real local HTTP server.

mod support;

use std::collections::HashSet;

use chrono::NaiveDate;
use shodh_tally::books::{self, Aging, Basis, Check, Class, Kind, Named, Pick, Side, Tree};
use shodh_tally::request::Period;
use shodh_tally::{Decimal, Tally, TallyError};
use support::{FakeTally, Manners, ANAND, COMPANY_ID, OTHER_ID};

fn day(month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, month, day).unwrap()
}

fn rs(rupees: i64) -> Decimal {
    Decimal::from(rupees)
}

async fn tally(manners: Manners) -> (FakeTally, Tally) {
    let server = FakeTally::start(manners).await;
    let tally = Tally::new(server.port).unwrap();
    (server, tally)
}

fn to_july() -> Period {
    Period {
        from: day(4, 1),
        to: day(7, 31),
    }
}

#[tokio::test]
async fn balances_on_a_date_are_those_of_the_books() {
    let (_server, tally) = tally(Manners::default()).await;
    let (rows, reading) = tally
        .consistent(COMPANY_ID, |r| async move { r.ledgers(to_july()).await })
        .await
        .unwrap();
    assert_eq!(reading.year_to(day(7, 31)), to_july());
    let expected = [
        ("Capital", 500_000),
        ("Cash", -44_000),
        ("HDFC Bank", -228_000),
        ("Furniture", -150_000),
        ("Goods Sold", 183_600),
        ("Goods Bought", -200_000),
        ("CGST", -2_700),
        ("SGST", -2_700),
        ("Rent", -15_000),
        ("Electricity", -4_000),
        (ANAND, -73_600),
        ("Bharat Traders", -50_000),
        // Kept in dollars: the rupee figure Tally states.
        ("Globex Inc", -8_600),
        ("Walk-in Customers", -5_000),
        ("Gupta Suppliers", 100_000),
        // Nothing moved it: every amount empty.
        ("Profit & Loss A/c", 0),
    ];
    assert_eq!(rows.len(), expected.len());
    for (name, balance) in expected {
        let Named::One(ledger) = books::ledger_named(&rows, name) else {
            panic!("{name}");
        };
        let row = books::Row::new(ledger);
        assert_eq!(row.balance, Some(rs(balance)), "{name}");
        assert_eq!(row.closing, Some(rs(balance)), "{name}");
    }
    let globex = books::ledgers_with(&rows, "globex")[0];
    assert_eq!(books::Row::new(globex).foreign.as_deref(), Some("-$100.00"));
}

#[tokio::test]
async fn sales_of_a_month_are_the_movement_without_tax() {
    let (_server, tally) = tally(Manners::default()).await;
    for (month, last, sales) in [
        (4, 30, 100_000),
        (5, 31, 50_000),
        (6, 30, 0),
        (7, 31, 33_600),
    ] {
        let period = Period {
            from: day(month, 1),
            to: day(month, last),
        };
        let ((ledgers, groups), _) = tally
            .consistent(COMPANY_ID, |r| async move {
                Ok((r.ledgers(period).await?, r.groups().await?))
            })
            .await
            .unwrap();
        let tree = Tree::new(&groups);
        let found =
            books::balances(ledgers.iter().filter(|l| tree.under(l, "Sales Accounts"))).unwrap();
        assert_eq!(found.movement.sum, rs(sales), "month {month}");
        assert!(found.movement.missing.is_empty());
    }
}

#[tokio::test]
async fn cash_and_bank_and_a_renamed_group() {
    let (_server, tally) = tally(Manners::default()).await;
    let ((ledgers, groups), _) = tally
        .consistent(COMPANY_ID, |r| async move {
            Ok((r.ledgers(to_july()).await?, r.groups().await?))
        })
        .await
        .unwrap();
    let tree = Tree::new(&groups);
    let total = |group: &str| {
        books::balances(ledgers.iter().filter(|l| tree.under(l, group)))
            .unwrap()
            .balance
            .sum
    };
    assert_eq!(total("Cash-in-Hand"), rs(-44_000));
    assert_eq!(total("Bank Accounts"), rs(-228_000));
    // Two levels down, and under a group the company renamed.
    assert_eq!(total("Sundry Debtors"), rs(-137_200));
    assert_eq!(total("Sundry Creditors"), rs(100_000));
    assert_eq!(tree.find("sundry creditors").unwrap().name, "Suppliers");
    assert_eq!(tree.find("SUPPLIERS").unwrap().name, "Suppliers");
    assert!(tree.find("Primary").is_none());
}

#[tokio::test]
async fn the_trial_balance_is_even() {
    let (_server, tally) = tally(Manners::default()).await;
    let ((ledgers, groups), _) = tally
        .consistent(COMPANY_ID, |r| async move {
            Ok((r.ledgers(to_july()).await?, r.groups().await?))
        })
        .await
        .unwrap();
    let tree = Tree::new(&groups);
    let trial = books::trial_balance(&ledgers, &tree).unwrap();
    assert_eq!(trial.debit, rs(-783_600));
    assert_eq!(trial.credit, rs(783_600));
    assert!(trial.difference.is_zero() && trial.missing.is_empty());
    let line = |name: &str| trial.groups.iter().find(|g| g.name == name).unwrap();
    assert_eq!(line("Current Assets").debit, rs(-409_200));
    assert_eq!(line("Current Liabilities").debit, rs(-5_400));
    assert_eq!(line("Current Liabilities").credit, rs(100_000));
    assert_eq!(line("Indirect Expenses").debit, rs(-19_000));

    // One ledger less is a difference, not a smaller trial balance.
    let short: Vec<_> = ledgers
        .iter()
        .filter(|l| l.name != "Rent")
        .cloned()
        .collect();
    let trial = books::trial_balance(&short, &tree).unwrap();
    assert_eq!(trial.difference, rs(15_000));
}

async fn aged(tally: &Tally, ask: Aging) -> Result<books::Outstanding, TallyError> {
    let ((receivable, payable), ledgers, groups) = tally
        .consistent(COMPANY_ID, |r| async move {
            let period = r.year_to(ask.as_of);
            Ok((
                r.bills(period).await?,
                r.ledgers(period).await?,
                r.groups().await?,
            ))
        })
        .await?
        .0;
    books::outstanding(ask, &receivable, &payable, &ledgers, &Tree::new(&groups))
}

const OWED: Aging = Aging {
    side: Side::Receivable,
    as_of: match NaiveDate::from_ymd_opt(2026, 7, 31) {
        Some(day) => day,
        None => panic!(),
    },
    basis: Basis::BillDate,
    older_than: None,
};

fn ranges(found: &books::Outstanding) -> Vec<(Option<i64>, i64, usize)> {
    use shodh_tally::Decimal as D;
    found
        .buckets
        .iter()
        .map(|b| {
            assert_eq!(b.sum, b.sum.trunc());
            let mut rupees = 0;
            while D::from(rupees) < b.sum {
                rupees += 100;
            }
            assert_eq!(D::from(rupees), b.sum);
            (b.to, rupees, b.bills)
        })
        .collect()
}

#[tokio::test]
async fn receivables_are_aged_by_bill_and_by_due_date() {
    let (_server, tally) = tally(Manners::default()).await;
    let found = aged(&tally, OWED).await.unwrap();
    assert!(found.date_confirmed);
    assert_eq!(found.billed, rs(141_200));
    assert_eq!(
        ranges(&found),
        [
            (Some(30), 32_200, 2),
            (Some(60), 0, 0),
            (Some(90), 59_000, 1),
            (Some(180), 50_000, 1),
            (None, 0, 0),
        ]
    );
    let party = |name: &str| found.parties.iter().find(|p| p.name == name).unwrap();
    let anand = party(ANAND);
    assert_eq!((anand.kind, anand.billed), (Kind::Customer, rs(73_600)));
    assert_eq!(anand.on_account, Some(Decimal::ZERO));
    let ages: Vec<_> = anand
        .bills
        .iter()
        .map(|b| (b.reference.as_str(), b.age, b.overdue))
        .collect();
    assert_eq!(ages, [("S/1", 112, Some(82)), ("S/3", 30, Some(0))]);
    // ₹9,000 came in on account: the bills are not all owed.
    let bharat = party("Bharat Traders");
    assert_eq!(bharat.balance, Some(rs(50_000)));
    assert_eq!(bharat.on_account, Some(rs(-9_000)));
    assert_eq!(party("Globex Inc").bills[0].overdue, Some(-27));
    // Without bill-wise details there is a balance and no age.
    let unaged: Vec<_> = found
        .unaged
        .iter()
        .map(|p| (p.name.as_str(), p.balance, p.bill_wise))
        .collect();
    assert_eq!(
        unaged,
        [("Walk-in Customers", Some(rs(5_000)), Some(false))]
    );

    let due = Aging {
        basis: Basis::DueDate,
        ..OWED
    };
    assert_eq!(
        ranges(&aged(&tally, due).await.unwrap()),
        [
            (Some(0), 32_200, 2),
            (Some(30), 0, 0),
            (Some(60), 0, 0),
            (Some(90), 109_000, 2),
            (Some(180), 0, 0),
            (None, 0, 0),
        ]
    );
}

#[tokio::test]
async fn over_sixty_days_means_more_than_sixty() {
    let (_server, tally) = tally(Manners::default()).await;
    let over = |days, basis| Aging {
        older_than: Some(days),
        basis,
        ..OWED
    };
    for (days, basis, billed, parties) in [
        (60, Basis::BillDate, 109_000, 2),
        (90, Basis::BillDate, 50_000, 1),
        (89, Basis::BillDate, 109_000, 2),
        (82, Basis::DueDate, 59_000, 1),
        (112, Basis::BillDate, 0, 0),
    ] {
        let found = aged(&tally, over(days, basis)).await.unwrap();
        assert_eq!(
            (found.billed, found.parties.len()),
            (rs(billed), parties),
            "{days} {basis:?}"
        );
    }
}

#[tokio::test]
async fn payables_are_what_the_company_owes() {
    let (_server, tally) = tally(Manners::default()).await;
    let ask = Aging {
        side: Side::Payable,
        ..OWED
    };
    let found = aged(&tally, ask).await.unwrap();
    assert_eq!(found.parties.len(), 1);
    let gupta = &found.parties[0];
    assert_eq!((gupta.kind, gupta.billed), (Kind::Supplier, rs(100_000)));
    assert_eq!(
        (gupta.bills[0].age, gupta.bills[0].overdue),
        (117, Some(87))
    );
    assert!(found.unaged.is_empty());
}

#[tokio::test]
async fn a_balance_tally_left_empty_is_not_zero() {
    let (_server, tally) = tally(Manners {
        empty_balance: true,
        ..Manners::default()
    })
    .await;
    let found = aged(&tally, OWED).await.unwrap();
    let bharat = found
        .parties
        .iter()
        .find(|p| p.name == "Bharat Traders")
        .unwrap();
    assert_eq!((bharat.balance, bharat.on_account), (None, None));
    let (rows, _) = tally
        .consistent(COMPANY_ID, |r| async move { r.ledgers(to_july()).await })
        .await
        .unwrap();
    let all = books::balances(rows.iter()).unwrap();
    assert_eq!(all.balance.missing, ["Bharat Traders"]);
}

#[tokio::test]
async fn vouchers_are_picked_and_added_in_rust() {
    let (server, tally) = tally(Manners::default()).await;
    let (parts, _) = tally
        .consistent(COMPANY_ID, |r| async move { r.vouchers(to_july()).await })
        .await
        .unwrap();
    // One request a month.
    assert_eq!(parts.len(), 4);
    assert_eq!(server.count("ShodhVouchers\" ISMODIFY"), 4);
    let (types, _) = tally
        .consistent(COMPANY_ID, |r| async move { r.voucher_types().await })
        .await
        .unwrap();
    let classes = books::classes(&types);
    assert_eq!(classes["gst sales"], Class::Sales);
    assert_eq!(classes["field order"], Class::Silent);
    let taxes: HashSet<String> = ["cgst", "sgst"].map(String::from).into();
    let all = || parts.iter().flat_map(|p| p.iter());

    let pick = Pick {
        ledger: Some("Gupta Suppliers".into()),
        class: Some(Class::Purchase),
        number: None,
    };
    let bought = books::vouchers(all(), &pick, &classes, &taxes).unwrap();
    assert_eq!(bought.counted.len(), 1);
    assert_eq!(bought.counted[0].value, Some(rs(236_000)));
    assert_eq!(bought.counted[0].tax, Some(rs(36_000)));
    assert_eq!(bought.on_ledger, rs(236_000));
    assert_eq!(
        bought.counted[0].voucher.reference.as_deref(),
        Some("GS-101")
    );

    // Both directions on the party's ledger, as its balance moved.
    let pick = Pick {
        ledger: Some(ANAND.into()),
        ..Pick::default()
    };
    let anand = books::vouchers(all(), &pick, &classes, &taxes).unwrap();
    assert_eq!(anand.on_ledger, rs(-73_600));
    assert_eq!(anand.counted.len(), 3);
    assert_eq!(anand.left_out.len(), 1);
    assert_eq!(anand.left_out[0].1, "cancelled");

    let sales = Pick {
        class: Some(Class::Sales),
        ..Pick::default()
    };
    let sold = books::vouchers(all(), &sales, &classes, &taxes).unwrap();
    // 1,18,000 + 59,000 + 23,600 + 5,000 + 8,600: with tax, the dollar bill in rupees.
    assert_eq!(sold.totals[0].value, rs(214_200));
    assert_eq!((sold.totals[0].vouchers, sold.unclear), (5, 0));
    let why: Vec<_> = sold.left_out.iter().map(|(_, why)| *why).collect();
    assert_eq!(why, ["cancelled", "optional"]);

    let everything = books::vouchers(all(), &Pick::default(), &classes, &taxes).unwrap();
    assert!(everything
        .left_out
        .iter()
        .any(|(v, why)| v.number.as_deref() == Some("SO/1") && *why == "does not post"));
    let late: Vec<_> = everything
        .counted
        .iter()
        .filter(|p| p.voucher.post_dated)
        .collect();
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].value, Some(rs(4_000)));

    let one = Pick {
        number: Some("gs-101".into()),
        ..Pick::default()
    };
    let one = books::vouchers(all(), &one, &classes, &taxes).unwrap();
    assert_eq!(one.counted.len(), 1);
}

#[tokio::test]
async fn profit_and_the_balance_sheet_agree_with_the_ledgers() {
    let (_server, tally) = tally(Manners::default()).await;
    let ((profit, sheet, ledgers, groups), _) = tally
        .consistent(COMPANY_ID, |r| async move {
            Ok((
                r.profit_and_loss(to_july()).await?,
                r.balance_sheet(to_july()).await?,
                r.ledgers(to_july()).await?,
                r.groups().await?,
            ))
        })
        .await
        .unwrap();
    let tree = Tree::new(&groups);
    let result = books::profit_and_loss(&profit, &ledgers, &tree).unwrap();
    assert_eq!(result.net, Some(rs(22_600)));
    assert_eq!(result.check, Check::Agrees);
    let sheet = books::balance_sheet(&sheet).unwrap();
    assert_eq!(
        (sheet.assets, sheet.liabilities),
        (rs(617_200), rs(617_200))
    );
    assert!(sheet.difference.is_zero() && sheet.any && sheet.missing.is_empty());

    // The same statement against ledgers of another month does not pass.
    let june = Period {
        from: day(4, 1),
        to: day(6, 30),
    };
    let (ledgers, _) = tally
        .consistent(COMPANY_ID, |r| async move { r.ledgers(june).await })
        .await
        .unwrap();
    let result = books::profit_and_loss(&profit, &ledgers, &tree).unwrap();
    assert_eq!(result.check, Check::Differs(rs(14_600)));
}

#[tokio::test]
async fn an_empty_report_is_not_a_profit_of_zero() {
    let (_server, tally) = tally(Manners::default()).await;
    let ((profit, sheet), _) = tally
        .consistent(OTHER_ID, |r| async move {
            Ok((
                r.profit_and_loss(to_july()).await?,
                r.balance_sheet(to_july()).await?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(
        books::profit_and_loss(&profit, &[], &Tree::new(&[]))
            .unwrap()
            .net,
        None
    );
    assert!(!books::balance_sheet(&sheet).unwrap().any);
}

#[tokio::test]
async fn stock_that_runs_low_is_compared_by_number() {
    let (_server, tally) = tally(Manners::default()).await;
    let (items, _) = tally
        .consistent(
            COMPANY_ID,
            |r| async move { r.stock_items(to_july()).await },
        )
        .await
        .unwrap();
    let low = books::stock(&items, None, Some(rs(15))).unwrap();
    let names: Vec<_> = low.items.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Jute Sacks", "Toor Dal"]);
    // A compound unit and an empty quantity are named, not guessed.
    assert_eq!(low.unclear, ["Twine", "Old Stock"]);
    let grains = books::stock(&items, Some("grain"), None).unwrap();
    assert_eq!(grains.value.sum, rs(59_500));
    let all = books::stock(&items, None, None).unwrap();
    assert_eq!(all.value.sum, rs(59_510));
    assert_eq!(all.value.missing, ["Old Stock"]);
}
