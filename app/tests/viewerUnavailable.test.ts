/**
 * Issue #147: a PDF artifact whose file is not indexed showed "Failed to load PDF:
 * SourceAccessError: …". The viewer reads indexed files only (a boundary of the main
 * window's permissions), so the panel now says why in plain words and offers the PDF's
 * default app instead. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/viewerUnavailable.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { fileUnavailableMessage, isPdfPath, pdfArtifactUnavailable } from '../src/features/ask/viewer/unavailable.ts';
import { source, withoutComments } from './jsxScan.ts';

const error = (kind: 'notIndexed' | 'notFound' | 'tooLarge' | 'notAFile' | 'readFailed', message = 'raw') => ({ kind, message });

test('a PDF that is not indexed says so and offers its default app', () => {
  const shown = pdfArtifactUnavailable(error('notIndexed'), 'C:\\Papers\\attention.pdf');
  assert.equal(shown.canOpen, true);
  assert.match(shown.message, /not in your index/);
  assert.doesNotMatch(shown.message, /SourceAccessError|Failed to load/);
});

test('only a PDF that is still there is offered to its default app', () => {
  // The default app opens whatever the path names: never a program.
  assert.equal(pdfArtifactUnavailable(error('notIndexed'), 'C:\\tools\\setup.exe').canOpen, false);
  assert.equal(pdfArtifactUnavailable(error('readFailed'), '/home/a/run.sh').canOpen, false);
  assert.equal(pdfArtifactUnavailable(error('notFound'), 'C:\\gone.pdf').canOpen, false);
  assert.equal(pdfArtifactUnavailable(error('notAFile'), 'C:\\folder.pdf').canOpen, false);
  assert.equal(pdfArtifactUnavailable(error('tooLarge'), '/data/big.PDF').canOpen, true);
  assert.ok(isPdfPath(' paper.Pdf '));
  assert.ok(!isPdfPath('paper.pdf.exe'));
});

test('the Library viewer keeps its wording', () => {
  assert.match(fileUnavailableMessage(error('notIndexed'), null), /^This file is not in your index/);
  assert.equal(fileUnavailableMessage(error('notFound'), null), 'This file is no longer at its indexed location.');
  assert.equal(fileUnavailableMessage(error('readFailed', 'Disk error'), null), 'Disk error');
});

test('the artifact panel shows the reason and the open action, never the raw error', () => {
  const panel = withoutComments(source('components/PDFArtifact.tsx'));
  assert.match(panel, /setUnavailable\(pdfArtifactUnavailable\(toSourceError\(err\), filePath\)\)/);
  assert.match(panel, /\{unavailable\.canOpen && \(\s*<button type="button" onClick=\{\(\) => void openInDefaultApp\(filePath\)\}/);
  assert.doesNotMatch(panel, /Failed to load PDF: \$\{err\}/);
});
