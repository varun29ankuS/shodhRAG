//! The festivals of 2027, by state, as governments published them.
//!
//! Every row was read in the documents it names. Other calendars disagree with them and with
//! each other (Holi on 22 or 23 March, Mahanavami on 8 or 9 October), so a date that was only
//! found elsewhere is not here. A state's own list goes before the central one. States with
//! no list of their own among the sources ([`CENTRAL_ONLY`], Kerala and Odisha) follow the
//! central list, but for what is known to differ there, which is left out. A row with the
//! central list alone is a day with one date everywhere, or one of those states' own.
//!
//! The table ends on [`LAST_DAY`]: after it no festival is named, and a test fails 60 days
//! before, so that it is renewed.

use chrono::{Datelike, NaiveDate};

use super::places::State;

/// The year of every row.
const YEAR: i32 = 2027;

/// The last day the table knows about, as month and day of [`YEAR`].
#[cfg(test)]
pub(crate) const LAST_DAY: (i32, u32, u32) = (YEAR, 12, 31);

/// A government's document.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Source {
    /// Whose it is, its number and its date.
    pub order: &'static str,
    pub url: &'static str,
}

/// The central government's holidays, and those its staff may choose from.
const DOPT: Source = Source {
    order: "Department of Personnel and Training, F.No.12/2/2023-JCA, 16 July 2026",
    url: "https://dopt.gov.in/static/uploads/2026/08/2ffd159748162a48c025f7e6ca5807d5.pdf",
};
const MAHARASHTRA: Source = Source {
    order: "Government of Maharashtra, No. Sarvasu-1126/C.R.146/Japuk (29), 21 December 2026",
    url: "https://cdn.s3waas.gov.in/s344c4c17332cace2124a1a836d9fc4b6f/uploads/2026/12/17978479067077.pdf",
};
const TAMIL_NADU: Source = Source {
    order: "Government of Tamil Nadu, G.O.Ms.No.613, Public (Miscellaneous), 6 October 2026",
    url: "https://www.stationeryprinting.tn.gov.in/extraordinary/2026/437_Ex_II_1_2026.pdf",
};
const PUDUCHERRY: Source = Source {
    order: "Government of Puducherry, G.O.Ms.No.109, Home Department, 5 November 2026",
    url: "https://py.gov.in/sites/default/files/homepholiday2027.pdf",
};
/// For the central government's offices in Karnataka; it has no number.
const KARNATAKA: Source = Source {
    order: "Central government offices in Karnataka, list of general holidays, 27 November 2026",
    url: "https://gstkarnataka.gov.in/media/pdf/notifications/public-notices/2026-11-27_LIST_OF_GENERAL_HOLIDAYS_DURING_THE_YEAR_2027_FOR_ADMINISTRATIVE_OFFICES_OF_CENTRAL_GOVERNMENT_LOCATED_AT_KARNATAKA_20261127_115330.pdf",
};
/// For the commission's office, after the High Court's notification No.47/SO/2026.
const ANDHRA_PRADESH: Source = Source {
    order: "Andhra Pradesh Information Commission, No. 01/Estt./2026, Rc.No.19088, 11 December 2026",
    url: "https://sic.ap.gov.in/sic_be/Template/view_pdf.php?file=d0N0dHAzdEJvUXRZYUkwVTJJMEhTRXAwbzdHdW9pMWVseUh1bk9CR3NnRVFLMmRQd05JK01KbWZhYTBOdkY5eERvbW5wZjZtVHlScEFKcWpLdVVxcnZTY3BjSVFIUmZnUVJhQnc1M0VrUnc9",
};
/// For the district courts.
const TELANGANA: Source = Source {
    order: "High Court for the State of Telangana, ROC.No.2472/SO/2026, 2 December 2026",
    url: "https://cdnbbsr.s3waas.gov.in/s3ec05acf922154627f6788918f03c42b1/uploads/2026/12/2026120490.pdf",
};
/// For the district courts.
const GUJARAT: Source = Source {
    order: "High Court of Gujarat, No. C.2103/2027, 8 December 2026",
    url: "https://cdnbbsr.s3waas.gov.in/s3ec01494ba9ff03bdad881378a6fd4092/uploads/2026/12/2026121085.pdf",
};
const GOA: Source = Source {
    order: "Government of Goa, No.37/7/2026-GAD-III/4888, 2 November 2026",
    url: "https://www.goa.gov.in/wp-content/uploads/2026/11/List-of-Holidays-for-the-year-2027.pdf",
};
const ASSAM: Source = Source {
    order: "Government of Assam, e-file 221561/445, GAD-14021/18/2022-ESTT-GAD, 2026",
    url: "https://gad.assam.gov.in/sites/default/files/public_utility/Holiday%20List%202027%20Assam_0.pdf",
};
const WEST_BENGAL: Source = Source {
    order: "Government of West Bengal, No. 4418-F(P2), 3 December 2026",
    url: "https://finance.wb.gov.in/writereaddata/4418-F(P2).pdf",
};
const HARYANA: Source = Source {
    order: "Government of Haryana, No. 28/67/2008-1HR-I, 16 December 2026",
    url: "https://csharyana.gov.in/wp-content/uploads/2026/12/Declaration-of-Holidays.pdf",
};

