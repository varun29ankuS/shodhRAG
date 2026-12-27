/**
 * Talking with Shodh, in a browser with Chrome's stand-in microphone (a beep once a second) and
 * a stand-in engine: the bubble, Space held, Ask, the offer and Settings. With `SHOTS` set to a
 * folder it leaves a picture of each state there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { FIELD, openApp } from './harness.mjs';
import { besideBackend } from './besideBackend.mjs';
import { listenBackend } from './listenBackend.mjs';

/** `SENDS_AFTER_MS` (features/listen/take.ts), and some more. */
const SENT = 1800 + 700;
/** `HOLD_MS` (features/listen/holdSpace.ts), and some more. */
const HELD = 250 + 200;

async function open(t, { view = 'tasks', context = {}, allowed = true, beside = {}, ...ear } = {}) {
  const { page, problems } = await openApp(t, {
    extra: besideBackend, arg: { arrival: 'appear', ...beside }, more: [[listenBackend, ear]],
    context: { ...(allowed ? { permissions: ['microphone'] } : {}), ...context },
  });
  const bubble = page.locator('.beside-bubble[data-shown="open"]');
  const at = {
    page, problems, bubble,
    box: bubble.getByRole('textbox'),
    mic: name => bubble.getByRole('button', { name, exact: true }),
    ear: read => page.evaluate(`(ear => ${read})(window.ear)`),
    calls: name => page.evaluate(n => window.beside.calls.filter(c => c[0] === n).map(c => c[1]), name),
    set: change => page.evaluate(more => Object.assign(window.ear, more), change),
    /** Listening, and the engine has had sound. */
    async listening(where = bubble) {
      await where.getByRole('button', { name: 'Done talking', exact: true }).waitFor();
      await page.waitForFunction(() => window.ear.heard.samples > 0);
    },
    /** Every microphone there was is closed. */
    async dark(why) {
      await page.waitForFunction(() => window.ear.tracks.length > 0 && window.ear.tracks.every(track => track.readyState === 'ended'), null, { timeout: 3_000 })
        .catch(() => assert.fail(`${why}: the microphone stayed open`));
    },
    async called() {
      await page.keyboard.press('Control+j');
      await bubble.waitFor();
    },
    async settings() {
      await page.evaluate(async () => {
        (await import('/src/features/memory/navigation.ts')).requestSettingsSection('general');
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
      });
      await page.locator('#voice-settings-title').waitFor();
    },
    go: name => page.evaluate(detail => window.dispatchEvent(new CustomEvent('switchTab', { detail })), name),
    async shot(name) {
      if (!process.env.SHOTS) return;
      mkdirSync(process.env.SHOTS, { recursive: true });
      await page.evaluate(() => Promise.allSettled(document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime)).map(a => a.finished)));
      await page.screenshot({ path: `${process.env.SHOTS}/listen-${name}.png` });
    },
  };
  if (view !== 'ask') {
    await at.go(view);
    await page.locator('[data-ask-body]').waitFor();
    await page.waitForFunction(() => document.querySelector('.beside-walker')?.style.visibility === '');
  }
  return at;
}

const LOOKS = [[1280, 860], [760, 860]].flatMap(([width, height]) => ['dark', 'light'].map(theme => ({ width, height, theme })));

