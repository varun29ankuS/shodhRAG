/**
 * The Automations view in a browser (see `harness.mjs`): one sentence makes an automation,
 * a row opens in place, and what is being edited survives everything around it. With
 * `SHOTS` set to a folder it leaves a picture of each state there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { openApp } from './harness.mjs';

/** Friday 25 December 2026, 10:30 in Kolkata. */
const NOW = Date.parse('2026-12-25T10:30:00+05:30');
const HOUR = 3_600_000;
const iso = ms => new Date(ms).toISOString();

/** In the page: the automation commands over a list a test can read and change. */
function automationsBackend({ automations, runs, model, draft, templates }) {
  const { commands, emit } = window.shodh;
  const state = { automations, runs, calls: [], draft };
  window.auto = state;
  const changed = () => emit('automations-changed', null);
  const find = id => state.automations.find(a => a.id === id);
  const said = (name, f) => { commands[name] = args => { state.calls.push([name, structuredClone(args)]); return f(args); }; };
  const saved = (a, d) => Object.assign(a, d, { when: '', nextDueAt: d.schedule ? new Date(Date.now() + 3_600_000).toISOString() : null, state: d.schedule ? 'scheduled' : d.trigger ? 'watching' : 'manual' });
  commands.get_app_settings = () => ({ automations: { model } });
  commands.model_usage_today = () => ({ day: '2026-12-25', total: 6, bySpender: [{ spender: 'automations', calls: 6 }], resetsAt: '2026-12-26T00:00:00Z' });
  commands.workspaces_list = () => [['w1', 'Vector search'], ['w2', 'Thesis']].map(([id, name]) => ({
    id, name, description: '', icon: 'folder', color: 'gray', template: 'blank', pinned: false, archived: false,
    createdAt: '2026-12-01T00:00:00Z', updatedAt: '2026-12-01T00:00:00Z', lastActiveAt: null, instructionsVersion: 0,
    sourceCounts: { folders: 1, files: 0, snippets: 0, papers: 0 }, chatCount: 0, lastChatAt: null,
  }));
  commands.whats_new_list = () => ({ items: [], folders: [{ sourceId: 's1', folder: 'C:\\Users\\me\\Downloads', on: true }], alerts: [{ id: 'p1', words: 'vector databases' }], blockedReason: null });
  commands.automations_list = () => structuredClone(state.automations);
  commands.automation_templates = () => templates;
  commands.automation_runs = ({ id }) => state.runs[id] ?? [];
  commands.automation_run_get = ({ runId }) => {
    const run = Object.values(state.runs).flat().find(r => r.id === runId);
    if (!run) throw new Error('No such run.');
    return run;
  };
  said('automation_draft', () => {
    if (!state.draft) throw new Error('The model did not answer.');
    return state.draft;
  });
  said('automation_create', ({ draft: d }) => {
    const a = saved({ id: `new-${state.automations.length}`, answerOnly: false, enabled: true, holdReason: null, active: null, last: null, plannedCalls: 4, createdBy: 'user' }, d);
    state.automations.push(a);
    setTimeout(changed);
    return structuredClone(a);
  });
  said('automation_update', ({ id, draft: d }) => { const a = saved(find(id), d); setTimeout(changed); return structuredClone(a); });
  said('automation_delete', ({ id }) => { state.automations = state.automations.filter(a => a.id !== id); setTimeout(changed); return true; });
  said('automation_pause', ({ id }) => { const a = find(id); a.was = a.state; a.state = 'off'; a.enabled = false; setTimeout(changed); return structuredClone(a); });
  said('automation_resume', ({ id }) => { const a = find(id); a.state = a.was ?? 'scheduled'; a.enabled = true; setTimeout(changed); return structuredClone(a); });
  said('automation_run_now', ({ id }) => {
    const a = find(id);
    const run = { id: `run-${Date.now()}`, jobId: id, trigger: 'manual', state: 'running', plannedCalls: 4, usedCalls: 0, createdAt: new Date().toISOString() };
    state.runs[id] = [run, ...(state.runs[id] ?? [])];
    Object.assign(a, { active: run, state: 'running' });
    setTimeout(changed);
    return run;
  });
  said('engine_approval_decide', ({ decision }) => {
    const run = Object.values(state.runs).flat().find(r => r.approval?.id === decision.approvalId);
    run.approval.decision = decision.chosen.length === 0 ? 'denied' : decision.chosen.length < run.approval.writes.length ? 'partly' : 'approved';
    Object.assign(run, { state: 'succeeded', waitReason: null, summary: `${decision.chosen.length} changes made` });
    const a = state.automations.find(x => x.active?.id === run.id);
    Object.assign(a, { active: null, last: run, state: 'watching' });
    setTimeout(changed);
    return structuredClone(run);
  });
}

