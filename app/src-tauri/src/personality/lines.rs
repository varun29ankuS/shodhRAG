//! The lines under the morning brief. This is the file to edit them in.
//!
//! What a line may hold: `{meetings}`, `{due}` and `{overdue}` are the brief's own counts,
//! `{festival}` is the day's name, and `{you}` becomes ", Asha", ", boss" or nothing, so it
//! stands before a full stop. In a line shared by several cities `{city}` is the user's.
//!
//! What a line must be: true every time its condition holds, under 90 characters once it is
//! filled in, in English, and kind. It never says what Shodh does not know (weather, traffic,
//! how the person feels), never teases them, and gives no saying to a real person. Tests hold
//! what a test can.
//!
//! The first word of each is its id. It is kept with the day's brief so the line does not come
//! back within 60 days: a line may be reworded under its id, and a new line needs a new one.

/// When a line may be chosen. The order of preference is in [`super::pick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum When {
    /// The festival with this id is today.
    Today(&'static str),
    /// A festival with a joyful greeting is today.
    JoyfulToday,
    /// A festival with a quiet greeting is today.
    QuietToday,
    /// A solemn day: its name and nothing else.
    SolemnToday,
    /// The festival with this id is tomorrow.
    Tomorrow(&'static str),
    /// A joyful festival is tomorrow.
    JoyfulTomorrow,
    OneOverdue,
    ManyOverdue,
    ManyMeetings,
    ManyDue,
    MailWaits,
    LightDay,
    /// In this city, in these months (none: all year), with at least this many meetings.
    City(&'static str, &'static [u32], usize),
    /// In any of these cities, in these months (none: all year).
    Cities(&'static [&'static str], &'static [u32]),
    Monday,
    /// Tuesday to Thursday.
    Midweek,
    Friday,
    Weekend,
    /// When nothing nearer is left.
    AnyDay,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub id: &'static str,
    pub when: When,
    pub text: &'static str,
}

const fn line(id: &'static str, when: When, text: &'static str) -> Line {
    Line { id, when, text }
}

use When::*;

// The lists of the lines that several cities share: only where, and in the months in which,
// the line is true of each.

/// On the sea.
#[rustfmt::skip]
const SEASIDE: &[&str] = &[
    "Chennai", "Kochi", "Mangaluru", "Mumbai", "Panaji", "Puducherry", "Thiruvananthapuram",
    "Visakhapatnam",
];
/// A river runs through it or beside it.
#[rustfmt::skip]
const BY_A_RIVER: &[&str] = &[
    "Ahmedabad", "Guwahati", "Kanpur", "Kolkata", "Lucknow", "Nashik", "Panaji", "Patna",
    "Surat", "Varanasi", "Vijayawada",
];
/// Among hills, or in easy reach of them.
#[rustfmt::skip]
const NEAR_HILLS: &[&str] = &[
    "Coimbatore", "Dehradun", "Guwahati", "Nashik", "Pune", "Ranchi", "Shimla", "Visakhapatnam",
];
/// A busy stop on the long railway lines.
#[rustfmt::skip]
const RAIL_TOWNS: &[&str] = &[
    "Ahmedabad", "Bhopal", "Kanpur", "Nagpur", "Patna", "Raipur", "Surat", "Vadodara",
    "Varanasi", "Vijayawada",
];
/// Known for its parks and trees, or for a large park.
#[rustfmt::skip]
const GREEN: &[&str] = &[
    "Bhopal", "Bhubaneswar", "Chandigarh", "Coimbatore", "Dehradun", "Gurugram", "Mysuru",
    "Noida", "Thiruvananthapuram", "Vadodara",
];
/// Fried snacks are an evening habit.
#[rustfmt::skip]
const SNACKS: &[&str] = &[
    "Ahmedabad", "Amritsar", "Bhopal", "Bhubaneswar", "Chennai", "Coimbatore", "Delhi",
    "Gurugram", "Hyderabad", "Indore", "Jaipur", "Jodhpur", "Kanpur", "Kochi", "Lucknow",
    "Ludhiana", "Madurai", "Mysuru", "Nagpur", "Noida", "Patna", "Raipur", "Ranchi", "Surat",
    "Thiruvananthapuram", "Vadodara", "Varanasi", "Vijayawada",
];
/// Tea stalls stay open from morning to night.
#[rustfmt::skip]
const TEA_STALLS: &[&str] = &[
    "Ahmedabad", "Amritsar", "Bhopal", "Bhubaneswar", "Dehradun", "Delhi", "Guwahati", "Indore",
    "Jaipur", "Jodhpur", "Kanpur", "Lucknow", "Ludhiana", "Nagpur", "Nashik", "Noida", "Patna",
    "Pune", "Raipur", "Ranchi", "Surat", "Vadodara", "Varanasi",
];
/// With an old market in close lanes.
#[rustfmt::skip]
const OLD_MARKETS: &[&str] = &[
    "Ahmedabad", "Amritsar", "Bhopal", "Delhi", "Hyderabad", "Indore", "Jaipur", "Jodhpur",
    "Kanpur", "Kolkata", "Lucknow", "Ludhiana", "Madurai", "Mysuru", "Nagpur", "Patna", "Surat",
    "Vadodara", "Varanasi",
];
/// Where banana chips are fried in every other street.
#[rustfmt::skip]
const KERALA: &[&str] = &[
    "Kochi", "Thiruvananthapuram",
];
/// Corn is roasted by the road in the rains.
#[rustfmt::skip]
const CORN: &[&str] = &[
    "Ahmedabad", "Amritsar", "Bengaluru", "Bhopal", "Chandigarh", "Dehradun", "Delhi",
    "Gurugram", "Hyderabad", "Indore", "Jaipur", "Kanpur", "Kolkata", "Lucknow", "Ludhiana",
    "Mumbai", "Nagpur", "Nashik", "Noida", "Patna", "Pune", "Raipur", "Ranchi", "Shimla",
    "Surat", "Vadodara", "Varanasi",
];
/// The rains have gone by November, and the evenings cool.
#[rustfmt::skip]
const DRY_NOVEMBER: &[&str] = &[
    "Ahmedabad", "Amritsar", "Bhopal", "Chandigarh", "Dehradun", "Delhi", "Gurugram", "Indore",
    "Jaipur", "Jodhpur", "Kanpur", "Lucknow", "Ludhiana", "Nagpur", "Nashik", "Noida", "Patna",
    "Pune", "Raipur", "Ranchi", "Shimla", "Surat", "Vadodara", "Varanasi",
];
/// July and August are the wet months. Not the Tamil coast, whose rain comes later.
#[rustfmt::skip]
const MONSOON: &[&str] = &[
    "Ahmedabad", "Bengaluru", "Bhopal", "Bhubaneswar", "Dehradun", "Guwahati", "Hyderabad",
    "Indore", "Kochi", "Kolkata", "Mangaluru", "Mumbai", "Mysuru", "Nagpur", "Nashik", "Panaji",
    "Patna", "Pune", "Raipur", "Ranchi", "Surat", "Vadodara", "Varanasi", "Vijayawada",
    "Visakhapatnam",
];
/// The rain comes from October to December.
#[rustfmt::skip]
const LATE_RAIN: &[&str] = &[
    "Chennai", "Puducherry",
];
/// April and May are the hot, dry months.
#[rustfmt::skip]
const HOT_SPRING: &[&str] = &[
    "Ahmedabad", "Bhopal", "Delhi", "Gurugram", "Hyderabad", "Indore", "Jaipur", "Jodhpur",
    "Kanpur", "Lucknow", "Nagpur", "Noida", "Patna", "Raipur", "Vadodara", "Varanasi",
    "Vijayawada",
];
/// So is June, before the rains arrive.
#[rustfmt::skip]
const HOT_JUNE: &[&str] = &[
    "Amritsar", "Chandigarh", "Delhi", "Gurugram", "Jaipur", "Jodhpur", "Kanpur", "Lucknow",
    "Ludhiana", "Noida", "Patna", "Varanasi",
];
/// December and January are cold.
#[rustfmt::skip]
const COLD_WINTER: &[&str] = &[
    "Amritsar", "Chandigarh", "Dehradun", "Delhi", "Gurugram", "Jaipur", "Kanpur", "Lucknow",
    "Ludhiana", "Noida", "Patna", "Shimla", "Varanasi",
];
/// And foggy. Delhi has a line of its own.
#[rustfmt::skip]
const FOG: &[&str] = &[
    "Amritsar", "Chandigarh", "Gurugram", "Kanpur", "Lucknow", "Ludhiana", "Noida", "Patna",
    "Varanasi",
];
/// December and January are the best of the year.
#[rustfmt::skip]
const MILD_WINTER: &[&str] = &[
    "Ahmedabad", "Bengaluru", "Bhopal", "Bhubaneswar", "Hyderabad", "Indore", "Jodhpur",
    "Kolkata", "Mumbai", "Mysuru", "Nagpur", "Nashik", "Pune", "Raipur", "Surat", "Vadodara",
    "Vijayawada", "Visakhapatnam",
];
/// February and March are a short, mild spring.
#[rustfmt::skip]
const SPRING: &[&str] = &[
    "Amritsar", "Chandigarh", "Dehradun", "Delhi", "Gurugram", "Jaipur", "Lucknow", "Ludhiana",
    "Noida",
];
/// Mangoes are in every market in May and June.
#[rustfmt::skip]
const MANGOES: &[&str] = &[
    "Ahmedabad", "Amritsar", "Bengaluru", "Bhopal", "Bhubaneswar", "Chandigarh", "Chennai",
    "Coimbatore", "Dehradun", "Delhi", "Gurugram", "Guwahati", "Hyderabad", "Indore", "Jaipur",
    "Jodhpur", "Kanpur", "Kochi", "Kolkata", "Lucknow", "Ludhiana", "Madurai", "Mangaluru",
    "Mumbai", "Mysuru", "Nagpur", "Nashik", "Noida", "Panaji", "Patna", "Puducherry", "Pune",
    "Raipur", "Ranchi", "Surat", "Thiruvananthapuram", "Vadodara", "Varanasi", "Vijayawada",
    "Visakhapatnam",
];

#[rustfmt::skip]
pub(crate) const LINES: &[Line] = &[
    // Festivals.
    line("diwali", Today("diwali"), "Happy {festival}{you}. The list will keep. The sweets will not."),
    line("holi", Today("holi"), "Happy {festival}{you}. Wear old clothes. Keep the laptop out of it."),
    line("pongal", Today("pongal"), "Happy {festival}{you}. Let it boil over. For once, that is the plan."),
    line("onam", Today("onam"), "Happy {festival}{you}. Lunch should be longer than the list."),
    line("christmas", Today("christmas"), "Merry {festival}{you}. The list can wait for the cake."),
    line("new-year", Today("new-year"), "Happy {festival}{you}. You may write the wrong year until March."),
    line("joyful", JoyfulToday, "Happy {festival}{you}. The list knows how to wait."),
    line("quiet", QuietToday, "The calendar marks {festival} today. Warm wishes to you and yours."),
    line("solemn", SolemnToday, "The calendar marks {festival} today."),
    line("diwali-eve", Tomorrow("diwali"), "{festival} is tomorrow. What is not done by evening can wait for the lamps."),
    line("joyful-eve", JoyfulTomorrow, "{festival} is tomorrow. Close what you can today, and leave on time."),

    // One task is overdue.
    line("one-worry", OneOverdue, "One task has been waiting. It is usually smaller than the worry about it."),
    line("one-ten-minutes", OneOverdue, "One task is past its date. Ten minutes on it still counts as starting."),
    line("one-three-answers", OneOverdue, "Something has waited. Do it, move it, or let it go. All three are answers."),
    line("one-new-date", OneOverdue, "One task has outlived its date. A new date is also a decision."),
    line("one-no-grudge", OneOverdue, "The task that waited holds no grudge. Give it the first half hour."),

    // Several are.
    line("many-backlog", ManyOverdue, "Nobody clears a backlog. People clear one task, and then one more."),
    line("many-cross-out", ManyOverdue, "Some of what waited no longer matters. Crossing it out is also work."),
    line("many-cables", ManyOverdue, "A backlog is like a drawer of old cables. A few matter. The rest can go."),
    line("many-smallest", ManyOverdue, "Begin with the smallest thing that waited. The big ones are in no hurry."),

    // Many meetings.
    line("meet-lunch", ManyMeetings, "{meetings} meetings today. Treat lunch as one of them."),
    line("meet-a-word", ManyMeetings, "Between {meetings} meetings, the work would like a word with you too."),
    line("meet-message", ManyMeetings, "{meetings} meetings. One of them may be a message in formal clothes."),
    line("meet-five-early", ManyMeetings, "{meetings} meetings today. End one five minutes early and call it a holiday."),
    line("meet-one-thing", ManyMeetings, "On a day of {meetings} meetings, one thing finished is a good day's work."),
    line("meet-promises", ManyMeetings, "{meetings} meetings. Write down what you promise in each, while it is fresh."),
    line("meet-who-what", ManyMeetings, "{meetings} meetings, and one good question for each: who does what, by when?"),
    line("meet-charger", ManyMeetings, "{meetings} meetings today. Water, a charger, and modest plans for the gaps."),

    // Many tasks due.
    line("due-avoiding", ManyDue, "Start with the one you are avoiding. The rest are easier than it."),
    line("due-one-at-a-time", ManyDue, "Nobody does {due} things in a day. People do one, {due} times."),
    line("due-pick-three", ManyDue, "{due} due today. Pick the three that matter before the day picks for you."),
    line("due-first-tick", ManyDue, "A long list looks shorter after the first tick. Make the first one small."),
    line("due-move-now", ManyDue, "{due} due today. If one can move, move it now and not at six in the evening."),
    line("due-three-well", ManyDue, "A long list today. Three things done well beat all of them looked at."),

    // Mail waits.
    line("mail-two-lines", MailWaits, "Two honest lines today beat a perfect reply next week."),
    line("mail-morning", MailWaits, "An email answered in the morning stops talking to you in the afternoon."),
    line("mail-tomorrow", MailWaits, "\"I will know tomorrow\" is also a reply. It lets two people stop wondering."),
    line("mail-framed", MailWaits, "Reply first, polish later. Nobody has framed an email yet."),

    // A light day.
    line("light-guard", LightDay, "A light day{you}. Guard it. Someone will try to fill it."),
    line("light-never-listed", LightDay, "Not much on the list. A good day for the thing that never makes the list."),
    line("light-tell-no-one", LightDay, "A short list today. Finish it early and tell no one."),
    line("light-leave-some", LightDay, "Little is planned today. Leave a little of it that way."),
    line("light-slow-work", LightDay, "A quiet page today. The slow work that needs a whole morning would fit on it."),
    line("light-read-later", LightDay, "Not much due. Read the thing you saved for later. This is later."),
    line("light-lunch", LightDay, "An easy list. The kind of day in which lunch can be an actual lunch."),
    line("light-thinking", LightDay, "Light days are where the thinking gets done. It rarely books a meeting."),
    line("light-folder", LightDay, "A short list. Tidy one folder and feel like a new person until evening."),
    line("light-no-more", LightDay, "The list is short{you}. No need to go looking for more."),

    // Each city's own, true in the months named, or all year.
    line("ahmedabad-summer", City("Ahmedabad", &[4, 5, 6], 0), "Ahmedabad in summer: the hard work before noon, the rest in the shade."),
    line("ahmedabad-stepwell", City("Ahmedabad", &[], 0), "A stepwell in Ahmedabad goes down one level at a time. So does a long list."),
    line("ahmedabad-khakhra", City("Ahmedabad", &[], 0), "Khakhra keeps for weeks. An unanswered question does not."),
    line("ahmedabad-pol", City("Ahmedabad", &[], 0), "An old Ahmedabad house keeps a quiet courtyard inside. Put one in the day too."),
    line("amritsar-kulcha", City("Amritsar", &[], 0), "An Amritsari kulcha has many layers and no shortcuts. So does most good work."),
    line("amritsar-lassi", City("Amritsar", &[], 0), "An Amritsar lassi needs both hands. Plan no typing beside it."),
    line("amritsar-phulkari", City("Amritsar", &[], 0), "Phulkari is stitched from the back of the cloth. Much good work happens out of sight."),
    line("bengaluru-across", City("Bengaluru", &[], 2), "Bengaluru rule: a meeting across town counts as two."),
    line("bengaluru-coffee", City("Bengaluru", &[], 0), "Filter coffee first, Bengaluru style. The list has never left without you."),
    line("bengaluru-dosa", City("Bengaluru", &[], 0), "A Bengaluru dosa is eaten standing, while it is hot. Some tasks are like that."),
    line("bengaluru-park", City("Bengaluru", &[], 0), "Cubbon Park stays green by leaving room between things. A calendar can too."),
    line("bengaluru-lalbagh", City("Bengaluru", &[], 0), "Lalbagh has trees older than any deadline. Visit one when the list feels large."),
    line("bengaluru-blossom", City("Bengaluru", &[], 0), "Bengaluru's trees flower in turns, never all at once. A fine way to plan a week."),
    line("bhopal-lakes", City("Bhopal", &[], 0), "Bhopal is built around its lakes. Build the day around one clear hour."),
    line("bhopal-salt", City("Bhopal", &[], 0), "Bhopal puts a pinch of salt in its tea. Do the same with the first estimate."),
    line("bhopal-upper-lake", City("Bhopal", &[], 0), "Bhopal's Upper Lake was made by hand centuries ago and still works. Build one thing well."),
    line("bhubaneswar-chhena-poda", City("Bhubaneswar", &[], 0), "Chhena poda bakes slowly for hours and is better for it. So are some drafts."),
    line("bhubaneswar-plan", City("Bhubaneswar", &[], 0), "Modern Bhubaneswar was drawn on paper before it was built. A day can be, too."),
    line("bhubaneswar-pakhala", City("Bhubaneswar", &[4, 5], 0), "Bhubaneswar answers a hot afternoon with pakhala. Do the heavy work before it."),
    line("chandigarh-sector", City("Chandigarh", &[], 0), "Chandigarh has a sector for everything. Give the big task one of its own."),
    line("chandigarh-rock-garden", City("Chandigarh", &[], 0), "The Rock Garden was made from what others threw away. Look twice at old drafts."),
    line("chandigarh-lake", City("Chandigarh", &[], 0), "Sukhna Lake is best before the phone wakes up. So is thinking."),
    line("chennai-summer", City("Chennai", &[4, 5, 6], 0), "A Chennai summer teaches patience. So does a task list. Start early with both."),
    line("chennai-morning", City("Chennai", &[], 0), "Chennai knows the value of an early start. Borrow one quiet hour before the calls."),
    line("chennai-coffee", City("Chennai", &[], 0), "Chennai pours its coffee from a height to cool it. Do the same with a sharp reply."),
    line("chennai-marina", City("Chennai", &[], 0), "The Marina is long enough for any problem. Walk until it looks smaller."),
    line("chennai-idli", City("Chennai", &[], 0), "An idli is soft because the batter had the night to itself. Drafts like that too."),
    line("chennai-concert", City("Chennai", &[12], 0), "In December Chennai sits still for whole concerts. One long task deserves the same."),
    line("coimbatore-pumps", City("Coimbatore", &[], 0), "Coimbatore builds the pumps that keep other work flowing. One reply can do that."),
    line("coimbatore-siruvani", City("Coimbatore", &[], 0), "Siruvani water is Coimbatore's quiet pride. Drink some between two tasks."),
    line("coimbatore-nilgiris", City("Coimbatore", &[], 0), "With the Nilgiris so near, Coimbatore knows that a climb ends in a view."),
    line("dehradun-basmati", City("Dehradun", &[], 0), "Dehradun basmati is better for being kept. A big decision can wait a night too."),
    line("dehradun-mussoorie", City("Dehradun", &[], 0), "Mussoorie looks near from Dehradun until the road bends. Estimates are like that."),
    line("dehradun-rusks", City("Dehradun", &[], 0), "Dehradun's old bakeries still sell plain rusks. Simple things outlast clever ones."),
    line("delhi-fog", City("Delhi", &[12, 1], 0), "Delhi in fog season: give the road, and yourself, an extra half hour."),
    line("delhi-summer", City("Delhi", &[4, 5, 6], 0), "Delhi in summer: hard work early, long walks late, water in between."),
    line("delhi-lodhi", City("Delhi", &[], 0), "Lodhi Garden is at its best before breakfast. So is the hardest thing on the list."),
    line("delhi-chole-bhature", City("Delhi", &[], 0), "Chole bhature is a fine Delhi lunch and a poor start to a two o'clock meeting."),
    line("delhi-paratha", City("Delhi", &[], 0), "A Delhi paratha is meant to be stuffed. A calendar is not."),
    line("delhi-metro", City("Delhi", &[], 0), "The Delhi Metro makes changing lines look easy. Finish one task, then change."),
    line("gurugram-aravalli", City("Gurugram", &[], 0), "Gurugram's Aravalli park was once a mine. Slow work can change almost anything."),
    line("gurugram-floors", City("Gurugram", &[], 0), "Gurugram went from fields to towers one floor at a time. Today needs only one."),
    line("gurugram-loop", City("Gurugram", &[], 0), "Gurugram's Rapid Metro runs one short loop and does it well. Small is allowed."),
    line("guwahati-tea", City("Guwahati", &[], 0), "In Guwahati tea is tasted before it is priced. Taste a task before you date it."),
    line("guwahati-river", City("Guwahati", &[], 0), "The Brahmaputra at Guwahati looks unhurried and moves a great deal."),
    line("guwahati-muga", City("Guwahati", &[], 0), "Assam's muga silk shines more with every wash. Good habits wear in the same way."),
    line("hyderabad-biryani", City("Hyderabad", &[], 0), "Good biryani is not rushed, and neither is good work. Keep the lid on both."),
    line("hyderabad-irani-chai", City("Hyderabad", &[], 0), "Irani tea and an Osmania biscuit: a Hyderabad meeting that always ends well."),
    line("hyderabad-pearls", City("Hyderabad", &[], 0), "Hyderabad became a city of pearls without a sea. There is always another route."),
    line("hyderabad-golconda", City("Hyderabad", &[], 0), "A clap at Golconda's gate is heard at the top. One clear sentence travels too."),
    line("hyderabad-double-ka-meetha", City("Hyderabad", &[], 0), "Double ka meetha turns plain bread into the best part of dinner. Keep that draft."),
    line("indore-poha", City("Indore", &[], 0), "Indore starts with poha and jalebi: one sensible thing, then one treat."),
    line("indore-sarafa", City("Indore", &[], 0), "Sarafa sells jewellery by day and dinner by night. One thing at a time works."),
    line("indore-sorting", City("Indore", &[], 0), "Indore stays clean by sorting at the door. The inbox could use the same rule."),
    line("indore-sev", City("Indore", &[], 0), "Indore finds a reason to put sev on everything. A small good thing improves most days."),
    line("jaipur-pink", City("Jaipur", &[], 0), "Old Jaipur chose one colour and stopped discussing it. Some decisions need that."),
    line("jaipur-block-print", City("Jaipur", &[], 0), "A Jaipur block print is one small stamp, placed with care, many times. So is a job."),
    line("jaipur-sundial", City("Jaipur", &[], 0), "Jaipur's giant sundial tells the time without one notification. Try an hour of that."),
    line("jodhpur-mirchi-vada", City("Jodhpur", &[], 0), "A Jodhpur mirchi vada wakes up any afternoon. Keep water near both."),
    line("jodhpur-fort", City("Jodhpur", &[], 0), "Mehrangarh was built to see a long way. Look a week ahead before you start today."),
    line("jodhpur-blue", City("Jodhpur", &[], 0), "Old Jodhpur looks calm and blue from the fort. Step back from the list for a minute."),
    line("kanpur-leather", City("Kanpur", &[], 0), "Good Kanpur leather softens with use. So does a new routine."),
    line("kanpur-green-park", City("Kanpur", &[], 0), "Green Park in Kanpur knows Test cricket: a day is won one session at a time."),
    line("kanpur-malai-makhan", City("Kanpur", &[12, 1], 0), "Winter mornings in Kanpur have malai makhan, light as air. Start with something light."),
    line("kochi-monsoon", City("Kochi", &[6, 7, 8], 0), "Kochi in the monsoon: carry an umbrella, and one plan that can move."),
    line("kochi-nets", City("Kochi", &[], 0), "Fort Kochi's big fishing nets need a team and some patience. So does most work."),
    line("kochi-ferry", City("Kochi", &[], 0), "On a Kochi ferry nobody can hurry the water. Use the crossing to think."),
    line("kochi-pepper", City("Kochi", &[], 0), "Kochi sold pepper to the world long before email. Clear terms did the work."),
    line("kolkata-tea", City("Kolkata", &[], 0), "In Kolkata, tea has its own place on the agenda. Keep it there."),
    line("kolkata-adda", City("Kolkata", &[], 0), "A Kolkata adda has no agenda and solves half of everything. Keep time for one."),
    line("kolkata-mishti-doi", City("Kolkata", &[], 0), "Mishti doi sets only if nobody disturbs the pot. Good work is much the same."),
    line("kolkata-college-street", City("Kolkata", &[], 0), "College Street has a book for every problem. Read one page before the first call."),
    line("kolkata-nolen-gur", City("Kolkata", &[12, 1], 0), "Nolen gur comes to Kolkata only in winter. Good things may have a season."),
    line("lucknow-stroll", City("Lucknow", &[], 0), "Hazratganj is for strolling and buying nothing. Lucknow knows a break when it sees one."),
    line("lucknow-kebab", City("Lucknow", &[], 0), "A Lucknow kebab melts because the hard part was done in the kitchen. Prepare first."),
    line("lucknow-chikan", City("Lucknow", &[], 0), "Chikan work is one white stitch after another. Nobody asks it to hurry."),
    line("ludhiana-wool", City("Ludhiana", &[], 0), "Ludhiana knits its sweaters one loop at a time. A long job goes the same way."),
    line("ludhiana-bicycle", City("Ludhiana", &[], 0), "Ludhiana makes bicycles. They stay up only while they move. So does a project."),
    line("ludhiana-seed", City("Ludhiana", &[], 0), "Ludhiana's farm university works on seeds. Small, well chosen, and early: a good plan."),
    line("madurai-jigarthanda", City("Madurai", &[], 0), "Madurai's jigarthanda cools first and sweetens after. A good reply can too."),
    line("madurai-jasmine", City("Madurai", &[], 0), "Madurai jasmine is picked before the sun is high. Some work wants that hour too."),
    line("madurai-late", City("Madurai", &[], 0), "Madurai serves hot idlis very late at night. You may close the laptop earlier."),
    line("madurai-kothu-parotta", City("Madurai", &[], 0), "You hear Madurai's kothu parotta before you see it. Most good work is quieter."),
    line("mangaluru-buns", City("Mangaluru", &[], 0), "Mangaluru makes its best buns from overripe bananas. Look twice at the old draft."),
    line("mangaluru-neer-dosa", City("Mangaluru", &[], 0), "Neer dosa is mostly water and nobody minds. Some meetings could be as light."),
    line("mangaluru-tiles", City("Mangaluru", &[], 0), "Mangaluru roof tiles hold because each one rests on the next. Hand over one thing well."),
    line("mumbai-rains", City("Mumbai", &[6, 7, 8, 9], 0), "Mumbai in the rains: leave early, arrive philosophical."),
    line("mumbai-local", City("Mumbai", &[], 0), "The Mumbai local waits for nobody. The list, happily, waits for you."),
    line("mumbai-dabba", City("Mumbai", &[], 0), "A Mumbai dabba finds its desk because it is marked clearly. So does a good task."),
    line("mumbai-vada-pav", City("Mumbai", &[], 0), "Vada pav is a whole lunch in one hand. Some updates could be that compact."),
    line("mumbai-half-glass", City("Mumbai", &[], 0), "Mumbai orders its tea by the half glass. Meetings could be ordered that way too."),
    line("mumbai-marine-drive", City("Mumbai", &[], 0), "Marine Drive has a long seat and no agenda. End a day there now and then."),
    line("mysuru-pak", City("Mysuru", &[], 0), "Mysore pak has three ingredients and no room for distraction. Stay with one thing."),
    line("mysuru-dosa", City("Mysuru", &[], 0), "A Mysuru masala dosa keeps the good part inside. Read the long mail to the end."),
    line("mysuru-jasmine", City("Mysuru", &[], 0), "Mysuru's market sells jasmine by the arm's length. Not everything needs a finer measure."),
    line("nagpur-orange", City("Nagpur", &[], 0), "A Nagpur orange comes in segments. Take the big task the same way."),
    line("nagpur-zero-mile", City("Nagpur", &[], 0), "Nagpur has a Zero Mile stone. A long job needs one too: start counting from here."),
    line("nagpur-poha", City("Nagpur", &[], 0), "Nagpur pours a fiery gravy on its poha. After that breakfast the list looks mild."),
    line("nashik-grapes", City("Nashik", &[], 0), "Nashik's vines are cut back hard to grow sweet grapes. A list can take it too."),
    line("nashik-misal", City("Nashik", &[], 0), "Nashik takes its misal seriously and in the morning. Do that with one task."),
    line("noida-name", City("Noida", &[], 0), "Noida began as an abbreviation and became a city. A rough note can grow too."),
    line("noida-sectors", City("Noida", &[], 0), "Noida numbers its sectors in an order of its own. A list may skip about, too."),
    line("noida-birds", City("Noida", &[12, 1, 2], 0), "Birds cross continents to rest by the water at Okhla, beside Noida. Plan a break."),
    line("panaji-bread", City("Panaji", &[], 0), "In Panaji the bread comes by bicycle, with a horn. Good news needs no slides."),
    line("panaji-lunch", City("Panaji", &[], 0), "Panaji respects a long lunch. The work is there afterwards. It always is."),
    line("panaji-fontainhas", City("Panaji", &[], 0), "Fontainhas has bright walls and narrow lanes. One thing at a time fits nicely."),
    line("patna-litti", City("Patna", &[], 0), "Litti wants slow coals and a little patience. So does the long report."),
    line("patna-golghar", City("Patna", &[], 0), "Patna's Golghar has one stair up and one down. A clear plan keeps people moving."),
    line("patna-makhana", City("Patna", &[], 0), "Bihar's makhana pops only when the heat is right. Some ideas also wait for their day."),
    line("puducherry-promenade", City("Puducherry", &[], 0), "Puducherry closes its beach road to cars each evening. Close something of yours too."),
    line("puducherry-croissant", City("Puducherry", &[], 0), "Filter coffee and croissants share a table in Puducherry. Two teams can share a call."),
    line("puducherry-streets", City("Puducherry", &[], 0), "Old Puducherry has straight streets, best taken slowly. Plan like that."),
    line("pune-rains", City("Pune", &[6, 7, 8, 9], 0), "Pune in the rains was made for tea by a window. Put one on the agenda."),
    line("pune-shops", City("Pune", &[], 0), "Many an old Pune shop shuts for the afternoon and is still in business. Take lunch."),
    line("pune-misal", City("Pune", &[], 0), "Misal first, meetings after. Pune has tested the order."),
    line("pune-sinhagad", City("Pune", &[], 0), "Sinhagad is climbed before breakfast. One hard thing early, and the view is free."),
    line("pune-biscuits", City("Pune", &[], 0), "Pune's Shrewsbury biscuits want butter and a slow oven. Give a good idea time too."),
    line("raipur-steel", City("Raipur", &[], 0), "Raipur knows steel: heat, timing and patience. Most projects need the same three."),
    line("raipur-rice", City("Raipur", &[], 0), "Raipur's farm university keeps thousands of kinds of rice. Cook only one today."),
    line("ranchi-waterfalls", City("Ranchi", &[], 0), "Ranchi has waterfalls all around it. Water gets there by going around. Try that."),
    line("ranchi-dhuska", City("Ranchi", &[], 0), "Dhuska is best straight from the pan. So is a small task: do it while it is hot."),
    line("shimla-train", City("Shimla", &[], 0), "The toy train to Shimla takes a hundred tunnels, one at a time, and arrives."),
    line("shimla-mall", City("Shimla", &[], 0), "Shimla keeps cars off the Mall and manages well. Keep calls off one hour."),
    line("shimla-bends", City("Shimla", &[], 0), "No road in Shimla is straight, and all of them get there. A plan may bend."),
    line("shimla-winter", City("Shimla", &[12, 1], 0), "In winter Shimla does things slowly, near a heater. A sound policy."),
    line("shimla-summer", City("Shimla", &[5, 6], 0), "Each summer the plains plan a trip to Shimla. You are ahead of schedule."),
    line("surat-diamonds", City("Surat", &[], 0), "Surat cuts diamonds one tiny face at a time. The small details are the job."),
    line("surat-locho", City("Surat", &[], 0), "They say Surat's locho began as a khaman gone wrong. Keep the odd result a while."),
    line("surat-undhiyu", City("Surat", &[12, 1], 0), "Winter in Surat means undhiyu: many things in one pot, none of them rushed."),
    line("thiruvananthapuram-rocket", City("Thiruvananthapuram", &[], 0), "At Thumba, rocket parts once came by bicycle. Start with what you have."),
    line("thiruvananthapuram-lighthouse", City("Thiruvananthapuram", &[], 0), "The lighthouse at Kovalam says one thing, clearly, all night. A good update does too."),
    line("vadodara-sev-usal", City("Vadodara", &[], 0), "Sev usal first, spreadsheets after. Vadodara has the order right."),
    line("vadodara-banyan", City("Vadodara", &[], 0), "Vadodara is named after the banyan, which spreads by putting down roots. Slow is fine."),
    line("vadodara-whale", City("Vadodara", &[], 0), "A museum in Vadodara has a whale skeleton. Somebody moved it one bone at a time."),
    line("varanasi-silk", City("Varanasi", &[], 0), "A Banarasi sari takes weeks at the loom. Nobody asks it for an hourly update."),
    line("varanasi-breakfast", City("Varanasi", &[], 0), "Breakfast in Varanasi is served until it runs out. Morning focus is the same."),
    line("varanasi-music", City("Varanasi", &[], 0), "Varanasi teaches music one phrase at a time, for years. A little today counts."),
    line("vijayawada-junction", City("Vijayawada", &[], 0), "Vijayawada Junction gives every train a platform. Give every task an hour."),
    line("vijayawada-barrage", City("Vijayawada", &[], 0), "The barrage at Vijayawada sends water where it is needed. Do that with your hours."),
    line("vijayawada-toys", City("Vijayawada", &[], 0), "Kondapalli toys, made near Vijayawada, begin as plain softwood. So do first drafts."),
    line("visakhapatnam-submarine", City("Visakhapatnam", &[], 0), "Visakhapatnam keeps a submarine on the beach. Even deep work comes up for air."),
    line("visakhapatnam-araku", City("Visakhapatnam", &[], 0), "The Araku train leaves Visakhapatnam, takes tunnel after tunnel, and finds coffee."),

    // Shared by the cities each fits.
    line("sea-list", Cities(SEASIDE, &[]), "The sea at {city} has never once cleared its list, and looks fine."),
    line("sea-tide", Cities(SEASIDE, &[]), "The tide at {city} goes out every day and nobody calls it a setback."),
    line("river-long-way", Cities(BY_A_RIVER, &[]), "The river at {city} takes the long way around and is never called late."),
    line("river-five-minutes", Cities(BY_A_RIVER, &[]), "A river does not finish, it keeps going. Give {city}'s five minutes after work."),
    line("hill-path", Cities(NEAR_HILLS, &[]), "A hill path near {city} turns often and still goes up. So does a good week."),
    line("rail-timetable", Cities(RAIL_TOWNS, &[]), "Trains pass through {city} all night. Somebody planned that quietly, on paper."),
    line("green-walk", Cities(GREEN, &[]), "Someone in {city} has finished a morning walk by now. Borrow the idea."),
    line("evening-snack", Cities(SNACKS, &[]), "By evening {city} smells of something frying. Finish on time and find it."),
    line("tea-stall", Cities(TEA_STALLS, &[]), "A tea stall in {city} runs all day on one stove and one order at a time."),
    line("old-market", Cities(OLD_MARKETS, &[]), "The old market in {city} looks like disorder and can find anything. So may a desk."),
    line("kerala-chips", Cities(KERALA, &[]), "Good banana chips are fried in small batches. Answer the mail that way."),
    line("sugarcane", Cities(HOT_SPRING, &[4, 5]), "Sugarcane juice in {city} goes through the press more than once. A draft can too."),
    line("corn", Cities(CORN, &[7, 8]), "Corn on the coals is a {city} monsoon habit. Turn it often and nothing burns."),
    line("after-monsoon", Cities(DRY_NOVEMBER, &[11]), "The monsoon is over in {city}. Reopen one plan that was waiting for dry roads."),
    line("cooler-evenings", Cities(DRY_NOVEMBER, &[11]), "Evenings in {city} turn cooler around now. Keep one of them for yourself."),
    line("monsoon-slack", Cities(MONSOON, &[7, 8]), "Monsoon months in {city}: keep an umbrella by the door and some slack in the plan."),
    line("monsoon-pencil", Cities(MONSOON, &[7, 8]), "Monsoon plans in {city} are best written in pencil. The good ones still happen."),
    line("monsoon-tea", Cities(MONSOON, &[7, 8]), "The monsoon is {city}'s best excuse for a second tea. The list will accept it."),
    line("late-rain-umbrella", Cities(LATE_RAIN, &[10, 11, 12]), "The rain comes late in the year to {city}. Keep an umbrella, and a loose plan."),
    line("late-rain-wait", Cities(LATE_RAIN, &[10, 11, 12]), "{city} waits most of the year for its rain. Some results take that long too."),
    line("summer-early", Cities(HOT_SPRING, &[4, 5]), "Summer in {city} rewards the early. Put the heavy task before ten."),
    line("summer-maintenance", Cities(HOT_SPRING, &[4, 5]), "Summer in {city}: something cold at four is not a break. It is maintenance."),
    line("june-shade", Cities(HOT_JUNE, &[6]), "June in {city} teaches you to walk on the shady side. Pick the easier route today."),
    line("winter-quilt", Cities(COLD_WINTER, &[12, 1]), "Quilts are persuasive in a {city} winter. Let the first task be a small one."),
    line("winter-sun", Cities(COLD_WINTER, &[12, 1]), "When the winter sun visits {city}, take one call outdoors."),
    line("winter-peanuts", Cities(COLD_WINTER, &[12, 1]), "Winter in {city} is peanuts in the shell. One at a time, and soon there is a pile."),
    line("fog-next-thing", Cities(FOG, &[12, 1]), "Fog season in {city}: what is near is clear enough. Do only the next thing."),
    line("mild-winter-walk", Cities(MILD_WINTER, &[12, 1]), "These are {city}'s kindest months. Take one call on foot."),
    line("mild-winter-early", Cities(MILD_WINTER, &[12, 1]), "{city} waits all year for these months. Leave a little early and use them."),
    line("short-spring", Cities(SPRING, &[2, 3]), "{city} has a short, good spring. Use a little of it before summer asks for you."),
    line("mangoes", Cities(MANGOES, &[5, 6]), "It is mango season in {city}. Finish on time. Some things do not keep."),

    // Days of the week.
    line("mon-train", Monday, "Monday. Even the long-distance train leaves slowly and still arrives."),
    line("mon-start", Monday, "Monday asks for a start, not a miracle{you}."),
    line("mon-properly", Monday, "Monday. Do one thing properly before opening everything else."),
    line("mon-clean-paper", Monday, "The week is clean paper{you}. Write the big thing first."),
    line("mid-quietly", Midweek, "The middle of the week is where most of the work quietly happens."),
    line("mid-drop", Midweek, "The middle of the week is a good time to drop one thing nobody needs."),
    line("mid-songs", Midweek, "Nobody writes songs about the middle of the week. Good. Fewer distractions."),
    line("mid-matters", Midweek, "The middle of the week is a fair place to ask what still matters in it."),
    line("mid-weekend", Midweek, "The weekend is near enough to see, and far enough to get something done."),
    line("fri-follow", Friday, "What you finish today will not follow you home."),
    line("fri-note", Friday, "Friday. Leave a note for Monday. Monday will not remember what you meant."),
    line("fri-finish", Friday, "Friday is for finishing. Starting can wait until it has had a weekend."),
    line("fri-close-one", Friday, "It is Friday{you}. Close one thing and let the rest sit."),
    line("fri-message", Friday, "Friday. Send the message that would otherwise come along for the weekend."),
    line("end-look-back", Weekend, "It is the weekend. The list may look at you. You need not look back."),
    line("end-second-helping", Weekend, "Weekend work is like a second helping. Take it only if you want it."),
    line("end-close-lid", Weekend, "One small task, then close the lid{you}. It is the weekend."),
    line("end-bus-ticket", Weekend, "A weekend list should fit on the back of a bus ticket."),
    line("end-monday", Weekend, "Do the one thing that would bother you on Monday. Leave Monday the rest."),
    line("day-tea", AnyDay, "Tea first, then the difficult one. The order has been tested for years."),
    line("day-two-minutes", AnyDay, "A task that takes two minutes is quicker to do than to plan."),
    line("day-pressure-cooker", AnyDay, "A pressure cooker whistles when it is ready. A list does not. Check it once."),
    line("day-tortoise", AnyDay, "The tortoise still gives interviews about it. Steady is fine{you}."),
    line("day-phone", AnyDay, "Decide what today is for before the phone rings. It will have its own ideas."),
    line("day-done", AnyDay, "Done is a good word. Use it once before lunch."),
    line("day-umbrella", AnyDay, "A plan is like an umbrella. Carry one, and do not mind if the day never needs it."),
    line("day-last-samosa", AnyDay, "Good attention is like the last samosa. Decide early who gets it."),
    line("day-best-hour", AnyDay, "The best hour of the day is the one nobody has asked for. Keep it."),
    line("day-good-hour", AnyDay, "Give the hard thing your best hour. The rest can share the others."),
];
