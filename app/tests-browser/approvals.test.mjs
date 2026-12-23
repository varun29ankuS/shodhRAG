/**
 * The app in a real browser, with real clicks, taps and keys: one answer answers one prompt.
 * When a prompt is answered the next one takes its place at once, so each test answers the
 * first and then acts again straight away, where the second one's yes now is.
 *
 * `npm run test:browser`; it needs Google Chrome.
 */
import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { backend } from './backend.mjs';

/** `APPROVAL_SETTLE_MS` (features/agent/approvalGuard.ts). */
const WAIT = 700;
/** Over the wait by this much, a click is a separate one. */
const LATER = WAIT + 150;
const FIELD = '#ask-composer-input';
const YES = { ordinary: 'Approve', email: 'Send' };
const NO = { ordinary: 'Deny', email: 'Don’t send' };

let server;
let browser;
let url;
before(async () => {
  server = await createServer({ server: { port: 5199, strictPort: true }, logLevel: 'error' });
  await server.listen();
  url = server.resolvedUrls.local[0];
  browser = await chromium.launch({ channel: 'chrome' });
});
after(async () => {
  await browser?.close();
  await server?.close();
});

const destructive = stepId => ({ stepId, tool: 'delete_task', label: 'Delete a task', tier: 'destructive', preview: { task: stepId } });
const write = stepId => ({ ...destructive(stepId), tool: 'create_task', label: 'Create a task', tier: 'write' });
const person = address => ({ name: '', address, isNew: true, misleading: false });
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
      to: [person('ravi@example.com')], cc: [], bcc: [],
      subject: `Subject ${stepId}`,
      text: Array.from({ length: lines }, (_, i) => `Line ${i + 1}`).join('\n'),
      files: [], answers: null, maybeSent: false,
    },
  },
});
const kindOf = prompt => (prompt.preview.email ? 'email' : 'ordinary');

/** Opens the app, asks a question, and leaves its answer waiting at the first of `prompts`. */
async function waitingAt(t, prompts, { touch = false, long = false } = {}) {
  const context = await browser.newContext({ viewport: { width: 1200, height: 1300 }, hasTouch: touch });
  context.setDefaultTimeout(15_000);
  const page = await context.newPage();
  const problems = [];
  page.on('pageerror', error => problems.push(String(error)));
  t.after(async () => {
    if (process.env.SHOTS) {
      mkdirSync(process.env.SHOTS, { recursive: true });
      await page.screenshot({ path: `${process.env.SHOTS}/${t.name.replace(/\W+/g, '-')}.png` });
    }
    await context.close();
  });
  await page.addInitScript(backend);
  await page.goto(url);
  await page.getByText('Test chat', { exact: true }).first().waitFor();
  const composer = page.locator(FIELD);
  await composer.fill('Go on');
  await page.evaluate(list => { window.shodh.prompts = list; }, prompts);
  await composer.press('Enter');
  const act = touch
    ? ({ x, y }) => page.touchscreen.tap(x, y)
    : ({ x, y }) => page.mouse.click(x, y);
  const promptOf = prompt => (kindOf(prompt) === 'email'
    ? page.getByTestId('email-prompt')
    : page.getByRole('group', { name: `Approval needed: ${prompt.label}` }));
  const button = (prompt, names) => promptOf(prompt).getByRole('button', { name: new RegExp(`^${names[kindOf(prompt)]}\\b`) });
  const at = {
    page,
    act,
    yes: prompt => button(prompt, YES),
    no: prompt => button(prompt, NO),
    answers: () => page.evaluate(() => window.shodh.answers.map(a => [a.stepId, a.approved])),
    focused: () => page.evaluate(() => document.activeElement?.textContent ?? ''),
    async arrived(prompt) {
      const mark = kindOf(prompt) === 'email' ? `Subject ${prompt.stepId}` : prompt.stepId;
      await promptOf(prompt).getByText(mark, { exact: true }).waitFor();
    },
    /** Waits until `prompt` is on screen with its yes; the middle of it. */
    async shown(prompt) {
      await at.arrived(prompt);
      await at.yes(prompt).waitFor();
      await page.evaluate(() => { window.shodh.shownAt = performance.now(); });
      const box = await at.yes(prompt).boundingBox();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    },
    /** That what was just done came within the wait: else the test would show nothing. */
    async wasEarly() {
      const ms = await page.evaluate(() => performance.now() - window.shodh.shownAt);
      assert.ok(ms < WAIT, `the browser took ${ms} ms: too late to be an immediate click`);
    },
    problems,
  };
  // The first prompt gets its time. The yes of a long email is not there yet.
  if (long) return at;
  at.first = await at.shown(prompts[0]);
  await page.waitForTimeout(LATER);
  return at;
}

