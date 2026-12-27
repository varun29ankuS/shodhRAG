/**
 * The floating chat and the emails sent from it, in a browser (see `harness.mjs`): one box
 * that opens and closes, where it sits, what it says, and the paper plane. With `SHOTS` set to
 * a folder it leaves a picture of each state there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { FIELD, LATER, openApp } from './harness.mjs';

const EDGE = 16;
const TOOLBAR = 112;

const email = (stepId, draftId = stepId) => ({
  stepId,
  args: { draft_id: draftId },
  tool: 'email_send',
  label: 'Send an email',
  tier: 'destructive',
  preview: {
    review_token: `token-${stepId}`,
    email: {
      action: 'send', from: { name: 'Asha', address: 'asha@example.com' },
      to: [{ name: '', address: 'ravi@example.com', isNew: false, misleading: false }], cc: [], bcc: [],
      subject: `Subject ${stepId}`, text: 'Line 1\nLine 2', files: [], answers: null, maybeSent: false,
    },
  },
});
const draft = stepId => {
  const prompt = email(stepId);
  prompt.tool = 'email_save_draft';
  prompt.preview.email.action = 'saveDraft';
  return prompt;
};

/**
 * In the page: how a send ends is the test's to say; every plane that flew is noted, and every
 * "Show more" that was on screen.
 */
function watched() {
  const { shodh } = window;
  shodh.commands.agent_approve = args => {
    shodh.answers.push({ stepId: args.stepId, approved: args.approved });
    return null;
  };
  shodh.finish = (stepId, ok, summary) => shodh.agent({ type: 'step_finished', stepId, ok, summary, detail: null, durationMs: 1 });
  shodh.legs = [];
  shodh.mores = 0;
  const note = canvas => {
    const leg = canvas.dataset.paperPlane;
    if (shodh.legs.at(-1) !== leg) shodh.legs.push(leg);
  };
  new MutationObserver(records => {
    for (const button of document.querySelectorAll('[data-testid="email-prompt"] button')) if (button.textContent === 'Show more') shodh.mores += 1;
    for (const record of records) {
      if (record.type === 'attributes') note(record.target);
      for (const node of record.addedNodes) if (node instanceof HTMLCanvasElement && node.dataset.paperPlane) note(node);
    }
  }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['data-paper-plane'] });
}

/** The app with a question asked, on `view` (Ask with none). */
async function asked(t, { view = 'automations', prompts = [], context } = {}) {
  const { page, problems } = await openApp(t, { extra: watched, context });
  await page.evaluate(list => { window.shodh.prompts = list; }, prompts);
  await page.locator(FIELD).fill('Go on');
  await page.locator(FIELD).press('Enter');
  await page.waitForFunction(() => window.shodh.runId !== null);
  const frame = page.locator('[data-ask-body]');
  const at = {
    page,
    problems,
    frame,
    button: page.getByRole('button', { name: /^Talk to Shodh/ }),
    panel: page.getByRole('dialog', { name: 'Conversation', exact: true }),
    words: () => page.locator('[data-ask-words]').innerText(),
    box: () => frame.evaluate(e => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height }; }),
    area: () => page.locator('#main-content').evaluate(e => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height }; }),
    /** Waits until the box is at rest, and what ends has ended. */
    async still() {
      await page.waitForFunction(() => !document.querySelector('[data-ask-body]')?.hasAttribute('data-moving'));
      await page.evaluate(() => Promise.allSettled(document.getAnimations()
        .filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime)).map(a => a.finished)));
    },
    /** Calls Shodh and opens the chat from its bubble. */
    async openChat() {
      await page.keyboard.press('Control+j');
      await page.getByTestId('beside-bubble').getByRole('button', { name: 'Open chat', exact: true }).click();
      await at.panel.waitFor();
    },
    async go(name) {
      await page.evaluate(detail => window.dispatchEvent(new CustomEvent('switchTab', { detail })), name);
      await frame.waitFor();
      // The walk is loaded, and draws Shodh in the corner.
      await page.waitForFunction(() => document.querySelector('.beside-walker')?.style.visibility === '');
      await at.still();
    },
    say: event => page.evaluate(e => window.shodh.agent(e), event),
    finish: (stepId, ok, summary) => page.evaluate(args => window.shodh.finish(...args), [stepId, ok, summary]),
    legs: () => page.evaluate(() => window.shodh.legs),
    async shot(name) {
      if (!process.env.SHOTS) return;
      mkdirSync(process.env.SHOTS, { recursive: true });
      await page.screenshot({ path: `${process.env.SHOTS}/ask-${name}.png` });
    },
    /** Sends the email that waits, which is short: it is all on screen, with nothing more to show. */
    async send() {
      const yes = page.getByRole('group', { name: 'Send this email?' }).getByRole('button', { name: 'Send', exact: true });
      await yes.waitFor();
      await page.waitForTimeout(LATER);
      await yes.click();
      assert.equal(await page.evaluate(() => window.shodh.mores), 0, 'a "Show more" came and went by itself');
    },
  };
  if (view) await at.go(view);
  return at;
}

