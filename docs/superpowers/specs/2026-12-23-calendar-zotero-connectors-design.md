# Calendar and Zotero connectors

Two read-only connectors. Neither ever writes to the service.

## Calendar

**What it links.** Any calendar that gives a private iCal address: Google Calendar,
Outlook.com, iCloud, Zoho. The tile is called "Calendar" and its line names them.

**The address is a secret.** It is kept only in the system password store, under a random
calendar id. Settings hold the id, name, colour, host and reminder choice. No command returns
the address; `Debug` prints a placeholder; every network error is mapped to our own words, so
no URL reaches a log, an event, the audit trail or a model. `webcal://` becomes `https://`;
plain `http://` is refused. Requests go through `SafeClient`: public addresses only, each
redirect checked and HTTPS, 20 s, 20 MB.

**Reading the feed.** `calcard` parses (Apache-2.0 OR MIT, maintained by Stalwart, tolerant,
knows Windows zone names). `rrule` steps through a rule (MIT OR Apache-2.0). `calcard`'s own
expansion is not used: it matches a moved occurrence without looking at the event's UID,
shares one limit between all events, and ignores a zone's own rules. Ours:

- groups by UID; an override matches on UID and original start; the highest SEQUENCE wins;
- steps in local wall time, then converts, so 09:00 stays 09:00 across a clock change. A time
  that the change skips moves forward by the gap; a time that happens twice is the first one;
- resolves a zone as IANA name, Windows name, the file's own VTIMEZONE rules, and otherwise
  shows the event in local time marked "zone unknown";
- caps each series and each window, so a hostile rule costs a bounded amount.

**Freshness.** The last good copy and its ETag/Last-Modified are kept in the app's data
folder. A refresh runs when the calendar is opened or asked about and the copy is older than
15 minutes, every 15 minutes while the calendar is on screen, hourly if reminders are on for
it, and on Refresh. Nothing runs at start-up. Each calendar shows "Updated <time>"; a failed
refresh keeps the old events and says why.

**In the app.** Linked events sit beside Shodh's own in the month and day lists, in the
calendar's colour with its name, and open read-only. `list_events` returns both; linked text
is fenced as outside content, and each event says busy or free. Linked events are not put in
the Library index. Reminders are off until chosen per calendar.

## Zotero

**Source.** Zotero's local API at `http://127.0.0.1:23119/api/` (Zotero 7 and later; setting:
Advanced, "Allow other applications on this computer to communicate with Zotero"). Only GET.
The database file is never touched.

**One listing, all versions.** `/items` returns items, attachments, notes and annotations in
every release from 7. Collections are applied by us, including subcollections. Object versions
mean different things before Zotero 10, so changes are found by content hash; the
`Last-Modified-Version` shortcut is used only when `Zotero-Server-ID` is present, and stored
state belongs to one server id.

**Two records per paper.**

- Its PDFs, indexed at their own path. Nothing is copied.
- A `zotero://` text record: reference, abstract, tags, notes, highlights. A change of
  metadata re-indexes only this one.

**Who owns a file.** The link table stores, per attachment, the indexed document and whether
Zotero added it. A file another Library source already holds, or a paper whose DOI is already
there, is linked, not indexed again. Removal deletes only documents Zotero added. If the other
source goes, the next sync indexes the file.

**Removal needs proof.** Items leave only after a complete listing from the same server id.
Closed, off, a time-out, a bad answer or another profile removes nothing.

**Citations.** Zotero's title, authors, year and DOI replace what was read from a PDF's first
page, after the cached scan, so the graph follows a correction without a re-scan.

**References.** The model picks a style from a fixed list. Zotero downloads any style it does
not have, including from a URL, so a free-form style would be a way out of the computer; in
Local-only mode only styles shipped with Zotero are offered.

## Both

- Text is outside content: fenced, flagged, never an instruction.
- Local-only mode: Zotero works; calendars keep their last copy and do not refresh.
- Logos: Zotero's terms bar use of the mark with unaffiliated products, and Google's product
  icons need its brand approval, so both tiles use neutral glyphs until the owner decides.
