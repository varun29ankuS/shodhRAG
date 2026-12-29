/**
 * Shodh beside you, in a browser (see `harness.mjs`): it walks to what it has to say, opens its
 * bubble there, takes the answer, and comes when called. With `SHOTS` set to a folder it leaves
 * a picture of each state there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { LATER, openApp, readToEnd } from './harness.mjs';
import { besideBackend } from './besideBackend.mjs';

async function open(t, { view = 'tasks', context, ...arg } = {}) {
  const { page, problems } = await openApp(t, { extra: besideBackend, arg, context });
  const bubble = page.locator('.beside-bubble[data-shown="open"]');
  const at = {
    page,
    problems,
    bubble,
    walker: page.getByTestId('beside-walker'),
    box: bubble.getByRole('textbox'),
    button: name => bubble.getByRole('button', { name, exact: true }),
    show: (make, ...args) => page.evaluate(([name, given]) => window.beside.show([window.beside[name](...given)]), [make, args]),
    clear: () => page.evaluate(() => window.beside.show([])),
    calls: name => page.evaluate(n => window.beside.calls.filter(c => c[0] === n).map(c => c[1]), name),
    /** The mark of what the bubble is about. */
    about: () => page.evaluate(() => document.querySelector('[data-beside-item]')?.dataset.agentItem),
    /** Where Shodh, the bubble and the marked item are. */
    places: () => page.evaluate(() => {
      const at = selector => { const e = document.querySelector(selector); if (!e) return null; const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height }; };
      return { shodh: at('.beside-walker'), bubble: at('.beside-card'), item: at('[data-beside-item]'), window: { w: innerWidth, h: innerHeight } };
    }),
    go: async name => {
      await page.evaluate(detail => window.dispatchEvent(new CustomEvent('switchTab', { detail })), name);
      await page.locator('[data-ask-body]').waitFor();
      await page.waitForFunction(() => document.querySelector('.beside-walker')?.style.visibility === '');
    },
    async settled() {
      await page.evaluate(() => Promise.allSettled(document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime)).map(a => a.finished)));
    },
    /** It is in its corner, and has been for some frames. */
    async home() {
      await bubble.waitFor({ state: 'detached' }).catch(() => {});
      await page.waitForFunction(() => {
        const [a, b] = [document.querySelector('.beside-walker'), document.querySelector('[data-ask-body]')].map(e => e.getBoundingClientRect());
        return !document.querySelector('[data-away]') && Math.abs(a.bottom - b.bottom) < 1.5 && (Math.abs(a.right - b.right) < 1.5 || Math.abs(a.left - b.left) < 1.5);
      });
    },
    async shot(name) {
      if (!process.env.SHOTS) return;
      mkdirSync(process.env.SHOTS, { recursive: true });
      await at.settled();
      await page.screenshot({ path: `${process.env.SHOTS}/beside-${name}.png` });
    },
  };
  await at.go(view);
  return at;
}

const apart = (a, b) => a.x + a.w <= b.x + 0.5 || b.x + b.w <= a.x + 0.5 || a.y + a.h <= b.y + 0.5 || b.y + b.h <= a.y + 0.5;
async function sound(at) {
  await at.settled();
  // It may still walk, or its feet settle.
  await at.page.evaluate(() => new Promise(resolve => {
    const frame = document.querySelector('.beside-walker');
    let [last, still] = [null, 0];
    const look = () => {
      still = frame.style.transform === last ? still + 1 : 0;
      last = frame.style.transform;
      if (still > 20) resolve(); else requestAnimationFrame(look);
    };
    look();
  }));
  const { shodh, bubble, item, window: size } = await at.places();
  for (const box of [shodh, bubble]) assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.w <= size.w && box.y + box.h <= size.h, `out of the window: ${JSON.stringify(box)}`);
  assert.ok(apart(shodh, bubble), 'the bubble is on Shodh');
  if (item) assert.ok(apart(shodh, item) && apart(bubble, item), `on the item: ${JSON.stringify({ shodh, bubble, item })}`);
  return { shodh, bubble, item };
}

