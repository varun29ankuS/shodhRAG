/**
 * The Google Drive connector's words and rules, and Google Drive as a source of the Library.
 *   node --experimental-strip-types --test app/tests/driveConnector.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  choiceOf, comesAlong, drivePill, driveTileAction, filesText, placeKey, toggled, troubleCount,
  type Counts, type DriveStatus, type Place,
} from '../src/features/connectors/driveModel.ts';
import { CONNECTORS, connectorsHere } from '../src/features/connectors/registry.ts';
import { connectorFocus, parseConnectorTarget } from '../src/features/connectors/navigation.ts';
import { splitDrive } from '../src/features/library/driveSource.ts';
import { indexedFilePaths, librarySourcesChip, searchedSources } from '../src/features/library/reconcile.ts';
import { sendOptionsFor } from '../src/features/ask/sendOptions.ts';
import { appRecordKind, sourceLabel, toSearchHits } from '../src/features/ask/searchResults.ts';
import { drivePageLink, passagesFromDetail } from '../src/features/agent/reducer.ts';

const NONE: Counts = { files: 0, read: 0, skipped: 0, failed: 0, waiting: 0 };
const status = (over: Partial<DriveStatus> = {}): DriveStatus => ({
  available: true,
  stage: 'connected',
  account: { name: 'A Person', email: 'person@example.com' },
  signInError: null,
  choice: { is: 'everything' },
  counts: { ...NONE, files: 3, read: 3 },
  updated: null,
  progress: null,
  problem: null,
  trouble: [],
  gone: [],
  stillAllowed: false,
  connectionsUrl: 'https://myaccount.google.com/connections',
  ...over,
});

test('there is a tile only in a copy of Shodh that has Google Drive', () => {
  assert.deepEqual(connectorsHere(false), CONNECTORS);
  assert.ok(!CONNECTORS.some(c => c.id === 'drive'));
  assert.deepEqual(connectorsHere(true).map(c => c.id), [...CONNECTORS.map(c => c.id), 'drive']);
  assert.deepEqual(connectorFocus('drive'), { connector: 'drive', tab: null });
  assert.deepEqual(parseConnectorTarget({ connector: 'drive' }), { connector: 'drive', tab: null });
});

test('the pill says each state, and an ended sign-in stands out', () => {
  const said = (over: Partial<DriveStatus>) => {
    const { label, tone } = drivePill(status(over));
    return [label, tone];
  };
  assert.deepEqual(said({}), ['Connected', 'ok']);
  assert.deepEqual(said({ progress: { done: 0, total: 0, title: '' } }), ['Syncing', 'ok']);
  assert.deepEqual(said({ problem: 'Google could not be reached' }), ['Not synced', 'warning']);
  assert.deepEqual(said({ stage: 'reconnect', problem: 'x' }), ['Reconnect', 'warning']);
  assert.deepEqual(said({ stage: 'choose', choice: null }), ['Nothing chosen', 'warning']);
  assert.deepEqual(said({ stage: 'signingIn', account: null }), ['Signing in', 'active']);
  assert.deepEqual(said({ stage: 'notSignedIn', account: null }), ['Not connected', 'neutral']);
  assert.deepEqual(said({ stage: 'localOnly' }), ['Local-only mode', 'neutral']);
  assert.deepEqual([driveTileAction(status()), driveTileAction(status({ account: null }))], ['Manage', 'Connect']);
  assert.equal(drivePill(status()).team, 'person@example.com');
  assert.deepEqual([filesText(1), filesText(2)], ['1 file', '2 files']);
  assert.equal(troubleCount({ ...NONE, read: 5, skipped: 2, failed: 1, waiting: 4 }), 3);
});

const folder = (id: string): Place => ({ kind: 'folder', id, name: id, drive: null });
const drive: Place = { kind: 'drive', id: 'team', name: 'Team', drive: null };
// Team > plans > old; a ring of two folders, as shared folders can make.
const PARENTS = {
  [placeKey(folder('plans'))]: placeKey(drive),
  [placeKey(folder('old'))]: placeKey(folder('plans')),
  [placeKey(folder('ring1'))]: placeKey(folder('ring2')),
  [placeKey(folder('ring2'))]: placeKey(folder('ring1')),
};

test('a chosen folder brings what is inside it, and takes its place in the choice', () => {
  assert.ok(comesAlong([drive], PARENTS, folder('old')));
  assert.ok(!comesAlong([folder('old')], PARENTS, folder('plans')));
  assert.ok(!comesAlong([folder('plans')], PARENTS, folder('plans')), 'one chosen itself can be left out');
  assert.deepEqual(toggled([folder('old'), folder('other')], PARENTS, drive), [folder('other'), drive]);
  assert.deepEqual(toggled([folder('other'), drive], PARENTS, drive), [folder('other')]);
  assert.ok(comesAlong([folder('ring2')], PARENTS, folder('ring1')));
  // A folder and a shared drive of one id are two places.
  assert.deepEqual(toggled([folder('team')], PARENTS, drive), [folder('team'), drive]);
});

test('nothing is chosen until the person chooses', () => {
  assert.equal(choiceOf(false, []), null);
  assert.deepEqual(choiceOf(true, [drive]), { is: 'everything' });
  assert.deepEqual(choiceOf(false, [drive]), { is: 'places', places: [drive] });
});

test("Google Drive's files are a source of their own, never files in no folder", () => {
  const { others, drive: held } = splitDrive([
    { source: 'c:/docs/a.pdf', connector: null },
    { source: 'gdrive://file/abc', connector: 'google-drive' },
    null,
  ]);
  assert.deepEqual(indexedFilePaths(others), ['c:/docs/a.pdf']);
  assert.deepEqual(held, { files: 1 });
  assert.equal(splitDrive([{ source: 'c:/docs/a.pdf' }]).drive, null);
  assert.deepEqual(splitDrive(null), { others: [], drive: null });

  const docs = [{ path: 'C:\\docs', selected: true }];
  const both = searchedSources(docs, ['c:/docs/a.pdf'], { files: 2, selected: true }, { files: 4, selected: true });
  assert.deepEqual([both.folders, both.files, both.limited, both.noun], [3, 7, false, 'source']);
  const without = searchedSources(docs, ['c:/docs/a.pdf'], { files: 2, selected: true }, { files: 4, selected: false });
  assert.equal(librarySourcesChip(without).label, '2 of 3 sources · 3 files');
  const source = (id: string, selected: boolean) => ({ id, name: id, selected });
  assert.deepEqual(sendOptionsFor([source('s1', false), source('google-drive', true)]).sourceIds, ['google-drive']);
});

test('a cited file reads as its name, and opens its page at Google only', () => {
  const sourceFile = 'gdrive://file/abc';
  assert.equal(appRecordKind(sourceFile), 'drive');
  const url = 'https://docs.google.com/document/d/abc/edit';
  const [hit] = toSearchHits([{ sourceFile, text: 'ten', citation: { title: 'Budget', url } }]);
  assert.deepEqual([sourceLabel(hit), hit.url], ['Google Drive: Budget', url]);
  const [passage, file] = passagesFromDetail({
    passages: [
      { n: 1, file: 'Budget', path: sourceFile, text: 'ten', url },
      { n: 2, file: 'a.pdf', path: 'c:/a.pdf', text: 'x', url },
    ],
  });
  assert.deepEqual([passage.url, file.url], [url, undefined]);
  for (const wrong of ['http://docs.google.com/x', 'https://docs.google.com.evil.example/x', 'https://evilgoogle.com/x', 'https://docs.google.com@evil.example/', 'https://a:b@docs.google.com/', 'javascript:alert(1)', 'x', null]) {
    assert.equal(drivePageLink(sourceFile, wrong), null, String(wrong));
  }
  assert.equal(drivePageLink('slack://T1/C1/1.1', url), null);
});
