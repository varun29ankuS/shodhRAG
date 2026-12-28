/**
 * The Inbox's items and answers, shared by the bell's panel and Shodh's bubble. Run with
 * Node 22.6+:
 *   node --experimental-strip-types --test app/tests/inboxStore.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createInbox, visibleItems } from '../src/features/inbox/inboxStore.ts';
import type { InboxTools } from '../src/features/inbox/inboxStore.ts';
import type { InboxItem } from '../src/features/inbox/model.ts';
import { noticeOf } from '../src/features/notices/model.ts';
import { ApprovalGuard } from '../src/features/agent/approvalGuard.ts';
import { RejectingStore } from '../src/features/memory/rejecting.ts';
import type { RemoveWithUndo } from '../src/lib/undoToast.ts';

const AT = '2026-12-14T09:00:00.000Z';
const item = (id: string, kind: InboxItem['kind'], data: Record<string, unknown> = {}, status: InboxItem['status'] = 'needs_you'): InboxItem =>
  ({ id, kind, status, title: id, detail: null, link: null, data, createdAt: AT, updatedAt: AT });
const approval = (step: string) => item(`approval:s:${step}`, 'approval', { sessionId: 's', stepId: step });

const settled = () => new Promise(resolve => setTimeout(resolve, 0));

/** An Inbox over a backend that holds `items`; `log` is what was asked of it, in order. */
async function inboxOf(items: InboxItem[]) {
  const log: string[] = [];
  const clock = { now: 10_000 };
  const removals: RemoveWithUndo[] = [];
  const rejecting = new RejectingStore();
  const held: { answer: Promise<unknown> } = { answer: Promise.resolve() };
  const backend = { items, fails: null as string | null };
  const did = (what: string) => async () => { log.push(what); };
  const tools: InboxTools = {
    invoke: (async (command: string, args?: Record<string, unknown>) => {
      if (command === 'inbox_list') {
        if (backend.fails) throw backend.fails;
        return structuredClone(backend.items);
      }
      log.push(args ? `${command} ${JSON.stringify(args)}` : command);
      await held.answer;
      if (command === 'agent_approve') backend.items = backend.items.filter(i => i.data.stepId !== args?.stepId);
      if (command === 'inbox_dismiss') backend.items = backend.items.filter(i => i.id !== args?.id);
      return null;
    }) as InboxTools['invoke'],
    approvalGuard: new ApprovalGuard(() => clock.now),
    pendingRejections: rejecting,
    announceApproval: a => { log.push(`announce ${a.stepId} ${a.approved}`); },
    acceptSuggestion: id => did(`accept ${id}`)(),
    rejectSuggestion: id => did(`reject ${id}`)(),
    noticesApi: {
      accept: async id => { log.push(`yes ${id}`); return 'a1'; },
      dismiss: async id => { log.push(`no ${id}`); return true; },
      opened: id => { log.push(`opened ${id}`); },
    },
    whatsNewApi: {
      updateAlert: (async (id: string, change: unknown) => { log.push(`alert ${id} ${JSON.stringify(change)}`); }) as unknown as InboxTools['whatsNewApi']['updateAlert'],
      setFolderWatch: (async (id: string, on: boolean) => { log.push(`watch ${id} ${on}`); }) as unknown as InboxTools['whatsNewApi']['setFolderWatch'],
    },
    automationsApi: { resume: (async (id: string) => { log.push(`resume ${id}`); }) as unknown as InboxTools['automationsApi']['resume'] },
    openNewAutomation: prefill => { log.push(`editor ${prefill.name} ${prefill.noticeId}`); },
    repeatGet: (async (id: string) => { log.push(`repeat? ${id}`); return { schedule: { kind: 'daily', at: '09:00' } }; }) as unknown as InboxTools['repeatGet'],
    repeatSet: (async (id: string, schedule: { kind: string }) => { log.push(`repeat ${id} ${schedule.kind}`); }) as unknown as InboxTools['repeatSet'],
    repeatDecide: async (id, choice) => { log.push(`decide ${id} ${choice}`); },
    removeWithUndo: removal => { removal.hide(); return removals.push(removal); },
    errorText: String,
    failed: (what, error) => { log.push(`failed: ${what}: ${String(error)}`); },
  };
  const inbox = createInbox(tools);
  await inbox.load();
  const shown = () => visibleItems(inbox.get(), rejecting.get()).map(i => i.id);
  return { inbox, log, clock, removals, rejecting, held, backend, shown };
}