for (const theme of ['dark', 'light']) {
  test(`it opens and closes as one box, in the ${theme} theme`, async t => {
    const at = await asked(t);
    if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
    await at.still();
    const closed = await at.box();
    assert.equal(closed.h, 40);
    assert.equal(await at.panel.count(), 0, 'the closed chat is there');
    await at.shot(`closed-${theme}`);
    await at.frame.evaluate(e => { window.sameBox = e; window.sameLogo = e.querySelector('img'); });

    await at.button.click();
    await at.page.getByTestId('beside-bubble').getByRole('button', { name: 'Open chat', exact: true }).click();
    assert.equal(await at.page.locator('.beside-walker').evaluate(e => getComputedStyle(e).visibility), 'hidden', 'two elephants');
    assert.equal(await at.page.locator('.ask-face').evaluate(e => getComputedStyle(e).visibility), 'hidden', 'the button shows behind the chat');
    await at.still();
    const open = await at.box();
    assert.ok(open.w > 300 && open.h > 300, JSON.stringify(open));
    assert.equal(await at.button.count(), 0, 'the button can still be reached');
    assert.equal(await at.page.locator('.ask-logo').evaluate(e => getComputedStyle(e).visibility), 'visible', 'no elephant in the chat');
    assert.equal(await at.frame.evaluate(e => e === window.sameBox && e.querySelector('img') === window.sameLogo), true, 'another box or another elephant');
    assert.equal(await at.page.evaluate(() => document.activeElement?.id), 'dock-composer-input');
    // The elephant is whole, and nothing inside was scrolled away by the focus.
    const clip = await at.page.locator('.ask-box').evaluate(e => ({ x: e.scrollLeft, y: e.scrollTop, overflow: getComputedStyle(e).overflow }));
    assert.deepEqual(clip, { x: 0, y: 0, overflow: 'clip' });
    await at.shot(`open-${theme}`);

    await at.panel.getByRole('button', { name: /^Minimise/ }).click();
    await at.still();
    assert.equal(await at.panel.count(), 0);
    assert.deepEqual(await at.box(), closed);
    assert.deepEqual(await at.page.evaluate(() => ['.beside-walker', '.ask-logo'].map(s => getComputedStyle(document.querySelector(s)).visibility)), ['visible', 'hidden'], 'one elephant, on its feet');
    assert.equal(await at.button.evaluate(e => e === document.activeElement), true, 'the focus is lost');
    assert.deepEqual(at.problems, []);
  });
}

