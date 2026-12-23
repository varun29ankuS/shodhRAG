# Email connector (design)

Date: 2026-12-23. Status: built on `feat/email`. Code: `crates/shodh-mail/` (protocols, parsing, safe text, writing),
`crates/shodh-rag/src/connectors/email/` (the assistant's tools, drafts), `app/src-tauri/src/connectors/email.rs`
(settings, password, commands), `app/src/features/connectors/Email*` (tiles, setup, page, send prompt).

## 1. What it does

Two tiles, one connector: **Gmail** (app password) and **Other email** (address, password, server). One mailbox at a time.
The assistant searches and reads mail, summarises, drafts replies, makes a task from a message (`create_task`), and
saves an attachment to the Library. Sending always asks the person, with everything that will be sent on screen.
Both tiles have an envelope: Google allows its Gmail logo only with its approval.

Not here: Outlook.com, Hotmail and Microsoft 365 (they accept only Microsoft's own sign-in), Sign in with Google,
deleting, moving, labelling, marking read, mail in automations, new-mail notifications.

## 2. Decisions

| Decision | Why |
|---|---|
| A crate of its own, `shodh-mail`, that knows nothing of Shodh. | It holds what faces hostile bytes; it builds and tests in minutes, alone. |
| `async-imap`, `lettre`, `mail-parser` 0.11, `hickory-resolver` (all MIT or Apache-2.0, maintained). | IMAP and SMTP clients run over `native-tls` (SChannel, Security.framework, OpenSSL), the TLS stack `reqwest` and the Slack socket already use, so company certificates installed on the computer work and no second TLS stack is added. `mail-parser` 1.x needs a newer Rust than the pinned 1.97.1. `lettre` sends bytes it did not build (`send_raw`). `hickory-resolver` asks the system's DNS servers for SRV and MX records, which the standard library cannot. |
| The IMAP session is private to one type that can only `EXAMINE`, `UID SEARCH`, `UID FETCH … BODY.PEEK`, `LIST`, `APPEND`. | `EXAMINE` opens a folder read-only on the server: no flag can change, whatever Shodh sends. There is no code path to `STORE`, `EXPUNGE`, `MOVE` or `COPY`. |
| Searches are built from typed fields; control characters are refused before anything is written. | A line break in a query would start a second IMAP command. |
| Connect on use, one connection a mailbox, closed after 60 s idle; a cancelled call drops its connection. | No start-up cost, and a half-read answer never reaches the next call. |
| Authentication is one type, `Credential`. | "Sign in with Google" adds a variant (an OAuth token for `XOAUTH2`) and touches nothing else. |
| Tools exist only in a chat with a mailbox connected, and are added when its session starts. | They cost no context otherwise, and nothing that starts from the base registry (automations, side threads, connector answers, the library server, Code and Creator) has them. |
| Off in Local-only mode, like every connector. The password stays; connections close at once. | One rule for the switch: Shodh does not connect out. |

## 3. Sending

The tool is `email_send { draft_id }`. The model cannot pass text to it.

1. **Offered** only in a chat started in this computer's window, not a side thread, automation, Code or Creator
   session, and not while the window can be debugged from outside.
2. **Each message** carries `RunScope::person_here`: the person typed or spoke it in this window. A phone message, a
   message the app composed, a continued answer and a run started by steering do not have it. Checked by the registry
   before the prompt and again before the tool runs.
3. **The prompt** is built from the finished message: Shodh builds the MIME bytes once (Date, Message-ID and
   attachment bytes fixed), reads them back with the parser, and shows From, every To, Cc and Bcc, subject,
   attachments with size, and the whole text. A message that does not read back as it was written is refused.
4. **Only that prompt can say yes.** `HostTool::needs_person` makes the registry put a one-time token in the prompt
   and tell the `ApprovalGate`; an approval without it (Inbox, phone, shortcut, "for this conversation") is refused
   and the prompt stays open. No mode skips it: the tool is destructive, which every mode asks for.
   While the end of a long message has not been on screen, the button reads "Show more". A yes counts only 700 ms
   after the prompt came or the one before it was answered (`approvalGuard`, every approval's), and 700 ms after the
   end of this message was first on screen; a held key never counts. A no counts at once. Tested in a real browser:
   `app/tests-browser/emailApprovals.test.mjs`.
5. **Those bytes** and that envelope go to the server. A kept message is used once, for the same call, within the
   prompt's time; it is dropped as soon as the prompt is declined, expires or is closed.
6. **The draft says it may have been sent before the first byte leaves**, on disk; if that cannot be written, nothing
   is sent. A definite refusal takes the mark back to what it was. An app that ends while sending, a connection that
   breaks after the text, and a draft that cannot be removed after the send all leave a marked draft, and the next
   prompt for it warns. Shodh does not try again by itself.

Saving a draft to the mailbox's Drafts folder (`email_save_draft`) takes the same path; its Bcc stays in it.

A chat on a paired phone can search, read and draft, and is told that sending is done on the computer.

A copy goes to the Sent folder when the provider does not keep one itself (Gmail does; elsewhere Shodh looks for the
message in Sent first and adds it only if it is not there). The step waits for it, and says so when there is no copy.

A recipient the server refuses is named in the chat and on the step, not in the logs or Activity.

## 4. Untrusted mail

- Everything from a message (names, addresses, subject, text, attachment names) is inside a fenced block with a random
  id, and a result marks the session as holding outside and private content, like a web page: desktop control asks
  before the first app, and the web tools ask before anything leaves.
- The address is shown beside the display name, and a name that contains another address is pointed out.
- HTML becomes text through a real HTML parser. Nothing is loaded. Text hidden by the sender (`display:none`, zero
  size, invisible or same-as-background colour, off-screen, `hidden`) is left out, and the model is told how much was. When a style rule that could hide text is not
  understood or not read, the model is told that not everything was looked at. Invisible
  characters are removed and counted; joiners that Indian scripts and emoji need stay. When a message has both, the
  HTML part is read, because that is what a mail app shows the person.
- **Attachments to send** must be named by the person in their own message, and must be files of the Library. An
  email asking for a file cannot pick one.
- A recipient the person did not write, and who is not in the message being answered, is marked "New".
- Saved attachments get a cleaned name inside the chosen Library folder, never a path, never over an existing file;
  only documents and pictures are saved (PDF, Word, Excel, PowerPoint, CSV, text, PNG, JPEG, GIF, WebP, TIFF), and
  only when their content is what the name says.

## 5. Finding the server

Known providers (built in) → the domain's SRV records (RFC 6186) → its MX (Google Workspace, Zoho, Microsoft 365 and
others are recognised by it) → `https://autoconfig.<domain>/mail/config-v1.1.xml` and the domain's `.well-known` path.
Only the domain is sent, never the address; Mozilla's and other directories are not used. Setup shows the servers and
the person confirms them before the password is sent; what they confirmed is what is used.

The domain, and where its web server redirects to, are somebody else's word: the web lookup connects to public
addresses only, over HTTPS, by name, without a proxy, at the first address and after every redirect. A server the person types may
be anywhere, an office network included.

TLS always, version 1.2 or later, with the system's certificate checks: direct (993, 465) or STARTTLS (143, 587). A server that refuses
STARTTLS, or signs in by itself before it, gets nothing.

## 6. What is kept

| What | Where | How long |
|---|---|---|
| Password | The system's password store | Until Disconnect |
| Address, servers | `app_settings.json` | Until Disconnect |
| Drafts | `email_drafts.json` in the app's data folder | Until sent or deleted |
| Mail | Not kept: no copy, no index, no cache | - |
| Answers, and the whole message a send prompt showed (recipients, subject, text, file names) | The conversation, like any answer | Until the conversation is deleted, which takes it out of the conversations file and of its backup |
| A prompt's finished message and its files | Memory | Until the prompt is answered or closed |
| Activity | Searches, reads, drafts, sends, refusals: counts and recipients of a send, no subject, query or text | As the log |

## 7. Limits

50 results a search (10 unless asked), 10 messages a read, 50 MB for a message or an attachment, 3 MB of a message
read for its text, 200,000 characters given to the model, 100 recipients, 20 attachments of 18 MB together, 100,000
characters of text to send, 100 drafts. Every command has a byte budget and a timeout, so a server cannot fill the memory.

## 8. Known limits

- On Windows, commands the person approves in Code mode are not sandboxed yet, so such a command could read the
  password store. The same is true of every saved key.
- Gmail does not say when 2-Step Verification is off; setup asks, and offers Google's page for it.
- A refused sign-in is not tried again by itself (repeated refusals can lock an account): the person does.
- When the conversations file was once found damaged, Shodh kept the damaged copy (`.damaged-…`); deleting a
  conversation does not look inside it.
- App passwords give access to the whole mailbox: the limits above are Shodh's, not Google's.
