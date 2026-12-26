//! The lines under the morning brief. This is the file to edit them in.
//!
//! What a line may hold: `{meetings}`, `{due}` and `{overdue}` are the brief's own counts,
//! `{festival}` is the day's name, and `{you}` becomes ", Asha", ", boss" or nothing, so it
//! stands before a full stop.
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

    // Cities and their seasons.
    line("bengaluru-across", City("Bengaluru", &[], 2), "Bengaluru rule: a meeting across town counts as two."),
    line("bengaluru-coffee", City("Bengaluru", &[], 0), "Filter coffee first, Bengaluru style. The list has never left without you."),
    line("mumbai-rains", City("Mumbai", &[6, 7, 8, 9], 0), "Mumbai in the rains: leave early, arrive philosophical."),
    line("mumbai-local", City("Mumbai", &[], 0), "The Mumbai local waits for nobody. The list, happily, waits for you."),
    line("delhi-fog", City("Delhi", &[12, 1], 0), "Delhi in fog season: give the road, and yourself, an extra half hour."),
    line("delhi-summer", City("Delhi", &[4, 5, 6], 0), "Delhi in summer: hard work early, long walks late, water in between."),
    line("chennai-summer", City("Chennai", &[4, 5, 6], 0), "A Chennai summer teaches patience. So does a task list. Start early with both."),
    line("chennai-morning", City("Chennai", &[], 0), "Chennai knows the value of an early start. Borrow one quiet hour before the calls."),
    line("kolkata-tea", City("Kolkata", &[], 0), "In Kolkata, tea has its own place on the agenda. Keep it there."),
    line("hyderabad-biryani", City("Hyderabad", &[], 0), "Good biryani is not rushed, and neither is good work. Keep the lid on both."),
    line("pune-rains", City("Pune", &[6, 7, 8, 9], 0), "Pune in the rains was made for tea by a window. Put one on the agenda."),
    line("ahmedabad-summer", City("Ahmedabad", &[4, 5, 6], 0), "Ahmedabad in summer: the hard work before noon, the rest in the shade."),
    line("kochi-monsoon", City("Kochi", &[6, 7, 8], 0), "Kochi in the monsoon: carry an umbrella, and one plan that can move."),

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