test('an approval is answered once, the chat hears of it, and the list is read again', async () => {
  const { inbox, log, shown, held } = await inboxOf([approval('a'), approval('b')]);
  let done: () => void = () => {};
  held.answer = new Promise<void>(resolve => { done = resolve; });
  inbox.primary(approval('a'));
  assert.ok(inbox.get().busy.has('approval:s:a'));
  // The other surface, while the answer is on its way: yes or no, it counts for nothing.
  inbox.primary(approval('a'));
  inbox.secondary(approval('a'));
  done();
  await settled();
  assert.deepEqual(log, ['agent_approve {"sessionId":"s","stepId":"a","approved":true}', 'announce a true']);
  assert.deepEqual(shown(), ['approval:s:b']);
  assert.equal(inbox.get().busy.size, 0);
});

test('an approval answered in the chat meanwhile is not answered again', async () => {
  const { inbox, log, backend } = await inboxOf([approval('a')]);
  backend.items = [];
  await inbox.load();
  inbox.primary(approval('a'));
  inbox.secondary(approval('a'));
  await settled();
  assert.deepEqual(log, []);
});

test('the second click of a double click approves nothing', async () => {
  const { inbox, log, clock } = await inboxOf([approval('a'), approval('b')]);
  inbox.primary(approval('a'));
  await settled();
  clock.now += 200;
  inbox.primary(approval('b'));
  await settled();
  assert.equal(log.filter(l => l.startsWith('agent_approve')).length, 1);
  inbox.secondary(approval('b'));
  await settled();
  assert.ok(log.includes('announce b false'), 'a no always counts');
});

test('an answer that fails says so, tells no chat, and can be given again', async () => {
  const { inbox, log, held, shown } = await inboxOf([approval('a')]);
  held.answer = Promise.reject('gone');
  held.answer.catch(() => {});
  inbox.primary(approval('a'));
  await settled();
  assert.deepEqual(log.slice(1), ['failed: The step was not approved: gone']);
  assert.deepEqual(shown(), ['approval:s:a']);
  assert.equal(inbox.get().busy.size, 0);
});

test('a dismissal hides at once, is undone, and is carried out when its window ends', async () => {
  const reminder = item('reminder:t', 'reminder');
  const { inbox, log, removals, shown } = await inboxOf([reminder]);
  inbox.secondary(reminder);
  assert.deepEqual(shown(), []);
  inbox.secondary(reminder);
  assert.equal(removals.length, 1, 'not twice');
  removals[0].restore();
  assert.deepEqual(shown(), ['reminder:t']);
  assert.deepEqual(log, []);
  inbox.secondary(reminder);
  await removals[1].commit();
  assert.deepEqual(log, ['inbox_dismiss {"id":"reminder:t"}']);
  assert.deepEqual(shown(), []);
  assert.equal(inbox.get().hidden.size, 0);
});

test('a dismissed suggestion is marked as being rejected everywhere until it is', async () => {
  const memory = item('memory:m', 'memory', { suggestionId: 'm' });
  const { inbox, log, removals, rejecting, shown } = await inboxOf([memory]);
  // Rejected in Settings: gone here too.
  rejecting.mark('m', true);
  assert.deepEqual(shown(), []);
  rejecting.mark('m', false);
  inbox.secondary(memory);
  assert.ok(rejecting.get().has('m'));
  await removals[0].commit();
  assert.deepEqual(log, ['reject m']);
});

