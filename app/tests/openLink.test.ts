/**
 * Where an Inbox item's Open and a click on a desktop notification lead. Run with
 * Node 22.6+:
 *   node --experimental-strip-types --test app/tests/openLink.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { followNotification, openLink, parseNotificationOpen } from '../src/features/inbox/openLink.ts';
import type { Invoke } from '../src/features/inbox/openLink.ts';
import { takeTarget } from '../src/features/agent/navigation.ts';
import { takeRequestedSection } from '../src/features/memory/navigation.ts';

// The page's window events; nobody listens here.
Object.assign(globalThis, { window: new EventTarget() });

function host() {
  const went: string[] = [];
  return {
    went,
    onNavigate: (view: string) => went.push(`view:${view}`),
    onOpenConversation: (id: string) => went.push(`conversation:${id}`),
    openInbox: () => went.push('inbox'),
  };
}

test('a conversation opens as the conversation, anything else as its view and target', () => {
  const page = host();
  openLink({ view: 'ask', target: { kind: 'conversation', conversationId: 'c1' } }, 'approval', page);
  openLink({ view: 'tasks', target: { kind: 'calendar', taskId: 't1' } }, 'reminder', page);
  assert.deepEqual(page.went, ['conversation:c1', 'view:tasks']);
  const target = takeTarget('calendar');
  assert.equal(target?.taskId, 't1');
});

test('a settings link opens the section of its kind', () => {
  const page = host();
  openLink({ view: 'settings', target: null }, 'model', page);
  assert.equal(takeRequestedSection(), 'models');
  openLink({ view: 'settings', target: null }, null, page);
  assert.equal(takeRequestedSection(), null);
  assert.deepEqual(page.went, ['view:settings', 'view:settings']);
});

test('a view this build does not know goes nowhere', () => {
  const page = host();
  openLink({ view: 'https://example.com', target: { kind: 'nonsense' } }, null, page);
  assert.deepEqual(page.went, []);
});

test('what the backend sends is read, and anything else refused', () => {
  assert.deepEqual(parseNotificationOpen({ to: 'inbox' }), { to: 'inbox' });
  assert.deepEqual(parseNotificationOpen({ to: 'link', link: { view: 'settings' }, kind: 'model' }), {
    to: 'link',
    link: { view: 'settings', target: null },
    kind: 'model',
  });
  assert.deepEqual(parseNotificationOpen({ to: 'link', link: { view: 'tasks' }, kind: 'newer' }), {
    to: 'link',
    link: { view: 'tasks', target: null },
    kind: null,
  });
  for (const bad of [null, undefined, 'inbox', {}, { to: 'window' }, { to: 'link' }, { to: 'link', link: { view: 1 } }]) {
    assert.equal(parseNotificationOpen(bad), null);
  }
});

test('a click is taken from the backend and followed once', async () => {
  const waiting: unknown[] = [
    { to: 'link', link: { view: 'ask', target: { kind: 'conversation', conversationId: 'c1' } }, kind: null },
    { to: 'inbox' },
  ];
  const calls: string[] = [];
  const call: Invoke = async <T>(command: string): Promise<T> => {
    calls.push(command);
    return (waiting.shift() ?? null) as T;
  };
  const page = host();
  await followNotification(call, page);
  await followNotification(call, page);
  await followNotification(call, page);
  assert.deepEqual(page.went, ['conversation:c1', 'inbox']);
  assert.deepEqual(new Set(calls), new Set(['take_notification_open']));
});
