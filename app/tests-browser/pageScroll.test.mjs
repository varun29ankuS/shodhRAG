/**
 * The window's page never scrolls, only the lists in it: else a second scrollbar stands at the
 * window's edge and the title bar moves away. In a browser (see `harness.mjs`).
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { openApp } from './harness.mjs';

const pageScrolls = page => page.evaluate(() => {
  const root = document.scrollingElement;
  return root.scrollHeight > root.clientHeight || root.scrollWidth > root.clientWidth;
});

/** Puts a label only a screen reader sees far down in `scroller`; `takeOut` before React draws again. */
const putIn = scroller => scroller.evaluate(s => {
  const end = document.createElement('div');
  end.id = 'far-down';
  end.style.cssText = 'padding-top: 3000px; flex-shrink: 0';
  end.innerHTML = '<span class="sr-only">A label</span>';
  s.append(end);
});
const takeOut = page => page.evaluate(() => document.getElementById('far-down').remove());

test('no view makes the page scroll, also with a label only a screen reader sees far down in it', async t => {
  const { page } = await openApp(t, { context: { viewport: { width: 1000, height: 700 } } });
  const views = await page.evaluate(async () => (await import('/src/lib/viewTabs.ts')).VIEW_TABS);
  assert.ok(views.length > 5);
  for (const view of views) {
    await page.evaluate(detail => window.dispatchEvent(new CustomEvent('switchTab', { detail })), view);
    const shown = page.locator(`[data-view="${view}"]`).locator('[data-page-frame], #ask-composer-input').first();
    await shown.waitFor();
    await page.waitForTimeout(150);
    assert.equal(await pageScrolls(page), false, view);
    // Ask has no page frame: its conversation is its own.
    if (view === 'ask') continue;
    await putIn(shown);
    assert.equal(await pageScrolls(page), false, `${view}, with the label`);
    await takeOut(page);
  }
});

test('a label only a screen reader sees, far down in Settings, does not make the page scroll', async t => {
  const { page } = await openApp(t, { context: { viewport: { width: 1000, height: 700 } } });
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' })));
  const sections = page.getByRole('navigation', { name: 'Settings sections' }).getByRole('button');
  await sections.first().waitFor();
  for (const section of await sections.all()) {
    const name = await section.textContent();
    await section.click();
    const heading = page.locator('#settings-section-heading');
    await heading.filter({ hasText: name }).waitFor();
    await putIn(page.locator('section[aria-labelledby="settings-section-heading"]'));
    assert.equal(await pageScrolls(page), false, name);
    await takeOut(page);
  }
});