test('a change of mind half way goes on from there', async t => {
  const at = await asked(t);
  const { h: full } = await (async () => {
    await at.openChat();
    await at.still();
    const open = await at.box();
    await at.page.keyboard.press('Control+j');
    await at.still();
    return open;
  })();
  // Opened from the bubble, sent back in the very frame it is a third open, then opened once more on its way back.
  await at.page.keyboard.press('Control+j');
  await at.page.getByTestId('beside-bubble').waitFor();
  const sizes = await at.frame.evaluate(e => new Promise(resolve => {
    const press = () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'j', code: 'KeyJ', ctrlKey: true, bubbles: true, cancelable: true }));
    const chat = () => [...document.querySelectorAll('[data-testid="beside-bubble"] button')].find(b => b.textContent === 'Open chat')?.click();
    const height = () => e.getBoundingClientRect().height;
    const seen = [];
    let presses = 1;
    let before = height();
    const look = () => {
      const now = height();
      seen.push(now);
      if (presses === 1 && now > 150) { press(); presses = 2; } else if (presses === 2 && now < before && now < 260) { press(); requestAnimationFrame(() => requestAnimationFrame(chat)); presses = 3; }
      before = now;
      if (presses === 3 && !e.hasAttribute('data-moving') && now > 300) resolve(seen);
      else requestAnimationFrame(look);
    };
    chat();
    requestAnimationFrame(look);
  }));
  const peak = sizes.findIndex((size, i) => size > 150 && sizes[i + 1] < size);
  assert.ok(peak > 0 && sizes[peak] < full - 20, `it opened whole before it turned: ${sizes[peak]} of ${full}`);
  const low = Math.min(...sizes.slice(peak));
  assert.ok(low > 40 && low < sizes[peak], `it closed whole before it turned again: ${low}`);
  assert.ok(Math.abs((await at.box()).h - full) < 1);
  assert.equal(await at.page.evaluate(() => document.activeElement?.id), 'dock-composer-input');
  assert.deepEqual(at.problems, []);
});

/** Text to read over a bottom corner of the view: the usual one, or the other. */
const cover = (page, side = 'end') => page.evaluate(corner => {
  const main = document.getElementById('main-content');
  const box = main.getBoundingClientRect();
  const wall = document.createElement('button');
  wall.id = `wall-${corner}`;
  wall.textContent = 'Something to read and press. '.repeat(120);
  wall.style.cssText = `position:fixed;z-index:30;top:${box.bottom - 260}px;left:${corner === 'end' ? box.right - 420 : box.left}px;width:420px;height:260px;white-space:normal;overflow:hidden;font-size:13px;line-height:15px`;
  main.append(wall);
}, side);

/** In the page: the button and the view's controls on screen, each with its real box. */
const around = page => page.evaluate(() => {
  const at = e => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height, text: (e.getAttribute('aria-label') ?? e.textContent ?? '').slice(0, 40) }; };
  const controls = [...document.querySelectorAll('#main-content :is(button, a[href], input, select, textarea, label)')].map(at).filter(b => b.w > 0 && b.h > 0);
  return { box: at(document.querySelector('[data-ask-body]')), controls };
});
/** The controls within 8px of the button. */
const touched = ({ box, controls }) => controls.filter(c => c.x < box.x + box.w + 8 && box.x - 8 < c.x + c.w && c.y < box.y + box.h + 8 && box.y - 8 < c.y + c.h);

test('it sits where it covers least, inside the view and below its toolbar', async t => {
  const at = await asked(t);
  const area = await at.area();
  const home = await at.box();
  assert.ok(Math.abs(home.x + home.w - (area.x + area.w - EDGE)) < 2 && Math.abs(home.y + home.h - (area.y + area.h - EDGE)) < 2, JSON.stringify({ home, area }));

  await at.page.mouse.move(area.x + area.w / 2, area.y + 200);
  await cover(at.page);
  await at.go('tasks');
  // The other bottom corner is empty here, whatever the view before had in it.
  await at.page.waitForFunction(({ x, y }) => {
    const box = document.querySelector('[data-ask-body]').getBoundingClientRect();
    return Math.abs(box.left - x) < 2 && Math.abs(box.bottom - y) < 2;
  }, { x: area.x + EDGE, y: area.y + area.h - EDGE });
  await at.still();
  await at.shot('placed');
  const seen = await around(at.page);
  assert.ok(seen.controls.some(c => c.text === 'Sub-issues'), 'the view’s own toolbar is not there');
  assert.deepEqual(touched(seen), []);
  await at.openChat();
  await at.still();
  const open = await at.box();
  assert.ok(open.x >= area.x + EDGE - 1 && open.x + open.w <= area.x + area.w - EDGE + 1, JSON.stringify({ open, area }));
  assert.ok(open.y >= area.y + TOOLBAR - 1 && open.y + open.h <= area.y + area.h - EDGE + 1, JSON.stringify({ open, area }));
  assert.deepEqual(at.problems, []);
});