for (const { width, height, theme } of LOOKS) {
  const name = what => `${what}-${width}-${theme}`;
  const start = async (t, more = {}) => {
    const at = await open(t, { context: { viewport: { width, height } }, ...more });
    if (theme === 'light') await at.page.getByRole('button', { name: 'Switch to light theme' }).click();
    await at.page.mouse.move(width / 2, height / 2);
    return at;
  };

  test(`talked to in its bubble: heard, written and sent, ${width} wide, ${theme}`, async t => {
    const at = await start(t);
    await at.called();
    await at.shot(name('idle'));
    await at.mic('Talk').click();
    await at.listening();
    // The beep comes once a second.
    await at.page.waitForFunction(() => window.ear.heard.loudest > 0.05);
    await at.shot(name('listening'));
    assert.equal(await at.bubble.getByText('Listening…').count(), 1);
    await at.set({ wait: true });
    await at.mic('Done talking').click();
    await at.bubble.getByText('Writing…').waitFor();
    await at.dark('the end of a take');
    await at.shot(name('hearing'));
    await at.page.waitForFunction(() => window.ear.hearNow);
    await at.page.evaluate(() => window.ear.hearNow());
    await at.bubble.getByText('Sending… Esc stops').waitFor();
    assert.equal(await at.box.inputValue(), 'What is due this week?');
    assert.deepEqual(await at.calls('agent_send'), []);
    await at.shot(name('words'));
    await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_send'));
    const [sent] = await at.calls('agent_send');
    assert.match(sent.text, /What is due this week\?/);
    assert.equal(await at.box.inputValue(), '');
    const heard = await at.ear('ear.heard');
    assert.ok(heard.inOrder && heard.largest <= 128_000 && heard.samples > 16_000 * 0.2, JSON.stringify(heard));
    assert.deepEqual(at.problems, []);
  });

  test(`listening is offered once it is asked for, and nothing comes unasked, ${width} wide, ${theme}`, async t => {
    const at = await start(t, { installed: false, voice: false });
    await at.called();
    await at.mic('Talk').click();
    const offer = at.bubble.getByTestId('listen-offer');
    await offer.getByText('Listening 646 MB · Voice 65 MB').waitFor();
    await at.shot(name('offer'));
    assert.equal(await at.ear('ear.asked'), 0, 'the microphone was opened for nothing');
    assert.deepEqual(await at.ear("ear.calls.filter(c => c[0].startsWith('install'))"), []);

    await offer.getByRole('button', { name: 'Download' }).click();
    await at.page.evaluate(() => window.ear.arrives.listening(0.4));
    await offer.getByText('Downloading 36%').waitFor();
    await at.shot(name('downloading'));
    await offer.getByRole('button', { name: 'Stop' }).click();
    await offer.getByRole('button', { name: 'Resume' }).waitFor();
    assert.deepEqual(await at.ear('ear.calls.map(c => c[0])'), ['start_listening', 'install_listening', 'stop_listening_install'], 'Stop stops both');

    // It goes on while the bubble is away.
    await offer.getByRole('button', { name: 'Resume' }).click();
    await at.page.waitForFunction(() => window.ear.listening.installing);
    await at.page.keyboard.press('Escape');
    await at.bubble.waitFor({ state: 'detached' });
    await at.page.evaluate(() => window.ear.arrives.listening(1));
    await at.page.waitForFunction(() => window.ear.voice.installing);
    await at.page.evaluate(() => window.ear.arrives.voice(1));
    await at.page.waitForFunction(() => window.ear.voice.installed);
    assert.equal(await at.ear('ear.asked'), 0, 'it listened by itself');
    await at.called();
    await at.mic('Talk').click();
    await at.listening();
    await at.page.keyboard.press('Escape');
    await at.dark('Esc');
    assert.ok(await at.bubble.isVisible(), 'the same Esc closed the bubble');
    assert.deepEqual(at.problems, []);
  });
}

test('Space scrolls when pressed briefly; held, Shodh comes and listens until it is let go', async t => {
  const at = await open(t, { view: 'tasks', beside: { tasks: 60 } });
  await at.page.waitForTimeout(300);
  const top = () => at.page.evaluate(() => Math.max(...[...document.querySelectorAll('*')].map(e => e.scrollTop)));
  await at.page.mouse.click(700, 500);
  await at.page.evaluate(() => document.activeElement?.blur?.());
  const before = await top();
  const scrolls = await at.page.evaluate(() => [...document.querySelectorAll('main *')].some(e => /auto|scroll/.test(getComputedStyle(e).overflowY) && e.scrollHeight > e.clientHeight + 40));
  await at.page.keyboard.press('Space', { delay: 60 });
  await at.page.waitForTimeout(600);
  assert.ok(scrolls, 'there is nothing to scroll');
  assert.ok(await top() > before, 'a short press scrolled nothing');
  assert.equal(await at.ear('ear.asked'), 0);
  assert.equal(await at.bubble.count(), 0);

  await at.page.evaluate(() => document.activeElement?.blur?.());
  await at.page.keyboard.down('Space');
  await at.page.waitForTimeout(HELD);
  // Held, a key comes again and again; the box has the focus by now.
  for (let i = 0; i < 5; i += 1) { await at.page.keyboard.down('Space'); await at.page.waitForTimeout(30); }
  await at.listening();
  assert.equal(await at.box.evaluate(box => box === document.activeElement), true);
  await at.page.keyboard.up('Space');
  await at.dark('Space let go');
  await at.bubble.getByText('Sending… Esc stops').waitFor();
  assert.equal(await at.box.inputValue(), 'What is due this week?', 'Space was typed too');
  await at.page.waitForTimeout(SENT);
  assert.equal((await at.calls('agent_send')).length, 1);
  assert.deepEqual(at.problems, []);
});

