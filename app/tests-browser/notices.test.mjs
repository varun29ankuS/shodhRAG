/**
 * Notices in the Inbox, in a browser (see `harness.mjs`): a suggestion shows its whole
 * instruction and its time, and Yes, Change and No each do one thing. With `SHOTS` set to a
 * folder it leaves a picture of each state there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { LATER, openApp } from './harness.mjs';

/** Friday 25 December 2026, 10:30 in Kolkata. */
const NOW = Date.parse('2026-12-25T10:30:00+05:30');
const HOUR = 3_600_000;
const iso = ms => new Date(ms).toISOString();
const WORDS = 'What are the new papers on approximate nearest neighbour search?\nCompare each with HNSW, and say which one I should read first.';

/** In the page: the Inbox over a list, and what the cards' answers call. */
function noticesBackend({ items, fails }) {
  const { commands, emit } = window.shodh;
  const state = { items, calls: [], fails, made: [] };
  window.said = state;
  const said = (name, f) => { commands[name] = args => { state.calls.push([name, structuredClone(args)]); return f(args); }; };
  const settle = id => {
    state.items = state.items.filter(i => i.id !== `notice:${id}`);
    setTimeout(() => emit('inbox-changed', null));
  };
  commands.inbox_list = () => structuredClone(state.items);
  commands.get_app_settings = () => ({ automations: { model: null } });
  commands.workspaces_list = () => [];
  commands.whats_new_list = () => ({ items: [], folders: [], alerts: [], blockedReason: null });
  commands.automations_list = () => structuredClone(state.made);
  commands.automation_templates = () => [];
  commands.automation_runs = () => [];
  commands.automation_get = ({ id }) => structuredClone(state.made.find(a => a.id === id));
  said('automation_create', () => { throw new Error('a suggestion is never made this way'); });
  said('notice_result_opened', () => null);
  said('notice_dismiss', ({ id }) => { settle(id); return true; });
  said('notice_accept', ({ id, draft }) => {
    if (state.fails) throw new Error('The disk is full.');
    const given = state.items.find(i => i.id === `notice:${id}`).data.notice.facts;
    const { name, instruction, schedule } = draft ?? given;
    state.made.push({
      id: 'made', name, instruction, schedule, trigger: null, workspaceId: null, answerOnly: false, when: '', nextDueAt: new Date(Date.now() + 3_600_000).toISOString(),
      enabled: true, holdReason: null, state: 'scheduled', active: null, last: null, plannedCalls: 4, createdBy: 'user',
    });
    settle(id);
    return 'made';
  });
}

const item = (id, facts, evidence, runsOn = null, link = null) => ({
  id: `notice:${id}`, kind: 'notice', status: 'needs_you', title: 'plain title', detail: 'plain detail', link,
  data: { notice: { id, facts, evidence }, runsOn }, createdAt: iso(NOW - HOUR), updatedAt: iso(NOW - HOUR),
});
const asked = (n, days) => ({ kind: 'chat', id: `m${n}`, parent: 'chat-1', label: 'What are the new papers on approximate nearest neighbour search?', at: iso(NOW - days * 24 * HOUR) });
const suggestion = (runsOn = 'laptop') => item('s1', {
  kind: 'suggested_automation', name: 'New papers on search', instruction: WORDS, schedule: { kind: 'weekdays', at: '09:00' }, trigger: null, source: null, workspaceId: null, workspace: null, days: 3,
}, [asked(1, 1), asked(2, 2), asked(3, 3)], runsOn);
const unread = () => item('u1', { kind: 'unread_automation', automationId: 'a1', name: 'Evening digest', results: 5 },
  Array.from({ length: 5 }, (_, i) => ({ kind: 'run', id: `r${i}`, parent: 'a1', label: '', at: iso(NOW - (i + 1) * 24 * HOUR) })));
const clash = () => item('c1', { kind: 'clash', title: 'Thesis committee', startsAt: iso(NOW + 5 * HOUR), with: 'meeting', other: 'Stand-up' },
  [{ kind: 'event', id: 'e1', label: 'Thesis committee', at: iso(NOW + 5 * HOUR) }, { kind: 'event', id: 'e2', parent: 'work', label: 'Stand-up', at: iso(NOW + 5 * HOUR) }]);
