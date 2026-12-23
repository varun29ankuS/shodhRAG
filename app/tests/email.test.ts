/**
 * The email connector's words and rules: every problem has one thing to do, the setup sends
 * a password only to servers that were shown, and the prompt before a message is sent shows
 * all of it or offers no yes. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/email.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  EMPTY_EMAIL_WIZARD,
  activityLine,
  afterLookup,
  connectRequest,
  emailError,
  emailPill,
  emailSteps,
  emailTileAction,
  looksLikeAddress,
  problemOf,
  serverOf,
  type EmailLookup,
  type EmailStatus,
} from '../src/features/connectors/emailModel.ts';
import { EMAIL_TABS, connectorFocus, parseConnectorTarget } from '../src/features/connectors/navigation.ts';
import { emailPreview, isEmailPreview, onlyInItsPrompt, revealInMail } from '../src/features/agent/emailPreview.ts';
import { reviewTokenFor } from '../src/features/agent/reviewList.ts';
import { actionsFor } from '../src/features/inbox/model.ts';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const GOOGLE_PAGE = 'https://myaccount.google.com/apppasswords';

const connected: EmailStatus = {
  state: 'connected', address: 'asha@example.com', name: 'Asha', provider: 'Gmail', gmail: true,
  imap: { host: 'imap.gmail.com', port: 993, security: 'tls' }, smtp: { host: 'smtp.gmail.com', port: 465, security: 'tls' },
  user: 'asha@example.com', connectedAt: null, problem: null, appPasswordPage: GOOGLE_PAGE, twoStepPage: null, drafts: 0,
};
const none: EmailStatus = { ...connected, state: 'not_connected', address: null, gmail: false, provider: null, imap: null, smtp: null, user: null, appPasswordPage: null };

test('every problem the backend names has words and one button', () => {
  const rust = read('../../crates/shodh-mail/src/error.rs');
  const signIn = /pub fn needs_sign_in[\s\S]*?matches!\(([\s\S]*?)\n {8}\)/.exec(rust);
  assert.ok(signIn);
  const names = [...signIn[1].matchAll(/Self::(\w+)/g)].map(m => m[1]);
  names.push('RateLimited', 'Offline', 'NoSuchServer', 'Timeout', 'NotSecure', 'NoTls');
  for (const name of names) {
    const code = new RegExp(`Self::${name} => "(\\w+)"`).exec(rust)?.[1];
    assert.ok(code, name);
    const problem = problemOf(code, null, connected);
    assert.notEqual(problem.title, problemOf('unheard_of', null, connected).title, code);
    assert.ok(problem.title && problem.help && problem.label, code);
    // Titles and buttons are a few words.
    assert.ok(problem.title.split(' ').length <= 4 && problem.label.split(' ').length <= 3, `${problem.title} / ${problem.label}`);
  }
});

test('the button does something that exists for that provider', () => {
  assert.equal(problemOf('app_password_needed', null, connected).action, 'app_password');
  assert.equal(problemOf('app_password_needed', null, none).action, 'password');
  assert.equal(problemOf('imap_off', null, connected).action, 'imap_page');
  assert.equal(problemOf('imap_off', null, none).action, 'retry');
  assert.match(problemOf('wrong_password', null, connected).help, /app password/);
  assert.equal(problemOf('failed', 'Disk full', none).help, 'Disk full');
  assert.deepEqual(emailError({ code: 'offline', message: 'x' }), { code: 'offline', message: 'x' });
  assert.deepEqual(emailError('Disk full'), { code: 'failed', message: 'Disk full' });
});

test('one mailbox shows on its own tile only', () => {
  assert.equal(emailPill(connected, 'gmail').label, 'Connected');
  assert.equal(emailPill(connected, 'gmail').team, 'asha@example.com');
  assert.equal(emailTileAction(connected, 'gmail'), 'Manage');
  assert.equal(emailPill(connected, 'email').label, 'Not connected');
  assert.equal(emailTileAction(connected, 'email'), 'Connect');
  const refused = emailPill({ ...connected, state: 'problem', problem: 'expired' }, 'gmail');
  assert.deepEqual([refused.label, refused.reason], ['Needs attention', 'Password expired']);
  assert.equal(emailPill({ ...connected, state: 'local_only' }, 'gmail').reason, 'Local-only mode');
});

const found: EmailLookup = {
  kind: 'found', provider: 'google', providerName: 'Gmail', imap: connected.imap!, smtp: connected.smtp!,
  user: 'asha@example.com', appPasswordPage: GOOGLE_PAGE, twoStepPage: null,
};

test('the setup goes on only with servers to show, and says what it does not support', () => {
  const start = { ...EMPTY_EMAIL_WIZARD, address: ' asha@example.com ' };
  assert.equal(connectRequest(start, 'gmail'), null, 'no servers yet');
  const next = afterLookup(start, found);
  assert.equal(next.step, 2);
  const request = connectRequest(next, 'gmail');
  assert.deepEqual(request, {
    address: 'asha@example.com', name: '', user: 'asha@example.com', imap: connected.imap, smtp: connected.smtp, provider: 'google', gmail: true,
  });
  // Servers typed over the found ones are not the provider's any more.
  const other = connectRequest({ ...next, imap: { host: 'mail.example.net', port: '993', security: 'tls' } }, 'email');
  assert.equal(other?.provider, null);
  assert.equal(afterLookup(start, { kind: 'unsupported', provider: 'microsoft' }).step, 1);
  const unknown = afterLookup(start, { kind: 'unknown', user: 'asha@example.com' });
  assert.equal(unknown.step, 2);
  assert.equal(connectRequest(unknown, 'email'), null, 'the servers are still to be typed');
  assert.ok(!('password' in EMPTY_EMAIL_WIZARD), 'the setup kept in the view holds no password');
  for (const tile of ['gmail', 'email'] as const) assert.deepEqual(emailSteps(tile).map(s => s.step), [1, 2, 3]);
});

test('addresses and servers are checked as they are typed', () => {
  for (const good of ['a@example.com', 'a.b+c@mail.example.co.in']) assert.ok(looksLikeAddress(good), good);
  for (const bad of ['', 'a', 'a@b', 'a b@example.com', 'a@example.com, b@example.com', 'A <a@example.com>']) assert.ok(!looksLikeAddress(bad), bad);
  assert.deepEqual(serverOf({ host: ' imap.example.com ', port: '143', security: 'starttls' }), { host: 'imap.example.com', port: 143, security: 'starttls' });
  for (const [host, port] of [['imap', '993'], ['https://imap.example.com', '993'], ['imap.example.com', '0'], ['imap.example.com', '9x'], ['imap.example.com', '70000']]) {
    assert.equal(serverOf({ host, port, security: 'tls' }), null, `${host}:${port}`);
  }
});

const person = (address: string) => ({ name: 'R', address, isNew: false, misleading: false });
const message = {
  review_token: 't1',
  email: {
    action: 'send', from: { name: 'Asha', address: 'asha@example.com' }, to: [person('ravi@example.com')], cc: [person('c@example.com')],
    bcc: [person('b@example.com')], subject: 'Hello', text: 'Line 1\nLine 2', files: [{ name: 'a.pdf', size: 10 }], answers: null, maybeSent: false,
  },
};

test('the prompt shows the whole message, or offers no yes', () => {
  const mail = emailPreview(message);
  assert.ok(mail);
  assert.deepEqual([mail.to, mail.cc, mail.bcc].map(list => list[0].address), ['ravi@example.com', 'c@example.com', 'b@example.com']);
  assert.equal(mail.text, message.email.text);
  for (const missing of ['to', 'cc', 'bcc', 'subject', 'text', 'files', 'from', 'action'] as const) {
    const cut = { ...message, email: { ...message.email, [missing]: undefined } };
    assert.equal(emailPreview(cut), null, missing);
    assert.ok(isEmailPreview(cut), 'still a mail prompt, with only a No');
  }
  assert.equal(emailPreview({ ...message, email: { ...message.email, bcc: [{ name: 'No address' }] } }), null);
  assert.equal(reviewTokenFor(message, emailPreview(message) !== null), 't1');
  assert.equal(reviewTokenFor(message, false), undefined);
  // The prompt draws every list, and its No has the focus.
  const prompt = read('../src/features/agent/EmailPrompt.tsx');
  for (const part of ['mail.to}', 'mail.cc}', 'mail.bcc}', 'mail.subject', 'mail.files.map', 'mail.text']) assert.ok(prompt.includes(part), part);
  assert.match(prompt, /noRef\.current\?\.focus/);
  assert.doesNotMatch(prompt, /\.slice\(|truncate|line-clamp/);
  // One scroll area, buttons in view, and a yes only after the end of the message was.
  assert.doesNotMatch(prompt, /max-h-|overflow-y/);
  assert.match(prompt, /sticky bottom-0/);
  assert.match(prompt, /if \(!seen\) \{[^}]*showMore\([\s\S]*?\} else if \(performance\.now\(\) - movedAt\.current > DOUBLE_CLICK_MS\) \{\s*onYes\?\.\(\);/);
  assert.equal(prompt.split('onYes?.()').length - 1, 1, 'one way to say yes');
  assert.match(prompt, /onClick=\{press\}/);
  assert.match(prompt, /event\.repeat\) event\.preventDefault/);
  assert.ok(prompt.indexOf('ref={endRef}') > prompt.indexOf('ref={footerRef}'));
  // Another message starts unseen.
  assert.match(read('../src/features/agent/ApprovalPrompt.tsx'), /<EmailPrompt\s+key=\{token/);
});

test('no key and no Inbox button says yes to a message', () => {
  assert.ok(onlyInItsPrompt(message));
  assert.ok(!onlyInItsPrompt({ review_token: 't', changed_without_review: [] }));
  for (const file of ['../src/features/ask/AskView.tsx', '../src/components/shell/DockPanel.tsx']) {
    assert.match(read(file), /onApprove=\{\w+\?\.tier === 'write' && !onlyInItsPrompt\(/, file);
  }
  assert.deepEqual(actionsFor({ kind: 'approval', status: 'needs_you', data: { ownPrompt: true } }), { primary: null, secondary: 'deny' });
  assert.equal(actionsFor({ kind: 'approval', status: 'needs_you', data: { ownPrompt: false } }).primary, 'approve');
});

test('hidden characters show, and the joiners Indian scripts need do not', () => {
  const hindi = 'क्\u200dष और नमस्\u200cते';
  assert.equal(revealInMail(hindi), hindi);
  assert.equal(revealInMail('pay\u202egnp.exe\u200b'), 'pay⟨U+202E⟩gnp.exe⟨U+200B⟩');
});

test('activity says what was done and to whom', () => {
  assert.equal(activityLine({ at: '', action: 'send', ok: true, to: ['a@example.com', 'b@example.com'], error: null }), 'Sent · a@example.com, b@example.com');
  assert.equal(activityLine({ at: '', action: 'send', ok: false, to: [], error: 'offline' }), 'Not sent');
  assert.equal(activityLine({ at: '', action: 'something_new', ok: true, to: [], error: null }), 'something new');
});

test('the assistant opens both pages at their tabs', () => {
  for (const connector of ['gmail', 'email'] as const) {
    assert.deepEqual(connectorFocus(connector), { connector, tab: null });
    for (const tab of EMAIL_TABS) assert.deepEqual(connectorFocus(`${connector}:${tab}`), { connector, tab });
    assert.equal(connectorFocus(`${connector}:people`), null);
    assert.deepEqual(parseConnectorTarget({ connector, tab: 'drafts' }), { connector, tab: 'drafts' });
  }
});