/// How a day may be spoken of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    /// A greeting, and a light word with it.
    Joyful,
    /// A greeting and nothing else: a day of worship, or one the moon may still move, of
    /// which only what the calendar says is said.
    Quiet,
    /// Its name and nothing else: a day of mourning, fasting or remembrance.
    Solemn,
}

/// One festival on one day, in the states that keep it then.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Festival {
    /// The same for a festival whatever its day and its name in a state.
    pub id: &'static str,
    pub name: &'static str,
    pub tone: Tone,
    month: u32,
    day: u32,
    states: States,
    pub sources: &'static [Source],
}

/// A set of states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct States(u32);

impl States {
    const fn of(list: &[State]) -> Self {
        let mut set = 0;
        let mut i = 0;
        while i < list.len() {
            set |= 1 << (list[i] as u32);
            i += 1;
        }
        Self(set)
    }

    const fn and(self, list: &[State]) -> Self {
        Self(self.0 | Self::of(list).0)
    }

    const fn but(self, list: &[State]) -> Self {
        Self(self.0 & !Self::of(list).0)
    }

    const fn has(self, state: State) -> bool {
        self.0 & (1 << (state as u32)) != 0
    }
}

use State::{
    AndhraPradesh, Assam, Bihar, Chandigarh, Chhattisgarh, Delhi, Goa, Gujarat, Haryana,
    HimachalPradesh, Jharkhand, Karnataka, Kerala, MadhyaPradesh, Maharashtra, Odisha, Puducherry,
    Punjab, Rajasthan, TamilNadu, Telangana, UttarPradesh, Uttarakhand, WestBengal,
};
use Tone::{Joyful, Quiet, Solemn};

/// Delhi, whose list the central one is, and the northern and central states it stands in for.
const CENTRAL_ONLY: States = States::of(&[
    Bihar,
    Chandigarh,
    Chhattisgarh,
    Delhi,
    HimachalPradesh,
    Jharkhand,
    MadhyaPradesh,
    Punjab,
    Rajasthan,
    UttarPradesh,
    Uttarakhand,
]);
const NORTH: States = CENTRAL_ONLY.and(&[Haryana]);
const EVERYWHERE: States = NORTH.and(&[
    AndhraPradesh,
    Assam,
    Goa,
    Gujarat,
    Karnataka,
    Kerala,
    Maharashtra,
    Odisha,
    Puducherry,
    TamilNadu,
    Telangana,
    WestBengal,
]);

const fn on(
    (month, day): (u32, u32),
    id: &'static str,
    name: &'static str,
    tone: Tone,
    states: States,
    sources: &'static [Source],
) -> Festival {
    Festival {
        id,
        name,
        tone,
        month,
        day,
        states,
        sources,
    }
}

