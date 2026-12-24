/**
 * Search setup helper tests. Run with Node 22.6+ (no extra dependencies):
 *   node --experimental-strip-types --test app/tests/searchModels.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  describeProgress,
  errorMessage,
  installFraction,
  isOfflineError,
  isInstallProgress,
  isSearchModelsStatus,
  scanReaderSummary,
  summarizeSetup,
} from '../src/features/setup/searchModels.ts';
import type { ArtifactStatus, SearchModelsStatus } from '../src/features/setup/searchModels.ts';

function artifact(overrides: Partial<ArtifactStatus>): ArtifactStatus {
  return {
    name: 'E5 embedding model',
    relativePath: 'multilingual-e5-base/model_O4.onnx',
    size: 1000,
    sha256: 'a'.repeat(64),
    state: 'missing',
    presentBytes: 0,
    ...overrides,
  };
}

function status(artifacts: ArtifactStatus[], ready = false): SearchModelsStatus {
  return {
    ready,
    installing: false,
    modelDir: 'C:/models',
    totalBytes: artifacts.reduce((n, a) => n + a.size, 0),
    artifacts,
  };
}

test('fresh install needs every byte', () => {
  const summary = summarizeSetup(status([artifact({}), artifact({ relativePath: 'b', size: 500 })]));
  assert.equal(summary.needed, true);
  assert.equal(summary.resumable, false);
  assert.equal(summary.hasCorrupt, false);
  assert.equal(summary.remainingBytes, 1500);
  assert.equal(summary.totalBytes, 1500);
});

test('partial downloads resume and verified files are skipped', () => {
  const summary = summarizeSetup(
    status([
      artifact({ state: 'partial', presentBytes: 400 }),
      artifact({ relativePath: 'b', size: 500, state: 'verified', presentBytes: 500 }),
      artifact({ relativePath: 'c', size: 200, state: 'corrupt', presentBytes: 10 }),
    ]),
  );
  assert.equal(summary.resumable, true);
  assert.equal(summary.hasCorrupt, true);
  assert.equal(summary.remainingBytes, 600 + 200);
});

test('ready engine needs no setup', () => {
  assert.equal(summarizeSetup(status([artifact({ state: 'verified' })], true)).needed, false);
});

test('progress fraction is clamped and null before the first event', () => {
  assert.equal(installFraction(null), null);
  const p = {
    artifact: 'E5 tokenizer',
    phase: 'downloading' as const,
    artifactBytes: 5,
    artifactTotal: 10,
    overallBytes: 250,
    overallTotal: 1000,
  };
  assert.equal(installFraction(p), 0.25);
  assert.equal(installFraction({ ...p, overallBytes: 2000 }), 1);
  assert.equal(installFraction({ ...p, overallTotal: 0 }), null);
  assert.match(describeProgress(p), /^Downloading E5 tokenizer/);
  assert.equal(describeProgress({ ...p, phase: 'verifying' }), 'Checking E5 tokenizer matches the official copy…');
  assert.doesNotMatch(describeProgress({ ...p, phase: 'verifying' }), /SHA|sha256|checksum/i);
  assert.match(describeProgress({ ...p, phase: 'waiting' }), /^Reconnecting · /);
  assert.equal(describeProgress(null), 'Connecting…');
});

test('error codes are stripped for display', () => {
  assert.equal(
    errorMessage('search_models_missing: the search models are not installed yet.'),
    'The search models are not installed yet.',
  );
  assert.equal(errorMessage('install_in_progress: already running'), 'Already running');
  assert.equal(errorMessage(new Error('network down')), 'network down');
});

test('payload guards reject malformed values', () => {
  assert.equal(isInstallProgress({ artifact: 'x', phase: 'checking', overallBytes: 0, overallTotal: 1 }), true);
  assert.equal(isInstallProgress({ downloaded: 1 }), false);
  assert.equal(isSearchModelsStatus(status([])), true);
  assert.equal(isSearchModelsStatus({ ready: 'yes' }), false);
  assert.equal(isSearchModelsStatus(null), false);
});

test('the scan reader is read from its own model files', () => {
  const search = artifact({ state: 'verified', presentBytes: 1000 });
  const det = (over: Partial<ArtifactStatus>) => artifact({ name: 'OCR text detector', relativePath: 'pp-ocrv6/det.onnx', size: 4000, ...over });
  const rec = (over: Partial<ArtifactStatus>) => artifact({ name: 'OCR text recogniser', relativePath: 'pp-ocrv6/rec.onnx', size: 27000, ...over });

  assert.equal(scanReaderSummary(status([search], true)), null, 'a build without it lists none');

  const missing = scanReaderSummary(status([search, det({}), rec({})], true));
  assert.deepEqual(missing, { installed: false, resumable: false, totalBytes: 31000, remainingBytes: 31000 });

  const partial = scanReaderSummary(status([search, det({ state: 'verified', presentBytes: 4000 }), rec({ state: 'partial', presentBytes: 7000 })], true));
  assert.deepEqual(partial, { installed: false, resumable: true, totalBytes: 31000, remainingBytes: 20000 });

  // Once search is ready the status does not hash files: present counts as installed.
  const present = scanReaderSummary(status([search, det({ state: 'unverified', presentBytes: 4000 }), rec({ state: 'verified', presentBytes: 27000 })], true));
  assert.equal(present?.installed, true);
  assert.equal(present?.remainingBytes, 0);

  const windowsPaths = scanReaderSummary(status([det({ relativePath: 'pp-ocrv6\\det.onnx' })]));
  assert.equal(windowsPaths?.installed, false);
});
test('an install that could not connect is recognised and its code is not shown', () => {
  const raw = "offline: couldn't reach Hugging Face to download E5 embedding model. Check the internet connection and try again";
  assert.equal(isOfflineError(raw), true);
  assert.equal(isOfflineError(new Error(raw)), true);
  assert.equal(isOfflineError('downloading E5 failed: HTTP 500'), false);
  assert.match(errorMessage(raw), /^Couldn't reach Hugging Face/);
});