const run = (id, ago, patch = {}) => ({
  id, jobId: '', trigger: 'schedule', state: 'succeeded', waitReason: null, plannedCalls: 4, usedCalls: 2, conversationId: `auto-${id}`,
  summary: 'Done', createdAt: iso(NOW - ago * HOUR), startedAt: iso(NOW - ago * HOUR), endedAt: iso(NOW - ago * HOUR + 60_000), steps: [], ...patch,
});
const automation = (id, name, state, patch = {}) => ({
  id, name, state, instruction: 'Tell me what is due today, what changed overnight, and the one thing I should start with.', workspaceId: null, schedule: null, trigger: null,
  answerOnly: false, when: '', nextDueAt: null, enabled: state !== 'off', holdReason: null, active: null, last: null, plannedCalls: 4, createdBy: 'user', ...patch,
});

/** Every state a row can be in. */
function everyState() {
  const asks = run('ask', 1.2, {
    trigger: 'event', state: 'waiting', waitReason: 'approval', summary: null, endedAt: null,
    approval: {
      id: 'ap1', runId: 'ask', title: 'Wants to make 3 changes', decision: null, createdAt: iso(NOW), expiresAt: iso(NOW + 24 * HOUR), result: {},
      writes: ['Move "DiskANN.pdf" to Vector search', 'Move "Attention survey.pdf" to Thesis', 'Add the tag "to read" to both'].map((label, i) => ({ stepId: `s${i}`, tool: 't', label, tier: 'write', args: {}, preview: {} })),
    },
  });
  const wait = (id, waitReason, patch = {}) => run(id, 0.3, { state: 'waiting', waitReason, summary: null, endedAt: null, ...patch });
  const failed = run('bad', 9, { state: 'failed', summary: null, errorDetail: 'No model answered.' });
  const from = iso(NOW - 100 * HOUR);
  const runs = {
    files: [asks, run('f1', 30, { summary: 'Filed 2 papers' })],
    brief: [run('b1', 2.5, { summary: '2 tasks due. Start with the baseline table.' }), run('b2', 26.5, { summary: 'Nothing due. 1 new paper.' }), run('b3', 50.5, { summary: '3 tasks due.' })],
    hourly: Array.from({ length: 20 }, (_, i) => run(`h${i}`, i + 0.5, { summary: 'Nothing new' })),
    checks: [failed, run('c1', 33, { summary: 'Nothing retracted' })],
    held: [failed],
    going: [run('g1', 0.1, { state: 'running', summary: null, endedAt: null, usedCalls: 1 })],
    limit: [wait('l1', 'quota', { nextAttemptAt: iso(NOW + 14 * HOUR) })],
  };
  const list = [
    automation('manual', 'Tidy the reading list', 'manual', { when: 'Only when you start it' }),
    automation('off', 'Evening summary', 'off', { schedule: { kind: 'daily', at: '18:00' }, nextDueAt: null }),
    automation('held', 'Compare baselines', 'on_hold', { schedule: { kind: 'monthly', day: 'last', at: '09:00' }, holdReason: 'failures', last: failed }),
    automation('limit', 'Long literature scan', 'paused', { schedule: { kind: 'daily', at: '10:15' }, nextDueAt: iso(NOW + 23.75 * HOUR), active: runs.limit[0] }),
    automation('going', 'Find new datasets', 'running', { schedule: { kind: 'every_hours', hours: 12, from }, nextDueAt: iso(NOW + 8 * HOUR), active: runs.going[0] }),
    automation('hourly', 'Watch the build', 'scheduled', { schedule: { kind: 'every_hours', hours: 1, from }, nextDueAt: iso(NOW + 0.5 * HOUR), last: runs.hourly[0] }),
    automation('checks', 'Check for retractions of everything I cite in the thesis', 'scheduled', { schedule: { kind: 'every_hours', hours: 12, from }, nextDueAt: iso(NOW + 8 * HOUR), last: failed }),
    automation('brief', 'Morning brief', 'scheduled', { schedule: { kind: 'weekdays', at: '08:00' }, nextDueAt: '2026-12-28T02:30:00Z', last: runs.brief[0] }),
    automation('files', 'Sort new downloads', 'needs_you', { trigger: { kind: 'files_added', sourceId: 's1' }, when: 'When files arrive', active: asks }),
  ];
  return { automations: list, runs };
}

