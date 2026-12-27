/**
 * The connectors' tiles and their signs, in a browser (see `harness.mjs`). With `SHOTS` set
 * to a folder it leaves a picture of them there, in both themes.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { openApp } from './harness.mjs';

// This copy has no Google Drive (its status is refused), so no tile for it.
for (const theme of ['light', 'dark']) {
  test(`every connector's tile has its sign, ${theme}`, async t => {
    const { page } = await openApp(t, { context: { viewport: { width: 1280, height: 1000 } } });
    if (theme === 'light') await page.getByRole('button', { name: 'Switch to light theme' }).click();
    await page.locator('[data-nav-view="connectors"]').click();
    const tiles = page.getByRole('list', { name: 'Connectors' }).locator(':scope > li');
    await tiles.first().waitFor();
    const signs = await tiles.evaluateAll(all => all.map(tile => {
      const box = tile.querySelector('svg, img')?.getBoundingClientRect();
      return { name: tile.querySelector('h2, h3')?.textContent, seen: Boolean(box && box.width >= 20 && box.height >= 20) };
    }));
    assert.equal(signs.length, 8);
    assert.deepEqual(signs.filter(sign => !sign.seen), []);
    const logos = await page.locator('[data-service-mark] img').evaluateAll(all => Promise.all(all.map(async logo => {
      await logo.decode();
      return { service: logo.closest('[data-service-mark]').dataset.serviceMark, src: logo.src, drawn: logo.naturalWidth > 0 };
    })));
    assert.deepEqual(logos.map(logo => logo.service).sort(), ['calendar', 'gmail', 'tally', 'zotero']);
    assert.deepEqual(logos.filter(logo => !logo.drawn), []);
    assert.equal(new Set(logos.map(logo => logo.src)).size, 4, 'each service has its own logo');
    assert.equal(await page.locator('[data-service-mark="email"] svg').count(), 1);
    if (!process.env.SHOTS) return;
    mkdirSync(process.env.SHOTS, { recursive: true });
    await page.waitForTimeout(500);
    await page.screenshot({ path: `${process.env.SHOTS}/connectors-${theme}.png` });
  });
}
