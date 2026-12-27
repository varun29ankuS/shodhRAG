import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';

import { ROOT, jobsOf } from './workflow-jobs.mjs';

// release.yml's build and signing jobs, desktop and Android: the builds never
// have a key, and the signing jobs run no build code. A job's block runs up
// to the next job, so it also holds the next job's leading comments: the
// checks read the block without comments.
const jobs = () => jobsOf('release.yml');
const job = (id) => {
  const found = jobs().find((j) => j.id === id);
  assert.ok(found, `release.yml has a ${id} job`);
  return found;
};
const code = (block) =>
  block
    .split('\n')
    .filter((line) => !/^\s*#/.test(line))
    .map((line) => line.replace(/\s#.*$/, ''))
    .join('\n');
const needs = (block) => {
  const list = block.match(/^ {4}needs: \[(.+)\]$/m);
  assert.ok(list, 'the job lists its needs');
  return list[1].split(',').map((s) => s.trim());
};
// The artifact names a job uploads (upload-artifact's name:).
const uploads = (block) =>
  [...code(block).matchAll(/uses: actions\/upload-artifact@\S+[ \t]*\n {8}with:\n {10}name: (.+?)[ \t]*\n/g)].map((m) => m[1]);
// What a build or signing job must never run or restore.
const BUILD_TOOLING = [
  /\bnpm\b/,
  /\bnpx\b/,
  /\bcargo (build|install|run|fetch)\b/,
  /gradle/i,
  /rust-cache/,
  /rust-toolchain/,
  /actions\/cache/,
  /setup-java/,
  /setup-android/,
  /working-directory/,
];

test('the desktop build job reads no key and is not in the release environment', () => {
  const build = code(job('build').block);
  assert.doesNotMatch(build, /^ {4}environment:/m);
  // Its only secrets: the Google client the app itself carries, for one step of a
  // publishing run.
  const step = build.match(/^ {6}- name: Build the app\n((?: {8}.+\n)+)/m);
  assert.ok(step, 'the build builds the app');
  for (const name of ['SHODH_GOOGLE_CLIENT_ID', 'SHODH_GOOGLE_CLIENT_SECRET']) {
    assert.ok(step[1].includes(`          ${name}: \${{ needs.plan.outputs.publish == 'true' && secrets.${name} || '' }}\n`), name);
  }
  assert.equal([...build.matchAll(/\bsecrets\b/g)].length, 2, 'and no other');
  // Without it the condition above is never true.
  assert.ok(needs(job('build').block).includes('plan'));
  assert.doesNotMatch(build, /signer sign/);
  // The bundler signs with this run's throwaway key, on every run.
  assert.match(build, /^ {10}export TAURI_SIGNING_PRIVATE_KEY="\$\{RUNNER_TEMP\}\/pr-key\/updater\.key"$/m);
  const keyDownload = build.match(/^ {6}- name: The throwaway signing key\n((?: {8}.+\n)+)/m);
  assert.ok(keyDownload, 'the build downloads the throwaway key');
  assert.doesNotMatch(keyDownload[1], /^ {8}if:/m, 'on every run');
  assert.doesNotMatch(code(job('pr-key').block), /^ {4}if:/m, 'pr-key runs on every run');
  // The app trusts the release key of tauri.conf.json unless the run is
  // build-only, which replaces it with the throwaway key's.
  assert.match(build, /if \[ "\$PUBLISH" != true \]; then pubkey=\$\(cat "\$\{RUNNER_TEMP\}\/pr-key\/updater\.key\.pub"\); fi/);
  // It hands desktop-sign the bundles, no .sig, and their digests.
  assert.match(build, /^ {6}windows-x64-sha256: \$\{\{ steps\.digest\.outputs\.windows-x64 \}\}$/m);
  assert.match(build, /^ {6}macos-aarch64-sha256: \$\{\{ steps\.digest\.outputs\.macos-aarch64 \}\}$/m);
  assert.match(build, /^ {6}linux-x64-sha256: \$\{\{ steps\.digest\.outputs\.linux-x64 \}\}$/m);
  assert.deepEqual(uploads(job('build').block), ['cargo-timings-${{ matrix.name }}', '${{ matrix.name }}-bundles']);
});

test('the desktop signing job runs no build code', () => {
  const sign = job('desktop-sign');
  const body = code(sign.block);
  assert.ok(needs(sign.block).includes('build'));
  assert.match(body, /^ {4}environment: \$\{\{ needs\.plan\.outputs\.publish == 'true' && 'release' \|\| '' \}\}$/m);
  for (const pattern of [...BUILD_TOOLING, /actions\/checkout/, /setup-node/, /\bnode\b/]) assert.doesNotMatch(body, pattern);
  // It signs only downloads whose list has the SHA-256 each build leg recorded.
  assert.match(body, /WINDOWS_SHA256: \$\{\{ needs\.build\.outputs\.windows-x64-sha256 \}\}/);
  assert.match(body, /MACOS_SHA256: \$\{\{ needs\.build\.outputs\.macos-aarch64-sha256 \}\}/);
  assert.match(body, /LINUX_SHA256: \$\{\{ needs\.build\.outputs\.linux-x64-sha256 \}\}/);
  for (const [leg, variable] of [['windows-x64', 'WINDOWS'], ['macos-aarch64', 'MACOS'], ['linux-x64', 'LINUX']]) {
    assert.ok(body.includes(`check ${leg} "$${variable}_SHA256"`), leg);
  }
  assert.match(body, /echo "\$\{digest\}  \$\{dir\}\/SHA256SUMS" \| sha256sum --check --strict/);
  assert.match(body, /\(cd "\$dir" && sha256sum --check --strict SHA256SUMS\)/);
  assert.match(body, /^ {10}name: windows-x64-bundles$/m);
  assert.match(body, /^ {10}name: macos-aarch64-bundles$/m);
  assert.match(body, /^ {10}name: linux-x64-bundles$/m);
  // Every update bundle, each signature bound to the version as the bundler binds it.
  assert.match(body, /for bundle in "\$WINDOWS_BUNDLE" "\$MACOS_BUNDLE" "\$LINUX_DEB" "\$LINUX_APPIMAGE"; do/);
  assert.match(body, /"\$TAURI_CLI" signer sign --app-version "\$VERSION" /);
  // A publishing run without the release key fails here.
  assert.match(body, /::error::Publishing needs the TAURI_SIGNING_PRIVATE_KEY secret/);
  assert.deepEqual(uploads(sign.block), ['shodh-windows-x64', 'shodh-macos-aarch64', 'shodh-linux-x64']);
});

test('only the signing jobs read the updater key', () => {
  const readers = jobs()
    .filter((j) => /secrets\.TAURI_SIGNING_/.test(code(j.block)))
    .map((j) => j.id)
    .sort();
  assert.deepEqual(readers, ['android-sign', 'desktop-sign']);
});

test('the launch tests, verify and publish take the installers desktop-sign uploaded', () => {
  for (const id of ['launch-macos', 'launch-windows', 'launch-linux', 'verify', 'publish']) {
    const list = needs(job(id).block);
    assert.ok(list.includes('desktop-sign'), `${id} needs desktop-sign`);
    assert.ok(!list.includes('build'), `${id} does not take the build's result for the signed bundles'`);
    assert.match(code(job(id).block), /needs\.desktop-sign\.result == 'success'/);
  }
  const uploaders = jobs()
    .filter((j) => uploads(j.block).some((name) => name.startsWith('shodh-')))
    .map((j) => j.id)
    .sort();
  assert.deepEqual(uploaders, ['android-sign', 'desktop-sign']);
});

test('publishing waits for every launch test', () => {
  const publish = job('publish').block;
  for (const id of ['launch-macos', 'launch-windows', 'launch-linux']) {
    assert.ok(needs(publish).includes(id), id);
    assert.ok(code(publish).includes(`needs.${id}.result == 'success'`), id);
  }
});

test("the Linux launch job starts both packages on the glibc floor's Ubuntu and a newer one", () => {
  const launch = code(job('launch-linux').block);
  const build = code(job('build').block);
  assert.match(launch, /^ {8}runner: \[ubuntu-24\.04, ubuntu-26\.04\]$/m);
  assert.match(launch, /^ {8}package: \[deb, appimage\]$/m);
  assert.match(launch, /^ +launch deb \/usr\/bin\/Shodh Deb$/m);
  assert.match(launch, /^ +launch appimage "\$image" Itself$/m);
  // The lines it waits for are the app's own.
  const app = (file) => readFileSync(join(ROOT, 'app', 'src-tauri', 'src', file), 'utf8');
  assert.ok(app('startup.rs').includes('"Main window ready"'));
  assert.ok(app('shutdown.rs').includes('"Shodh quit: connectors and agent sessions stopped"'));
  assert.ok(app('updater.rs').includes('tracing::info!("Updates: {:?}", InstallKind::current())'));
  // The runner sets nothing for the app that a user's computer would not.
  assert.doesNotMatch(launch, /WEBKIT_|GDK_BACKEND|LIBGL|SHODH_/);
  // One floor: the build's check, its runner and the .deb's dependency.
  const floor = build.match(/^ {6}LINUX_GLIBC_FLOOR: '([0-9.]+)'$/m)?.[1];
  assert.equal(floor, '2.39');
  assert.match(build, /^ {12}runner: ubuntu-24\.04$/m);
  const conf = JSON.parse(readFileSync(join(ROOT, 'app', 'src-tauri', 'tauri.linux.conf.json'), 'utf8'));
  assert.ok(conf.bundle.linux.deb.depends.includes(`libc6 (>= ${floor})`));
});

test('the AppImage is built with pinned tools, and only those', () => {
  const build = code(job('build').block);
  const pins = [...build.matchAll(/^ {6}([A-Z]+(?:_[A-Z]+)*_SHA256): ([0-9a-f]{64})$/gm)].map((m) => m[1]);
  assert.deepEqual(pins, ['APPRUN_SHA256', 'LINUXDEPLOY_SHA256', 'APPIMAGE_PLUGIN_SHA256', 'APPIMAGE_RUNTIME_SHA256']);
  const fetched = [...build.matchAll(/^ +fetch "([^"]+)" "\$([A-Z_0-9]+)" \\\n +(https:\S+)$/gm)];
  assert.deepEqual(fetched.map((m) => m[2]), pins);
  // Fixed releases: a moving tag's file changes under its hash and stops every build.
  for (const [, , , url] of fetched) assert.doesNotMatch(url, /\/(continuous|latest|nightly)\//);
  // Fetched before the bundler runs, which is told the runtime, and proven after it.
  const order = ['Fetch the AppImage tools', 'Bundle the installers', 'The AppImage was built with the pinned tools']
    .map((name) => build.indexOf(`- name: ${name}\n`));
  assert.ok(order[0] > 0 && order[0] < order[1] && order[1] < order[2], String(order));
  assert.match(build, /export LDAI_RUNTIME_FILE="\$RUNNER_TEMP\/appimage-runtime"/);
  assert.match(build, /grep -i 'downloading' "\$RUNNER_TEMP\/bundle\.log"/);
});

test('the AppImage has its own OpenGL ES library, tied to no libglvnd release', () => {
  const build = code(job('build').block);
  // Made before the configuration that names it and the bundler that reads it.
  const order = ['The OpenGL ES library for the AppImage', 'Build configuration', 'Bundle the installers', 'Check the packages (Linux)']
    .map((name) => build.indexOf(`- name: ${name}\n`));
  assert.ok(order[0] > 0 && order.every((at, i) => i === 0 || order[i - 1] < at), String(order));
  // No code of its own, only a link to the system's libGL: a copy of the
  // distribution's calls the wrong functions on another libglvnd release.
  assert.match(build, /gcc -shared -nostdlib -Wl,-soname,libGLESv2\.so\.2 -Wl,--no-as-needed \\\n +-o app\/src-tauri\/gles\/libGLESv2\.so\.2 -x c \/dev\/null -l:libGL\.so\.1$/m);
  const conf = JSON.parse(build.match(/^ +echo '(\{ "bundle": .+\})' \\\n +> "\$RUNNER_TEMP\/platform\.conf\.json"$/m)[1]);
  assert.deepEqual(conf.bundle.linux.appimage.files, { '/usr/lib/libGLESv2.so.2': 'gles/libGLESv2.so.2' });
  assert.match(build, /PLATFORM_CONF="\$\{RUNNER_TEMP\}\/platform\.conf\.json" node/);
  // The launch test must not provide it, nor may the package check excuse it.
  assert.doesNotMatch(code(job('launch-linux').block), /libgles/i);
  const lists = [...build.matchAll(/^ +(system|optional)='([^']+)'$/gm)];
  assert.deepEqual(lists.map((m) => m[1]), ['system', 'optional']);
  for (const [, , names] of lists) assert.ok(!names.split(/\s+/).includes('libGLESv2.so.2'));
});

test('the clean systems the .deb is installed on are pinned and pulled with retries', () => {
  const launch = code(job('launch-linux').block);
  const images = [...launch.matchAll(/^ +((?:ubuntu|debian):\S+?)(?: \\|; do)$/gm)].map((m) => m[1]);
  assert.deepEqual(images.map((image) => image.split('@')[0]), ['ubuntu:24.04', 'debian:13']);
  for (const image of images) assert.match(image, /@sha256:[0-9a-f]{64}$/);
  assert.match(launch, /if docker pull --quiet "\$image"; then break; fi/);
});

test('the Android build job reads no secret and is not in the release environment', () => {
  const build = code(job('android').block);
  assert.doesNotMatch(build, /^ {4}environment:/m);
  assert.doesNotMatch(build, /secrets\./);
  for (const signing of [/apksigner/, /keytool/, /signer sign/, /pr-updater-key/, /KEYSTORE/, /TAURI_SIGNING/]) {
    assert.doesNotMatch(build, signing);
  }
  // It hands android-sign the unsigned APK and its digest.
  assert.match(build, /^ {6}unsigned-sha256: \$\{\{ steps\.unsigned\.outputs\.sha256 \}\}$/m);
  assert.match(build, /^ {10}name: android-arm64-unsigned$/m);
});

test('the Android signing job runs no build code', () => {
  const sign = job('android-sign');
  const body = code(sign.block);
  assert.ok(needs(sign.block).includes('android'));
  assert.match(body, /^ {4}environment: \$\{\{ needs\.plan\.outputs\.publish == 'true' && 'release' \|\| '' \}\}$/m);
  for (const pattern of BUILD_TOOLING) assert.doesNotMatch(body, pattern);
  // A sparse checkout of the release scripts and the manifest checks only.
  const sparse = body.match(/^ {10}sparse-checkout: \|\n((?: {12}.+\n)+)/m);
  assert.ok(sparse, 'the checkout is sparse');
  assert.deepEqual(
    sparse[1].trim().split('\n').map((s) => s.trim()),
    ['scripts/release', '.github/actions/android-apk-manifest'],
  );
  // It signs only the download whose SHA-256 the build recorded.
  assert.match(body, /UNSIGNED_SHA256: \$\{\{ needs\.android\.outputs\.unsigned-sha256 \}\}/);
  assert.match(body, /sha256sum --check --strict/);
  // The keystore handling.
  assert.match(body, /umask 077/);
  assert.match(body, /mktemp -d "\$RUNNER_TEMP\/android-key\.XXXXXXXX"/);
  assert.match(body, /trap 'rm -rf "\$keys"' EXIT/);
  assert.match(body, /--ks-pass env:ANDROID_KEY_PASSWORD --key-pass env:ANDROID_KEY_PASSWORD/);
});

test('only the Android signing job reads the Android key', () => {
  const readers = jobs()
    .filter((j) => /secrets\.ANDROID_/.test(code(j.block)))
    .map((j) => j.id);
  assert.deepEqual(readers, ['android-sign']);
});

test('verify and publish take the APK android-sign uploaded', () => {
  for (const id of ['verify', 'publish']) {
    const list = needs(job(id).block);
    assert.ok(list.includes('android-sign'), `${id} needs android-sign`);
    assert.ok(!list.includes('android'), `${id} does not take the unsigned build's result for the signed APK's`);
  }
  assert.match(code(job('verify').block), /needs\.android-sign\.result == 'success'/);
  const uploaders = jobs()
    .filter((j) => /^ {10}name: shodh-android-arm64$/m.test(code(j.block)))
    .map((j) => j.id);
  assert.deepEqual(uploaders, ['android-sign']);
});

// The Tauri CLI a signing job pins (version and the Linux archive's SHA-256).
const pinnedCli = (id) => {
  const body = code(job(id).block);
  const version = body.match(/^ {6}TAURI_CLI_VERSION: (\S+)$/m)?.[1];
  const sha256 = body.match(/^ {6}TAURI_CLI_SHA256: ([0-9a-f]{64})$/m)?.[1];
  assert.ok(version, `${id} pins TAURI_CLI_VERSION`);
  assert.ok(sha256, `${id} pins TAURI_CLI_SHA256`);
  return { version, sha256 };
};
const lockedCli = (app) =>
  JSON.parse(readFileSync(join(ROOT, app, 'package-lock.json'), 'utf8')).packages['node_modules/@tauri-apps/cli'].version;

test("the signing job's Tauri CLI is the version the phone app's lockfile pins", () => {
  assert.equal(pinnedCli('android-sign').version, lockedCli('mobile'));
});

test("the desktop signing job's Tauri CLI is the version the desktop app's lockfile pins", () => {
  const desktop = pinnedCli('desktop-sign');
  assert.equal(desktop.version, lockedCli('app'));
  // One version, one archive: the same pin as android-sign's when the two agree.
  const android = pinnedCli('android-sign');
  if (desktop.version === android.version) assert.equal(desktop.sha256, android.sha256);
});

test("the Windows launch job's views tour is the probe's own list, in its order", () => {
  const probe = readFileSync(join(ROOT, 'app', 'src-tauri', 'src', 'launch_probe.rs'), 'utf8');
  const list = (name) => {
    const body = new RegExp(String.raw`pub const ${name}: &\[&str\] = &\[([^\]]*)\];`).exec(probe);
    assert.ok(body, `launch_probe.rs has ${name}`);
    return [...body[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  };
  const body = code(job('launch-windows').block);
  const quoted = (line) => [...line.matchAll(/'([^']+)'/g)].map((m) => m[1]);
  const views = body.match(/^ +\$tourViews = (.+)$/m);
  const scenes = body.match(/^ +\$tourScenes = (.+)$/m);
  const themes = body.match(/^ +\$tourThemes = (.+)$/m);
  assert.ok(views && scenes && themes, 'the job lists the views, scenes and themes it photographs');
  assert.deepEqual(quoted(views[1]), list('TOUR_VIEWS'));
  assert.deepEqual(quoted(scenes[1]), list('TOUR_SCENES'));
  assert.deepEqual(quoted(themes[1]), list('TOUR_THEMES'));
  // Each view, then each scene, in each theme: a picture of every one.
  assert.match(body, /foreach \(\$view in @\(\$tourViews\) \+ @\(\$tourScenes\)\) \{/);
  assert.match(probe, /for view in TOUR_VIEWS\.iter\(\)\.chain\(TOUR_SCENES\.iter\(\)\) \{/);
  assert.match(body, /\$tourExpected = \(\$tourViews\.Count \+ \$tourScenes\.Count\) \* \$tourThemes\.Count/);
  // The job asks for the tour by its name, waits for each view by the probe's line, and
  // answers with the file the probe waits for.
  assert.match(body, /\$env:SHODH_LAUNCH_PROBE_TOUR = 'views'/);
  assert.match(probe, /pub const TOUR_VIEWS_NAME: &str = "views";/);
  assert.match(body, /\$shown = "Launch probe: view \$view in \$theme shown"/);
  assert.match(probe, /tracing::info!\("Launch probe: view \{view\} in \{theme\} shown"\);/);
  assert.match(body, /Join-Path \$data "launch-probe-captured-view-\$view-\$theme"/);
  assert.match(probe, /format!\("launch-probe-captured-view-\{view\}-\{theme\}"\)/);
  // Every picture is taken, or the job fails.
  assert.match(body, /if \(\$tourShots -ne \$tourExpected\) \{ throw /);
  // Every view's text is measured, and one cut-off text fails the job: by the probe's
  // own FAIL line, and by the count the tour ends with.
  assert.match(probe, /"Launch probe: view \{view\} in \{theme\} text page=\{\}x\{\} clipped=\{\}"/);
  assert.match(body, /if \(\$tourMeasured -ne \$tourExpected\) \{ throw /);
  assert.match(probe, /"Launch probe: views tour done views=\{\} scenes=\{\} themes=\{\} clipped=\{clipped_total\} chats_short=\{chats_short\}"/);
  assert.match(body, /\$tourDone = "Launch probe: views tour done views=\$\(\$tourViews\.Count\) scenes=\$\(\$tourScenes\.Count\) themes=\$\(\$tourThemes\.Count\)"/);
  assert.match(body, /"\$tourDone clipped=0 chats_short=\\d\+\\s\*\$" \}\)\) \{ throw /);
  assert.match(probe, /if clipped_total > 0 \{\s+return Err\(/);
  // Every view of the app shows the first chats whole in the sidebar, or the job fails
  // the same two ways.
  assert.match(body, /"\$tourDone clipped=\\d\+ chats_short=0\\s\*\$" \}\)\) \{ throw /);
  assert.match(probe, /if chats_short > 0 \{\s+return Err\(/);
  // The macOS launch job does not ask for the tour, so the probe there ends as before.
  assert.doesNotMatch(code(job('launch-macos').block), /SHODH_LAUNCH_PROBE_TOUR/);
});

test('a merged release PR starts release.yml as a run of its own, never as a call', () => {
  // Called with workflow_call, its signing jobs got the release environment's
  // secrets (the Android key) empty.
  const jobs = jobsOf('tag-release.yml');
  assert.deepEqual(jobs.filter((j) => j.calls).map((j) => j.id), []);
  const start = jobs.find((j) => j.id === 'release');
  assert.ok(start, 'tag-release.yml has a release job');
  const body = code(start.block);
  assert.match(body, /^ {10}gh workflow run release\.yml --repo "\$GITHUB_REPOSITORY" --ref master -f tag="\$TAG"$/m);
  assert.match(body, /^ {4}permissions:\n {6}actions: write[ \t]*$/m);
  assert.deepEqual(needs(body), ['decide', 'ci', 'tag'], 'only once CI passed and the tag is there');
  // What it starts takes that input, from master only.
  const release = readFileSync(join(ROOT, '.github', 'workflows', 'release.yml'), 'utf8').replaceAll('\r\n', '\n');
  assert.match(release, /^ {2}workflow_dispatch:\n {4}inputs:\n {6}tag:\n/m);
  // And no signing secret passes through tag-release.yml.
  for (const job of jobs) assert.doesNotMatch(code(job.block), /\bsecrets\b/, job.id);
});
