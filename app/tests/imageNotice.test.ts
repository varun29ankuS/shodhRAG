/**
 * An image pasted into the composer is handled during the paste (a text paste is
 * left alone), and every image notice is a notice, never an assistant answer that
 * would be replayed to the model. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/imageNotice.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { failureNotice, imageNotice, pasteDecision, readImageText } from '../src/features/ask/imageNotice.ts';

test('text on the clipboard is a text paste, also with a bitmap beside it', () => {
  assert.deepEqual(pasteDecision('Revenue 2024', []), { kind: 'text' });
  assert.deepEqual(pasteDecision('Revenue 2024', ['image/png']), { kind: 'text' });
});

test('an image file without text is pasted as an image; nothing exposed asks the system clipboard', () => {
  assert.deepEqual(pasteDecision('', ['image/png']), { kind: 'file', index: 0 });
  assert.deepEqual(pasteDecision('  ', ['application/pdf', 'image/jpeg']), { kind: 'file', index: 1 });
  assert.deepEqual(pasteDecision('', []), { kind: 'clipboard' });
  assert.deepEqual(pasteDecision('', ['application/pdf']), { kind: 'text' });
});

test('the OCR result is read from its camelCase fields; anything else reads as empty', () => {
  assert.deepEqual(
    readImageText({ extractedText: 'Total 42', wordCount: 2, confidence: 0.9, imageData: 'data:image/png;base64,AA', ocrStatus: 'read' }),
    { text: 'Total 42', wordCount: 2, confidence: 0.9, imageData: 'data:image/png;base64,AA', ocrStatus: 'read' },
  );
  assert.deepEqual(readImageText(null), { text: '', wordCount: 0, confidence: 0, imageData: '', ocrStatus: 'read' });
  assert.equal(readImageText({ extractedText: '', ocrStatus: 'unavailable' }).ocrStatus, 'unavailable');
  assert.equal(readImageText({ extractedText: '', ocrStatus: 'failed' }).ocrStatus, 'failed');
  // Anything else is a read (the backend's own value for one).
  assert.equal(readImageText({ ocrStatus: 'yes' }).ocrStatus, 'read');
});

test('an image no OCR could read says text reading is not installed, not that it has no text', () => {
  const unavailable = imageNotice('n1', 't', 'pasted', {
    text: '', wordCount: 0, confidence: 0, imageData: 'data:x', ocrStatus: 'unavailable',
  });
  assert.equal(unavailable.role, 'system');
  assert.equal(unavailable.image, 'data:x');
  assert.equal(unavailable.content, "**Image pasted.** Text reading isn't installed.");
  assert.doesNotMatch(unavailable.content, /No text was found/);
  // A read that found nothing still says so.
  const empty = imageNotice('n2', 't', 'pasted', {
    text: '', wordCount: 0, confidence: 0, imageData: '', ocrStatus: 'read',
  });
  assert.equal(empty.content, '**Image pasted.** No text was found in it.');
});

test('an image whose read failed says it could not be read, not that it has no text', () => {
  const failed = imageNotice('n1', 't', 'dropped', {
    text: '', wordCount: 0, confidence: 0, imageData: 'data:x', ocrStatus: 'failed',
  });
  assert.equal(failed.role, 'system');
  assert.equal(failed.image, 'data:x');
  assert.equal(failed.content, "**Image dropped.** Text couldn't be read.");
  assert.doesNotMatch(failed.content, /No text was found|isn't installed/);
});

test('image and failure notices are system notices, with the image when there is one', () => {
  const found = imageNotice('n1', 't', 'pasted', { text: 'Total 42', wordCount: 2, confidence: 0.9, imageData: 'data:x', ocrStatus: 'read' });
  assert.equal(found.role, 'system');
  assert.equal(found.image, 'data:x');
  assert.match(found.content, /Image pasted.*2 words, 90% confidence/s);
  // The text goes with the next question as the user's words, not in the notice.
  assert.match(found.content, /is attached to your next question\.$/);
  assert.doesNotMatch(found.content, /Total 42/);
  const empty = imageNotice('n2', 't', 'dropped', { text: '', wordCount: 0, confidence: 0, imageData: '', ocrStatus: 'read' });
  assert.equal(empty.role, 'system');
  assert.equal('image' in empty, false);
  assert.match(empty.content, /Image dropped.*No text was found/);
  assert.equal(failureNotice('n3', 't', 'It failed', 'disk full').role, 'system');
});

test('no view appends an assistant-role notice and the global Ctrl+V listener is gone', () => {
  const app = readFileSync(new URL('../src/App-SplitView.tsx', import.meta.url), 'utf8');
  assert.doesNotMatch(app, /role: 'assistant'/);
  assert.doesNotMatch(app, /addEventListener\('keydown', handleGlobalPaste/);
  const composer = readFileSync(new URL('../src/features/agent/AgentComposer.tsx', import.meta.url), 'utf8');
  assert.match(composer, /onPaste=\{handlePaste\}/);
});