test('each other answer goes where it did', async () => {
  const facts = { kind: 'suggested_automation', name: 'Papers', instruction: 'new papers?', schedule: { kind: 'weekdays', at: '09:00' }, days: 3 };
  const suggested = item('notice:n', 'notice', { notice: { id: 'n', facts, evidence: [] } });
  const cases: [InboxItem, (i: Awaited<ReturnType<typeof inboxOf>>['inbox'], it: InboxItem) => void, string[]][] = [
    [item('memory:m', 'memory', { suggestionId: 'm' }), (i, it) => i.primary(it), ['accept m']],
    [item('i', 'install', { action: 'install_scan_reader' }), (i, it) => i.primary(it), ['install_search_models']],
    [suggested, (i, it) => i.primary(it), ['yes n']],
    [suggested, (i, it) => i.change(noticeOf(it)!), ['editor Papers n']],
    [item('q', 'reminder', { jobId: 'j', choices: [] }), (i, it) => i.choose(it, 'skip'), ['decide j skip']],
    [item('h', 'automation', { fix: 'resume', taskId: 't' }), (i, it) => i.choose(it, 'resume'), ['repeat? t', 'repeat t daily']],
    [item('h', 'automation', { fix: 'resume', resume: 'automation', jobId: 'j' }), (i, it) => i.choose(it, 'resume'), ['resume j']],
    [item('h', 'automation', { fix: 'resume', resume: 'paper_alert', jobId: 'j' }), (i, it) => i.choose(it, 'resume'), ['alert j {"enabled":true}']],
    [item('h', 'automation', { fix: 'resume', resume: 'folder_watch', sourceId: 'f' }), (i, it) => i.choose(it, 'resume'), ['watch f true']],
  ];
  for (const [it, answer, expected] of cases) {
    const { inbox, log } = await inboxOf([it]);
    answer(inbox, it);
    await settled();
    assert.deepEqual(log, expected, expected[0]);
  }
  const no = await inboxOf([suggested]);
  no.inbox.secondary(suggested);
  await no.removals[0].commit();
  assert.deepEqual(no.log, ['no n']);
  const result = item('automation:run:r', 'automation', { jobId: 'j' }, 'done');
  const read = await inboxOf([result]);
  read.inbox.secondary(result);
  await read.removals[0].commit();
  assert.deepEqual(read.log, ['inbox_dismiss {"id":"automation:run:r"}', 'opened j']);
});

test('a failed read keeps the items, says why, and the next one clears it', async () => {
  const { inbox, backend, shown } = await inboxOf([approval('a')]);
  let told = 0;
  const off = inbox.subscribe(() => { told += 1; });
  backend.fails = 'locked';
  await inbox.load();
  assert.deepEqual([inbox.get().loadError, inbox.get().loaded, shown().length], ['locked', true, 1]);
  backend.fails = null;
  await inbox.load();
  assert.equal(inbox.get().loadError, null);
  assert.equal(told, 2);
  off();
  await inbox.load();
  assert.equal(told, 2, 'no longer listening');
});

test('of reads that overlap only the latest is shown', async () => {
  const answers: ((items: InboxItem[]) => void)[] = [];
  const { inbox } = await inboxOf([]);
  const slow = createInbox({ invoke: () => new Promise(resolve => { answers.push(resolve as never); }) } as unknown as InboxTools);
  assert.equal(inbox.get().items.length, 0);
  const [first, second] = [slow.load(), slow.load()];
  answers[1]([approval('new')]);
  answers[0]([approval('old')]);
  await Promise.all([first, second]);
  assert.deepEqual(slow.get().items.map(i => i.id), ['approval:s:new']);
});

test('the window has one store, and only the bell reads for it', () => {
  const read = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8');
  const hook = read('features/inbox/useInbox.ts');
  assert.match(hook, /^const inbox = createInbox\(\{/m);
  assert.doesNotMatch(hook, /\blisten\(|useEffect|setInterval/);
  const bell = read('features/inbox/InboxButton.tsx');
  assert.match(bell, /const inbox = useInbox\(\);/);
  assert.doesNotMatch(bell, /'(?:inbox_list|agent_approve|inbox_dismiss)'/);
});
