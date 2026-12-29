/**
 * Several approvals of one answer as one list with one button, in a browser (see
 * `harness.mjs`): in Ask, and where Shodh comes to with it. With `SHOTS` set to a folder it
 * leaves a picture of each state there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { FIELD, LATER, WAIT, openApp, readToEnd } from './harness.mjs';
import { besideBackend } from './besideBackend.mjs';

/** In the page, after `besideBackend`: an answer that asks for several things at once. */
function togetherBackend() {
  const { shodh, beside } = window;
  const { commands } = shodh;
  /** Steps that are approved and then fail. */
  shodh.failing = [];
  /** Asked one after another: the next when the one before has run. */
  shodh.serial = [];
  /** The view each step opens when it has run, as the assistant shows what it made. */
  shodh.opens = null;
  /** How often Shodh came and spoke: its bubble opened. */
  shodh.setOuts = 0;
  new MutationObserver(changes => {
    for (const { target, oldValue } of changes) if (oldValue !== 'open' && target.dataset.shown === 'open') shodh.setOuts += 1;
  }).observe(document, { attributes: true, attributeFilter: ['data-shown'], attributeOldValue: true, subtree: true });
  shodh.ask = steps => {
    for (const { stepId, tool, label, tier = 'write', preview = {}, together } of steps) {
      shodh.agent({ type: 'step_started', stepId, parentStepId: null, tool, label, args: {}, tier, atMs: Date.now() });
      shodh.agent({ type: 'approval_requested', stepId, tool, label, tier, preview, ...(together ? { together: true } : {}) });
    }
    beside.show([...beside.items, ...steps.map(({ stepId, tool, label }) => ({
      ...beside.approval(stepId, 'session-1'), title: label, detail: `The assistant waits for your approval (${tool}).`,
      data: { sessionId: 'session-1', stepId, tool, conversationId: 'chat-1', ownPrompt: tool === 'email_send' },
    }))]);
  };
  commands.agent_approve = ({ stepId, approved, reviewToken }) => {
    shodh.answers.push({ stepId, approved, reviewToken });
    beside.show(beside.items.filter(item => item.data.stepId !== stepId));
    setTimeout(() => {
      const ok = approved && !shodh.failing.includes(stepId);
      shodh.agent({ type: 'step_finished', stepId, ok, summary: ok ? 'Done' : approved ? 'The calendar is read-only' : 'Declined', detail: null, durationMs: 1 });
      if (ok && shodh.opens) shodh.agent({ type: 'navigated', view: shodh.opens[stepId] ?? 'tasks', focus: null, target: null, label: null });
      const next = shodh.serial.shift();
      if (next) shodh.ask([next]);
    }, 20);
    return null;
  };
}

const task = (n, title, preview = {}) => ({ stepId: `task-${n}`, tool: 'create_task', label: `Add task “${title}”`, together: true, preview: { title, ...preview } });
const automation = (n, name, instruction, when) => ({
  stepId: `auto-${n}`, tool: 'create_automation', label: `Save the automation ${name}`, together: true,
  preview: { name, instruction, when, estimate: 'up to 4 model calls a run (about 22 a month)', workspaceId: null },
});
const FIVE = [
  task(1, 'Book the hall', { due: '2027-01-08', priority: 'high' }),
  task(2, 'Order the chairs', { due: '2027-01-11', priority: 'medium', notes: 'Forty, and a table for the speakers' }),
  task(3, 'Print the programme', { priority: 'low' }),
  automation(1, 'Morning papers', 'Summarise the new papers on vector search and say which one to read first.', 'Weekdays at 09:00'),
  automation(2, 'Week in review', 'List the tasks finished this week and what is still open.', 'Every week on Fri at 17:00'),
];
const MAIL = {
  stepId: 'mail', tool: 'email_send', label: 'Send an email',
  preview: { review_token: 'token-mail', email: { action: 'send', from: { name: 'Asha', address: 'asha@example.com' }, to: [{ name: '', address: 'printer@example.org', isNew: true, misleading: false }], cc: [], bcc: [], subject: 'The programme', text: 'Forty copies, please.', files: [], answers: null, maybeSent: false } },
};
const EVERY = FIVE.map(step => step.stepId);

