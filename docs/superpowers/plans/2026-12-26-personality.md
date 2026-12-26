# Personality: funny and wise, fitted to the place and the person

**Asked for (2026-12-26):** "make it funny and wise ... context according to the location and user".
**Decided on 2026-10-28:** light humour, Indian context, English only (no Hindi or Hinglish words), "boss" is fine,
festivals and holidays, a city the user sets and that is never guessed.

## What it is

1. **Settings → Personality:** `Off / Light / Playful` (Light at first), `Name` (what Shodh calls the user, may be
   empty), `City` (a field with suggestions, may be empty). User-only. Words on screen: 1 to 3.
2. **One line under the morning brief**, chosen by code from written lines: no model. The counts stay the first thing
   said and are never changed. The same line is in the Inbox card and the desktop notification, so Rust picks it and it
   is kept with the notice.
3. **In the owner's chats**, a short passage in the system prompt: the level, the name, the city, and the limits below.
   Not in client channels (Slack, Telegram guests), Code mode, automations' results or drafted text for other people.
   Off adds nothing at all, so the prompt is byte for byte what it is today.

## Limits

- Facts, numbers, sources and money are never joked about. A line never states what Shodh does not know: no weather, no
  traffic, no mood. A season or a city's habits are fine.
- No humour in errors, lost data, approvals, reminders, meeting prep, or anything about money owed.
- Never at the user's cost: an overdue task gets kindness, not a tease.
- Nothing about religion beyond the name of the day and a greeting. A day of mourning or fasting (Muharram, Good Friday)
  gets its name and no joke. No line about caste, community, politics, gender, body, or a region's people.
- No saying is given to a real person. The lines are Shodh's own.
- One line a day at most. The same line does not come back within 60 days; when none is left, none is shown.
- "boss" only with Playful, or in Light when no name is set, and in at most one line in four.

## Choosing the line

First that applies: festival today, festival tomorrow, the shape of the day (overdue, many meetings, many due, light),
city and season, weekday. Within a group: the least recently shown, ties by the date, so a test can pin it. Values in a
line come only from the brief's own facts.

## Dates of festivals

A table in code for 2027, each row with its source (order number and date) and the states it is for. Central list: the
DoPT order of 16 July 2026. States: their own notifications. Third-party lists disagree on 2027 (Holi 22 or 23 March,
Mahanavami 8 or 9 October), so a date found only there is left out. After the table's last day no festival is named; a
test fails 60 days before that day so it is renewed. Festivals need a city; its state decides which.

## Lines (the tone; more in the same voice)

- Many meetings: "{meetings} meetings today. Treat lunch as one of them."
- Many meetings: "Between {meetings} meetings, the work would like a word with you too."
- Many due: "Start with the one you are avoiding. The rest are easier than it."
- One overdue: "One task has been waiting. It is usually smaller than the worry about it."
- Several overdue: "Nobody clears a backlog. People clear one task, and then one more."
- Mail: "Two honest lines today beat a perfect reply next week."
- Light day: "A light day. Guard it, boss. Someone will try to fill it."
- Monday: "Monday. Even the long-distance train leaves slowly and still arrives."
- Friday: "What you finish today will not follow you home."
- Bengaluru, two or more meetings: "Bengaluru rule: a meeting across town counts as two."
- Mumbai, June to September: "Mumbai in the rains: leave early, arrive philosophical."
- Delhi, December and January: "Delhi in fog season: give the road, and yourself, an extra half hour."
- Chennai, April to June: "Chennai in May teaches patience. So does your task list. Start early with both."
- Diwali tomorrow: "Diwali is tomorrow. What is not done by evening can wait for the lamps."
- Diwali: "Happy Diwali, {name}. The list will keep. The sweets will not."

## Checks

Unit tests for each limit that code can hold (one a day, 60 days, no line with Off, no festival without a city or after
the table, no joke on solemn days, values only from facts, every line under 90 characters and free of the listed
words), the prompt unchanged with Off, name and city cleaned to one short line before they enter a prompt, the settings
page in both themes, and the tour scene of the brief with a line in it.