test('Space is itself in a field, on a button, with a dialog open, and where nothing is installed', async t => {
  const at = await open(t);
  const hold = async () => { await at.page.keyboard.down('Space'); await at.page.waitForTimeout(HELD); await at.page.keyboard.up('Space'); };
  await at.called();
  await at.box.focus();
  await hold();
  assert.match(await at.box.inputValue(), /^ +$/);
  await at.box.fill('');
  await at.page.keyboard.press('Escape');
  await at.page.getByRole('button', { name: 'Switch to light theme' }).focus();
  await hold();
  await at.page.getByRole('button', { name: 'Switch to dark theme' }).waitFor();
  await at.page.evaluate(() => {
    document.activeElement.blur();
    const dialog = document.createElement('div');
    dialog.setAttribute('role', 'dialog');
    dialog.id = 'in-the-way';
    dialog.textContent = 'A question';
    document.body.append(dialog);
  });
  await hold();
  await at.page.evaluate(() => document.getElementById('in-the-way').remove());
  assert.equal(await at.ear('ear.asked'), 0);
  const without = await open(t, { installed: false });
  await without.page.keyboard.down('Space');
  await without.page.waitForTimeout(HELD);
  await without.page.keyboard.up('Space');
  assert.equal(await without.bubble.count(), 0);
});

test('whatever ends a take closes the microphone', async t => {
  const at = await open(t);
  const ways = {
    'the button of a bubble that closes': () => at.bubble.getByRole('button', { name: 'Close', exact: true }).click(),
    'Ctrl+J': () => at.page.keyboard.press('Control+j'),
    'another page': async () => { await at.go('ask'); await at.page.locator(FIELD).waitFor(); await at.go('tasks'); },
    'the window hidden': () => at.page.evaluate(() => {
      Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
      document.dispatchEvent(new Event('visibilitychange'));
      delete document.hidden;
    }),
    'the backend': () => at.page.evaluate(() => window.ear.emit('listening-stopped', null)),
    'the page unloaded': () => at.page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pagehide'))),
    'nothing said': () => at.set({ state: 'nothing' }),
    'the longest take': () => at.set({ state: 'full' }),
    'an error of the engine': () => at.set({ feedFails: 'Listening stopped. Try again.' }),
    'the microphone pulled out': () => at.page.evaluate(() => window.ear.tracks.at(-1).dispatchEvent(new Event('ended'))),
  };
  for (const [way, leave] of Object.entries(ways)) {
    await at.set({ state: 'talking', words: '', feedFails: null });
    if (await at.bubble.count() === 0) await at.called();
    await at.mic('Talk').click();
    await at.listening();
    await leave();
    await at.dark(way);
    await at.page.waitForFunction(() => !document.querySelector('.beside-bubble [aria-pressed="true"]'));
    await at.page.waitForTimeout(250);
  }
  // Held, and the window lost the keyboard.
  await at.set({ state: 'talking' });
  if (await at.bubble.count() > 0) await at.bubble.getByRole('button', { name: 'Close', exact: true }).click();
  await at.bubble.waitFor({ state: 'detached' });
  await at.page.evaluate(() => document.activeElement?.blur?.());
  await at.page.keyboard.down('Space');
  await at.page.waitForTimeout(HELD);
  await at.listening();
  await at.page.evaluate(() => window.dispatchEvent(new Event('blur')));
  await at.dark('the keyboard lost');
  await at.page.keyboard.up('Space');
  assert.deepEqual(await at.calls('agent_send'), []);
  assert.deepEqual(at.problems, []);
});