async function open(t, { context, theme = 'dark' } = {}) {
  const { page, problems } = await openApp(t, { extra: besideBackend, more: [[togetherBackend]], context });
  if (theme === 'light') await page.getByRole('button', { name: 'Switch to light theme' }).click();
  await page.locator(FIELD).fill('Plan the reading day');
  await page.locator(FIELD).press('Enter');
  await page.waitForFunction(() => window.shodh.runId !== null);
  const card = page.getByTestId('approval-group');
  const at = {
    page,
    problems,
    card,
    bubble: page.locator('.beside-bubble[data-shown="open"]'),
    items: () => card.getByRole('listitem').count(),
    button: name => card.getByRole('button', { name, exact: true }),
    ask: steps => page.evaluate(list => window.shodh.ask(list), steps),
    set: (name, value) => page.evaluate(([key, given]) => { window.shodh[key] = given; }, [name, value]),
    answers: () => page.evaluate(() => window.shodh.answers.map(a => [a.stepId, a.approved])),
    setOuts: () => page.evaluate(() => window.shodh.setOuts),
    /** Reads the list to its end, and gives the time a yes needs. */
    async read(name) {
      await card.waitFor();
      await page.waitForTimeout(LATER);
      // Under the list are its answers (`ANSWERS_PX`, features/agent/ApprovalGroup.tsx).
      await readToEnd({ more: at.button('Show more'), yes: at.button(name), end: card.locator('> [aria-hidden]'), under: 46 });
      await page.waitForTimeout(LATER);
    },
    /** To another page than Ask, with Shodh in its corner. */
    async leave(view = 'tasks') {
      await page.evaluate(detail => window.dispatchEvent(new CustomEvent('switchTab', { detail })), view);
      await page.locator('[data-ask-body]').waitFor();
      await page.waitForFunction(() => document.querySelector('.beside-walker')?.style.visibility === '');
      await page.mouse.move(600, 8);
    },
    async settled() {
      await page.evaluate(() => Promise.allSettled(document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime)).map(a => a.finished)));
    },
    async shot(name) {
      if (!process.env.SHOTS) return;
      mkdirSync(process.env.SHOTS, { recursive: true });
      await at.settled();
      await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` });
    },
  };
  return at;
}

const yes = ids => ids.map(id => [id, true]);

for (const [width, height] of [[1280, 860], [620, 860]]) {
  for (const theme of ['dark', 'light']) {
    test(`three tasks and two automations are one stop, one list and one click, ${width} wide, ${theme}`, async t => {
      const at = await open(t, { theme, context: { viewport: { width, height } } });
      await at.leave();
      await at.ask(FIVE);
      await at.bubble.waitFor();
      await at.card.getByText('Add 3 tasks and 2 automations?', { exact: true }).waitFor();
      assert.equal(await at.items(), 5);
      // Each in full: what it is, when, and what an automation does.
      for (const words of ['Add task “Order the chairs”', 'Forty, and a table for the speakers', '2027-01-08', 'Weekdays at 09:00', 'List the tasks finished this week and what is still open.']) {
        await at.card.getByText(words, { exact: true }).waitFor();
      }
      await at.settled();
      const inWindow = await at.page.locator('.beside-card').evaluate(card => {
        const box = card.getBoundingClientRect();
        return box.left >= 0 && box.top >= 0 && box.right <= innerWidth && box.bottom <= innerHeight;
      });
      assert.ok(inWindow, 'the bubble is out of the window');
      await at.shot(`bubble-${width}-${theme}`);
      await at.read('Add all 5');
      await at.shot(`bubble-end-${width}-${theme}`);
      await at.button('Add all 5').click();
      await at.card.waitFor({ state: 'detached' });
      assert.deepEqual(await at.answers(), yes(EVERY), 'each by its own step');
      // The answer goes on, and Shodh stands there still.
      await at.page.evaluate(() => window.shodh.write('All five are in.'));
      await at.bubble.getByText('All five are in.').waitFor();
      await at.page.evaluate(() => window.shodh.finish());
      await at.bubble.waitFor({ state: 'detached' });
      assert.equal(await at.setOuts(), 1);
      assert.deepEqual(at.problems, []);
    });

    test(`the list in Ask, ${width} wide, ${theme}`, async t => {
      const at = await open(t, { theme, context: { viewport: { width, height } } });
      await at.ask(FIVE);
      await at.card.waitFor();
      await at.shot(`ask-${width}-${theme}`);
      await at.read('Add all 5');
      await at.shot(`ask-end-${width}-${theme}`);
      await at.button('Add all 5').click();
      await at.card.waitFor({ state: 'detached' });
      assert.deepEqual(await at.answers(), yes(EVERY));
      assert.deepEqual(at.problems, []);
    });
  }
}

test('an email of the same answer keeps a prompt and a click of its own', async t => {
  const at = await open(t);
  await at.leave();
  await at.ask([FIVE[0], MAIL, FIVE[1]]);
  await at.card.getByText('Add 2 tasks?', { exact: true }).waitFor();
  assert.equal(await at.card.getByText('printer@example.org').count(), 0);
  await at.page.waitForTimeout(LATER);
  await at.button('Add all 2').click();
  await at.bubble.getByText('Forty copies, please.').waitFor();
  assert.deepEqual(await at.answers(), yes(['task-1', 'task-2']));
  await at.shot('email-after');
  await at.page.waitForTimeout(LATER);
  await at.bubble.getByRole('button', { name: /^Send\b/ }).first().click();
  await at.page.waitForFunction(() => window.shodh.answers.length === 3);
  assert.deepEqual(await at.page.evaluate(() => window.shodh.answers[2]), { stepId: 'mail', approved: true, reviewToken: 'token-mail' });
  assert.equal(await at.setOuts(), 1);
  assert.deepEqual(at.problems, []);
});

test('asked one after another, with a page opened by each, it still sets out once', async t => {
  const at = await open(t);
  await at.leave('library');
  await at.set('opens', { 'auto-1': 'automations' });
  await at.set('serial', FIVE.slice(1));
  await at.ask([FIVE[0]]);
  for (const { label } of FIVE) {
    const prompt = at.bubble.getByRole('group', { name: `Approval needed: ${label}`, exact: true });
    await prompt.waitFor();
    await at.page.waitForTimeout(LATER);
    await prompt.getByRole('button', { name: 'Approve' }).click();
    await prompt.waitFor({ state: 'detached' });
  }
  assert.deepEqual(await at.answers(), yes(EVERY));
  assert.equal(await at.setOuts(), 1);
  assert.deepEqual(at.problems, []);
});

test('closed, it does not come again for the same answer; something else is still gone to', async t => {
  const at = await open(t);
  await at.leave();
  await at.ask(FIVE.slice(0, 2));
  await at.card.waitFor();
  await at.page.keyboard.press('Escape');
  await at.bubble.waitFor({ state: 'detached' });
  await at.ask(FIVE.slice(2, 4));
  await at.page.waitForTimeout(1_500);
  assert.equal(await at.setOuts(), 1);
  assert.deepEqual(await at.answers(), [], 'closing it answers nothing');
  await at.page.evaluate(() => window.beside.show([...window.beside.items, window.beside.approval('step-9', 'session-9')]));
  await at.bubble.getByText('Move “Book the hall” to Friday?').first().waitFor();
  assert.equal(await at.setOuts(), 2);
  assert.deepEqual(at.problems, []);
});

test('one that comes later joins the list, and a click means only what was there when it was pressed', async t => {
  const at = await open(t);
  await at.ask(FIVE.slice(0, 2));
  await at.button('Add all 2').waitFor();
  await at.page.waitForTimeout(LATER);
  await at.button('Add all 2').hover();
  await at.page.mouse.down();
  await at.ask([FIVE[2]]);
  await at.button('Add all 3').waitFor();
  await at.button('Add all 3').hover();
  await at.page.mouse.up();
  await at.button('Add').waitFor();
  assert.deepEqual(await at.answers(), yes(['task-1', 'task-2']));
  // The one that is left is still a list: no key says yes to it from the message field.
  await at.page.locator(FIELD).focus();
  await at.page.waitForTimeout(LATER);
  await at.page.keyboard.press('Enter');
  assert.equal((await at.answers()).length, 2);
  // And one that came just before the click is not answered unread.
  await at.ask([FIVE[3]]);
  await at.button('Add all 2').click();
  assert.equal((await at.answers()).length, 2, 'the new one had not been there long enough');
  await at.page.waitForTimeout(LATER);
  await at.button('Add all 2').click();
  await at.card.waitFor({ state: 'detached' });
  assert.deepEqual(await at.answers(), yes(['task-1', 'task-2', 'task-3', 'auto-1']));
  assert.deepEqual(at.problems, []);
});

test('the second click of a double click does not answer what takes the place of the list', async t => {
  const at = await open(t);
  const other = { stepId: 'delete', tool: 'delete_task', label: 'Delete a task', tier: 'destructive', preview: { task: 'Old' } };
  await at.ask([...FIVE.slice(0, 2), other]);
  await at.button('Add all 2').waitFor();
  await at.page.waitForTimeout(LATER);
  await at.button('Add all 2').click();
  const alone = at.page.getByRole('group', { name: 'Approval needed: Delete a task', exact: true });
  await alone.waitFor();
  await alone.getByRole('button', { name: /^Approve/ }).click();
  await at.page.waitForTimeout(100);
  assert.deepEqual(await at.answers(), yes(['task-1', 'task-2']));
  assert.deepEqual(at.problems, []);
});

test('an item taken from the list is declined at once, and the others go on; one that fails is named', async t => {
  const at = await open(t);
  await at.set('failing', ['task-1']);
  await at.ask(FIVE);
  await at.card.waitFor();
  await at.page.waitForTimeout(LATER);
  await at.card.getByRole('button', { name: 'Remove: Add task “Order the chairs”', exact: true }).dblclick();
  await at.card.getByText('Add 2 tasks and 2 automations?', { exact: true }).waitFor();
  assert.deepEqual(await at.answers(), [['task-2', false]], 'a double click takes one');
  await at.shot('ask-one-removed');
  await at.read('Add all 4');
  await at.button('Add all 4').click();
  const failed = at.page.getByTestId('approval-failed');
  await failed.getByText('Failed: Add task “Book the hall”').waitFor();
  assert.equal(await failed.getByRole('listitem').count(), 1);
  assert.deepEqual((await at.answers()).slice(1), yes(['task-1', 'task-3', 'auto-1', 'auto-2']));
  await at.shot('ask-one-failed');
  await failed.getByRole('button', { name: 'Dismiss' }).click();
  await failed.waitFor({ state: 'detached' });
  assert.deepEqual(at.problems, []);
});

test('a yes takes the place of "Show more" only once the end was on screen, and not under the same click', async t => {
  const at = await open(t);
  await at.ask([...FIVE, ...Array.from({ length: 8 }, (_, i) => task(10 + i, `Chair ${i + 1}`, { notes: 'By the window' }))]);
  const more = at.button('Show more');
  await more.waitFor();
  await at.page.waitForTimeout(LATER);
  assert.equal(await at.card.getByRole('button', { name: /^Add all/ }).count(), 0);
  const box = await more.boundingBox();
  const place = [box.x + 12, box.y + box.height / 2];
  for (let i = 0; i < 20 && await more.count() > 0; i += 1) {
    await at.page.mouse.click(...place);
    await at.page.waitForTimeout(60);
  }
  await at.button('Add all 13').waitFor();
  await at.page.mouse.click(...place);
  assert.deepEqual(await at.answers(), [], 'a click meant for "Show more"');
  await at.page.waitForTimeout(LATER);
  await at.page.mouse.click(...place);
  await at.card.waitFor({ state: 'detached' });
  assert.equal((await at.answers()).length, 13);
  assert.deepEqual(at.problems, []);
});

test('Not now and Esc decline all of it, and no key left over says yes', async t => {
  const at = await open(t);
  await at.ask(FIVE.slice(0, 2));
  await at.card.waitFor();
  assert.equal(await at.card.evaluate(card => card.contains(document.activeElement)), false, 'it took the focus');
  await at.page.waitForTimeout(LATER);
  await at.page.keyboard.press('Enter');
  await at.page.keyboard.press(' ');
  assert.deepEqual(await at.answers(), []);
  await at.button('Not now').click();
  await at.card.waitFor({ state: 'detached' });
  assert.deepEqual(await at.answers(), [['task-1', false], ['task-2', false]]);
  await at.ask(FIVE.slice(3));
  await at.card.waitFor();
  await at.page.keyboard.press('Escape');
  await at.card.waitFor({ state: 'detached' });
  assert.deepEqual((await at.answers()).slice(2), [['auto-1', false], ['auto-2', false]]);
  assert.deepEqual(at.problems, []);
});

test('by keyboard: the yes held down answers the list once', async t => {
  const at = await open(t);
  await at.ask(FIVE.slice(0, 2));
  await at.button('Add all 2').waitFor();
  await at.page.waitForTimeout(LATER);
  await at.button('Add all 2').focus();
  await at.page.keyboard.down('Enter');
  await at.ask(FIVE.slice(2, 4));
  for (let ms = 0; ms < 2 * WAIT; ms += 50) {
    await at.page.keyboard.down('Enter');
    await at.page.waitForTimeout(50);
  }
  await at.page.keyboard.up('Enter');
  assert.deepEqual(await at.answers(), yes(['task-1', 'task-2']));
  assert.deepEqual(at.problems, []);
});