const pairs = {
  'two ordinary prompts': [destructive('one'), destructive('two')],
  'two emails': [email('one'), email('two')],
  'an ordinary prompt, then an email': [destructive('one'), email('two')],
  'an email, then an ordinary prompt': [email('one'), destructive('two')],
};

for (const [name, prompts] of Object.entries(pairs)) {
  for (const touch of [false, true]) {
    test(`${name}: the second ${touch ? 'tap' : 'click'} answers nothing until the wait is over`, async t => {
      const at = await waitingAt(t, prompts, { touch });
      const [one, two] = prompts;
      await at.act(at.first);
      const place = await at.shown(two);
      if (kindOf(one) === kindOf(two)) {
        assert.ok(Math.abs(place.x - at.first.x) < 5 && Math.abs(place.y - at.first.y) < 5, 'the second yes is where the first was');
      }
      await at.act(place);
      await at.wasEarly();
      assert.deepEqual(await at.answers(), [['one', true]], 'the second prompt was answered unread');

      await at.page.waitForTimeout(LATER);
      assert.deepEqual(await at.answers(), [['one', true]], 'the early click was kept for later');
      assert.ok(await at.yes(two).isVisible(), 'the second prompt still asks');
      await at.act(place);
      await at.act(place);
      await at.yes(two).waitFor({ state: 'detached' });
      assert.deepEqual(await at.answers(), [['one', true], ['two', true]], 'one click, one answer');
      if (kindOf(two) === 'email') {
        assert.equal(await at.page.evaluate(() => window.shodh.answers[1].reviewToken), 'token-two');
      }
      assert.deepEqual(at.problems, []);
    });
  }

  test(`${name}: a double click answers the first only`, async t => {
    const at = await waitingAt(t, prompts);
    await at.page.mouse.dblclick(at.first.x, at.first.y, { delay: 20 });
    await at.shown(prompts[1]);
    await at.page.waitForTimeout(LATER);
    assert.deepEqual(await at.answers(), [['one', true]]);
  });

  test(`${name}: no works at once, and has the focus`, async t => {
    const [one, two] = prompts;
    let at = await waitingAt(t, prompts);
    await at.act(at.first);
    await at.shown(two);
    assert.ok((await at.focused()).startsWith(NO[kindOf(two)]), `the focus is on "${await at.focused()}"`);
    // Enter on it.
    await at.page.keyboard.press('Enter');
    await at.wasEarly();
    assert.deepEqual(await at.answers(), [['one', true], ['two', false]]);

    at = await waitingAt(t, prompts);
    await at.act(at.first);
    await at.shown(two);
    await at.no(two).click();
    await at.wasEarly();
    assert.deepEqual(await at.answers(), [['one', true], ['two', false]]);

    at = await waitingAt(t, prompts);
    await at.act(at.first);
    await at.shown(two);
    await at.page.keyboard.press('Escape');
    await at.wasEarly();
    assert.deepEqual(await at.answers(), [['one', true], ['two', false]]);
    assert.equal(await at.no(one).count(), 0);
  });

  test(`${name}: a held Enter answers the first only`, async t => {
    const at = await waitingAt(t, prompts);
    const [one, two] = prompts;
    await at.yes(one).focus();
    await at.page.keyboard.down('Enter');
    await at.shown(two);
    assert.deepEqual(await at.answers(), [['one', true]]);
    // Even with the focus on the yes, and long after the wait: held is not pressed.
    await at.yes(two).focus();
    for (let ms = 0; ms < 2 * WAIT; ms += 50) {
      await at.page.keyboard.down('Enter');
      await at.page.waitForTimeout(50);
    }
    await at.page.keyboard.up('Enter');
    assert.deepEqual(await at.answers(), [['one', true]]);
    await at.page.keyboard.press('Enter');
    await at.yes(two).waitFor({ state: 'detached' });
    assert.deepEqual(await at.answers(), [['one', true], ['two', true]]);
  });
}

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

/** Whether the top of the email prompt is inside what scrolls it. */
const startIsShown = page => page.evaluate(() => {
  const top = element => element.getBoundingClientRect().top;
  return top(document.querySelector('[data-testid=email-prompt]')) >= top(document.querySelector('[data-testid=approval-dock]')) - 1;
});

test('a long email: no yes before its end was on screen for the wait, each message anew', async t => {
  const prompts = [email('one', 120), email('two', 120)];
  const at = await waitingAt(t, prompts, { long: true });
  for (const prompt of prompts) {
    await at.arrived(prompt);
    const more = at.page.getByRole('button', { name: 'Show more' });
    // Long after the prompt came: only its end counts.
    await at.page.waitForTimeout(LATER);
    assert.equal(await at.yes(prompt).count(), 0, 'a yes before the end was on screen');
    assert.ok(await startIsShown(at.page), 'the message does not start at its beginning');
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