test('another page or another chat closes the microphone of Ask', async t => {
  const at = await open(t, { view: 'ask' });
  const row = at.page.getByTestId('composer-dictate');
  const leaves = {
    'another page': async () => { await at.go('tasks'); await at.page.locator('[data-ask-body]').waitFor(); },
    'another chat': () => at.page.keyboard.press('Control+n'),
  };
  for (const [way, leave] of Object.entries(leaves)) {
    await at.go('ask');
    await row.click();
    await at.listening(at.page);
    await leave();
    await at.dark(way);
  }
  await at.page.waitForTimeout(SENT);
  assert.deepEqual(await at.calls('agent_send'), []);
  assert.deepEqual(at.problems, []);
});

test('cut off at the longest take, the words wait for a press', async t => {
  const at = await open(t);
  await at.called();
  await at.mic('Talk').click();
  await at.listening();
  await at.set({ state: 'full' });
  await at.dark('the longest take');
  await at.mic('Talk').waitFor();
  await at.page.waitForTimeout(SENT);
  assert.equal(await at.box.inputValue(), 'What is due this week?');
  assert.deepEqual(await at.calls('agent_send'), []);
});

test('left while the system asks: allowed late, the microphone is closed at once', async t => {
  const at = await open(t, { slow: true });
  await at.called();
  await at.mic('Talk').click();
  await at.page.waitForFunction(() => window.ear.allow);
  await at.page.keyboard.press('Escape');
  await at.mic('Talk').waitFor();
  await at.page.evaluate(() => window.ear.allow());
  await at.dark('allowed late');
  assert.equal(await at.ear('ear.heard.samples'), 0);
});

test('not allowed, no memory: one plain line, and the box works on', async t => {
  const denied = await open(t, { allowed: false });
  await denied.called();
  await denied.mic('Talk').click();
  await denied.page.getByText('Microphone not allowed').waitFor();
  await denied.mic('Talk').waitFor();
  await denied.box.fill('Typed');
  assert.deepEqual(denied.problems, []);
  const full = await open(t);
  await full.set({ refuse: 'Not enough free memory to listen. Close an app and try again.' });
  await full.called();
  await full.mic('Talk').click();
  await full.page.getByText('Not enough free memory to listen. Close an app and try again.').waitFor();
  assert.equal(await full.ear('ear.asked'), 0);
});

test('Esc, typing or a press in the box keeps the words from going', async t => {
  const at = await open(t);
  await at.called();
  const ways = [
    ['Esc', () => at.page.keyboard.press('Escape'), 'What is due this week?'],
    ['typing', () => at.page.keyboard.type('!'), 'What is due this week?!'],
    ['an arrow', () => at.page.keyboard.press('ArrowLeft'), 'What is due this week?'],
    ['a press', () => at.box.click(), 'What is due this week?'],
  ];
  for (const [way, stop, left] of ways) {
    await at.box.fill('');
    await at.mic('Talk').click();
    await at.listening();
    await at.mic('Done talking').click();
    await at.bubble.getByText('Sending… Esc stops').waitFor();
    if (way === 'typing' || way === 'an arrow') await at.box.focus();
    await stop();
    await at.mic('Talk').waitFor();
    await at.page.waitForTimeout(SENT);
    assert.equal(await at.box.inputValue(), left, way);
    assert.deepEqual(await at.calls('agent_send'), [], way);
  }
  // Behind typed words they wait for a press; and Enter is one.
  await at.box.fill('Dear Asha,');
  await at.mic('Talk').click();
  await at.listening();
  await at.mic('Done talking').click();
  await at.page.waitForFunction(() => document.querySelector('.beside-bubble textarea').value.includes('week'));
  await at.page.waitForTimeout(SENT);
  assert.deepEqual(await at.calls('agent_send'), []);
  await at.box.press('Enter');
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_send'));
});

