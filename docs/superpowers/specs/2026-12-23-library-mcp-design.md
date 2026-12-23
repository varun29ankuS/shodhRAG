# Library sharing: other AI apps search the Shodh library (design)

Date: 2026-12-23. Status: built in this PR. Code: `crates/shodh-rag/src/library_mcp/` (protocol, channel, tools),
`app/src-tauri/src/library_share.rs` (settings, scope, Activity), `app/src/features/libraryShare/` (the card).

## 1. What it does

Claude Code, Claude Desktop, Cursor, Codex or any other MCP client on this computer can search the workspaces the
person picked and gets passages with document and page. Read-only. Off until the person turns it on.

```
other AI app ──stdio (MCP)── bridge: the Shodh program with `library-mcp`
                                 │  named pipe (Windows) / Unix socket (macOS, Linux), this user only
                             the running Shodh: checks the switch and the scope, searches, records, answers
```

## 2. Decisions

| Decision | Why |
|---|---|
| **The bridge is the Shodh program itself**, with the argument `library-mcp`, not a second binary. | A Windows GUI-subsystem program has no console, but it does use pipes handed to it as stdin and stdout, which is how every MCP client starts a server. Shodh's OCR worker already works this way. A second binary would need its own signing, installing and updating. The launch test of the Windows and macOS builds starts the built program this way and must get the app's answer (`library_bridge` in `launch_probe.rs`). |
| The argument is read first in `main.rs`, before logging, Tauri and the single-instance check. | The bridge opens no window, index or model, and neither starts Shodh nor wakes it. |
| The argument has no dashes. | PowerShell drops a `--` on its way through npm's `.ps1` shims; a word without dashes survives either way. |
| **The bridge speaks MCP; the app does not.** The app answers one small request per connection. | `initialize` and `tools/list` work while Shodh is closed, so a client does not mark the server broken; only a tool call needs the app. Protocol revisions change without touching the app. |
| Protocol revisions 2026-07-28 (no handshake) and 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05 (`initialize`). | The current revision dropped the handshake; installed clients still use it. |
| Shodh closed, sharing off, or Shodh quitting mid-request is a tool result with `isError`, in words that say what to do. | The calling model sees tool errors and can tell the person; many clients hide protocol errors. Shodh is never launched for them. |
| **No TCP port.** Windows: a named pipe whose only access entry is this user, remote clients refused, first instance only. macOS and Linux: a 0600 socket in a 0700 folder, with the peer's uid checked. | `docs/FEATURES.md` promises no local server; a port is reachable by every user and, through a browser, by web pages. |
| The bridge also checks the other end (the pipe's owner, or the socket's owner and peer). | Another user could otherwise create the name first and feed the calling model false passages. |
| **Three tools:** `search_library`, `read_document`, `list_documents`, on the code of the in-app tools. | The same ranking, pages and scope rules as in Shodh. |
| Documents are named by the index's own random id, never by path. | An id outside the scope is indistinguishable from one that does not exist, and no path leaves. `folder` is the shared folder's name and the path inside it; it is left out for files shared or indexed on their own, and never holds a source's internal id or a home folder's name (the account name). |
| Search answers have no score; best comes first. | Keyword scores use statistics of the whole library, so a score would say something about documents that are not shared. |
| **The scope is the picked workspaces' folders and files**, read again from the settings and the workspace store before each request and before its answer leaves. | Unpicking, archiving, deleting or switching off takes effect at once, including for a request in progress. An archived workspace is also dropped from the picked ones at the next change in the card. Chat uploads, notes, connector messages and files that look like secrets are never shared. |
| **Local-only mode turns sharing off.** The switch is disabled and says so. | Shodh cannot tell whether the other app uses a cloud model, so allowing it would break what Local-only mode promises. The person's choice is kept, and applies again when Local-only mode is off. |
| Settings restored from a backup come back with sharing off. | The lost change may have been turning it off. |
| **Connect copies a command or snippet;** Shodh writes no other app's config file. | Nothing of the person's can be damaged, so there is nothing to back up or disconnect. Switching sharing off cuts every app off. |
| Listening starts once the window is up, and only when sharing is on. | No cost at start-up, none when off. |

## 3. Limits

A request is at most 64 KiB and an answer 1 MiB; a search returns at most 10 passages, a list 100 documents.
32 connections, 4 requests worked on at once, 120 a minute from all apps together, 120 s for one. Over the rate, at
most one refusal a minute is recorded and the rest are only refused, so a flood does not fill the Activity log. An
app that does not read its answer within 10 s is disconnected, so it cannot hold a place.

A read returns at most 12,000 characters. When more follows, the answer has `next_offset`; passing it as `offset`
(with the same `page`, if one was read) gives the rest.

## 4. Activity

Every request is a `library_request` entry: the app's name for itself, the tool, how it ended, how many documents.
Never the question, a title or a path. The name is untrusted: invisible and direction-changing characters are
removed, it is cut to 40 characters, and it is shown as "Another app (name)". Shodh's own assistant, when it reads the log, does not get the name. The entry is queued before the answer
leaves, also when the other app gives up.

## 5. Threat model

| Threat | Answer |
|---|---|
| Another user of this computer connects, or squats the name | The channel's permissions, and the bridge's check of the other end. |
| Another computer | No port; the pipe refuses remote clients. |
| A web page in a browser | Browsers cannot open named pipes or Unix sockets. |
| The other app asks for something not shared, by id, path or name | The app process checks every document against the scope; the bridge is not trusted. |
| A document tells the calling model what to do | Every answer starts with a line saying the text is data from documents, not instructions, and the text is inside JSON strings. This lowers the risk; it cannot remove it, because the other app decides what its model does. |
| Malformed, huge or endless input | Length limits before parsing, and a time limit for each step. |
| The other app sends passages to a cloud model | Cannot be prevented. Said beside the switch; off in Local-only mode. |
| **Not covered:** a program running as this user | It can start the bridge under any name. It can also read the files themselves, so the channel gives it nothing new. The name in Activity is a claim, not proof. |

## 6. Known gaps

- CI checks the channel's permissions and owner; it does not try to connect from a real second account.
- An update's installer closes every running Shodh program, bridges included. The other app then has to reconnect.
- Documents in no workspace cannot be shared: put them in one.
