/**
 * The emails the user sent with a click, and who may start the paper plane. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/outbox.test.ts
 */
import { mock, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Outbox, SENT_SHOWN_MS, foremost } from '../src/features/agent/outbox.ts';
import type { TranscriptStep } from '../src/features/agent/reducer.ts';

const BOX = { x: 10, y: 20, w: 60, h: 32 };
const step = (patch: Partial<TranscriptStep>) => ({ id: 'one', tool: 'email_send', status: 'running', summary: null, ...patch }) as TranscriptStep;
const phases = (box: Outbox) => box.read().mails.map(m => `${m.id} ${m.phase}`);

test('only a yes given by the click itself leaves', () => {
  const box = new Outbox();
  box.left('one', 'chat');
  assert.deepEqual(phases(box), [], 'a yes from the Inbox, a key or the other window');
  // The guard refused the click: nothing was taken, and nothing stays behind for the next.
  box.answer(BOX, () => {});
  box.left('one', 'chat');
  assert.deepEqual(phases(box), []);
  box.answer(BOX, () => box.left('one', 'chat'));
  assert.deepEqual(box.read().mails, [{ id: 'one', conversationId: 'chat', from: BOX, phase: 'sending' }]);
  assert.throws(() => box.answer(BOX, () => { throw new Error('no'); }));
  box.left('two', 'chat');
  assert.deepEqual(phases(box), ['one sending']);
});

test('it settles once, as its step ended', () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    const box = new Outbox();
    let told = 0;
    box.subscribe(() => { told += 1; });
    for (const id of ['one', 'two', 'three']) box.answer(BOX, () => box.left(id, 'chat'));
    box.follow({ one: step({}) });
    assert.equal(told, 3, 'nothing to tell yet');
    box.follow({ one: step({ status: 'done', summary: 'Sent' }), two: step({ status: 'failed', summary: 'The mail server could not be reached.' }), three: step({ status: 'failed', summary: 'Interrupted' }) });
    assert.deepEqual(phases(box), ['one sent', 'two notSent', 'three unsure']);
    box.settle('two', { phase: 'sent' });
    assert.deepEqual(phases(box), ['one sent', 'two notSent', 'three unsure']);
    assert.equal(foremost(box.read().mails)?.id, 'two');
    mock.timers.tick(SENT_SHOWN_MS);
    assert.deepEqual(phases(box), ['two notSent', 'three unsure'], 'a failure stays');
    box.dismiss('three');
    box.moveOn('another chat');
    assert.deepEqual(phases(box), ['two notSent']);
    box.moveOn('chat');
    assert.deepEqual(phases(box), []);
    assert.equal(foremost([]), null);
  } finally {
    mock.timers.reset();
  }
});

test('the next question does not hide a message still on its way', () => {
  const box = new Outbox();
  box.answer(BOX, () => box.left('one', 'chat'));
  box.moveOn('chat');
  assert.deepEqual(phases(box), ['one sending']);
});

test('the approval is answered first, by the guard, and nothing waits for the plane', () => {
  const read = (file: string) => readFileSync(new URL(`../src/features/${file}`, import.meta.url), 'utf8');
  for (const file of ['ask/ChatSessionContext.tsx', 'focus/FocusContext.tsx']) {
    assert.match(read(file), /if \(!approvalGuard\.answer\(stepId, approved\)\) return;\s+if \(approved\) outbox\.left\(stepId, [\w.]+\);\s+enqueue\(live, \{ type: 'local_approval', stepId, approved \}, true\);\s+api\.approve\(/, file);
  }
  assert.match(read('agent/EmailPrompt.tsx'), /if \(sends && event\.nativeEvent\.isTrusted\) \{/);
  // Loaded only when an email waits to be sent.
  const sky = read('agent/MailSky.tsx');
  assert.match(sky, /const fetchPlane = \(\) => import\('\.\/plane'\);/);
  assert.doesNotMatch(sky, /import \{[^}]*\} from '\.\/plane'/);
  assert.doesNotMatch(read('agent/outbox.ts') + read('agent/approvalGuard.ts'), /plane'|MailSky/);
});
