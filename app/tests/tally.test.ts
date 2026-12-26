/**
 * Tally page tests: what each problem says and asks for, the tile, the port, the choice of
 * companies, the agent's navigation focus, and what the page must keep saying. Run with
 * Node 22.6+:
 *   node --experimental-strip-types --test app/tests/tally.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  TALLY_STATUS_EVENT,
  adviceFor,
  choicesOf,
  portOf,
  problemOf,
  startingChoice,
  tallyPill,
  tallyTileAction,
  type TallyStatus,
} from '../src/features/connectors/tallyModel.ts';
import { connectorFocus, parseConnectorTarget, tabsOf } from '../src/features/connectors/navigation.ts';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const rust = read('../src-tauri/src/connectors/tally.rs');
const errors = read('../../crates/shodh-tally/src/error.rs');
const page = read('../src/features/connectors/TallyPage.tsx');

const SHOP = { id: 'a', name: 'Example Traders' };
const FARM = { id: 'b', name: 'Example Farms' };

function status(over: Partial<TallyStatus> = {}): TallyStatus {
  return { state: 'connected', port: 9000, companies: [SHOP], education: false, connectedAt: null, problem: null, ...over };
}

test('each connection problem has its own title and one thing to do', () => {
  const codes = ['not_running', 'other_program', 'too_old', 'no_company', 'company_closed', 'busy'];
  for (const code of codes) assert.ok(errors.includes(`=> "${code}"`), `${code} is a code the backend sends`);
  const said = codes.map(code => adviceFor(code, 9123));
  assert.equal(new Set(said.map(a => a.title)).size, codes.length);
  for (const advice of said) assert.ok(advice.todo, advice.title);
  // A port is written as Tally shows it, without a thousands separator.
  assert.equal(adviceFor('not_running', 9123).title, 'Nothing answers on port 9123');
  assert.equal(adviceFor('failed', 9000, 'The disk is full.').todo, 'The disk is full.');
  // A code this page does not know still says something.
  assert.ok(adviceFor('something_new', 9000).todo);
});

test('the tile says the state, and which company', () => {
  assert.equal(tallyTileAction(status({ state: 'not_connected', companies: [] })), 'Connect');
  assert.equal(tallyTileAction(status()), 'Manage');
  assert.deepEqual([tallyPill(status()).label, tallyPill(status()).team], ['Connected', 'Example Traders']);
  assert.equal(tallyPill(status({ companies: [SHOP, FARM] })).team, '2 companies');
  // Tally closed for the night is not a warning; another program on its port is.
  assert.equal(tallyPill(status({ state: 'problem', problem: 'not_running' })).tone, 'neutral');
  assert.equal(tallyPill(status({ state: 'problem', problem: 'other_program' })).tone, 'warning');
});

test('a port is a whole number the backend takes', () => {
  assert.equal(portOf(' 9000 '), 9000);
  for (const bad of ['', '80', '1023', '65536', '9000.5', '9e3', '-9000', 'localhost:9000', '192.168.1.5']) {
    assert.equal(portOf(bad), null, bad);
  }
});

test('nothing is ticked for the person when there is a choice, and a closed company stays', () => {
  assert.deepEqual(startingChoice({ companies: [SHOP], education: false }, []), ['a']);
  assert.deepEqual(startingChoice({ companies: [SHOP, FARM], education: false }, []), []);
  assert.deepEqual(startingChoice({ companies: [SHOP, FARM], education: false }, [FARM]), ['b']);
  assert.deepEqual(choicesOf({ companies: [SHOP], education: false }, [FARM]).map(c => [c.id, c.open]), [['a', true], ['b', false]]);
  assert.deepEqual(choicesOf({ companies: [SHOP], education: false }, [SHOP]).length, 1);
});

test('a rejected command always has a code and words', () => {
  assert.deepEqual(problemOf({ code: 'busy', message: 'm' }), { code: 'busy', message: 'm' });
  assert.deepEqual(problemOf('no'), { code: 'failed', message: 'no' });
  assert.deepEqual(problemOf(new Error('no')), { code: 'failed', message: 'no' });
});

test('the agent can open the page; it has no tabs', () => {
  assert.deepEqual(tabsOf('tally'), []);
  assert.deepEqual(parseConnectorTarget({ connector: 'tally' }), { connector: 'tally', tab: null });
  assert.deepEqual(connectorFocus('tally'), { connector: 'tally', tab: null });
});

test('the page and the backend use the same event and commands', () => {
  assert.ok(rust.includes(`"${TALLY_STATUS_EVENT}"`));
  const api = read('../src/features/connectors/tallyApi.ts');
  const called = [...api.matchAll(/invoke<[^>]+>\('(\w+)'/g)].map(m => m[1]).sort();
  const commands = [...rust.matchAll(/#\[tauri::command\]\s*pub (?:async )?fn (\w+)/g)].map(m => m[1]).sort();
  assert.deepEqual(called, commands);
});

test('the setup and the choice of companies both say where the figures go', () => {
  assert.equal([...page.matchAll(/tr\('connectors\.tally\.privacy'\)/g)].length, 3);
  // Shodh reads this computer only: the page asks for a port, never an address.
  assert.equal([...page.matchAll(/<input\b/g)].length, 2);
});
