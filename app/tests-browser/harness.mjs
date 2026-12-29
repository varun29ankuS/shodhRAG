/**
 * The app in a real browser, with real clicks, taps and keys, over a stand-in for its
 * backend (`backend.mjs`). For `npm run test:browser`; it needs Google Chrome.
 *
 * A prompt here is what the backend asks, with `on`: how it looks on screen (the group it
 * is, the names of its yes and its no, and a text only it has).
 */
import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { backend } from './backend.mjs';

/** `APPROVAL_SETTLE_MS` (features/agent/approvalGuard.ts). */
export const WAIT = 700;
/** Over the wait by this much, a click is a separate one. */
export const LATER = WAIT + 150;
export const FIELD = '#ask-composer-input';

let server;
let browser;
let url;
before(async () => {
  server = await createServer({ server: { port: 5199, strictPort: true }, logLevel: 'error' });
  await server.listen();
  url = server.resolvedUrls.local[0];
  // Its microphone, for a page that may use it, is a beep once a second.
  browser = await chromium.launch({ channel: 'chrome', args: ['--use-fake-device-for-media-stream'] });
});
after(async () => {
  await browser?.close();
  await server?.close();
});

/** An ordinary prompt for something that removes data. */
export const destructive = (stepId, preview = {}) => ({
  stepId,
  tool: 'delete_task',
  label: 'Delete a task',
  tier: 'destructive',
  preview: { task: stepId, ...preview },
  on: { group: 'Approval needed: Delete a task', yes: 'Approve', no: 'Deny', mark: stepId },
});

/** In the page: the calendar starts at `at` and goes on from there. Timers are the browser's own. */
function startAt(at) {
  const Real = Date;
  const offset = at - Real.now();
  window.Date = class extends Real {
    constructor(...args) {
      if (args.length === 0) super(Real.now() + offset);
      else super(...args);
    }
    static now() {
      return Real.now() + offset;
    }
  };
}

/**
 * Opens the app over its stand-in backend, with `extra` (run in the page after it, given
 * `arg`) and then `more` (pairs of the same) for what a test adds. `context` is the browser context's options.
 */
export async function openApp(t, { context: options = {}, extra, arg, more = [], at } = {}) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 860 }, ...options });
  context.setDefaultTimeout(15_000);
  const page = await context.newPage();
  const problems = [];
  page.on('pageerror', error => problems.push(String(error)));
  t.after(() => context.close());
  if (at !== undefined) await page.addInitScript(startAt, at);
  await page.addInitScript(backend);
  if (extra) await page.addInitScript(extra, arg);
  for (const [script, given] of more) await page.addInitScript(script, given);
  await page.goto(url);
  try {
    await page.getByText('Test chat', { exact: true }).first().waitFor();
  } catch (error) {
    const shown = await page.evaluate(() => document.body.innerText.slice(0, 400));
    throw new Error(`the app did not open. Errors: ${problems.join(' | ') || 'none'}. On screen: ${shown || 'nothing'}`, { cause: error });
  }
  return { page, problems };
}

/**
 * Presses `more` until `end`, the mark under the text, is in view, `under` pixels of its
 * scroll being covered; `yes` then stands in its place, and not before. What a press led to is
 * read off the page: the button changes a frame or more after the scroll, so to count it says
 * nothing, and a click on what it was waits for a button that is gone.
 */
export async function readToEnd({ more, yes, end, under = 0 }) {
  const look = () => end.evaluate((mark, covered) => {
    let scroll = mark.parentElement;
    while (!/auto|scroll/.test(getComputedStyle(scroll).overflowY)) scroll = scroll.parentElement;
    return { inView: mark.getBoundingClientRect().top <= scroll.getBoundingClientRect().bottom - covered, top: scroll.scrollTop };
  }, under);
  let now = await look();
  while (!now.inView) {
    assert.equal(await yes.count(), 0, 'a yes before the end was on screen');
    const { top } = now;
    await more.click();
    now = await look();
    assert.ok(now.top > top, '"Show more" showed no more');
  }
  await yes.waitFor();
}

/** Opens the app, asks a question, and leaves its answer waiting at the first of `prompts`. */
export async function waitingAt(t, prompts, { touch = false, long = false } = {}) {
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
  const promptOf = prompt => page.getByRole('group', { name: prompt.on.group, exact: true });
  const button = (prompt, name) => promptOf(prompt).getByRole('button', { name: new RegExp(`^${name}\\b`) });
  const at = {
    page,
    act,
    yes: prompt => button(prompt, prompt.on.yes),
    no: prompt => button(prompt, prompt.on.no),
    answers: () => page.evaluate(() => window.shodh.answers.map(a => [a.stepId, a.approved])),
    focused: () => page.evaluate(() => document.activeElement?.textContent ?? ''),
    async arrived(prompt) {
      await promptOf(prompt).getByText(prompt.on.mark, { exact: true }).waitFor();
    },
    /** Waits until `prompt` is on screen with its yes; the middle of it. */
    async shown(prompt) {
      await at.arrived(prompt);
      await at.yes(prompt).waitFor();
      await page.evaluate(() => { window.shodh.shownAt = performance.now(); });
      const box = await at.yes(prompt).boundingBox();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    },
    /** Whether what shows the prompts is at its top, with `text` in view. */
    async startsAtTop(text) {
      const dock = page.getByTestId('approval-dock');
      if (await dock.evaluate(d => d.scrollTop) !== 0) return false;
      const [outer, inner] = [await dock.boundingBox(), await dock.getByText(text, { exact: true }).boundingBox()];
      return inner.y >= outer.y && inner.y + inner.height <= outer.y + outer.height;
    },
    /** That what was just done came within the wait: else the test would show nothing. */
    async wasEarly() {
      const ms = await page.evaluate(() => performance.now() - window.shodh.shownAt);
      assert.ok(ms < WAIT, `the browser took ${ms} ms: too late to be an immediate click`);
    },
    problems,
  };
  // The first prompt gets its time. The yes of a long one may not be in view yet.
  if (long) return at;
  at.first = await at.shown(prompts[0]);
  await page.waitForTimeout(LATER);
  return at;
}

/**
 * One answer answers one prompt. When a prompt is answered the next one takes its place at
 * once, so each test answers the first and then acts again straight away, where the second
 * one's yes now is.
 */
export function answersOneAtATime(name, prompts) {
  for (const touch of [false, true]) {
    test(`${name}: the second ${touch ? 'tap' : 'click'} answers nothing until the wait is over`, async t => {
      const at = await waitingAt(t, prompts, { touch });
      const [one, two] = prompts;
      await at.act(at.first);
      const place = await at.shown(two);
      if (one.on.group === two.on.group) {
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
      if (two.preview.review_token) {
        assert.equal(await at.page.evaluate(() => window.shodh.answers[1].reviewToken), two.preview.review_token);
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
    assert.ok((await at.focused()).startsWith(two.on.no), `the focus is on "${await at.focused()}"`);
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