test('a spoken yes approves nothing: not what the bubble is about, not what an answer asks', async t => {
  const talk = async at => {
    await at.set({ words: 'Yes, approve it.' });
    await at.mic('Talk').click();
    await at.listening();
    await at.mic('Done talking').click();
    await at.page.waitForFunction(() => document.querySelector('.beside-bubble textarea').value !== '');
    await at.page.waitForTimeout(SENT);
    assert.equal(await at.box.inputValue(), 'Yes, approve it.', 'it waits for a press');
  };
  const refused = async at => {
    for (const command of ['agent_approve', 'notice_accept', 'agent_steer']) assert.deepEqual(await at.calls(command), [], command);
    assert.deepEqual(at.problems, []);
  };
  for (const what of ['approval', 'suggestion']) {
    const at = await open(t);
    await at.page.evaluate(name => window.beside.show([window.beside[name]()]), what);
    await at.bubble.waitFor();
    await at.page.waitForTimeout(600);
    await talk(at);
    assert.deepEqual(await at.calls('agent_send'), []);
    await refused(at);
  }
  const at = await open(t);
  await at.called();
  await at.page.evaluate(() => { window.shodh.prompts = [{ stepId: 'one', tool: 'delete_task', label: 'Delete a task', tier: 'destructive', preview: { task: 'Book the hall' } }]; });
  await at.box.fill('Clean up');
  await at.box.press('Enter');
  await at.bubble.getByRole('button', { name: /^Approve/ }).waitFor();
  await talk(at);
  assert.equal((await at.calls('agent_send')).length, 1);
  await refused(at);
});

test('in Ask: talked into the box and sent; Esc while an answer runs stops the microphone, not the answer', async t => {
  const at = await open(t, { view: 'ask' });
  const [row, field] = [at.page.getByTestId('composer-dictate'), at.page.locator(FIELD)];
  await row.click();
  await at.listening(at.page);
  await at.shot('ask-listening');
  await row.click();
  await at.page.getByText('Sending… Esc stops').waitFor();
  assert.equal(await field.inputValue(), 'What is due this week?');
  await at.shot('ask-words');
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_send'));
  await at.dark('sent from Ask');
  await at.page.evaluate(() => window.shodh.write('Two things. '));
  let stopped = 0;
  await at.page.exposeFunction('stoppedAnswer', () => { stopped += 1; });
  await at.page.evaluate(() => { window.shodh.commands.agent_abort = () => { window.stoppedAnswer(); return null; }; });
  await row.click();
  await at.listening(at.page);
  await at.page.keyboard.press('Escape');
  await at.dark('Esc in Ask');
  await at.page.waitForTimeout(200);
  assert.equal(stopped, 0);
  assert.deepEqual(at.problems, []);
});

test('in Ask, listening is offered over the box', async t => {
  const at = await open(t, { view: 'ask', installed: false });
  await at.page.getByTestId('composer-dictate').click();
  await at.page.getByTestId('listen-offer').getByText('Listening 646 MB', { exact: true }).waitFor();
  await at.shot('ask-offer');
  await at.set({ localOnly: true });
  await at.page.getByTestId('listen-offer').getByRole('button', { name: 'Download' }).click();
  await at.page.getByText('No downloads in Local-only mode').waitFor();
  await at.page.getByTestId('listen-offer').getByRole('button', { name: 'Not now' }).click();
  assert.equal(await at.page.getByTestId('listen-offer').count(), 0);
});

