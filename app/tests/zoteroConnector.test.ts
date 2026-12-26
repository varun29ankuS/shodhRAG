/**
 * The Zotero connector's words and rules, and Zotero as a source of the Library.
 *   node --experimental-strip-types --test app/tests/zoteroConnector.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  adviceFor, chosenLibraries, comesAlong, partText, startingChoice, toggled, treeOf, troubleCount, troubleText, zoteroPill, zoteroTileAction,
  type Collection, type Counts, type ZoteroProblem, type ZoteroStatus,
} from '../src/features/connectors/zoteroModel.ts';
import { connectorFocus, parseConnectorTarget } from '../src/features/connectors/navigation.ts';
import { splitZotero } from '../src/features/library/zoteroSource.ts';
import { indexedFilePaths, librarySourcesChip, searchedSources } from '../src/features/library/reconcile.ts';
import { sendOptionsFor } from '../src/features/ask/sendOptions.ts';
import { appRecordKind, sourceLabel } from '../src/features/ask/searchResults.ts';

const NONE: Counts = { papers: 0, read: 0, inLibrary: 0, notDownloaded: 0, moved: 0, failed: 0, waiting: 0 };
const status = (over: Partial<ZoteroStatus> = {}): ZoteroStatus => ({
  libraries: [{ library: 'mine', name: '', part: 'whole' }],
  counts: { ...NONE, papers: 12 },
  updated: null,
  progress: null,
  problem: null,
  trouble: [],
  ...over,
});
const problem = (p: object) => ({ text: 'why', ...p }) as ZoteroProblem;

test('the pill says the state, and a closed Zotero is not an alarm', () => {
  assert.deepEqual([zoteroPill(status({ libraries: [] })).label, zoteroTileAction(status({ libraries: [] }))], ['Not connected', 'Connect']);
  const fine = zoteroPill(status());
  assert.deepEqual([fine.label, fine.tone, fine.team, zoteroTileAction(status())], ['Connected', 'ok', '12 papers', 'Manage']);
  assert.equal(zoteroPill(status({ progress: { done: 1, total: 3, title: 'A' } })).label, 'Syncing');
  assert.deepEqual([zoteroPill(status({ problem: problem({ kind: 'zotero', detail: 'closed' }) })).tone], ['neutral']);
  assert.deepEqual([zoteroPill(status({ problem: problem({ kind: 'zotero', detail: 'off' }) })).tone], ['warning']);
});

test('each problem a person can solve says how', () => {
  assert.match(adviceFor(problem({ kind: 'zotero', detail: 'off' })) ?? '', /Allow other applications on this computer/);
  assert.match(adviceFor(problem({ kind: 'zotero', detail: 'tooOld' })) ?? '', /Update/);
  assert.match(adviceFor(problem({ kind: 'anotherLibrary' })) ?? '', /leave Shodh/);
  assert.equal(adviceFor(problem({ kind: 'index', detail: 'x' })), null);
  assert.equal(troubleText({ is: 'failed', reason: 'The PDF is damaged' }), 'The PDF is damaged');
  assert.equal(troubleCount({ ...NONE, notDownloaded: 2, moved: 1, failed: 3, waiting: 9 }), 6);
});

const TREE: Collection[] = [
  { key: 'B', name: 'Methods', parent: 'A' },
  { key: 'A', name: 'Thesis', parent: null },
  { key: 'C', name: 'Archive', parent: null },
  { key: 'D', name: 'Deep', parent: 'B' },
  { key: 'E', name: 'Lost', parent: 'GONE' },
  { key: 'X', name: 'Ring 1', parent: 'Y' },
  { key: 'Y', name: 'Ring 2', parent: 'X' },
];

test('collections are a tree in which none is lost', () => {
  assert.deepEqual(treeOf(TREE).map(r => `${r.key}${r.depth}`), ['C0', 'E0', 'A0', 'B1', 'D2', 'X0', 'Y1']);
});

test('a collection brings those inside it', () => {
  assert.equal(comesAlong(TREE, ['A'], 'D'), true);
  assert.equal(comesAlong(TREE, ['B'], 'A'), false);
  assert.equal(comesAlong(TREE, ['A'], 'A'), false);
  assert.equal(comesAlong(TREE, ['X'], 'X'), false);
  assert.deepEqual(toggled(TREE, ['D', 'C'], 'A'), ['C', 'A']);
  assert.deepEqual(toggled(TREE, ['C', 'A'], 'A'), ['C']);
});

test('the choice starts from the last one, without what is gone, and sends only what is chosen', () => {
  const libraries = [
    { library: 'mine', name: '', collections: TREE },
    { library: 'group:5', name: 'Lab', collections: [] },
  ];
  assert.deepEqual(startingChoice(libraries, []), { mine: 'whole' });
  const before = [
    { library: 'mine', name: '', part: { collections: ['A', 'OLD'] } },
    { library: 'group:9', name: 'Left', part: 'whole' as const },
  ];
  assert.deepEqual(startingChoice(libraries, before), { mine: { collections: ['A'] } });
  assert.deepEqual(chosenLibraries(libraries, { mine: { collections: [] }, 'group:5': 'whole' }), [{ library: 'group:5', name: 'Lab', part: 'whole' }]);
  assert.deepEqual([partText('whole'), partText({ collections: ['A'] })], ['Everything', '1 collection']);
});

test("Zotero's papers are a source of their own, never files in no folder", () => {
  const { others, zotero } = splitZotero([
    { source: 'c:/docs/a.pdf', connector: null },
    { source: 'zotero://select/library/items/AAAAAAA1', connector: 'zotero' },
    { source: 'c:/zotero/storage/b/b.pdf', connector: 'zotero' },
  ]);
  assert.deepEqual(indexedFilePaths(others), ['c:/docs/a.pdf']);
  assert.deepEqual(zotero, { papers: 1, files: 1 });
  assert.equal(splitZotero([{ source: 'c:/docs/a.pdf' }]).zotero, null);
  assert.equal(splitZotero(null).zotero, null);

  const folder = (selected: boolean) => [{ path: 'C:\\docs', selected }];
  const all = searchedSources(folder(true), ['c:/docs/a.pdf'], { files: 1, selected: true });
  assert.deepEqual([all.files, all.unlisted, all.limited], [2, 0, false]);
  const only = searchedSources(folder(false), ['c:/docs/a.pdf'], { files: 1, selected: true });
  assert.equal(librarySourcesChip(only).label, '1 of 2 sources · 1 file');
  const without = searchedSources(folder(true), ['c:/docs/a.pdf'], { files: 1, selected: false });
  assert.equal(without.files, 1);
  assert.equal(searchedSources([], [], { files: 0, selected: true }).hasSources, true);
  // The question is sent with the same scope the chip shows.
  const source = (id: string, selected: boolean) => ({ id, name: id, selected });
  assert.deepEqual(sendOptionsFor([source('s1', false), source('zotero', true)]).sourceIds, ['zotero']);
  assert.deepEqual(sendOptionsFor([source('s1', true), source('zotero', true)]).sourceIds, []);
});

test('a cited entry reads as its title, and links open its page', () => {
  const sourceFile = 'zotero://select/library/items/AAAAAAA1';
  assert.equal(appRecordKind(sourceFile), 'zotero');
  assert.equal(sourceLabel({ sourceFile, fileName: 'Zotero: Delta rule' }), 'Zotero: Delta rule');
  assert.deepEqual(connectorFocus('zotero'), { connector: 'zotero', tab: null });
  assert.deepEqual(parseConnectorTarget({ connector: 'zotero' }), { connector: 'zotero', tab: null });
});