const SIZES = [[1280, 860], [760, 860]];
for (const [width, height] of SIZES) {
  for (const theme of ['dark', 'light']) {
    test(`every visit has its place, ${width} wide, ${theme}`, async t => {
      const at = await open(t, { context: { viewport: { width, height } } });
      const name = what => `${what}-${width}-${theme}`;
      if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
      await at.page.mouse.move(width / 2, 8);
      await at.home();
      await at.shot(name('rest'));

      await at.show('clash', 'c1', 't3');
      await at.bubble.waitFor();
      await sound(at);
      assert.equal(await at.about(), 'task:t3');
      assert.equal(await at.page.evaluate(() => document.querySelector('.beside-bubble').contains(document.activeElement)), false, 'it took the focus');
      await at.shot(name('task'));
      await at.page.keyboard.press('Escape');
      await at.home();

      await at.show('approval');
      await at.bubble.waitFor();
      await sound(at);
      await at.shot(name('approval'));
      await at.button('Deny').click();
      await at.home();
      assert.deepEqual((await at.calls('agent_approve')).map(c => [c.stepId, c.approved]), [['step-1', false]]);
      assert.deepEqual(at.problems, []);
    });

    test(`in the Library and at the sidebar, ${width} wide, ${theme}`, async t => {
      const at = await open(t, { view: 'library', context: { viewport: { width, height } } });
      const name = what => `${what}-${width}-${theme}`;
      if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
      await at.page.mouse.move(width / 2, 8);
      await at.page.getByText('Quantization', { exact: true }).first().waitFor();
      await at.show('file');
      await at.bubble.waitFor();
      await sound(at);
      assert.match(await at.about(), /^folder:.*hnsw$/i);
      await at.shot(name('library'));
      await at.button('Not now').click();
      await at.home();

      // An approval is said at once, and the conversation is on another page.
      await at.show('approval');
      await at.bubble.waitFor();
      await sound(at);
      await at.shot(name('sidebar'));
      assert.deepEqual(at.problems, []);
    });

    test(`a suggested automation is read whole before its Yes, ${width} wide, ${theme}`, async t => {
      const at = await open(t, { context: { viewport: { width, height } } });
      if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
      await at.page.mouse.move(width / 2, 8);
      await at.show('suggestion');
      await at.bubble.waitFor();
      await sound(at);
      await at.shot(`automation-${width}-${theme}`);
      await at.page.waitForTimeout(LATER);
      assert.equal(await at.button('Yes').count(), 0, 'a yes before the end was seen');
      await readToEnd({ more: at.button('Show more'), yes: at.button('Yes'), end: at.bubble.getByRole('region').locator('> [aria-hidden]') });
      await at.page.waitForTimeout(LATER);
      assert.deepEqual(await at.calls('notice_accept'), []);
      await at.button('Yes').click();
      await at.home();
      assert.equal((await at.calls('notice_accept')).length, 1);
      assert.deepEqual(at.problems, []);
    });
  }
}

for (const [width, height] of SIZES) for (const theme of ['dark', 'light']) test(`right-to-left it is all mirrored, and has its place, ${width} wide, ${theme}`, async t => {
  const at = await open(t, { context: { viewport: { width, height } } });
  if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
  await at.page.mouse.move(width / 2, 8);
  await at.page.evaluate(() => { document.documentElement.dir = 'rtl'; });
  await at.go('library');
  await at.go('tasks');
  await at.show('clash', 'c1', 't3');
  await at.bubble.waitFor();
  await sound(at);
  await at.shot(`rtl-${width}-${theme}`);
  assert.deepEqual(at.problems, []);
});