test('at the top it is clear of the page’s own second toolbar', async t => {
  const at = await asked(t);
  const area = await at.area();
  await at.page.mouse.move(area.x + area.w / 2, area.y + 400);
  await cover(at.page, 'end');
  await cover(at.page, 'start');
  await at.go('tasks');
  // Below the bar "Sub-issues" and "New issue" are in, over its empty part as well.
  await at.page.waitForFunction(() => {
    const label = [...document.querySelectorAll('#main-content label')].find(l => l.textContent === 'Sub-issues');
    if (!label) return false;
    const box = document.querySelector('[data-ask-body]').getBoundingClientRect();
    return box.top >= label.parentElement.getBoundingClientRect().bottom && box.bottom < innerHeight / 2;
  });
  await at.still();
  await at.shot('placed-top');
  assert.deepEqual(touched(await around(at.page)), []);
  assert.deepEqual(at.problems, []);
});

test('it never moves from under the pointer or the focus', async t => {
  const at = await asked(t);
  const before = await at.box();
  const area = await at.area();
  // Another view, all covered in that corner, with the pointer beside the button.
  await at.page.mouse.move(before.x - 30, before.y + 20);
  await cover(at.page);
  await at.go('tasks');
  await at.page.waitForTimeout(1500);
  assert.deepEqual(await at.box(), before, 'it moved from beside the pointer');
  // Focused, it stays though the pointer is far away.
  await at.button.focus();
  await at.page.mouse.move(area.x + area.w / 2, area.y + 200, { steps: 4 });
  await at.page.waitForTimeout(1500);
  assert.deepEqual(await at.box(), before, 'it moved with the focus on it');
  // Left alone, it goes.
  await at.page.locator('#main-content').focus();
  await at.page.waitForFunction(x => document.querySelector('[data-ask-body]').getBoundingClientRect().x < x - 100, before.x);
  assert.deepEqual(at.problems, []);
});

test('it says what the assistant does, from its events', async t => {
  const at = await asked(t);
  assert.equal(await at.words(), 'Thinking');
  await at.shot('thinking');
  await at.say({ type: 'step_started', stepId: 's', parentStepId: null, tool: 'search_documents', label: 'Search', args: {}, tier: 'read', atMs: Date.now() });
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Searching files');
  assert.equal((await at.box()).h, 40);
  // One Shodh shows it, on its feet; the still one is away, and still.
  assert.deepEqual(await at.page.locator('.ask-logo').evaluate(e => [getComputedStyle(e).visibility, e.getAnimations().length]), ['hidden', 0]);
  assert.equal(await at.page.locator('.beside-walker').evaluate(e => getComputedStyle(e).visibility), 'visible');
  await at.page.evaluate(() => { window.shodh.prompts = [{ stepId: 'del', tool: 'delete_task', label: 'Delete a task', tier: 'destructive', preview: { task: 'x' } }]; window.shodh.askNext(); });
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Needs you');
  assert.equal(await at.page.locator('[data-ask-words]').count(), 1, 'two signals at once');
  await at.still();
  assert.ok(await at.frame.evaluate(e => e.querySelector('.ask-face').getBoundingClientRect().right <= e.getBoundingClientRect().right + 1), 'the wider words are cut off');
  await at.shot('needs-you');
});

test('a prompt that comes while the chat is closed takes no focus and no key', async t => {
  const at = await asked(t);
  await at.page.locator('#main-content').focus();
  await at.page.evaluate(prompt => { window.shodh.prompts = [prompt]; window.shodh.askNext(); }, email('one'));
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Needs you');
  await at.page.waitForTimeout(LATER);
  assert.equal(await at.page.evaluate(() => document.activeElement?.id), 'main-content');
  await at.page.keyboard.press('Enter');
  assert.deepEqual(await at.page.evaluate(() => window.shodh.answers), []);
  assert.deepEqual(await at.legs(), []);
});

