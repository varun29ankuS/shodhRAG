/**
 * What the app says became of an email. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/mailOutcome.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { NOT_SENT, mailOutcome, mailWords } from '../src/features/agent/mailOutcome.ts';

const rust = (path: string) => readFileSync(new URL(`../../crates/${path}`, import.meta.url), 'utf8');
const errors = rust('shodh-mail/src/error.rs');
const smtp = rust('shodh-mail/src/smtp.rs');
const tools = rust('shodh-rag/src/connectors/email/tools.rs');
const drafts = rust('shodh-rag/src/connectors/email/drafts.rs');
const account = readFileSync(new URL('../src-tauri/src/connectors/email.rs', import.meta.url), 'utf8');
const failed = (summary: string | null) => mailOutcome({ status: 'failed', summary });
const wordsFor = (summary: string | null) => {
  const outcome = failed(summary);
  assert.ok(outcome);
  return mailWords(outcome);
};

test('nothing is said before the backend said it', () => {
  assert.equal(mailOutcome({ status: 'running', summary: null }), null);
  assert.equal(mailOutcome({ status: 'awaiting_approval', summary: null }), null);
  assert.equal(mailWords({ phase: 'sending' }), 'Sending');
  assert.deepEqual(mailOutcome({ status: 'done', summary: 'Sent' }), { phase: 'sent' });
  assert.equal(mailWords({ phase: 'sent' }), 'Sent');
});

test('each reason is one the backend gives, and is said in one to three words', () => {
  for (const [said, reason] of NOT_SENT) {
    assert.ok([errors, smtp, tools, drafts, account].some(source => source.includes(said)), `the backend no longer says "${said}"`);
    assert.equal(wordsFor(`${said}.`), `Not sent: ${reason()}`);
    assert.ok(reason().split(' ').length <= 3, reason());
  }
  assert.equal(wordsFor('The mail server did not accept the password. Ask the user to open Connectors and fix the email sign-in.'), 'Not sent: wrong password');
});

test('what may have left is never called not sent', () => {
  const broke = errors.match(/#\[error\("([^"]+)"\)\]\s*MaybeSent,/)?.[1];
  const stopped = tools.match(/"(Sending stopped unexpectedly[^"]*)"/)?.[1];
  assert.ok(broke && stopped);
  for (const summary of [broke, stopped, 'Cancelled', 'Interrupted', 'Did not complete', 'The draft is being sent.', 'There is no such draft. It may have been sent or deleted.', 'Something new', '', null]) {
    assert.deepEqual(failed(summary), { phase: 'unsure' }, String(summary));
    assert.equal(wordsFor(summary), 'Check Sent');
  }
});