for (const [width, height] of SIZES) for (const theme of ['dark', 'light']) test(`called, it is at the pointer at once with the box ready; called again it goes, ${width} wide, ${theme}`, async t => {
  const at = await open(t, { context: { viewport: { width, height } } });
  if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
  await at.page.mouse.move(500, 400);
  await at.page.keyboard.press('Control+j');
  await at.bubble.waitFor();
  assert.equal(await at.box.evaluate(e => e === document.activeElement), true, 'the box has no focus');
  const { bubble } = await sound(at);
  // As near as it can be with Shodh between them.
  const away = [Math.max(bubble.x - 500, 500 - bubble.x - bubble.w), Math.max(bubble.y - 400, 400 - bubble.y - bubble.h)];
  assert.ok(Math.max(...away) <= 90, JSON.stringify(bubble));
  assert.ok(apart(bubble, { x: 494, y: 394, w: 12, h: 12 }), 'it covers the pointer');
  await at.shot(`called-${width}-${theme}`);
  await at.page.keyboard.press('Control+j');
  await at.home();
  // The keyboard was used last: it opens where Shodh stands.
  await at.page.keyboard.press('Tab');
  await at.page.keyboard.press('Control+j');
  await at.bubble.waitFor();
  await at.settled();
  const near = await at.places();
  assert.ok(Math.abs(near.bubble.y + near.bubble.h - near.shodh.y) < 30, JSON.stringify(near));
  await at.page.keyboard.press('Escape');
  await at.home();
  assert.deepEqual(at.problems, []);
});

for (const [width, height] of SIZES) for (const theme of ['dark', 'light']) test(`typed in the bubble: the answer is written there, and what it said goes along, ${width} wide, ${theme}`, async t => {
  const at = await open(t, { context: { viewport: { width, height } } });
  if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
  await at.show('clash', 'c1', 't3');
  await at.bubble.waitFor();
  await at.box.click();
  await at.box.fill('Move it to four');
  await at.box.press('Enter');
  await at.page.waitForFunction(() => window.shodh.runId !== null);
  const [sent] = await at.calls('agent_send');
  assert.match(sent.text ?? sent.message ?? JSON.stringify(sent), /Move it to four/);
  assert.match(JSON.stringify(sent), /"origin":"notice","text":"[^"]*Thesis committee/);
  for (let i = 0; i < 30; i += 1) await at.page.evaluate(n => window.shodh.write(`Sentence ${n} of the answer, long enough to fill a line. `), i);
  await at.bubble.getByText('Sentence 29', { exact: false }).waitFor();
  const { bubble } = await sound(at);
  assert.ok(bubble.h < 520, `it is ${bubble.h} high`);
  await at.shot(`answer-${width}-${theme}`);
  // Scrolled up, it is not pulled down again.
  const log = at.bubble.getByRole('log');
  await log.evaluate(e => { e.scrollTop = 0; });
  await at.page.evaluate(() => window.shodh.write('One more. '));
  await at.page.waitForTimeout(200);
  assert.equal(await log.evaluate(e => e.scrollTop), 0);
  // Said while it is written: that steers it.
  await at.box.fill('Shorter');
  await at.box.press('Enter');
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_steer'));
  await at.button('Open chat').click();
  await at.page.getByRole('dialog', { name: 'Conversation', exact: true }).waitFor();
  assert.equal(await at.walker.evaluate(e => getComputedStyle(e).visibility), 'hidden', 'two elephants');
  assert.deepEqual(at.problems, []);
});

test('what a running answer asks is answered in the bubble, and Esc denies nothing', async t => {
  const at = await open(t);
  await at.page.mouse.move(520, 300);
  await at.page.keyboard.press('Control+j');
  await at.box.fill('Tidy my tasks');
  await at.page.evaluate(() => { window.shodh.prompts = [{ stepId: 'one', tool: 'delete_task', label: 'Delete a task', tier: 'destructive', preview: { task: 'Book the hall' } }]; });
  await at.box.press('Enter');
  const prompt = at.bubble.getByRole('group', { name: 'Approval needed: Delete a task' });
  await prompt.waitFor();
  await sound(at);
  await at.shot('asks');
  await at.page.keyboard.press('Escape');
  await at.home();
  assert.deepEqual(await at.calls('agent_approve'), []);
  await at.shot('needs-you');
  await at.page.keyboard.press('Control+j');
  await prompt.waitFor();
  await at.page.waitForTimeout(LATER);
  await prompt.getByRole('button', { name: 'Approve' }).click();
  await prompt.waitFor({ state: 'detached' });
  assert.deepEqual((await at.calls('agent_approve')).map(c => c.approved), [true]);
  assert.deepEqual(at.problems, []);
});