test('the plane flies only from the click, and "Sent" waits for the backend', async t => {
  const at = await asked(t, { view: null, prompts: [email('one')] });
  await at.page.getByRole('group', { name: 'Send this email?' }).waitFor();
  await at.page.waitForTimeout(LATER);
  assert.deepEqual(await at.legs(), [], 'it flew before the click');
  await at.send();
  assert.deepEqual(await at.page.evaluate(() => window.shodh.answers), [{ stepId: 'one', approved: true }]);
  const notice = at.page.locator('[data-mail]');
  assert.equal(await notice.innerText(), 'Sending');
  await at.page.waitForFunction(() => window.shodh.legs.length > 0);
  const plane = at.page.locator('[data-paper-plane]');
  assert.equal(await plane.evaluate(e => getComputedStyle(e).pointerEvents), 'none');
  await at.page.waitForTimeout(350);
  await at.shot('plane-folding');
  await at.page.waitForTimeout(900);
  await at.shot('plane-out');
  // Long gone, and still no word from the backend.
  await plane.waitFor({ state: 'detached' });
  assert.equal(await notice.innerText(), 'Sending');
  await at.finish('one', true, 'Sent');
  await at.page.locator('[data-mail="sent"]').waitFor();
  assert.equal(await notice.innerText(), 'Sent');
  await at.shot('sent');
  await notice.waitFor({ state: 'detached' });
  assert.deepEqual(await at.legs(), ['out']);
  assert.deepEqual(at.problems, []);
});

test('not sent: the words come at once, the plane comes home, and Review opens the drafts', async t => {
  const at = await asked(t, { view: null, prompts: [email('one')] });
  await at.page.evaluate(() => {
    window.shodh.commands.email_connector_status = () => ({
      state: 'connected', address: 'asha@example.com', name: 'Asha', provider: 'gmail', gmail: true, imap: null, smtp: null,
      user: 'asha@example.com', connectedAt: null, problem: null, appPasswordPage: null, twoStepPage: null, drafts: 0,
    });
    window.shodh.commands.email_drafts = () => [];
  });
  await at.send();
  await at.page.waitForFunction(() => window.shodh.legs.length > 0);
  await at.finish('one', false, 'The mail server could not be reached.');
  const notice = at.page.locator('[data-mail="notSent"]');
  await notice.getByText('Not sent: server unreachable', { exact: true }).waitFor();
  assert.deepEqual(await at.legs(), ['out'], 'the words waited for the plane');
  await at.page.waitForFunction(() => window.shodh.legs.includes('home'));
  await at.page.waitForTimeout(800);
  await at.shot('plane-home');
  await at.page.locator('[data-paper-plane]').waitFor({ state: 'detached' });
  await at.shot('not-sent');
  assert.deepEqual(await at.legs(), ['out', 'home']);
  await notice.getByRole('button', { name: 'Review' }).click();
  await at.page.getByRole('tab', { name: 'Drafts', selected: true }).waitFor();
  assert.deepEqual(at.problems, []);
});

test('sent on the second try in the same answer: nothing says "Not sent" any more', async t => {
  const at = await asked(t, { prompts: [email('one', 'draft-1')] });
  await at.openChat();
  await at.still();
  await at.send();
  await at.finish('one', false, 'The mail server could not be reached.');
  await at.page.locator('[data-mail="notSent"]').waitFor();
  await at.page.evaluate(prompt => { window.shodh.prompts = [prompt]; window.shodh.askNext(); }, email('two', 'draft-1'));
  await at.send();
  await at.finish('two', true, 'Sent');
  await at.page.locator('[data-mail="sent"]').waitFor();
  assert.equal(await at.page.locator('[data-mail]').count(), 1);
  await at.page.keyboard.press('Control+j');
  await at.still();
  assert.equal(await at.words(), 'Sent');
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Thinking');
  assert.deepEqual(at.problems, []);
});

