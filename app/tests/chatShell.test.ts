import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const SRC = join(import.meta.dirname, '..', 'src');

/**
 * What may be drawn again for every piece of a running answer: only what shows
 * that answer. Anything else reads `useChatShell`, or the whole window is drawn
 * up to 60 times a second while an answer arrives.
 */
const SHOWS_THE_ANSWER = [
  'components/shell/ActivityTray.tsx',
  'components/shell/ConversationDock.tsx',
  'features/artifacts/ArtifactPage.tsx',
  'features/ask/AskView.tsx',
  'features/ask/ChatActionsMenu.tsx',
  // Only while the user talks with Shodh, whose answer it waits for.
  'features/ask/HeldConversation.tsx',
  'features/ask/useConversationModes.ts',
  'features/dock/useDockBridge.ts',
  'features/focus/FocusContext.tsx',
  'features/launch/LaunchProbeHost.tsx',
  // Speaks it as it arrives; draws nothing.
  'features/voice/VoiceHost.tsx',
];

test('only what shows the running answer is drawn again while it arrives', () => {
  const readers = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .map(f => f.replaceAll('\\', '/'))
    .filter(f => /\.tsx?$/.test(f) && f !== 'features/ask/ChatSessionContext.tsx')
    .filter(f => /\buseChatSession\(\)/.test(readFileSync(join(SRC, f), 'utf8')))
    .sort();
  assert.deepEqual(readers, SHOWS_THE_ANSWER);
});

test('the quiet part of the session does not depend on the running answer', () => {
  const source = readFileSync(join(SRC, 'features/ask/ChatSessionContext.tsx'), 'utf8');
  const shell = /const shell = useMemo<ChatShellValue>\(\(\) => \(\{[\s\S]*?\}\), \[([^\]]*)\]\);/.exec(source);
  assert.ok(shell, 'the shell value is memoized');
  const dependencies = shell[1].split(',').map(d => d.trim());
  for (const live of ['view', 'liveRun', 'messages']) assert.ok(!dependencies.includes(live), `depends on ${live}`);
});