test('the item goes while it walks: no bubble; answered elsewhere: the bubble closes', async t => {
  const at = await open(t);
  await at.show('clash', 'c1', 't3');
  await at.page.locator('[data-away]').waitFor();
  await at.clear();
  await at.home();
  assert.equal(await at.page.locator('.beside-bubble[data-shown]').count(), 0);
  await at.show('approval');
  await at.bubble.waitFor();
  await at.clear();
  await at.home();
  assert.deepEqual(await at.calls('agent_approve'), []);
  assert.deepEqual(at.problems, []);
});

test('the item leaves the page while it walks: it goes home, and no bubble opens', async t => {
  const leaves = {
    'its group is folded': page => page.getByRole('button', { name: /^Todo/ }).click(),
    'it is scrolled away': page => page.getByRole('grid').evaluate(e => e.scrollBy(0, 1500)),
  };
  for (const [how, leave] of Object.entries(leaves)) {
    const at = await open(t, { tasks: how === 'it is scrolled away' ? 80 : 14 });
    await at.page.evaluate(() => {
      window.opened = 0;
      new MutationObserver(() => { if (document.querySelector('.beside-bubble[data-shown="open"]')) window.opened += 1; }).observe(document.body, { attributes: true, attributeFilter: ['data-shown'], subtree: true });
    });
    await at.show('clash', 'c1', how === 'it is scrolled away' ? 't60' : 't3');
    await at.page.locator('[data-away]').waitFor();
    await leave(at.page);
    await at.home();
    await at.page.waitForTimeout(400);
    assert.equal(await at.page.evaluate(() => window.opened), 0, how);
    assert.equal(await at.page.locator('[data-beside-item]').count(), 0, how);
    assert.deepEqual(at.problems, []);
  }
});

test('an approval it was turned back from is come with once more', async t => {
  const at = await open(t, { seenBefore: false });
  await at.show('approval');
  await at.page.locator('[data-away]').waitFor();
  await at.go('automations');
  await at.bubble.getByText('Move “Book the hall” to Friday?').first().waitFor();
  await at.button('Keep still').waitFor();
  assert.deepEqual(await at.calls('agent_approve'), []);
  assert.deepEqual(at.problems, []);
});

test('typed before the answer began, the words stay in the box and go when it takes them', async t => {
  const at = await open(t);
  await at.page.evaluate(() => {
    window.begin = [];
    window.shodh.commands.agent_start = () => new Promise(resolve => window.begin.push(() => resolve('session-1')));
  });
  await at.page.keyboard.press('Control+j');
  await at.box.fill('Tidy my tasks');
  await at.box.press('Enter');
  await at.page.waitForFunction(() => window.begin.length > 0);
  await at.box.fill('Only the old ones');
  await at.box.press('Enter');
  assert.equal(await at.box.inputValue(), 'Only the old ones');
  assert.deepEqual(await at.calls('agent_steer'), []);
  await at.page.evaluate(() => window.begin.forEach(begin => begin()));
  await at.page.waitForFunction(() => window.shodh.runId !== null);
  await at.bubble.getByRole('button', { name: 'Send' }).and(at.page.locator(':enabled')).waitFor();
  await at.box.press('Enter');
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_steer'));
  assert.equal(await at.box.inputValue(), '');
  assert.deepEqual((await at.calls('agent_steer')).map(c => c.text), ['Only the old ones']);
  assert.deepEqual(at.problems, []);
});