test('a failure long after the plane left brings it back in, in the light theme', async t => {
  const at = await asked(t, { view: null, prompts: [email('one')] });
  await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
  await at.send();
  await at.page.waitForFunction(() => window.shodh.legs.length > 0);
  await at.page.waitForTimeout(1250);
  await at.shot('plane-out-light');
  await at.page.locator('[data-paper-plane]').waitFor({ state: 'detached' });
  await at.finish('one', false, 'The mail server took too long to answer.');
  await at.page.getByText('Not sent: no answer', { exact: true }).waitFor();
  await at.page.waitForFunction(() => window.shodh.legs.includes('home'));
  await at.page.locator('[data-paper-plane]').waitFor({ state: 'detached' });
  assert.deepEqual(await at.legs(), ['out', 'home']);
});

test('an email that may have left is not called unsent, and nothing comes home', async t => {
  const at = await asked(t, { view: null, prompts: [email('one')] });
  await at.send();
  await at.finish('one', false, 'The connection broke while sending. The message may have been sent: check Sent.');
  await at.page.locator('[data-mail="unsure"]').getByText('Check Sent', { exact: true }).waitFor();
  await at.page.waitForFunction(() => window.shodh.legs.length > 0);
  await at.page.locator('[data-paper-plane]').waitFor({ state: 'detached' });
  assert.deepEqual(await at.legs(), ['out']);
});

test('no plane for "Don’t send" or a saved draft', async t => {
  const at = await asked(t, { view: null, prompts: [email('one')] });
  await at.page.getByRole('group', { name: 'Send this email?' }).getByRole('button', { name: /^Don’t send/ }).click();
  await at.finish('one', false, 'Declined');
  await at.page.evaluate(prompt => { window.shodh.prompts = [prompt]; window.shodh.askNext(); }, draft('two'));
  const yes = at.page.locator('[data-testid="email-prompt"] .approval-settle');
  await yes.waitFor();
  await at.page.waitForTimeout(LATER);
  await yes.click();
  await at.page.waitForFunction(() => window.shodh.answers.length === 2);
  await at.finish('two', true, 'Saved to Drafts');
  await at.page.waitForTimeout(500);
  assert.deepEqual(await at.legs(), []);
  assert.equal(await at.page.locator('[data-mail]').count(), 0);
});

test('sent from the floating chat: its button says how it went', async t => {
  const at = await asked(t, { prompts: [email('one')] });
  await at.openChat();
  await at.still();
  await at.send();
  await at.page.locator('[data-mail="sending"]').waitFor();
  await at.page.waitForFunction(() => window.shodh.legs.length > 0);
  await at.shot('plane-from-chat');
  await at.page.keyboard.press('Control+j');
  await at.still();
  await at.finish('one', false, 'The mail server did not accept the password. Ask the user to open Connectors and fix the email sign-in.');
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Not sent: wrong password');
  assert.match(await at.button.getAttribute('aria-label'), /Not sent: wrong password/);
  await at.still();
  await at.shot('button-not-sent');
  assert.equal(await at.page.locator('[data-ask-words]').evaluate(e => e.scrollWidth <= e.clientWidth), true, 'the reason is cut off');
  assert.deepEqual(at.problems, []);
});

test('reduced motion: every state is readable, and nothing travels', async t => {
  const at = await asked(t, { prompts: [email('one')], context: { reducedMotion: 'reduce' } });
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Needs you');
  await at.frame.evaluate(e => {
    window.moved = false;
    new MutationObserver(() => { if (e.hasAttribute('data-moving')) window.moved = true; }).observe(e, { attributes: true, attributeFilter: ['data-moving'] });
  });
  await at.openChat();
  assert.ok((await at.box()).h > 300, 'it did not open at once');
  await at.send();
  await at.page.locator('[data-mail="sending"]').waitFor();
  await at.page.keyboard.press('Control+j');
  assert.equal((await at.box()).h, 40);
  await at.finish('one', true, 'Sent');
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Sent');
  // Then it goes on thinking, in words.
  await at.page.waitForFunction(() => document.querySelector('[data-ask-words]')?.textContent === 'Thinking');
  await at.shot('reduced-thinking');
  const loops = await at.page.evaluate(() => document.querySelector('[data-ask-body]').getAnimations({ subtree: true }).length);
  assert.equal(loops, 0);
  assert.equal(await at.page.evaluate(() => window.moved), false);
  assert.deepEqual(await at.legs(), []);
  assert.deepEqual(at.problems, []);
});