const LINE = 'One task has been waiting. It is usually smaller than the worry about it.';
const brief = () => item('b1', { kind: 'morning_brief', meetings: 2, due: 3, overdue: 1, mail: 1, suggestions: 2, line: { id: 'one-worry', text: LINE } }, []);
const every = () => [suggestion(), unread(), clash(), brief()];

async function open(t, given = {}, context = {}) {
  const arg = { items: [suggestion()], fails: false, ...given };
  const { page, problems } = await openApp(t, { at: NOW, extra: noticesBackend, arg, context: { locale: 'en-IN', timezoneId: 'Asia/Kolkata', ...context } });
  const bell = page.getByTitle('Inbox', { exact: true });
  // In the Inbox only: the notice that offers Undo is such an item too, with the same title.
  const card = title => page.getByRole('region', { name: 'Inbox', exact: true }).locator('li[data-index]').filter({ hasText: title });
  const calls = name => page.evaluate(n => window.said.calls.filter(c => c[0] === n).map(c => c[1]), name);
  const shot = async name => {
    if (!process.env.SHOTS) return;
    mkdirSync(process.env.SHOTS, { recursive: true });
    await settled(page);
    await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` });
  };
  return { page, problems, bell, card, calls, shot };
}

/** Every animation that ends has ended: a measure taken before is of a moment. */
const settled = page => page.evaluate(async () => {
  const ends = document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime));
  await Promise.allSettled(ends.map(a => a.finished));
});

const button = (card, name) => card.getByRole('button', { name, exact: true });

test('a suggestion shows the whole instruction, its time and what it rests on', async t => {
  const { page, problems, bell, card, shot } = await open(t);
  await bell.click();
  const it = card('Automate this?');
  await it.getByText('Asked on 3 days').waitFor();
  assert.equal(await it.getByTestId('notice-instruction').innerText(), WORDS, 'to the letter');
  const when = await it.getByTestId('notice-when').innerText();
  assert.match(when, /^Weekdays .*9:00.* · On this computer$/);
  const names = await it.getByRole('button').allInnerTexts();
  assert.deepEqual(names.slice(-3).map(n => n.trim()), ['Yes', 'Change', 'No']);

  const why = button(it, 'Why');
  assert.equal(await why.getAttribute('aria-expanded'), 'false');
  await why.click();
  const evidence = it.getByRole('listitem');
  assert.equal(await evidence.count(), 3);
  await shot('suggestion-why');
  await evidence.first().getByRole('button').click();
  await bell.waitFor();
  assert.equal(await bell.getAttribute('aria-expanded'), 'false', 'the chat is opened');
  assert.deepEqual(problems, []);
  assert.equal(await page.getByTestId('notice-details').count(), 0);
});

test('a suggestion with nowhere to run says so', async t => {
  const { bell, card } = await open(t, { items: [suggestion('no_model')] });
  await bell.click();
  await card('Automate this?').getByText('Needs a model on this computer').waitFor();
});

test('Yes makes it once, as the card says', async t => {
  const { page, problems, bell, card, calls } = await open(t);
  await bell.click();
  const it = card('Automate this?');
  await it.waitFor();
  await page.waitForTimeout(LATER);
  await button(it, 'Yes').dblclick();
  await it.waitFor({ state: 'detached' });
  assert.deepEqual(await calls('notice_accept'), [{ id: 's1', draft: null }]);
  assert.deepEqual(await calls('automation_create'), []);
  assert.deepEqual(problems, []);
});

test('a Yes that could not be done leaves the card and says why', async t => {
  const { page, bell, card } = await open(t, { fails: true });
  await bell.click();
  const it = card('Automate this?');
  await it.waitFor();
  await page.waitForTimeout(LATER);
  await button(it, 'Yes').click();
  await page.getByText('The disk is full.').waitFor();
  assert.equal(await it.count(), 1);
});

test('Change opens the editor filled in, and saving it is the Yes', async t => {
  const { page, problems, bell, card, calls, shot } = await open(t);
  await bell.click();
  await button(card('Automate this?'), 'Change').click();
  const form = page.getByRole('form', { name: 'New automation' });
  await form.waitFor();
  assert.equal(await form.getByLabel('Name', { exact: true }).inputValue(), 'New papers on search');
  assert.equal(await form.getByLabel('What Shodh should do').inputValue(), WORDS);
  assert.equal(await form.getByLabel('Time', { exact: true }).inputValue(), '09:00');
  await shot('suggestion-change');
  assert.deepEqual(await calls('notice_accept'), [], 'nothing is made before Save');
  await form.getByLabel('Time', { exact: true }).fill('07:30');
  await form.getByRole('button', { name: 'Save' }).click();
  await form.waitFor({ state: 'detached' });
  const [{ id, draft }, ...more] = await calls('notice_accept');
  assert.equal(more.length, 0);
  assert.equal(id, 's1');
  assert.deepEqual(draft.schedule, { kind: 'weekdays', at: '07:30' });
  assert.equal(draft.instruction, WORDS);
  assert.deepEqual(await calls('automation_create'), [], 'made only as a suggestion: held to this computer');
  assert.deepEqual(problems, []);
});

test('No takes the card away, and can be undone before it counts', async t => {
  const { page, bell, card, calls } = await open(t);
  await bell.click();
  const it = card('Automate this?');
  await button(it, 'No').click();
  await it.waitFor({ state: 'detached' });
  await page.getByRole('button', { name: /^Undo/ }).first().click();
  await it.waitFor();
  assert.deepEqual(await calls('notice_dismiss'), []);

  await button(it, 'No').click();
  await it.waitFor({ state: 'detached' });
  await page.waitForFunction(() => window.said.calls.some(c => c[0] === 'notice_dismiss'), null, { timeout: 30_000 });
  assert.deepEqual(await calls('notice_dismiss'), [{ id: 's1' }]);
  assert.deepEqual(await calls('notice_accept'), []);
});

test('a waiting mail names its sender, and its subject behind Why', async t => {
  const waiting = item('m1', { kind: 'mail_waiting', since: iso(NOW - 74 * HOUR) }, [{ kind: 'mail', id: '1.7.INBOX', label: '', at: iso(NOW - 74 * HOUR) }]);
  waiting.data.mail = { from: 'Asha Rao', subject: 'Chapter two' };
  const { problems, bell, card, shot } = await open(t, { items: [waiting] });
  await bell.click();
  const it = card('Email waiting');
  await it.getByText(/^Asha Rao · Since /).waitFor();
  assert.equal(await it.getByText('Chapter two').count(), 0);
  await button(it, 'Why').click();
  await it.getByRole('listitem').getByText('Chapter two').waitFor();
  await shot('mail-waiting');
  assert.deepEqual(problems, []);
});

for (const theme of ['dark', 'light']) {
  test(`every kind fits a 1000 px window, in the ${theme} theme`, async t => {
    const { page, problems, bell, card, shot } = await open(t, { items: every() }, { viewport: { width: 1000, height: 700 } });
    if (theme === 'light') await page.getByRole('button', { name: 'Switch to light theme' }).click();
    assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), theme);
    await bell.click();
    for (const title of ['Automate this?', 'Turn off Evening digest?']) await card(title).waitFor();
    await settled(page);
    await shot(`notices-${theme}`);
    const fit = await page.evaluate(async () => (await import('/src/features/launch/textFit.ts')).clippedText(document));
    assert.equal(fit.count, 0, JSON.stringify(fit));
    const box = await card('Automate this?').boundingBox();
    for (const name of ['Yes', 'Change', 'No']) {
      const b = await button(card('Automate this?'), name).boundingBox();
      assert.ok(b.x >= box.x && b.x + b.width <= box.x + box.width, `${name} is inside its card`);
    }
    const panel = await page.getByRole('region', { name: 'Inbox' }).boundingBox();
    assert.ok(panel.x >= 0 && panel.x + panel.width <= 1000, 'the panel is inside the window');
    // The rest are further down the list.
    await page.keyboard.press('j');
    await page.keyboard.press('j');
    await card('Two things at once').waitFor();
    await page.keyboard.press('j');
    await card('Your day').getByText('2 meetings · 3 due · 1 overdue · 1 email · 2 suggestions').waitFor();
    assert.equal(await card('Your day').getByTestId('brief-line').innerText(), LINE);
    const under = await page.evaluate(async () => (await import('/src/features/launch/textFit.ts')).clippedText(document));
    assert.equal(under.count, 0, JSON.stringify(under));
    await shot(`notices-${theme}-end`);
    assert.deepEqual(problems, []);
  });
}