test('Enter held down on "Show more" never becomes the Yes', async t => {
  const at = await open(t);
  await at.show('suggestion');
  await at.bubble.waitFor();
  await sound(at);
  while (await at.button('Show more').count()) {
    await at.button('Show more').focus();
    await at.page.keyboard.down('Enter');
    for (let i = 0; i < 20; i += 1) {
      await at.page.waitForTimeout(60);
      await at.page.keyboard.down('Enter');
    }
    if (await at.button('Yes').count()) break;
    await at.page.keyboard.up('Enter');
  }
  assert.equal(await at.button('Yes').count(), 1);
  await at.page.waitForTimeout(LATER);
  for (let i = 0; i < 5; i += 1) await at.page.keyboard.down('Enter');
  assert.deepEqual(await at.calls('notice_accept'), []);
  assert.deepEqual(at.problems, []);
});

test('a press on its way as the bubble opens by itself answers nothing', async t => {
  const at = await open(t);
  await at.page.evaluate(() => {
    window.pressed = 0;
    new MutationObserver(() => {
      if (window.pressed > 0 || !document.querySelector('.beside-bubble[data-shown="open"]')) return;
      const deny = [...document.querySelectorAll('.beside-card button')].find(b => b.textContent === 'Deny');
      window.pressed += 1;
      deny.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
    }).observe(document.body, { attributes: true, attributeFilter: ['data-shown'], subtree: true });
  });
  await at.show('approval');
  await at.bubble.waitFor();
  await sound(at);
  assert.equal(await at.page.evaluate(() => window.pressed), 1);
  assert.deepEqual(await at.calls('agent_approve'), []);
  await at.button('Deny').click();
  await at.home();
  assert.equal((await at.calls('agent_approve')).length, 1);
  assert.deepEqual(at.problems, []);
});

test('a double click on Shodh opens the bubble and leaves it open', async t => {
  const at = await open(t);
  await at.page.getByRole('button', { name: /^Talk to Shodh/ }).dblclick();
  await at.page.waitForTimeout(400);
  assert.equal(await at.bubble.count(), 1);
  assert.deepEqual(at.problems, []);
});

test('called on its way it says at the pointer what it was coming to say, and can show it', async t => {
  const at = await open(t);
  await at.page.mouse.move(700, 500);
  await at.show('approval');
  await at.page.locator('[data-away]').waitFor();
  await at.page.keyboard.press('Control+j');
  await at.bubble.getByText('Move “Book the hall” to Friday?').first().waitFor();
  await at.button('Show me').waitFor();
  assert.deepEqual(at.problems, []);
});

test('Approve in the bubble waits until it was there to be read, and is sent once', async t => {
  const at = await open(t);
  await at.show('approval');
  await at.bubble.waitFor();
  const approve = () => at.page.evaluate(() => [...document.querySelectorAll('.beside-card button')].find(b => b.textContent === 'Approve')?.click());
  await approve();
  assert.deepEqual(await at.calls('agent_approve'), [], 'a press already on its way approved it');
  await at.page.waitForTimeout(LATER);
  await approve();
  await approve();
  await at.home();
  assert.deepEqual((await at.calls('agent_approve')).map(c => [c.sessionId, c.stepId, c.approved]), [['session-9', 'step-1', true]]);
  assert.deepEqual(at.problems, []);
});

test('it stays at its item while the page scrolls, and goes home when that is out of sight', async t => {
  const at = await open(t, { tasks: 80 });
  // The rows of "In progress" and "Todo" are far down: it goes to one that is in sight.
  await at.show('clash', 'c1', 't60');
  await at.bubble.waitFor();
  const before = await sound(at);
  const scroll = by => at.page.evaluate(y => {
    let box = document.querySelector('[data-beside-item]') ?? document.querySelector('[data-agent-item^="task:"]');
    while (box && !(box.scrollHeight > box.clientHeight + 4 && /auto|scroll/.test(getComputedStyle(box).overflowY))) box = box.parentElement;
    box.scrollBy(0, y);
  }, by);
  await scroll(40);
  await at.page.waitForTimeout(400);
  const after = await sound(at);
  const gap = p => Math.round(p.shodh.y - p.item.y);
  assert.ok(Math.abs(before.item.y - after.item.y - 40) < 2, 'the page did not scroll');
  assert.ok(Math.abs(gap(before) - gap(after)) < 2, JSON.stringify({ before, after }));
  await scroll(900);
  await at.home();
  assert.deepEqual(at.problems, []);
});

