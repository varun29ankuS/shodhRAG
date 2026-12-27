/**
 * Google Drive's page in a browser (see `harness.mjs`), in a copy of Shodh that has it:
 * what is said before the sign-in, the choice, and what is in the Library. With `SHOTS` set
 * to a folder it leaves pictures there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { openApp } from './harness.mjs';

/** In the page: a Google Drive that signs in when the test says so. */
function drive() {
  const { commands, emit } = window.shodh;
  const none = { files: 0, read: 0, skipped: 0, failed: 0, waiting: 0 };
  let status = {
    available: true, stage: 'notSignedIn', account: null, signInError: null, choice: null, counts: none, updated: null,
    progress: null, problem: null, trouble: [], gone: [], stillAllowed: false, connectionsUrl: 'https://myaccount.google.com/connections',
  };
  const now = change => (status = { ...status, ...change });
  const asked = [];
  const folder = (id, name) => ({ kind: 'folder', id, name, drive: null });
  window.drive = { asked, tell: change => emit('connectors-drive-status', now(change)) };
  Object.assign(commands, {
    drive_status: () => status,
    drive_sign_in: () => {
      asked.push('sign in');
      return now({ stage: 'signingIn' });
    },
    drive_sign_in_cancel: () => now({ stage: 'notSignedIn' }),
    drive_places: () => ({
      mine: folder('root', 'My Drive'),
      shared: [folder('budget', 'Budget 2026')],
      drives: [{ kind: 'drive', id: 'team', name: 'Team', drive: null }],
    }),
    drive_folders: ({ place }) => (place.id === 'team' ? [folder('plans', 'Plans'), folder('notes', 'Notes')] : []),
    drive_choose: ({ choice }) => {
      asked.push(choice);
      return now({
        stage: 'connected', choice, counts: { files: 14, read: 12, skipped: 1, failed: 1, waiting: 0 }, updated: new Date().toISOString(),
        trouble: [
          { name: 'Launch film.mp4', source: 'gdrive://file/film', reason: 'Shodh does not read this kind of file' },
          { name: 'All customers', source: 'gdrive://file/all', reason: 'Google does not export files over 10 MB' },
        ],
      });
    },
    drive_sync: () => status,
    drive_disconnect: () => {
      asked.push('disconnect');
      return now({ stage: 'notSignedIn', account: null, choice: null, counts: none, trouble: [], stillAllowed: true });
    },
  });
}

for (const theme of ['light', 'dark']) {
  test(`Google Drive from sign-in to disconnect, ${theme}`, async t => {
    const { page, problems } = await openApp(t, { context: { viewport: { width: 1280, height: 1000 } }, extra: drive });
    const picture = async name => {
      if (!process.env.SHOTS) return;
      mkdirSync(process.env.SHOTS, { recursive: true });
      await page.waitForTimeout(400);
      await page.screenshot({ path: `${process.env.SHOTS}/drive-${name}-${theme}.png` });
    };
    const button = name => page.getByRole('button', { name, exact: true });
    const box = name => page.getByRole('checkbox', { name, exact: true });
    if (theme === 'light') await button('Switch to light theme').click();
    await page.locator('[data-nav-view="connectors"]').click();
    const tile = page.locator('button[data-connector="drive"]');
    await tile.waitFor();
    assert.equal(await page.locator('button[data-connector]').count(), 9);
    assert.ok(await tile.locator('img').evaluate(img => img.complete && img.naturalWidth === 128), 'the icon is shown');
    await picture('tile');

    // What is read and where it goes is on screen before the browser can be opened.
    await tile.click();
    await page.getByText('When a cloud model answers, the passages it needs are sent to that model.').waitFor();
    await page.getByText('What it reads is kept on this computer.').waitFor();
    assert.deepEqual(await page.evaluate(() => window.drive.asked), []);
    await picture('before');
    await button('Continue with Google').click();
    await page.getByText('Finish in your browser').waitFor();
    await picture('signing-in');
    await button('Cancel').click();
    await button('Continue with Google').click();
    await page.getByText('Finish in your browser').waitFor();

    // Signed in: nothing is chosen for the person.
    await page.evaluate(() => window.drive.tell({ stage: 'choose', account: { name: 'A Person', email: 'person@example.com' } }));
    await box('My Drive').waitFor();
    assert.equal(await page.getByRole('checkbox', { checked: true }).count(), 0);
    assert.ok(await button('Read these').isDisabled());
    await button('Folders in Team').click();
    await box('Plans').check();
    await box('Budget 2026').check();
    await picture('choose');
    // The whole drive takes the place of the folder in it.
    await box('Team').check();
    assert.ok(await box('Plans').isDisabled());
    await button('Leave out Team').click();
    assert.ok(!(await box('Plans').isChecked()));
    await box('Plans').check();
    await button('Read these').click();
    await page.getByText('12 files').waitFor();
    const sent = await page.evaluate(() => window.drive.asked.at(-1));
    assert.deepEqual([sent.is, sent.places.map(p => p.name)], ['places', ['Budget 2026', 'Plans']]);
    await page.getByText('Launch film.mp4').waitFor();
    await picture('connected');

    await page.evaluate(() => window.drive.tell({ progress: { done: 3, total: 12, title: 'Budget 2026.xlsx' } }));
    await page.getByText('3 of 12 · Budget 2026.xlsx').waitFor();
    assert.ok(await button('Sync').isDisabled());
    await page.evaluate(() => window.drive.tell({ progress: null, stage: 'reconnect' }));
    await page.getByText('Google ended the sign-in.', { exact: false }).waitFor();
    await button('Continue with Google').waitFor();
    await picture('reconnect');

    await button('Disconnect').click();
    assert.ok(!(await page.evaluate(() => window.drive.asked.includes('disconnect'))), 'it asks first');
    await button('Disconnect').click();
    await button('Open Google account').waitFor();
    await picture('disconnected');
    assert.deepEqual(problems, []);
  });
}