test('a spoken question is answered aloud, a typed one is not, and talking makes Shodh quiet', async t => {
  const at = await open(t);
  await at.called();
  await at.box.fill('Typed');
  await at.box.press('Enter');
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_send'));
  await at.page.waitForTimeout(200);
  await at.page.evaluate(() => { window.shodh.write('A typed answer. '); window.shodh.finish(); });
  await at.page.waitForTimeout(600);
  assert.deepEqual(await at.ear('ear.said'), []);

  const talk = async () => {
    await at.mic('Talk').click();
    await at.listening();
    await at.mic('Done talking').click();
  };
  await talk();
  await at.page.waitForFunction(() => window.beside.calls.filter(c => c[0] === 'agent_send').length === 2);
  await at.page.waitForTimeout(200);
  await at.page.evaluate(() => window.shodh.write('Two things are due. The hall is one. The slides are the other. '));
  await at.page.waitForFunction(() => window.ear.said.length > 0);
  assert.equal(await at.ear('ear.said[0]'), 'Two things are due.');

  // Talked into: quiet at once, and what it says then is said again.
  await at.set({ words: 'Only the hall.' });
  await at.mic('Talk').click();
  await at.listening();
  const until = await at.ear('ear.said.length');
  await at.page.waitForTimeout(1_500);
  assert.equal(await at.ear('ear.said.length'), until, 'it spoke into the microphone');
  await at.mic('Done talking').click();
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_steer'));
  await at.page.evaluate(() => window.shodh.write('The hall is due on Friday. The rest can wait. '));
  await at.page.waitForFunction(n => window.ear.said.length > n, until);
  assert.equal(await at.ear(`ear.said[${until}]`), 'The hall is due on Friday.');
  assert.deepEqual(at.problems, []);
});

test('an answer that arrives while the user talks waits until they are done', async t => {
  const at = await open(t, { speakAnswers: true });
  await at.called();
  await at.mic('Talk').click();
  await at.listening();
  // The answer begins during the take: what was asked before it is quiet for good.
  await at.box.fill('Typed');
  await at.box.press('Enter');
  await at.page.waitForFunction(() => window.beside.calls.some(c => c[0] === 'agent_send'));
  await at.page.waitForTimeout(200);
  await at.page.evaluate(() => window.shodh.write('Two things are due. The hall is one. '));
  await at.page.waitForTimeout(1_000);
  assert.deepEqual(await at.ear('ear.said'), []);
  await at.page.keyboard.press('Escape');
  await at.page.waitForFunction(() => window.ear.said.length > 0);
});

test('the mark follows how loud it is, and stands still with reduced motion', async t => {
  for (const reducedMotion of ['no-preference', 'reduce']) {
    const at = await open(t, { context: { reducedMotion } });
    await at.called();
    await at.mic('Talk').click();
    await at.listening();
    const looks = await at.page.evaluate(async () => {
      const seen = new Set();
      for (let i = 0; i < 60; i += 1) {
        seen.add(document.querySelector('.beside-bubble .listen-level').children[2].style.transform);
        await new Promise(done => setTimeout(done, 30));
      }
      return [...seen];
    });
    if (reducedMotion === 'reduce') assert.deepEqual(looks, ['scaleY(0.24)']);
    else assert.ok(looks.length > 3, looks.join(' '));
  }
});

test('in Settings, under the voice, listening is downloaded and removed', async t => {
  const at = await open(t, { view: 'ask' });
  await at.settings();
  const part = at.page.locator('section[aria-labelledby="listen-settings-title"]');
  await part.scrollIntoViewIfNeeded();
  await part.getByText('English · 646 MB · works offline').waitFor();
  await at.shot('settings');
  await part.getByRole('button', { name: 'Remove' }).click();
  await part.getByRole('button', { name: 'Download' }).click();
  await at.page.evaluate(() => window.ear.arrives.listening(0.5));
  await part.getByText('Downloading 50%').waitFor();
  await part.getByRole('button', { name: 'Stop' }).click();
  await part.getByRole('button', { name: 'Resume' }).waitFor();
});

test('on Linux there is no microphone to press, and nothing to download', async t => {
  const at = await open(t, { platform: 'Linux x86_64' });
  await at.called();
  assert.equal(await at.mic('Talk').count(), 0);
  await at.page.keyboard.press('Escape');
  await at.go('ask');
  await at.page.locator(FIELD).waitFor();
  assert.equal(await at.page.getByTestId('composer-dictate').count(), 0);
  await at.settings();
  assert.equal(await at.page.locator('#listen-settings-title').count(), 0);
});
