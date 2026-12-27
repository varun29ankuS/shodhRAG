/**
 * The welcome of someone new and its tour, in a browser (see `harness.mjs`). With `SHOTS` set to
 * a folder it leaves a picture of the welcome and of each stop there, in both themes.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { openApp } from './harness.mjs';

const STOPS = ['Library', 'Connectors', 'Tasks', 'Automations', 'Ask'];

/** In the page: Shodh has found the name itself. */
function foundName(level) {
  window.shodh.commands.personality_get = () => ({
    prefs: { level, name: '', city: '' }, cities: [], cityKnown: false, foundName: 'Asha', foundCity: '', locationOff: false,
  });
}

/** Opens the app at a new chat. */
async function open(t, { level = 'light', context } = {}) {
  const { page, problems } = await openApp(t, { extra: foundName, arg: level, at: new Date(2026, 0, 5, 9).getTime(), context });
  await page.getByRole('button', { name: /^New chat/ }).first().click();
  const start = page.getByTestId('ask-empty');
  await start.getByRole('button', { name: 'Show me around' }).waitFor();
  return { page, problems, start, tour: page.getByTestId('welcome-tour') };
}

const viewOf = page => page.locator('main [data-view]').getAttribute('data-view');

test('Shodh greets by name, then opens each part of the app and says what it is', async t => {
  const { page, problems, start, tour } = await open(t);
  await start.getByRole('heading', { name: 'Good morning, Asha' }).waitFor();
  await start.getByRole('button', { name: 'Show me around' }).click();
  for (const [i, name] of STOPS.entries()) {
    await tour.getByRole('heading', { name, exact: true }).waitFor();
    await page.locator(`main [data-view="${name.toLowerCase()}"]`).waitFor();
    // All of it in the page, under the view's title and clear of the box to write in.
    await page.waitForFunction(view => {
      const box = selector => document.querySelector(selector)?.getBoundingClientRect();
      const card = box('[data-testid="welcome-tour"]');
      const main = box('#main-content');
      const title = box('main [data-page-title]');
      const composer = box('main [data-testid="ask-composer-dock"]');
      if (view === 'ask' ? !composer : !title) return false;
      return card.left >= main.left && card.right <= main.right && card.top >= main.top && card.bottom <= window.innerHeight
        && (!title || card.top >= title.bottom) && (!composer || card.bottom <= composer.top);
    }, name.toLowerCase());
    assert.deepEqual(await page.locator('[data-assistant-here]').evaluateAll(all => all.map(e => e.dataset.navView)), [name.toLowerCase()], 'one item is pointed at');
    await tour.getByRole('button', { name: i === STOPS.length - 1 ? 'Start' : 'Next' }).press('Enter');
  }
  await tour.waitFor({ state: 'detached' });
  assert.equal(await viewOf(page), 'ask');
  await page.waitForFunction(() => document.activeElement?.id === 'ask-composer-input');
  assert.equal(await page.getByRole('button', { name: 'Show me around' }).count(), 0, 'offered once');
  assert.deepEqual(problems, []);
});

test('the tour follows the user, and ends when they go elsewhere or press Esc', async t => {
  const { page, start, tour } = await open(t);
  await start.getByRole('button', { name: 'Show me around' }).click();
  await tour.getByRole('heading', { name: 'Library', exact: true }).waitFor();
  await page.locator('[data-nav-view="automations"]').click();
  await tour.getByRole('heading', { name: 'Automations', exact: true }).waitFor();
  await page.keyboard.press('Escape');
  await tour.waitFor({ state: 'detached' });
  // Its code may still be on the way.
  await page.locator('main [data-view="automations"]').waitFor();
});

test('"Not now" leaves the usual start screen, also after a restart', async t => {
  const { page, start } = await open(t);
  await start.getByRole('button', { name: 'Not now' }).click();
  await start.getByRole('heading', { name: 'Ask anything about your files' }).waitFor();
  await page.reload();
  await page.getByText('Test chat', { exact: true }).first().waitFor();
  await page.getByRole('button', { name: /^New chat/ }).first().click();
  await start.getByRole('heading', { name: 'Ask anything about your files' }).waitFor();
});

test('what is due today shows under the welcome', async t => {
  const { page, start } = await open(t);
  await page.evaluate(() => {
    window.shodh.commands.today_brief = () => [{ kind: 'tasks', count: 3, due: 2, overdue: 1 }];
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await start.locator('[data-today-row="tasks"]').waitFor();
  assert.equal(await start.getByRole('button', { name: 'Show me around' }).count(), 1);
});

test('no name is said with the personality off', async t => {
  const { start } = await open(t, { level: 'off' });
  await start.getByRole('heading', { name: 'Good morning', exact: true }).waitFor();
});

for (const [theme, width] of [['light', 760], ['dark', 760], ['light', 1280], ['dark', 1280]]) {
  test(`the welcome and each stop at ${width} px, ${theme}`, async t => {
    const { page, start, tour } = await open(t, { context: { viewport: { width, height: width === 760 ? 700 : 800 } } });
    if (theme === 'light') await page.getByRole('button', { name: 'Switch to light theme' }).click();
    assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), theme);
    const shot = async name => {
      if (!process.env.SHOTS) return;
      mkdirSync(process.env.SHOTS, { recursive: true });
      await page.waitForTimeout(500);
      await page.screenshot({ path: `${process.env.SHOTS}/welcome-${width}-${name}-${theme}.png` });
    };
    await shot('hello');
    await start.getByRole('button', { name: 'Show me around' }).click();
    for (const [i, name] of STOPS.entries()) {
      await tour.getByRole('heading', { name, exact: true }).waitFor();
      const box = await tour.boundingBox();
      assert.ok(box.x >= 0 && box.x + box.width <= width, name);
      await shot(`${i + 1}-${name.toLowerCase()}`);
      if (i < STOPS.length - 1) await tour.getByRole('button', { name: 'Next' }).click();
    }
  });
}