test('the page moves under it without a scroll: it stays at its item', async t => {
  const at = await open(t);
  await at.show('clash', 'c1', 't3');
  await at.bubble.waitFor();
  const before = await sound(at);
  for (const [padding, by] of [[2, 2], [24, 24], [0, 0]]) {
    await at.page.evaluate(px => { document.getElementById('main-content').style.paddingTop = `${px}px`; }, padding);
    await at.page.waitForTimeout(200);
    const after = await sound(at);
    assert.ok(Math.abs(after.item.y - before.item.y - by) < 0.6, `the page did not move: ${JSON.stringify({ before, after })}`);
    for (const what of ['shodh', 'bubble']) assert.ok(Math.abs(after[what].y - before[what].y - by) < 1.1, `${what}, ${by}: ${JSON.stringify({ before, after })}`);
  }
  assert.deepEqual(at.problems, []);
});

test('an item further down the list is offered, not scrolled to', async t => {
  const at = await open(t, { tasks: 300 });
  await at.show('clash', 'c1', 't3');
  await at.bubble.waitFor();
  await sound(at);
  assert.equal(await at.about(), 'view:tasks');
  assert.equal(await at.page.getByRole('grid').evaluate(e => e.scrollTop), 0);
  await at.button('Show me').click();
  await at.page.waitForFunction(() => document.querySelector('[data-beside-item]')?.dataset.agentItem === 'task:t3');
  await at.bubble.waitFor();
  await sound(at);
  assert.deepEqual(at.problems, []);
});

test('resized twice while it walks, it ends beside the item', async t => {
  const at = await open(t);
  await at.show('clash', 'c1', 't3');
  await at.page.locator('[data-away]').waitFor();
  await at.page.setViewportSize({ width: 1100, height: 760 });
  await at.page.setViewportSize({ width: 900, height: 820 });
  await at.bubble.waitFor();
  const { shodh, item } = await sound(at);
  assert.equal(await at.about(), 'task:t3');
  assert.ok(Math.min(Math.abs(shodh.y - (item.y + item.h)), Math.abs(shodh.y + shodh.h - item.y), Math.abs(shodh.y - item.y)) < 40, JSON.stringify({ shodh, item }));
  assert.deepEqual(at.problems, []);
});

test('on another page it stands at the sidebar; "Show me" goes there and it comes along', async t => {
  const at = await open(t, { view: 'library' });
  await at.page.evaluate(() => {
    window.said = 0;
    let was = false;
    // The shell's live region is emptied before it says anything, the same words too.
    new MutationObserver(() => {
      const says = [...document.querySelectorAll('[role="status"].sr-only')].some(e => e.textContent.includes('Thesis committee'));
      if (says && !was) window.said += 1;
      was = says;
    }).observe(document.body, { childList: true, characterData: true, subtree: true });
  });
  await at.show('clash', 'c1', 't3');
  await at.bubble.waitFor();
  await sound(at);
  assert.equal(await at.page.locator('[data-beside-item]').getAttribute('data-agent-item'), 'view:tasks');
  await at.shot('sidebar');
  await at.button('Show me').click();
  await at.page.waitForFunction(() => document.querySelector('[data-beside-item]')?.dataset.agentItem === 'task:t3');
  await at.bubble.waitFor();
  await sound(at);
  assert.equal(await at.button('Show me').count(), 0);
  await at.shot('shown');
  assert.equal(await at.page.evaluate(() => window.said), 1, 'it is announced once');
  assert.deepEqual(at.problems, []);
});

