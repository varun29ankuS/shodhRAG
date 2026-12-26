/** The ordinary approval prompts, in a browser (see `harness.mjs`). */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { FIELD, LATER, WAIT, answersOneAtATime, destructive, waitingAt } from './harness.mjs';

const write = stepId => ({
  ...destructive(stepId),
  tool: 'create_task',
  label: 'Create a task',
  tier: 'write',
  on: { ...destructive(stepId).on, group: 'Approval needed: Create a task' },
});

answersOneAtATime('two ordinary prompts', [destructive('one'), destructive('two')]);

test('two changes: Enter answers one, in the prompt and in the message field', async t => {
  const prompts = [write('one'), write('two'), write('three')];
  const at = await waitingAt(t, prompts);
  // The field had the focus when the prompt came, and keeps it.
  const inField = () => at.page.locator(FIELD).evaluate(field => field === document.activeElement);
  assert.ok(await inField());
  const hold = async () => {
    for (let ms = 0; ms < 2 * WAIT; ms += 50) {
      await at.page.keyboard.down('Enter');
      await at.page.waitForTimeout(50);
    }
    await at.page.keyboard.up('Enter');
  };
  await hold();
  assert.deepEqual(await at.answers(), [['one', true]]);
  assert.ok(await inField());
  // From the prompt's own button, the next one's yes gets the focus.
  await at.yes(prompts[1]).focus();
  await hold();
  await at.shown(prompts[2]);
  assert.deepEqual(await at.answers(), [['one', true], ['two', true]]);
  assert.match(await at.focused(), /^Approve/);
});

test('two long prompts: the second opens at its start, not where the first was left', async t => {
  const rows = Object.fromEntries(Array.from({ length: 40 }, (_, i) => [`row${i + 1}`, `Value ${i + 1}`]));
  const [one, two] = [destructive('one', rows), destructive('two', rows)];
  const at = await waitingAt(t, [one, two], { long: true });
  await at.arrived(one);
  await at.page.waitForTimeout(LATER);
  // The click scrolls down to the button, as a person does.
  await at.yes(one).click();
  await at.arrived(two);
  await at.page.waitForTimeout(LATER);
  assert.ok(await at.startsAtTop(two.label), 'the second prompt opens past its title');
});
