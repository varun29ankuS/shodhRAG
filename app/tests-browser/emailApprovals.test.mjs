/** The prompt that sends an email, in a browser, alone and with ordinary ones (see `harness.mjs`). */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { LATER, answersOneAtATime, destructive, waitingAt } from './harness.mjs';

const email = (stepId, lines = 2) => ({
  stepId,
  tool: 'email_send',
  label: 'Send an email',
  tier: 'destructive',
  preview: {
    review_token: `token-${stepId}`,
    email: {
      action: 'send',
      from: { name: 'Asha', address: 'asha@example.com' },
      to: [{ name: '', address: 'ravi@example.com', isNew: true, misleading: false }], cc: [], bcc: [],
      subject: `Subject ${stepId}`,
      text: Array.from({ length: lines }, (_, i) => `Line ${i + 1}`).join('\n'),
      files: [], answers: null, maybeSent: false,
    },
  },
  on: { group: 'Send this email?', yes: 'Send', no: 'Don’t send', mark: `Subject ${stepId}` },
});

answersOneAtATime('two emails', [email('one'), email('two')]);
answersOneAtATime('an ordinary prompt, then an email', [destructive('one'), email('two')]);
answersOneAtATime('an email, then an ordinary prompt', [email('one'), destructive('two')]);

test('a long email: no yes before its end was on screen for the wait, each message anew', async t => {
  const prompts = [email('one', 120), email('two', 120)];
  const at = await waitingAt(t, prompts, { long: true });
  for (const prompt of prompts) {
    await at.arrived(prompt);
    const more = at.page.getByRole('button', { name: 'Show more' });
    // Long after the prompt came: only its end counts.
    await at.page.waitForTimeout(LATER);
    assert.equal(await at.yes(prompt).count(), 0, 'a yes before the end was on screen');
    assert.ok(await at.startsAtTop(prompt.on.group), 'the message does not start at its beginning');
    let place;
    for (let i = 0; await more.count() > 0; i += 1) {
      assert.ok(i < 100, 'the end is never reached');
      const box = await more.boundingBox();
      assert.ok(box.y + box.height <= 1300, 'the buttons are out of view');
      place = { x: box.x + 10, y: box.y + box.height / 2 };
      await at.act(place);
      await at.page.waitForTimeout(30);
    }
    const before = (await at.answers()).length;
    await at.page.evaluate(() => { window.shodh.shownAt = performance.now(); });
    await at.act(place);
    await at.wasEarly();
    assert.equal((await at.answers()).length, before, 'sent by a click meant for "Show more"');
    await at.page.waitForTimeout(LATER);
    await at.yes(prompt).click();
  }
  assert.deepEqual(await at.answers(), [['one', true], ['two', true]]);
});
