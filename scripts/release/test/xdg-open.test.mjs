import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { ROOT } from './workflow-jobs.mjs';

// The AppImage's xdg-open launcher (app/src-tauri/linux/xdg-open), run from a
// mount that is reached through a link, as when /tmp is one: the AppImage's
// launcher names it both ways.
test("the AppImage's xdg-open removes the mount in both its forms", { skip: process.platform !== 'linux' }, () => {
  const base = realpathSync(mkdtempSync(join(tmpdir(), 'xdg-open-')));
  try {
    const real = join(base, 'real', '.mount_Shodh');
    const given = join(base, 'link', '.mount_Shodh');
    const system = join(base, 'system');
    mkdirSync(join(real, 'usr', 'bin'), { recursive: true });
    mkdirSync(system);
    symlinkSync(join(base, 'real'), join(base, 'link'));
    const launcher = join(real, 'usr', 'bin', 'xdg-open');
    copyFileSync(join(ROOT, 'app', 'src-tauri', 'linux', 'xdg-open'), launcher);
    writeFileSync(join(system, 'xdg-open'), '#!/bin/sh\nenv\necho "opened $1"\n');
    for (const file of [launcher, join(system, 'xdg-open')]) chmodSync(file, 0o755);

    const run = (env) => {
      const { status, stdout, stderr } = spawnSync(join(given, 'usr', 'bin', 'xdg-open'), ['https://example.com'], { env, encoding: 'utf8' });
      assert.equal(status, 0, stderr);
      assert.ok(stdout.includes('opened https://example.com\n'), stdout);
      return stdout;
    };
    const both = run({
      APPDIR: given,
      PATH: `${given}/usr/bin/:${real}/usr/sbin:${system}:/usr/bin:/bin`,
      LD_LIBRARY_PATH: `${real}/usr/lib/:`,
      GTK_PATH: `${given}//usr/lib/gtk-3.0`,
      GIO_MODULE_DIR: `${given}/usr/lib/gio/modules`,
      XDG_DATA_DIRS: `${given}/usr/share:${real}/usr/share/:/usr/share`,
      GTK_THEME: 'Adwaita:light',
      LANG: 'C.UTF-8',
    });
    assert.ok(!both.includes('/.mount_'), both);
    assert.ok(!/^(LD_LIBRARY_PATH|GTK_PATH|GIO_MODULE_DIR|GTK_THEME)=/m.test(both), both);
    assert.match(both, /^XDG_DATA_DIRS=\/usr\/share$/m);
    assert.match(both, /^LANG=C\.UTF-8$/m);
    // No usable APPDIR: the place it runs from is enough, and "/" removes nothing else.
    for (const APPDIR of ['/', '']) {
      assert.match(run({ APPDIR, PATH: `${real}/usr/bin:${system}:/usr/bin:/bin` }), new RegExp(`^PATH=${system}:/usr/bin:/bin$`, 'm'));
    }
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});