const TEMPLATES = [
  { id: 'summarise_papers', name: 'Summarise new papers', when: 'When an alert finds papers', instruction: 'Summarise each paper.', schedule: null, triggerKind: 'paper_found', needsWorkspace: false, answerOnly: true, plannedCalls: 1, estimate: '1 model call a run' },
  { id: 'weekly_digest', name: 'Weekly workspace digest', when: 'Every week on Mon at 09:00', instruction: 'Write a digest.', schedule: { kind: 'weekly', days: ['mon'], at: '09:00' }, triggerKind: null, needsWorkspace: true, answerOnly: false, plannedCalls: 4, estimate: 'up to 4 model calls a run (about 16 a month)' },
];

async function open(t, given = {}, context = {}) {
  const arg = { automations: [], runs: {}, model: { provider: 'lmstudio', model: 'qwen3-8b' }, draft: null, templates: TEMPLATES, ...given };
  const { page, problems } = await openApp(t, { at: NOW, extra: automationsBackend, arg, context: { locale: 'en-IN', timezoneId: 'Asia/Kolkata', ...context } });
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('switchTab', { detail: 'automations' })));
  await page.getByRole('heading', { name: 'Automations', level: 1 }).waitFor();
  const calls = name => page.evaluate(n => window.auto.calls.filter(c => c[0] === n).map(c => c[1]), name);
  const say = async words => {
    await page.getByLabel('Describe an automation').fill(words);
    await page.getByRole('button', { name: 'Set up', exact: true }).click();
  };
  const shot = async name => {
    if (!process.env.SHOTS) return;
    mkdirSync(process.env.SHOTS, { recursive: true });
    await page.waitForTimeout(1100);
    await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` });
  };
  const row = name => page.getByRole('list', { name: 'Automations', exact: true }).getByRole('listitem').filter({ has: page.getByRole('switch', { name, exact: true }) });
  const head = name => row(name).locator('button[aria-expanded]').first();
  return { page, problems, calls, say, shot, row, head };
}

/**
 * Text cut off without its whole text in a title, by the launch test's own measure. A view
 * slides up a few pixels as it opens, which counts as overflow: what ends is waited for.
 */
const cut = page => page.evaluate(async () => {
  const ends = document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime));
  await Promise.allSettled(ends.map(a => a.finished));
  return (await import('/src/features/launch/textFit.ts')).clippedText(document);
});

for (const theme of ['dark', 'light']) {
  test(`every state, in the ${theme} theme`, async t => {
    const { page, problems, shot, row, head } = await open(t, everyState());
    // The app starts dark. Its own switch also gives the parts drawn from code their colours.
    if (theme === 'light') await page.getByRole('button', { name: 'Switch to light theme' }).click();
    assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), theme);
    await head('Morning brief').waitFor();
    for (const [name, words] of [['Morning brief', /Mon 8:00/], ['Evening summary', /Off/], ['Find new datasets', /Running/], ['Long literature scan', /Paused/], ['Compare baselines', /On hold/], ['Check for retractions of everything I cite in the thesis', /Last run failed/]]) {
      assert.match(await head(name).innerText(), words, name);
    }
    assert.equal(await row('Sort new downloads').getByRole('button', { name: 'Review Sort new downloads' }).count(), 1);
    assert.equal(await row('Evening summary').getByRole('switch').getAttribute('aria-checked'), 'false');
    // Off and on hold run nothing: nothing is ahead on their lines.
    for (const name of ['Evening summary', 'Compare baselines']) assert.equal(await row(name).locator('[data-kind="next"]').count(), 0, name);
    assert.equal(await row('Morning brief').locator('[data-kind="next"]').count(), 1);
    await shot(`states-${theme}`);
    const fit = await cut(page);
    assert.equal(fit.count, 0, JSON.stringify(fit));
    await head('Morning brief').click();
    await row('Morning brief').getByText('Nothing due. 1 new paper.').waitFor();
    await shot(`open-${theme}`);
    assert.deepEqual(problems, []);
  });
}

test('the changes a run waits on are approved in the row, the ones ticked only', async t => {
  const { page, problems, calls, shot, row } = await open(t, everyState());
  const files = row('Sort new downloads');
  await files.getByRole('button', { name: 'Review Sort new downloads' }).click();
  await files.getByLabel('Move "Attention survey.pdf" to Thesis').uncheck();
  // Something else changes while the user decides: their ticks stay.
  await page.evaluate(() => window.shodh.emit('automations-changed', null));
  await page.waitForTimeout(300);
  assert.equal(await files.getByLabel('Move "Attention survey.pdf" to Thesis').isChecked(), false);
  await shot('review');
  await files.getByRole('button', { name: 'Approve 2' }).click();
  await files.getByText('2 changes made').waitFor();
  assert.deepEqual(await calls('engine_approval_decide'), [{ decision: { approvalId: 'ap1', chosen: [0, 2] } }]);
  assert.match(await files.innerText(), /Watching/);
  assert.deepEqual(problems, []);
});

test('a sentence is drafted, checked, and saved only by Save', async t => {
  const draft = { name: 'Friday reading list', instruction: 'List what I read this week.', schedule: { kind: 'weekly', days: ['fri'], at: '17:00' }, trigger: null, workspaceId: 'w2', note: null };
  const { page, problems, calls, say, shot, row } = await open(t, { ...everyState(), draft });
  await say('Every Friday at 5pm, list what I read this week');
  const card = page.getByRole('form', { name: 'New automation' });
  await card.waitFor();
  assert.equal(await card.getByLabel('Name', { exact: true }).inputValue(), 'Friday reading list');
  assert.equal(await card.getByLabel('Where').inputValue(), 'w2');
  assert.match(await card.innerText(), /Today 5:00/);
  await shot('draft');
  await card.getByRole('button', { name: 'Mon', exact: true }).click();
  await card.getByLabel('Time').fill('16:00');
  assert.match(await card.innerText(), /Today 4:00/);
  assert.equal((await calls('automation_create')).length, 0);
  await card.getByRole('button', { name: 'Save' }).click();
  await row('Friday reading list').waitFor();
  assert.deepEqual((await calls('automation_create'))[0].draft.schedule, { kind: 'weekly', days: ['mon', 'fri'], at: '16:00' });
  await page.waitForFunction(() => document.activeElement?.textContent.includes('Friday reading list'));
  assert.equal(await card.count(), 0);
  assert.deepEqual(problems, []);
});

test('when the draft fails the words are kept, and nothing guesses a time', async t => {
  const { page, problems, say, shot } = await open(t, everyState());
  await say('Every day at 8, tell me what is due');
  const card = page.getByRole('form', { name: 'New automation' });
  await card.getByText('The model did not answer.').waitFor();
  assert.equal(await card.getByLabel('What Shodh should do').inputValue(), 'Every day at 8, tell me what is due');
  assert.equal(await card.getByLabel('When').inputValue(), 'manual');
  await shot('draft-failed');
  await card.getByLabel('Name', { exact: true }).press('Escape');
  await card.waitFor({ state: 'detached' });
  assert.equal(await page.getByLabel('Describe an automation').evaluate(e => e === document.activeElement), true);
  assert.deepEqual(problems, []);
});

test('without a model the words open the form, with no call', async t => {
  const { page, calls, say } = await open(t, { ...everyState(), model: null });
  await say('Sort my papers');
  await page.getByRole('form', { name: 'New automation' }).waitFor();
  assert.deepEqual(await calls('automation_draft'), []);
});

test('a rename keeps the schedule, and an edit survives changes around it', async t => {
  const { page, problems, calls, shot, row, head } = await open(t, everyState());
  const name = 'Check for retractions of everything I cite in the thesis';
  await head(name).click();
  await row(name).getByRole('button', { name: 'Edit' }).click();
  const form = page.getByRole('form', { name: 'Change automation' });
  await form.getByLabel('Name', { exact: true }).fill('Check for retractions');
  await page.evaluate(() => window.shodh.emit('automations-changed', null));
  await head('Morning brief').click();
  await page.waitForTimeout(300);
  assert.equal(await form.getByLabel('Name', { exact: true }).inputValue(), 'Check for retractions');
  await shot('edit');
  await form.getByRole('button', { name: 'Save' }).click();
  await row('Check for retractions').waitFor();
  const [saved] = await calls('automation_update');
  assert.deepEqual(saved.draft.schedule, { kind: 'every_hours', hours: 12, from: iso(NOW - 100 * HOUR) });
  assert.deepEqual(problems, []);
});

test('run now, off and on, and delete, which asks once', async t => {
  const { page, problems, calls, row, head } = await open(t, everyState());
  const brief = row('Morning brief');
  await head('Morning brief').click();
  await brief.getByRole('button', { name: 'Run now' }).click();
  await brief.locator('[data-kind="running"]').waitFor();
  assert.equal(await brief.getByRole('button', { name: 'Running', exact: true }).isDisabled(), true);
  const evening = row('Evening summary').getByRole('switch');
  await evening.click();
  await page.waitForFunction(() => window.auto.calls.some(c => c[0] === 'automation_resume'));
  await head('Watch the build').click();
  await row('Watch the build').getByRole('button', { name: 'Delete', exact: true }).click();
  assert.deepEqual(await calls('automation_delete'), []);
  await row('Watch the build').getByRole('button', { name: 'Delete it' }).click();
  await row('Watch the build').waitFor({ state: 'detached' });
  assert.deepEqual(await calls('automation_delete'), [{ id: 'hourly' }]);
  assert.deepEqual(problems, []);
});

test('a closed row holds nothing the keyboard can reach', async t => {
  const { head, row } = await open(t, everyState());
  await head('Morning brief').click();
  await row('Morning brief').getByRole('button', { name: 'Edit' }).waitFor();
  await head('Morning brief').press('Enter');
  await row('Morning brief').getByRole('button', { name: 'Edit' }).waitFor({ state: 'detached' });
  assert.equal(await row('Morning brief').getByRole('button').count(), 1);
});

test('with none yet: examples to try, and templates to set up', async t => {
  const { page, problems, shot } = await open(t);
  await page.getByText('Weekly workspace digest').waitFor();
  await shot('first-time');
  const fit = await cut(page);
  assert.equal(fit.count, 0, JSON.stringify(fit));
  await page.getByRole('button', { name: 'Every weekday at 8am, tell me what is due' }).click();
  assert.equal(await page.getByLabel('Describe an automation').inputValue(), 'Every weekday at 8am, tell me what is due');
  await page.getByRole('button', { name: 'Set up Weekly workspace digest' }).click();
  const card = page.getByRole('form', { name: 'New automation' });
  await card.waitFor();
  assert.equal(await card.getByLabel('Where').inputValue(), 'w1');
  await shot('template');
  assert.deepEqual(problems, []);
});

test('it fits a narrow window, and reduced motion opens at once', async t => {
  const { page, problems, shot, row, head } = await open(t, everyState(), { viewport: { width: 1000, height: 700 }, reducedMotion: 'reduce' });
  await head('Morning brief').click();
  await row('Morning brief').getByRole('button', { name: 'Edit' }).waitFor();
  await shot('narrow-1000');
  // The days' names fit from the narrowest window that shows the line, and where the name's column widens.
  for (const width of [1000, 1050, 1100, 1180]) {
    await page.setViewportSize({ width, height: 700 });
    const days = await cut(page);
    assert.equal(days.count, 0, `${width}: ${JSON.stringify(days)}`);
  }
  await page.setViewportSize({ width: 760, height: 700 });
  await shot('narrow-760');
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  assert.ok(wide <= 0, `${wide}px wider than the window`);
  const fit = await cut(page);
  assert.equal(fit.count, 0, JSON.stringify(fit));
  assert.deepEqual(problems, []);
});