test('it waits while the user types, or has a menu open, and comes after', async t => {
  const at = await open(t);
  await at.page.keyboard.press('Control+k');
  await at.page.getByRole('dialog', { name: 'Search and commands' }).waitFor();
  await at.show('clash', 'c1', 't3');
  await at.page.waitForTimeout(1200);
  assert.equal(await at.bubble.count(), 0);
  assert.equal(await at.page.locator('[data-away]').count(), 0, 'it set out');
  await at.page.keyboard.press('Escape');
  await at.bubble.waitFor();
  assert.deepEqual(at.problems, []);
});

test('the first visit offers to keep still, and then it does not walk', async t => {
  const at = await open(t, { seenBefore: false });
  await at.show('clash', 'c1', 't3');
  await at.bubble.waitFor();
  await sound(at);
  await at.shot('first');
  await at.button('Keep still').click();
  await at.page.waitForFunction(() => window.beside.prefs.arrival === 'appear');
  assert.equal(await at.button('Keep still').count(), 0);
  assert.deepEqual(at.problems, []);
});

test('waiting to be called it counts, stays, and says it when called', async t => {
  const at = await open(t, { arrival: 'wait' });
  await at.show('clash', 'c1', 't3');
  await at.page.locator('[data-ask-chip]').getByText('1', { exact: true }).waitFor();
  assert.equal(await at.bubble.count(), 0);
  await at.shot('waits');
  await at.page.getByRole('button', { name: /^Talk to Shodh/ }).click();
  await at.bubble.getByText('Thesis committee', { exact: false }).first().waitFor();
  assert.deepEqual(at.problems, []);
});

test('turned back on its way to ask for the folder, it has not asked', async t => {
  const at = await open(t, { folders: false });
  await at.page.locator('[data-away]').waitFor();
  await at.go('automations');
  await at.home();
  assert.equal(await at.page.evaluate(() => JSON.parse(localStorage.getItem('shodh.beside')).folderAsked), false);
  assert.equal(await at.page.locator('.beside-bubble[data-shown]').count(), 0);
  assert.deepEqual(at.problems, []);
});

test('an empty Library is asked about once', async t => {
  const at = await open(t, { folders: false });
  await at.bubble.getByText('Which folder do you work in?').first().waitFor();
  await sound(at);
  await at.shot('folder');
  await at.button('Choose…').click();
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'plugin:dialog|open'));
  await at.home();
  assert.equal(await at.page.evaluate(() => JSON.parse(localStorage.getItem('shodh.beside')).folderAsked), true);
  assert.deepEqual(at.problems, []);
});

test('reduced motion: it is just there, and nothing runs', async t => {
  const at = await open(t, { context: { reducedMotion: 'reduce' } });
  await at.show('clash', 'c1', 't3');
  await at.bubble.waitFor();
  await sound(at);
  const frames = await at.page.evaluate(() => new Promise(resolve => {
    const ask = window.requestAnimationFrame;
    let asked = 0;
    window.requestAnimationFrame = f => { asked += 1; return ask(f); };
    setTimeout(() => { window.requestAnimationFrame = ask; resolve(asked); }, 600);
  }));
  assert.equal(frames, 0, 'frames are asked for at rest');
  assert.equal(await at.page.evaluate(() => document.querySelector('.beside-bubble').getAnimations({ subtree: true }).length), 0);
  assert.deepEqual(at.problems, []);
});

test('at rest it asks for no frame', async t => {
  const at = await open(t);
  await at.home();
  await at.page.waitForTimeout(3500);
  const frames = await at.page.evaluate(() => new Promise(resolve => {
    const ask = window.requestAnimationFrame;
    let asked = 0;
    window.requestAnimationFrame = f => { asked += 1; return ask(f); };
    setTimeout(() => { window.requestAnimationFrame = ask; resolve(asked); }, 800);
  }));
  assert.equal(frames, 0);
});
