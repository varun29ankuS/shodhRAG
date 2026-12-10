/**
 * Issue #147: a change to a conversation's settings while saving is paused (the saved
 * conversations could not be loaded) applies to the window only, and the user is told it
 * was not saved, as a rename or a pin already is. Removing the "About file" chip was the
 * silent case. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/pausedMetaChanges.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { source, withoutComments } from './jsxScan.ts';

test('a settings change while saving is paused says it was not saved, and is not saved', () => {
  const hook = withoutComments(source('hooks/useConversations.ts'));
  const start = hook.indexOf('const updateConversationMeta = useCallback(');
  assert.ok(start >= 0, 'updateConversationMeta is defined');
  const body = hook.slice(start, hook.indexOf('}, [', start));
  // Paused: the window keeps the change, the notice names it, nothing is scheduled.
  assert.match(body, /if \(saves\.paused\) \{\s*if \(change\) notifyNotSaved\(change\);\s*return false;\s*\}\s*scheduleSave\(updated\);\s*return true;/);
  // The same notice as a rename or a pin made while paused.
  assert.match(hook, /notify\.warning\(`\$\{what\} was not saved`/);
});

test('removing or setting the "About file" chip names the change for that notice', () => {
  const ask = withoutComments(source('features/ask/AskView.tsx'));
  assert.match(ask, /session\.updateConversationMeta\(id, \{ aboutFile: file \?\? undefined \}, file \? 'The file this chat is about' : 'Removing the file'\)/);
  assert.match(ask, /updateConversationMeta\(activeConversation\.id, \{ seed: undefined \}, 'Removing the continued conversation'\)/);
});

test('the mode the user picks names itself; the mode stamped on a first answer does not', () => {
  const modes = withoutComments(source('features/ask/useConversationModes.ts'));
  assert.match(modes, /updateConversationMeta\(id, \{ agentMode: next \}, 'The mode'\)/);
  const session = withoutComments(source('features/ask/ChatSessionContext.tsx'));
  assert.match(session, /conv\.updateConversationMeta\(conversationId, \{ agentMode \}\);/);
});

test('moving a chat while paused does not also say it moved', () => {
  const app = withoutComments(source('App-SplitView.tsx'));
  assert.match(app, /if \(!updateConversationMeta\(conversationId, \{ workspaceId: workspaceId \?\? undefined \}, 'Moving the chat'\)\) return;\s*const name = /);
  assert.match(app, /updateConversationMeta\(activeConversationId, \{ systemPrompt: joined \|\| undefined \}, 'The instructions'\)/);
});