/// By date. No state has two on one day.
#[rustfmt::skip]
pub(crate) const FESTIVALS: &[Festival] = &[
    on((1, 1), "new-year", "New Year", Joyful, EVERYWHERE, &[DOPT]),
    on((1, 14), "sankranti", "Makar Sankranti", Joyful, CENTRAL_ONLY.and(&[Gujarat, Karnataka, Odisha]), &[DOPT, GUJARAT, KARNATAKA]),
    on((1, 15), "sankranti", "Makar Sankranti", Joyful, States::of(&[Goa]), &[GOA]),
    on((1, 15), "sankranti", "Sankranti", Joyful, States::of(&[AndhraPradesh, Telangana]), &[ANDHRA_PRADESH, TELANGANA]),
    on((1, 15), "pongal", "Pongal", Joyful, States::of(&[TamilNadu, Puducherry]), &[TAMIL_NADU, PUDUCHERRY]),
    on((1, 15), "magh-bihu", "Magh Bihu", Joyful, States::of(&[Assam]), &[ASSAM]),
    on((1, 26), "republic-day", "Republic Day", Joyful, EVERYWHERE, &[DOPT]),
    on((2, 11), "basant-panchami", "Basant Panchami", Joyful, NORTH, &[DOPT, HARYANA]),
    on((2, 11), "basant-panchami", "Saraswati Puja", Joyful, States::of(&[WestBengal]), &[WEST_BENGAL]),
    on((3, 6), "maha-shivratri", "Maha Shivratri", Solemn, EVERYWHERE.but(&[Assam, Puducherry, TamilNadu]), &[DOPT, MAHARASHTRA, KARNATAKA, ANDHRA_PRADESH, TELANGANA, GUJARAT, GOA, WEST_BENGAL, HARYANA]),
    // Kerala is left out: Puducherry's list has 9 March for Mahe, beside it.
    on((3, 10), "eid-al-fitr", "Eid", Quiet, EVERYWHERE.but(&[Kerala]), &[DOPT, MAHARASHTRA, TAMIL_NADU, PUDUCHERRY, KARNATAKA, ANDHRA_PRADESH, TELANGANA, GUJARAT, GOA, ASSAM, WEST_BENGAL, HARYANA]),
    on((3, 22), "holi", "Holi", Joyful, States::of(&[AndhraPradesh, Goa, Maharashtra, Telangana]), &[ANDHRA_PRADESH, GOA, MAHARASHTRA, TELANGANA]),
    on((3, 22), "dol-jatra", "Dol Jatra", Joyful, States::of(&[Assam, WestBengal]), &[ASSAM, WEST_BENGAL]),
    on((3, 23), "holi", "Holi", Joyful, NORTH.and(&[Gujarat, Karnataka, WestBengal]), &[DOPT, GUJARAT, HARYANA, KARNATAKA, WEST_BENGAL]),
    on((3, 26), "good-friday", "Good Friday", Solemn, EVERYWHERE, &[DOPT]),
    on((3, 28), "easter", "Easter", Joyful, States::of(&[Goa, Kerala]), &[DOPT]),
    on((4, 7), "ugadi", "Ugadi", Joyful, States::of(&[AndhraPradesh, Karnataka, Telangana]), &[ANDHRA_PRADESH, KARNATAKA, TELANGANA]),
    on((4, 7), "gudi-padwa", "Gudi Padwa", Joyful, States::of(&[Goa, Maharashtra]), &[GOA, MAHARASHTRA]),
    on((4, 14), "tamil-new-year", "Tamil New Year", Joyful, States::of(&[Puducherry, TamilNadu]), &[PUDUCHERRY, TAMIL_NADU]),
    on((4, 14), "vishu", "Vishu", Joyful, States::of(&[Kerala]), &[DOPT]),
    on((4, 14), "baisakhi", "Baisakhi", Joyful, States::of(&[Chandigarh, Delhi, Haryana, Punjab]), &[DOPT, HARYANA]),
    on((4, 14), "bohag-bihu", "Bohag Bihu", Joyful, States::of(&[Assam]), &[ASSAM]),
    on((4, 15), "bengali-new-year", "Bengali New Year", Joyful, States::of(&[WestBengal]), &[WEST_BENGAL]),
    on((4, 15), "ram-navami", "Ram Navami", Quiet, NORTH.and(&[AndhraPradesh, Goa, Gujarat, Karnataka, Maharashtra, Odisha, Telangana]), &[DOPT, ANDHRA_PRADESH, GOA, GUJARAT, HARYANA, KARNATAKA, MAHARASHTRA, TELANGANA]),
    on((4, 19), "mahavir-jayanti", "Mahavir Jayanti", Quiet, NORTH.and(&[Gujarat, Karnataka, Maharashtra, TamilNadu, WestBengal]), &[DOPT, GUJARAT, HARYANA, KARNATAKA, MAHARASHTRA, TAMIL_NADU, WEST_BENGAL]),
    on((5, 1), "maharashtra-day", "Maharashtra Day", Joyful, States::of(&[Maharashtra]), &[MAHARASHTRA]),
    on((5, 17), "eid-al-adha", "Eid al-Adha", Quiet, EVERYWHERE, &[DOPT, MAHARASHTRA, TAMIL_NADU, PUDUCHERRY, KARNATAKA, ANDHRA_PRADESH, TELANGANA, GUJARAT, GOA, ASSAM, WEST_BENGAL, HARYANA]),
    on((5, 20), "buddha-purnima", "Buddha Purnima", Quiet, NORTH.and(&[Assam, Maharashtra, Odisha, WestBengal]), &[DOPT, ASSAM, HARYANA, MAHARASHTRA, WEST_BENGAL]),
    on((6, 15), "muharram", "Muharram", Solemn, States::of(&[TamilNadu]), &[TAMIL_NADU]),
    // Kerala is left out: no list of its own was found, and others there say the 15th.
    on((6, 16), "muharram", "Muharram", Solemn, EVERYWHERE.but(&[Assam, Kerala, Puducherry, TamilNadu]), &[DOPT, ANDHRA_PRADESH, GOA, GUJARAT, HARYANA, KARNATAKA, MAHARASHTRA, TELANGANA, WEST_BENGAL]),
    on((7, 5), "rath-yatra", "Rath Yatra", Joyful, States::of(&[Odisha, WestBengal]), &[DOPT, WEST_BENGAL]),
    on((8, 2), "bonalu", "Bonalu", Joyful, States::of(&[Telangana]), &[TELANGANA]),
    on((8, 15), "independence-day", "Independence Day", Joyful, EVERYWHERE, &[DOPT]),
    on((8, 17), "raksha-bandhan", "Raksha Bandhan", Joyful, NORTH.and(&[Goa, Gujarat, Odisha, Telangana, WestBengal]), &[DOPT, GOA, GUJARAT, HARYANA, TELANGANA, WEST_BENGAL]),
    on((8, 24), "janmashtami", "Janmashtami", Quiet, States::of(&[Goa]), &[GOA]),
    on((8, 25), "janmashtami", "Janmashtami", Quiet, NORTH.and(&[AndhraPradesh, Assam, Gujarat, Karnataka, Odisha, TamilNadu, Telangana, WestBengal]), &[DOPT, ANDHRA_PRADESH, ASSAM, GUJARAT, HARYANA, KARNATAKA, TAMIL_NADU, TELANGANA, WEST_BENGAL]),
    on((9, 4), "ganesh-chaturthi", "Ganesh Chaturthi", Joyful, States::of(&[AndhraPradesh, Goa, Karnataka, Maharashtra, Puducherry, TamilNadu, Telangana]), &[ANDHRA_PRADESH, GOA, KARNATAKA, MAHARASHTRA, PUDUCHERRY, TAMIL_NADU, TELANGANA]),
    on((9, 12), "onam", "Onam", Joyful, States::of(&[Kerala]), &[DOPT]),
    on((10, 2), "gandhi-jayanti", "Gandhi Jayanti", Solemn, EVERYWHERE, &[DOPT]),
    on((10, 7), "durga-puja", "Durga Puja", Joyful, States::of(&[Assam, WestBengal]), &[ASSAM, WEST_BENGAL]),
    on((10, 8), "ayudha-puja", "Ayudha Puja", Joyful, States::of(&[Puducherry, TamilNadu]), &[PUDUCHERRY, TAMIL_NADU]),
    on((10, 9), "dussehra", "Dussehra", Joyful, NORTH.and(&[Goa, Gujarat, Karnataka, Maharashtra, Odisha, Telangana]), &[DOPT, GOA, GUJARAT, HARYANA, KARNATAKA, MAHARASHTRA, TELANGANA]),
    on((10, 9), "dussehra", "Vijaya Dashami", Joyful, States::of(&[AndhraPradesh, Kerala, TamilNadu]), &[DOPT, ANDHRA_PRADESH, TAMIL_NADU]),
    on((10, 10), "dussehra", "Vijaya Dashami", Joyful, States::of(&[Assam, WestBengal]), &[ASSAM, WEST_BENGAL]),
    on((10, 28), "diwali", "Deepavali", Joyful, States::of(&[Puducherry, TamilNadu]), &[PUDUCHERRY, TAMIL_NADU]),
    on((10, 28), "diwali", "Diwali", Joyful, States::of(&[Assam]), &[ASSAM]),
    on((10, 28), "kali-puja", "Kali Puja", Joyful, States::of(&[WestBengal]), &[WEST_BENGAL]),
    // Kerala and Odisha are left out: the central list says some states keep it a day
    // earlier, and no list of theirs was found.
    on((10, 29), "diwali", "Diwali", Joyful, NORTH.and(&[Goa, Gujarat, Maharashtra]), &[DOPT, GOA, GUJARAT, HARYANA, MAHARASHTRA]),
    on((10, 29), "diwali", "Deepavali", Joyful, States::of(&[AndhraPradesh, Karnataka, Telangana]), &[ANDHRA_PRADESH, KARNATAKA, TELANGANA]),
    on((10, 30), "gujarati-new-year", "Gujarati New Year", Joyful, States::of(&[Gujarat]), &[GUJARAT]),
    on((11, 1), "kannada-rajyotsava", "Kannada Rajyotsava", Joyful, States::of(&[Karnataka]), &[KARNATAKA]),
    on((11, 4), "chhath-puja", "Chhath Puja", Solemn, States::of(&[Assam, Bihar, Delhi, Haryana, Jharkhand, UttarPradesh, WestBengal]), &[DOPT, ASSAM, HARYANA, WEST_BENGAL]),
    on((11, 14), "guru-nanak-jayanti", "Guru Nanak Jayanti", Quiet, NORTH.and(&[Assam, Goa, Gujarat, Maharashtra, WestBengal]), &[DOPT, ASSAM, GOA, GUJARAT, HARYANA, MAHARASHTRA, WEST_BENGAL]),
    on((12, 25), "christmas", "Christmas", Joyful, EVERYWHERE, &[DOPT]),
];

/// The festival `state` keeps on `date`; none outside the table's year.
pub(crate) fn on_day(date: NaiveDate, state: State) -> Option<&'static Festival> {
    if date.year() != YEAR {
        return None;
    }
    FESTIVALS
        .iter()
        .find(|f| (f.month, f.day) == (date.month(), date.day()) && f.states.has(state))
}

/// The states whose own list was read, with it.
#[cfg(test)]
pub(crate) const OWN_LISTS: [(State, Source); 12] = [
    (AndhraPradesh, ANDHRA_PRADESH),
    (Assam, ASSAM),
    (Goa, GOA),
    (Gujarat, GUJARAT),
    (Haryana, HARYANA),
    (Karnataka, KARNATAKA),
    (Maharashtra, MAHARASHTRA),
    (Puducherry, PUDUCHERRY),
    (TamilNadu, TAMIL_NADU),
    (Telangana, TELANGANA),
    (WestBengal, WEST_BENGAL),
    (Delhi, DOPT),
];

#[cfg(test)]
impl Festival {
    pub(crate) fn date(&self) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(YEAR, self.month, self.day)
    }

    pub(crate) fn is_kept_in(&self, state: State) -> bool {
        self.states.has(state)
    }
}
