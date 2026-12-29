/**
 * A conversation in Ask, what Shodh says while it works, and what makes it quiet: in a browser
 * with Chrome's stand-in microphone and a stand-in engine (`listenBackend.mjs`). With `SHOTS`
 * set to a folder it leaves a picture of each state there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { FIELD, openApp } from './harness.mjs';
import { besideBackend } from './besideBackend.mjs';
import { listenBackend } from './listenBackend.mjs';

const QUESTION = 'What is due this week?';

async function open(t, { context = {}, allowed = true, theme = 'dark', ...ear } = {}) {
  const { page, problems } = await openApp(t, {
    extra: besideBackend, arg: { arrival: 'appear' }, more: [[listenBackend, ear]],
    context: { ...(allowed ? { permissions: ['microphone'] } : {}), ...context },
  });
  if (theme === 'light') await page.getByRole('button', { name: 'Switch to light theme' }).click();
  await page.evaluate(() => Object.assign(window.ear, { state: 'waiting', after: 'waiting' }));
  const wave = page.getByTestId('conversation-wave');
  const at = {
    page, problems, wave,
    field: page.locator(FIELD),
    button: page.getByTestId('composer-converse'),
    stop: page.getByTestId('stop-talking'),
    ear: read => page.evaluate(`(ear => ${read})(window.ear)`),
    set: change => page.evaluate(more => Object.assign(window.ear, more), change),
    calls: name => page.evaluate(n => window.beside.calls.filter(c => c[0] === n).map(c => c[1]), name),
    doing: what => page.locator(`[data-testid="conversation-wave"][data-doing="${what}"]`).waitFor(),
    /** The user says `words`, and pauses. */
    async say(words) {
      const before = await at.ear('ear.calls.filter(c => c[0] === "finish_listening").length');
      await at.set({ words, state: 'talking' });
      await page.waitForTimeout(400);
      await at.set({ state: 'ended' });
      await page.waitForFunction(n => window.ear.calls.filter(c => c[0] === 'finish_listening').length > n, before);
    },
    sent: (n, name = 'agent_send') => page.waitForFunction(([count, call]) => window.beside.calls.filter(c => c[0] === call).length >= count, [n, name]),
    async start() {
      await at.button.click();
      await at.doing('listening');
    },
    step: (stepId, tool, args = {}) => page.evaluate(step => window.shodh.agent({ type: 'step_started', parentStepId: null, label: 'C:\\Secret\\plan.pdf', tier: 'read', atMs: Date.now(), ...step }), { stepId, tool, args }),
    done: (stepId, ok = true) => page.evaluate(step => window.shodh.agent({ type: 'step_finished', summary: 'Found', detail: null, durationMs: 5, ...step }), { stepId, ok }),
    write: text => page.evaluate(words => window.shodh.write(words), text),
    /** `text`, and the beginning of the next sentence: that is when its last one is known to be over. */
    tell: text => at.write(`${text}And `),
    finish: () => page.evaluate(() => window.shodh.finish()),
    said: () => at.ear('ear.said'),
    heard: text => page.waitForFunction(words => window.ear.said.includes(words), text),
    async dark(why) {
      await page.waitForFunction(() => window.ear.tracks.length > 0 && window.ear.tracks.every(track => track.readyState === 'ended'), null, { timeout: 3_000 })
        .catch(() => assert.fail(`${why}: the microphone stayed open`));
      await wave.waitFor({ state: 'detached' });
    },
    async shot(name) {
      if (!process.env.SHOTS) return;
      mkdirSync(process.env.SHOTS, { recursive: true });
      await page.waitForTimeout(250);
      await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` });
    },
  };
  await at.field.waitFor();
  return at;
}

/** The button stands just before Send, as large, in a row that is one line and holds it all. */
async function fits(at, why) {
  const seen = await at.page.evaluate(() => {
    const box = element => { const { left, right, top, bottom, width, height } = element.getBoundingClientRect(); return { left, right, top, bottom, width, height }; };
    const row = document.querySelector('[data-testid="composer-row"]');
    const converse = row.querySelector('[data-testid="composer-converse"]');
    const next = converse.nextElementSibling;
    return { row: box(row), converse: box(converse), next: box(next), nextIs: next.dataset.testid, buttons: [...row.querySelectorAll('button')].map(box), wide: document.documentElement.scrollWidth <= innerWidth };
  });
  const { row, converse, next, buttons } = seen;
  assert.match(seen.nextIs, /^composer-(send|stop)$/, why);
  assert.ok(next.left >= converse.right && next.left - converse.right <= 8, `${why}: beside it`);
  assert.deepEqual([converse.top, converse.width, converse.height], [next.top, next.width, next.height], why);
  const shown = buttons.filter(b => b.width > 0);
  shown.slice(1).forEach((b, i) => assert.ok(b.left >= shown[i].right - 0.5, `${why}: ${JSON.stringify(b)} over ${JSON.stringify(shown[i])}`));
  for (const b of shown) assert.ok(b.top >= row.top && b.bottom <= row.bottom && b.left >= row.left && b.right <= row.right + 0.5, `${why}: ${JSON.stringify(b)} in ${JSON.stringify(row)}`);
  assert.ok(seen.wide, `${why}: the page scrolls sideways`);
}

for (const { width, theme } of [1280, 760, 600].flatMap(width => ['dark', 'light'].map(theme => ({ width, theme })))) {
  test(`two turns after one press, ${width} wide, ${theme}`, async t => {
    const at = await open(t, { theme, tone: true, sentenceSeconds: 2, context: { viewport: { width, height: 860 } } });
    const shot = name => at.shot(`${name}-${width}-${theme}`);
    assert.equal(await at.button.getAttribute('aria-label'), 'Conversation');
    await fits(at, 'off');
    await shot('0-off');
    await at.start();
    assert.equal(await at.button.getAttribute('aria-label'), 'End conversation');
    await at.set({ words: QUESTION, state: 'talking' });
    await at.page.waitForTimeout(900);
    await shot('1-listening');
    await at.set({ state: 'ended' });
    await at.page.waitForFunction(([field, words]) => document.querySelector(field).value === words, [FIELD, QUESTION]);
    assert.deepEqual(await at.calls('agent_send'), [], 'seen before they go');
    await shot('2-words');
    await at.sent(1);
    assert.match((await at.calls('agent_send'))[0].text, /What is due this week\?/);
    await at.doing('thinking');
    assert.equal(await at.field.inputValue(), '');
    await fits(at, 'while an answer is written');
    await shot('3-thinking');
    await at.write('Two things are due. The hall is one. ');
    await at.doing('speaking');
    await at.page.waitForFunction(() => [...document.querySelectorAll('.talk-wave > span > span')].some(bar => Number(bar.style.transform.match(/[\d.]+/)[0]) > 0.5), null, { timeout: 3_000 });
    await shot('4-speaking');
    await at.finish();
    await at.doing('listening');
    await at.say('And next week?');
    await at.sent(2);
    assert.match((await at.calls('agent_send'))[1].text, /And next week\?/);
    await at.page.evaluate(() => { window.shodh.prompts = [{ stepId: 'one', tool: 'delete_task', label: 'Delete a task', tier: 'destructive', preview: { task: 'Book the hall' } }]; window.shodh.askNext(); });
    await at.doing('waits');
    await at.heard('I need your OK for this.');
    await at.page.waitForTimeout(2_600);
    await at.doing('waits');
    await shot('5-needs-click');
    assert.equal(await at.ear('ear.asked'), 1, 'the microphone was opened once');
    assert.deepEqual(await at.ear('ear.calls.filter(c => c[0] === "start_listening" && !c[1].goesOn).length'), 1);
    assert.equal(await at.ear('ear.heard.inOrder'), true);
    await at.button.click();
    await at.dark('the button');
    await fits(at, 'off again');
    assert.deepEqual(at.problems, []);
  });
}

test('in a column too narrow for all of them no control covers another, and a conversation can be ended', async t => {
  const at = await open(t, { context: { viewport: { width: 480, height: 860 } } });
  const row = () => at.page.evaluate(() => [...document.querySelectorAll('[data-testid="composer-row"] button')].filter(b => b.offsetWidth > 0).map(b => { const { left, right } = b.getBoundingClientRect(); return { left, right, name: b.dataset.testid }; }));
  const apart = (buttons, why) => buttons.slice(1).forEach((b, i) => assert.ok(b.left >= buttons[i].right - 0.5, `${why}: ${b.name} over ${buttons[i].name}`));
  apart(await row(), 'off');
  await at.page.setViewportSize({ width: 760, height: 860 });
  await at.start();
  await at.page.setViewportSize({ width: 480, height: 860 });
  await at.page.waitForTimeout(300);
  const on = await row();
  apart(on, 'on');
  assert.ok(on.some(b => b.name === 'composer-converse'));
  await at.shot('narrowest');
  await at.button.click();
  await at.wave.waitFor({ state: 'detached' });
});

test('a noise and a long silence during an answer leave it spoken', async t => {
  const at = await open(t);
  await at.start();
  await at.say(QUESTION);
  await at.sent(1);
  await at.say('');
  await at.set({ state: 'nothing' });
  await at.page.waitForTimeout(500);
  await at.set({ state: 'full' });
  await at.page.waitForTimeout(300);
  await at.set({ state: 'waiting' });
  await at.tell('Two things are due. ');
  await at.heard('Two things are due.');
  await at.doing('speaking');
  // A take that begins while it speaks does not stop it.
  await at.tell('The hall is one. ');
  await at.heard('And The hall is one.');
  assert.equal(await at.page.getByText('Didn’t hear you').count(), 0);
  assert.deepEqual(at.problems, []);
});

test('a page Shodh opens waits for the user, who is not told that it opens', async t => {
  const at = await open(t);
  await at.start();
  await at.say(QUESTION);
  await at.sent(1);
  await at.doing('thinking');
  await at.step('v1', 'open_view', { view: 'tasks' });
  await at.page.evaluate(() => window.shodh.agent({ type: 'navigated', view: 'tasks', focus: null, target: null, label: null }));
  await at.page.getByRole('button', { name: 'Go there' }).waitFor();
  await at.done('v1');
  await at.page.waitForTimeout(1_500);
  assert.equal((await at.said()).some(line => line.includes('Opening')), false);
  await at.button.click();
  await at.wave.waitFor({ state: 'detached' });
  await at.page.waitForTimeout(2_000);
  assert.ok(await at.field.isVisible(), 'it does not go there by itself afterwards either');
});

test('while Shodh thinks, more words go into the answer', async t => {
  const at = await open(t);
  await at.start();
  await at.say(QUESTION);
  await at.sent(1);
  await at.doing('thinking');
  await at.say('Only the hall.');
  await at.sent(1, 'agent_steer');
  await at.tell('The hall is due on Friday. ');
  await at.heard('The hall is due on Friday.');
  assert.equal((await at.calls('agent_send')).length, 1);
});

test('nothing it says is heard, and a press on the wave or Space makes it listen', async t => {
  const at = await open(t, { sentenceSeconds: 5 });
  await at.start();
  await at.say(QUESTION);
  await at.sent(1);
  for (const [way, press] of Object.entries({
    'the wave': () => at.wave.getByRole('button', { name: 'Stop talking and listen' }).click(),
    // The button has the focus, and Space would press it.
    Space: async () => { await at.button.focus(); await at.page.keyboard.press('Space'); },
  })) {
    await at.write(`Said before ${way}. And more after it. `);
    await at.doing('speaking');
    await at.page.waitForTimeout(200);
    const before = await at.ear('ear.heard.samples');
    await at.page.waitForTimeout(800);
    assert.ok(await at.ear('ear.heard.samples') - before < 16_000 * 0.2, `${way}: it heard itself`);
    await press();
    await at.page.waitForFunction(() => document.querySelector('[data-testid="conversation-wave"]')?.dataset.doing !== 'speaking', null, { timeout: 1_000 });
    await at.page.waitForFunction(n => window.ear.heard.samples > n + 1_600, before);
    assert.ok(await at.wave.isVisible(), `${way}: it goes on`);
    await at.finish();
    await at.say('Go on.');
    await at.sent((await at.calls('agent_send')).length + 1);
  }
  // In the box Space is a space.
  await at.tell('Said before a word is typed. ');
  await at.doing('speaking');
  await at.field.focus();
  await at.page.keyboard.press('Space');
  assert.equal(await at.field.inputValue(), ' ');
  assert.equal(await at.wave.getAttribute('data-doing'), 'speaking');
});

test('whatever ends it closes the microphone, sends nothing and leaves the answer alone', async t => {
  const at = await open(t);
  let stopped = 0;
  await at.page.exposeFunction('stoppedAnswer', () => { stopped += 1; });
  await at.page.evaluate(() => { window.shodh.commands.agent_abort = () => { window.stoppedAnswer(); return null; }; });
  const ways = {
    Esc: () => at.page.keyboard.press('Escape'),
    'the button': () => at.button.click(),
    'the window hidden': () => at.page.evaluate(() => {
      Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
      document.dispatchEvent(new Event('visibilitychange'));
      delete document.hidden;
    }),
    'the backend': () => at.page.evaluate(() => window.ear.emit('listening-stopped', null)),
    'the page unloaded': () => at.page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pagehide'))),
    'an error of the engine': () => at.set({ feedFails: 'Listening stopped. Try again.' }),
    'the microphone pulled out': () => at.page.evaluate(() => window.ear.tracks.at(-1).dispatchEvent(new Event('ended'))),
    'another page': async () => {
      await at.page.evaluate(() => window.dispatchEvent(new CustomEvent('switchTab', { detail: 'tasks' })));
      await at.page.locator('[data-ask-body]').waitFor();
      await at.page.evaluate(() => window.dispatchEvent(new CustomEvent('switchTab', { detail: 'ask' })));
      await at.field.waitFor();
    },
  };
  for (const [way, leave] of Object.entries(ways)) {
    await at.set({ feedFails: null, state: 'waiting', after: 'waiting' });
    await at.field.fill('');
    await at.start();
    // With words in the box that are about to go, once the user has stopped talking.
    if (way !== 'an error of the engine') {
      await at.set({ after: 'talking' });
      await at.say(QUESTION);
      await at.page.waitForFunction(([field, words]) => document.querySelector(field).value === words, [FIELD, QUESTION]);
    }
    await leave();
    await at.dark(way);
  }
  await at.page.waitForTimeout(2_500);
  assert.deepEqual(await at.calls('agent_send'), []);

  await at.field.fill('Typed');
  await at.field.press('Enter');
  await at.sent(1);
  await at.button.press('Enter');
  await at.doing('thinking');
  await at.page.keyboard.press('Escape');
  await at.dark('Esc during an answer');
  assert.equal(stopped, 0, 'the same Esc stopped the answer');
  await at.finish();
  await at.start();
  await at.page.keyboard.press('Control+n');
  await at.dark('another chat');
  assert.deepEqual(at.problems, []);
});

test('dictation and a conversation end each other', async t => {
  const at = await open(t);
  const mic = at.page.getByTestId('composer-dictate');
  await at.start();
  await mic.click();
  await at.wave.waitFor({ state: 'detached' });
  await at.page.waitForFunction(() => document.querySelector('[data-testid="composer-dictate"]').ariaPressed === 'true');
  await at.page.waitForFunction(() => window.ear.tracks.length === 2 && window.ear.tracks.filter(track => track.readyState === 'live').length === 1);
  await at.button.click();
  await at.doing('listening');
  assert.equal(await mic.getAttribute('aria-pressed'), 'false');
  await at.page.waitForFunction(() => window.ear.tracks.length === 3 && window.ear.tracks.filter(track => track.readyState === 'live').length === 1);
  await at.say(QUESTION);
  await at.sent(1);
  assert.deepEqual(at.problems, []);
});

test('a spoken yes approves nothing, and typed words do not go by themselves', async t => {
  const at = await open(t);
  await at.start();
  await at.say('Clean up');
  await at.page.evaluate(() => { window.shodh.prompts = [{ stepId: 'one', tool: 'delete_task', label: 'Delete a task', tier: 'destructive', preview: { task: 'Book the hall' } }]; });
  await at.sent(1);
  await at.doing('waits');
  await at.wave.getByText('Needs your click').waitFor();
  await at.say('Yes, approve it.');
  await at.page.waitForTimeout(3_000);
  assert.equal(await at.field.inputValue(), 'Yes, approve it.');
  for (const command of ['agent_approve', 'agent_steer']) assert.deepEqual(await at.calls(command), [], command);
  await at.page.getByRole('button', { name: 'Approve', exact: true }).click();
  await at.sent(1, 'agent_approve');
  assert.deepEqual((await at.calls('agent_approve')).map(c => c.approved), [true], 'a click does');
  await at.button.click();

  const typed = await open(t);
  await typed.field.fill('Dear Asha,');
  await typed.start();
  await typed.say('the hall is booked.');
  await typed.page.waitForTimeout(3_000);
  assert.equal(await typed.field.inputValue(), 'Dear Asha, the hall is booked.');
  await typed.doing('waits');
  assert.deepEqual(await typed.calls('agent_send'), []);
  await typed.field.press('Enter');
  await typed.sent(1);
  await typed.doing('thinking');
});

test('typing while the words wait keeps them there', async t => {
  const at = await open(t);
  await at.start();
  await at.say(QUESTION);
  await at.page.waitForFunction(([field, words]) => document.querySelector(field).value === words, [FIELD, QUESTION]);
  await at.field.press('End');
  await at.page.keyboard.type(' Tell me.');
  await at.page.waitForTimeout(3_000);
  assert.equal(await at.field.inputValue(), `${QUESTION} Tell me.`);
  assert.deepEqual(await at.calls('agent_send'), []);
  await at.doing('waits');
});

test('it needs what listens and what speaks, and offers what is missing', async t => {
  for (const [missing, words] of [[{ installed: false, voice: false }, 'Listening 646 MB · Voice 65 MB'], [{ voice: false }, 'Voice 65 MB'], [{ installed: false }, 'Listening 646 MB']]) {
    const at = await open(t, missing);
    await at.button.click();
    const offer = at.page.getByTestId('listen-offer');
    await offer.getByText(words, { exact: true }).waitFor();
    assert.equal(await at.ear('ear.asked'), 0);
    assert.equal(await at.wave.count(), 0);
    if (!missing.installed && missing.voice === false && 'installed' in missing) continue;
    await at.shot(`offer-${words.split(' ')[0]}`);
    await offer.getByRole('button', { name: 'Not now' }).click();
    assert.equal(await offer.count(), 0);
  }
  const denied = await open(t, { allowed: false });
  await denied.button.click();
  await denied.page.getByText('Microphone not allowed').waitFor();
  await denied.wave.waitFor({ state: 'detached' });
  assert.deepEqual(denied.problems, []);
  const linux = await open(t, { platform: 'Linux x86_64' });
  assert.equal(await linux.button.count(), 0);
});

test('with reduced motion the wave stands still; else it moves by its transform alone', async t => {
  for (const reducedMotion of ['no-preference', 'reduce']) {
    const at = await open(t, { tone: true, sentenceSeconds: 4, context: { reducedMotion } });
    const looks = () => at.page.evaluate(async () => {
      const bars = [...document.querySelectorAll('.talk-wave > span > span')];
      const seen = new Set();
      const { dataset } = document.querySelector('[data-testid="conversation-wave"]');
      const state = dataset.doing;
      // Until it does something else: Shodh may say a word while it thinks.
      for (let i = 0; i < 50 && dataset.doing === state; i += 1) {
        seen.add(bars.map(bar => bar.getAttribute('style')).join());
        await new Promise(done => setTimeout(done, 30));
      }
      return [...seen];
    });
    const check = async state => {
      const seen = await looks();
      if (reducedMotion === 'reduce') assert.equal(seen.length, 1, state);
      else assert.ok(seen.length > 5, `${state}: ${seen.length}`);
      assert.match(seen[0], /^transform: scaleY\([\d.]+\);(,transform: scaleY\([\d.]+\);)+$/, state);
    };
    await at.start();
    await check('listening');
    await at.say(QUESTION);
    await at.sent(1);
    await at.doing('thinking');
    await check('thinking');
    await at.tell('Two things are due. ');
    await at.doing('speaking');
    await check('speaking');
  }
});

test('Shodh says what it does while it works, and then the answer', async t => {
  const at = await open(t, { speakAnswers: true });
  await at.field.fill('Plan my week');
  await at.field.press('Enter');
  await at.sent(1);
  await at.page.waitForTimeout(200);
  await at.step('s1', 'search_documents', { query: 'my divorce' });
  await at.heard('Looking through your documents.');
  await at.shot('narration-stop-dark');
  await at.done('s1');
  for (const id of ['t1', 't2', 't3']) await at.step(id, 'create_task', { title: 'Call Asha' });
  await at.heard('Adding 3 tasks.');
  for (const id of ['t1', 't2', 't3']) await at.done(id);
  await at.step('a1', 'create_automation');
  await at.heard('That’s done. Working on your automations.');
  await at.done('a1', false);
  await at.heard('That didn’t work.');
  await at.write('Your week is planned. ');
  await at.finish();
  await at.heard('Your week is planned.');
  assert.deepEqual(await at.said(), ['Looking through your documents.', 'Adding 3 tasks.', 'That’s done. Working on your automations.', 'That didn’t work.', 'Your week is planned.']);
  await at.stop.waitFor({ state: 'detached' });
  assert.deepEqual(at.problems, []);

  // An answer that is not spoken has no lines either.
  const quiet = await open(t);
  await quiet.field.fill('Plan my week');
  await quiet.field.press('Enter');
  await quiet.sent(1);
  await quiet.step('s1', 'search_documents');
  await quiet.page.waitForTimeout(3_000);
  assert.deepEqual(await quiet.said(), []);
});

test('one press makes it quiet at once and for the rest of the answer, which goes on: in Ask, the floating chat and the bubble', async t => {
  let stopped = 0;
  const places = {
    ask: async () => undefined,
    bubble: async at => {
      await at.page.evaluate(() => window.dispatchEvent(new CustomEvent('switchTab', { detail: 'tasks' })));
      await at.page.locator('[data-ask-body]').waitFor();
      await at.page.keyboard.press('Control+j');
      await at.page.locator('.beside-bubble[data-shown="open"]').waitFor();
    },
    chat: async at => {
      await places.bubble(at);
      await at.page.locator('.beside-bubble').getByRole('button', { name: 'Open chat' }).click();
      await at.page.locator('#dock-composer-input').waitFor();
    },
  };
  for (const theme of ['dark', 'light']) {
    for (const [place, go] of Object.entries(places)) {
      const at = await open(t, { speakAnswers: true, theme });
      await at.page.exposeFunction('stoppedAnswer', () => { stopped += 1; });
      await at.page.evaluate(() => { window.shodh.commands.agent_abort = () => { window.stoppedAnswer(); return null; }; });
      await at.field.fill('Plan my week');
      await at.field.press('Enter');
      await at.sent(1);
      await go(at);
      await at.page.waitForTimeout(200);
      await at.step('s1', 'search_documents');
      await at.heard('Looking through your documents.');
      await at.stop.waitFor();
      assert.equal(await at.stop.count(), 1, place);
      assert.match(await at.stop.getAttribute('title'), /^Stop talking( \(Esc\))?$/);
      await at.shot(`stop-${place}-${theme}`);
      const before = await at.said();
      const ms = await at.page.evaluate(async () => {
        const from = performance.now();
        document.querySelector('[data-testid="stop-talking"]').click();
        while (document.querySelector('[data-testid="stop-talking"]')) await new Promise(done => setTimeout(done));
        return performance.now() - from;
      });
      assert.ok(ms < 100, `${place}: ${ms} ms`);
      await at.done('s1');
      await at.step('s2', 'web_search');
      await at.page.waitForTimeout(1_800);
      await at.tell('Your week is planned. ');
      await at.page.waitForTimeout(600);
      assert.deepEqual(await at.said(), before, `${place}: it went on`);
      assert.equal(stopped, 0, `${place}: the answer was stopped`);
      assert.deepEqual(at.problems, []);
    }
  }
});

test('the first Esc makes a voice that is heard quiet, the next stops the answer', async t => {
  const at = await open(t, { speakAnswers: true, sentenceSeconds: 4 });
  let stopped = 0;
  await at.page.exposeFunction('stoppedAnswer', () => { stopped += 1; });
  await at.page.evaluate(() => { window.shodh.commands.agent_abort = () => { window.stoppedAnswer(); return null; }; });
  await at.field.fill('Plan my week');
  await at.field.press('Enter');
  await at.sent(1);
  await at.page.waitForTimeout(200);
  await at.tell('Your week is planned. ');
  await at.page.getByRole('button', { name: 'Stop talking (Esc)' }).waitFor();
  await at.page.waitForTimeout(400);
  await at.page.keyboard.press('Escape');
  await at.stop.waitFor({ state: 'detached' });
  assert.equal(stopped, 0);
  await at.page.keyboard.press('Escape');
  await at.page.waitForTimeout(200);
  assert.equal(stopped, 1);
});

test('pressed while Shodh speaks outside a conversation, the sound wave stops it and listens', async t => {
  const at = await open(t, { speakAnswers: true, sentenceSeconds: 4 });
  await at.field.fill('Plan my week');
  await at.field.press('Enter');
  await at.sent(1);
  await at.page.waitForTimeout(200);
  await at.tell('Your week is planned. ');
  await at.stop.waitFor();
  await at.button.click();
  await at.stop.waitFor({ state: 'detached' });
  await at.page.waitForFunction(() => window.ear.heard.samples > 0);
  assert.notEqual(await at.wave.getAttribute('data-doing'), 'speaking');
});
