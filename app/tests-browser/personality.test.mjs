/**
 * Settings → General → Personality, in a browser (see `harness.mjs`): what is chosen and typed
 * is saved, and the part fits a 760 px window in both themes. With `SHOTS` set to a folder it
 * leaves a picture of each there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { openApp } from './harness.mjs';

const CITIES = ['Chennai', 'Mumbai', 'Pune'];

/** In the page: the personality's commands, kept as Rust keeps them. */
function personalityBackend({ cities }) {
  const { commands } = window.shodh;
  const state = { prefs: { level: 'light', name: '', city: '' }, saved: [] };
  window.said = state;
  const view = () => ({ prefs: { ...state.prefs }, cities, cityKnown: cities.includes(state.prefs.city) });
  commands.personality_get = view;
  commands.personality_set = ({ prefs }) => {
    state.prefs = { level: prefs.level, name: prefs.name.trim(), city: prefs.city.trim() };
    state.saved.push({ ...state.prefs });
    return view();
  };
}

async function open(t, context = {}) {
  const { page, problems } = await openApp(t, { extra: personalityBackend, arg: { cities: CITIES }, context });
  await page.evaluate(async () => {
    (await import('/src/features/memory/navigation.ts')).requestSettingsSection('general');
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
  });
  const part = page.getByTestId('personality-settings');
  await part.getByRole('radio', { name: 'Light' }).waitFor();
  await part.scrollIntoViewIfNeeded();
  const saved = count => page.waitForFunction(n => window.said.saved.length === n, count);
  return { page, problems, part, saved };
}

test('a level, a name and a city are saved, each once', async t => {
  const { page, problems, part, saved } = await open(t);
  await part.getByRole('radio', { name: 'Light' }).press('ArrowRight');
  await saved(1);
  assert.equal(await part.getByRole('radio', { name: 'Playful' }).getAttribute('aria-checked'), 'true');
  const name = part.getByLabel('Name', { exact: true });
  await name.fill('Asha');
  await name.press('Enter');
  await saved(2);
  const city = part.getByLabel('City', { exact: true });
  await city.fill('Pune');
  await saved(3);
  assert.equal(await part.getByText('No local festivals').count(), 0);
  await city.fill('Reykjavik');
  await city.press('Enter');
  await part.getByText('No local festivals').waitFor();
  assert.deepEqual(await page.evaluate(() => window.said.saved), [
    { level: 'playful', name: '', city: '' },
    { level: 'playful', name: 'Asha', city: '' },
    { level: 'playful', name: 'Asha', city: 'Pune' },
    { level: 'playful', name: 'Asha', city: 'Reykjavik' },
  ]);
  assert.deepEqual(problems, []);
});

for (const theme of ['dark', 'light']) {
  test(`the part fits a 760 px window, in the ${theme} theme`, async t => {
    const { page, problems, part } = await open(t, { viewport: { width: 760, height: 700 } });
    if (theme === 'light') await page.evaluate(() => document.querySelector('button[aria-label="Switch to light theme"], button[title="Switch to light theme"]').click());
    await page.waitForFunction(wanted => document.documentElement.dataset.theme === wanted, theme);
    await part.scrollIntoViewIfNeeded();
    const box = await part.boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= 760, 'the part is inside the window');
    for (const control of [...(await part.getByRole('radio').all()), part.getByLabel('Name', { exact: true }), part.getByLabel('City', { exact: true })]) {
      const c = await control.boundingBox();
      assert.ok(c.x >= box.x && c.x + c.width <= box.x + box.width + 0.5, 'each control is inside the part');
    }
    if (process.env.SHOTS) {
      mkdirSync(process.env.SHOTS, { recursive: true });
      await page.screenshot({ path: `${process.env.SHOTS}/personality-${theme}.png` });
    }
    assert.deepEqual(problems, []);
  });
}
