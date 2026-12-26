#!/usr/bin/env node
// Prepares and checks what a release ships before it is published, and what
// users get after.
//
//   artifacts  The installers the build jobs uploaded (workflow artifacts):
//              every file present and non-empty, named for the version, and
//              each update bundle's signature valid for the key it was signed
//              with.
//              The Android app (Shodh_<version>_android.apk, checked by
//              android.mjs when it was signed) and its .sig likewise.
//              The Linux packages (.deb and AppImage, each its own update
//              bundle) and their .sig files likewise.
//   stage      artifacts, then the release's files in one folder under
//              their release names, with the latest.json installed apps read
//              (the same shape tauri-action writes), plus, from ALIASES_SINCE
//              on, versionless copies of the installers (ALIAS_ROLES),
//              and a local record of them in the form of GitHub's release API
//              (release.json).
//   release    A release's assets (downloaded to --dir) against its API record:
//              exactly the expected files, non-empty and complete; each
//              versionless copy the same file (SHA-256) as its versioned one;
//              latest.json
//              parses, names this version, points each platform at this
//              release's update bundle, and carries that bundle's .sig; every
//              signature verifies against the updater public key, the Android
//              app's included (the phone's one-tap update checks it with that
//              key: crates/shodh-link/src/update.rs). --no-android: a release
//              published before Shodh shipped its Android app, which must not
//              have one. --no-linux: likewise for the Linux packages. Writes
//              the SHA-256 table for the release notes.
//   is-newer   Prints true when --tag is newer than --than (or --than is
//              empty): only then may a release be marked the latest.
//   smoke      After publishing: the latest.json installed apps poll serves
//              this version (or, for a release that is not the latest, its own
//              latest.json), and every platform URL in it answers 200 with the
//              asset's size, fetched as the updater does (no credentials,
//              Accept: application/octet-stream). When GitHub refuses that for
//              the runner's anonymous rate limit, it is fetched with GH_TOKEN.
//              For the latest release from ALIASES_SINCE on, each
//              releases/latest/download/<versionless name> link (README.md,
//              site/) answers 200 with its installer's size, fetched the same
//              way. --no-linux as for release.
//
//   node scripts/release/verify.mjs artifacts --dir D --version X.Y.Z [--pubkey-file F]
//   node scripts/release/verify.mjs stage --dir D --out O --tag vX.Y.Z --repo O/R [--pubkey-file F]
//   node scripts/release/verify.mjs release --release-json F --dir D --tag vX.Y.Z --repo O/R [--pubkey-file F] [--checksums-out F] [--no-android] [--no-linux]
//   node scripts/release/verify.mjs is-newer --tag vX.Y.Z --than vA.B.C
//   node scripts/release/verify.mjs smoke --tag vX.Y.Z --repo O/R [--not-latest] [--no-linux]
// Common: --config app/src-tauri/tauri.conf.json (product name, updater key);
// --pubkey-file replaces the key with one in Tauri's base64 form (pull
// requests sign with a throwaway key, never the release key).

import { createHash } from 'node:crypto';
import { copyFileSync, createReadStream, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';

import { MAX_APK_BYTES } from './android.mjs';
import { SignatureError, parseSignature, unwrapTauri, verifyTauriSignature } from './minisign.mjs';
import { compareVersions } from './versions.mjs';

export class ReleaseError extends Error {}

// Updater platforms tauri-action writes for the builds, and the asset each
// must point at. The updater looks for its own package's entry first
// (linux-x86_64-deb, linux-x86_64-appimage), then for linux-x86_64, which is
// the AppImage, the one Linux package that updates itself: a copy installed
// from the .deb learns of the version and never installs it
// (app/src-tauri/src/updater.rs InstallKind).
export const PLATFORMS = {
  'windows-x86_64': 'windows-updater',
  'windows-x86_64-nsis': 'windows-updater',
  'darwin-aarch64': 'macos-updater',
  'darwin-aarch64-app': 'macos-updater',
  'linux-x86_64': 'linux-appimage',
  'linux-x86_64-appimage': 'linux-appimage',
  'linux-x86_64-deb': 'linux-deb',
};
export const REQUIRED_PLATFORMS = ['windows-x86_64', 'darwin-aarch64'];
export const LINUX_PLATFORMS = Object.keys(PLATFORMS).filter((p) => p.startsWith('linux-'));

/** The release assets for a version, by role. */
export function releaseAssetNames(product, version) {
  const windows = `${product}_${version}_x64-setup.exe`;
  const macos = `${product}_${version}_aarch64.app.tar.gz`;
  // The phone's one-tap update downloads exactly this name and its .sig
  // (crates/shodh-link/src/update.rs apk_name; a test keeps them equal).
  const android = `${product}_${version}_android.apk`;
  const deb = `${product}_${version}_amd64.deb`;
  const appimage = `${product}_${version}_amd64.AppImage`;
  return {
    'windows-installer': windows,
    'windows-updater': windows,
    'windows-signature': `${windows}.sig`,
    'macos-dmg': `${product}_${version}_aarch64.dmg`,
    'macos-updater': macos,
    'macos-signature': `${macos}.sig`,
    'linux-deb': deb,
    'linux-deb-signature': `${deb}.sig`,
    'linux-appimage': appimage,
    'linux-appimage-signature': `${appimage}.sig`,
    'android-apk': android,
    'android-signature': `${android}.sig`,
    'latest-json': 'latest.json',
    'windows-installer-latest': `${product}_x64-setup.exe`,
    'macos-dmg-latest': `${product}_aarch64.dmg`,
    'linux-deb-latest': `${product}_amd64.deb`,
    'linux-appimage-latest': `${product}_amd64.AppImage`,
    'android-apk-latest': `${product}_android.apk`,
  };
}

// Versionless copies of the installers, byte for byte the same files
// as the versioned ones (each alias role maps to the role it copies), so that
// https://github.com/<repo>/releases/latest/download/<name> always downloads
// the latest installer: README.md and site/ link to them. They are extra
// assets. The desktop's updater (latest.json) and the phone's one-tap update
// keep using the versioned names, which never change. Releases carry them
// from ALIASES_SINCE on; a release published before has none and must have
// none.
export const ALIASES_SINCE = '0.0.12';
export const ALIAS_ROLES = {
  'windows-installer-latest': 'windows-installer',
  'macos-dmg-latest': 'macos-dmg',
  'linux-deb-latest': 'linux-deb',
  'linux-appimage-latest': 'linux-appimage',
  'android-apk-latest': 'android-apk',
};

/** Whether a release of `version` carries the versionless copies (ALIAS_ROLES). */
export function hasAliases(version) {
  return compareVersions(version, ALIASES_SINCE) >= 0;
}

// The Android app's roles: not in releases published before it shipped.
export const ANDROID_ROLES = ['android-apk', 'android-signature', 'android-apk-latest'];

// The Linux packages' roles: not in releases published before they shipped.
export const LINUX_ROLES = [
  'linux-deb',
  'linux-deb-signature',
  'linux-appimage',
  'linux-appimage-signature',
  'linux-deb-latest',
  'linux-appimage-latest',
];

/**
 * The names a release must have, exactly; without the Android app for
 * `android: false`, without the Linux packages for `linux: false`, and
 * without the versionless copies before ALIASES_SINCE.
 */
export function expectedAssetNames(product, version, { android = true, linux = true } = {}) {
  const names = releaseAssetNames(product, version);
  const aliases = hasAliases(version);
  return new Set(
    Object.entries(names)
      .filter(([role]) => android || !ANDROID_ROLES.includes(role))
      .filter(([role]) => linux || !LINUX_ROLES.includes(role))
      .filter(([role]) => aliases || !(role in ALIAS_ROLES))
      .map(([, name]) => name),
  );
}

export function readConfig(path, pubkeyFile) {
  const config = JSON.parse(readFileSync(path, 'utf8'));
  const product = config.productName;
  let pubkey = config.plugins?.updater?.pubkey || null;
  if (pubkeyFile) pubkey = readFileSync(pubkeyFile, 'utf8').trim();
  if (!product) throw new ReleaseError(`${path} has no productName`);
  return { product, pubkey, version: config.version };
}

export async function sha256File(path) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

function listFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFiles(path));
    else if (entry.isFile()) out.push(path);
  }
  return out;
}

// Every signature must be prehashed ("ED"), as Tauri signs: the phone's one-tap
// update verifies the Android app as a stream (crates/shodh-link/src/update.rs,
// minisign-verify's verify_stream), which refuses a legacy ("Ed") signature, so
// a legacy one would verify here and fail on every installed phone.
async function checkSignature(file, signatureText, pubkey, label) {
  try {
    if (parseSignature(unwrapTauri(signatureText, 'The signature')).algorithm !== 'ED') {
      throw new SignatureError('The signature is legacy (not prehashed); installed phones refuse it');
    }
    const comment = await verifyTauriSignature(file, signatureText, pubkey);
    console.log(`  signature ok: ${label} (${comment})`);
  } catch (e) {
    if (e instanceof SignatureError) throw new ReleaseError(`${label}: ${e.message}`);
    throw e;
  }
}

/** The release tag's version, or a ReleaseError. */
export function tagVersion(tag) {
  if (!/^v\d+\.\d+\.\d+$/.test(tag ?? '')) throw new ReleaseError(`${tag} is not a release tag (vX.Y.Z)`);
  return tag.slice(1);
}

// --- Build artifacts -------------------------------------------------------------

/**
 * Finds and checks the installers and signed update bundles under dir (the
 * build jobs' artifacts, in any folder layout). Returns their paths.
 */
export async function verifyArtifacts({ dir, version, product, pubkey, maxApkBytes = MAX_APK_BYTES }) {
  const files = listFiles(dir);
  const errors = [];
  const one = (label, test) => {
    const matches = files.filter((f) => test(f.replace(/\\/g, '/')));
    if (matches.length !== 1) {
      errors.push(`${label}: expected one file, found ${matches.length}${matches.length ? ` (${matches.map((m) => relative(dir, m)).join(', ')})` : ''}`);
      return null;
    }
    return matches[0];
  };
  const names = releaseAssetNames(product, version);
  const windows = one(names['windows-installer'], (f) => f.endsWith(`/${names['windows-installer']}`));
  const dmg = one(names['macos-dmg'], (f) => f.endsWith(`/${names['macos-dmg']}`));
  // tauri bundles the update archive as <product>.app.tar.gz; the release
  // names it with the version and architecture (stage).
  const macos = one(`${product}.app.tar.gz`, (f) => f.endsWith(`/${product}.app.tar.gz`));
  // The Android job uploads it under its release name.
  const android = one(names['android-apk'], (f) => f.endsWith(`/${names['android-apk']}`));
  const deb = one(names['linux-deb'], (f) => f.endsWith(`/${names['linux-deb']}`));
  const appimage = one(names['linux-appimage'], (f) => f.endsWith(`/${names['linux-appimage']}`));
  for (const file of [windows, dmg, macos, deb, appimage, android].filter(Boolean)) {
    const size = statSync(file).size;
    if (size === 0) errors.push(`${relative(dir, file)} is empty`);
    else console.log(`  ${String(size).padStart(12)}  ${relative(dir, file)}`);
  }
  if (android && statSync(android).size > maxApkBytes) {
    errors.push(`${relative(dir, android)} is larger than the ${maxApkBytes} bytes the phone's one-tap update downloads`);
  }
  if (errors.length) throw new ReleaseError(`The build artifacts are incomplete:\n  ${errors.join('\n  ')}`);

  if (!pubkey) throw new ReleaseError('No updater public key, so the update bundles cannot be checked');
  for (const file of [windows, macos, deb, appimage, android]) {
    let signature;
    try {
      signature = readFileSync(`${file}.sig`, 'utf8');
    } catch {
      throw new ReleaseError(`${relative(dir, file)} has no .sig next to it: the update bundle was not signed`);
    }
    await checkSignature(file, signature, pubkey, relative(dir, file));
  }
  return { windows, dmg, macos, deb, appimage, android };
}

/** latest.json as tauri-action writes it, with download URLs of this release. */
export function latestJson({ repo, tag, product, windowsSignature, macosSignature, debSignature, appimageSignature, pubDate }) {
  const version = tagVersion(tag);
  const names = releaseAssetNames(product, version);
  const url = (name) => `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(name)}`;
  const windows = { signature: windowsSignature.trim(), url: url(names['windows-updater']) };
  const macos = { signature: macosSignature.trim(), url: url(names['macos-updater']) };
  const deb = { signature: debSignature.trim(), url: url(names['linux-deb']) };
  const appimage = { signature: appimageSignature.trim(), url: url(names['linux-appimage']) };
  return {
    version,
    notes: '',
    pub_date: pubDate,
    platforms: {
      'darwin-aarch64': macos,
      'darwin-aarch64-app': { ...macos },
      'linux-x86_64': appimage,
      'linux-x86_64-appimage': { ...appimage },
      'linux-x86_64-deb': deb,
      'windows-x86_64': windows,
      'windows-x86_64-nsis': { ...windows },
    },
  };
}

/**
 * Writes the release files to `out` under their release names, with
 * the versionless copies from ALIASES_SINCE on), plus release.json (a
 * local record of them shaped like GitHub's release API).
 */
export async function stageRelease({ dir, out, tag, repo, product, pubkey, pubDate = new Date().toISOString() }) {
  const version = tagVersion(tag);
  const found = await verifyArtifacts({ dir, version, product, pubkey });
  const names = releaseAssetNames(product, version);
  mkdirSync(out, { recursive: true });
  const copies = [
    [found.windows, names['windows-installer']],
    [`${found.windows}.sig`, names['windows-signature']],
    [found.dmg, names['macos-dmg']],
    [found.macos, names['macos-updater']],
    [`${found.macos}.sig`, names['macos-signature']],
    [found.deb, names['linux-deb']],
    [`${found.deb}.sig`, names['linux-deb-signature']],
    [found.appimage, names['linux-appimage']],
    [`${found.appimage}.sig`, names['linux-appimage-signature']],
    [found.android, names['android-apk']],
    [`${found.android}.sig`, names['android-signature']],
  ];
  if (hasAliases(version)) {
    copies.push(
      [found.windows, names['windows-installer-latest']],
      [found.dmg, names['macos-dmg-latest']],
      [found.deb, names['linux-deb-latest']],
      [found.appimage, names['linux-appimage-latest']],
      [found.android, names['android-apk-latest']],
    );
  }
  for (const [from, name] of copies) copyFileSync(from, join(out, name));
  const latest = latestJson({
    repo,
    tag,
    product,
    windowsSignature: readFileSync(`${found.windows}.sig`, 'utf8'),
    macosSignature: readFileSync(`${found.macos}.sig`, 'utf8'),
    debSignature: readFileSync(`${found.deb}.sig`, 'utf8'),
    appimageSignature: readFileSync(`${found.appimage}.sig`, 'utf8'),
    pubDate,
  });
  writeFileSync(join(out, 'latest.json'), `${JSON.stringify(latest, null, 2)}\n`);
  const assets = [...copies.map(([, name]) => name), 'latest.json'].map((name, i) => ({
    id: i + 1,
    name,
    size: statSync(join(out, name)).size,
    state: 'uploaded',
  }));
  const record = { tag_name: tag, draft: true, assets };
  writeFileSync(join(out, 'release.json'), `${JSON.stringify(record, null, 2)}\n`);
  return { record, latest, files: assets.map((a) => a.name) };
}

// --- A release's assets -------------------------------------------------------

function assetForUrl(url, release, repo, tag) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  const r = repo.toLowerCase();
  const api = /^\/repos\/([^/]+\/[^/]+)\/releases\/assets\/(\d+)$/.exec(parsed.pathname);
  if (parsed.protocol === 'https:' && parsed.host === 'api.github.com' && api && api[1].toLowerCase() === r && !parsed.search) {
    return release.assets.find((a) => String(a.id) === api[2]) ?? null;
  }
  const web = /^\/([^/]+\/[^/]+)\/releases\/download\/([^/]+)\/([^/]+)$/.exec(parsed.pathname);
  if (parsed.protocol === 'https:' && parsed.host === 'github.com' && web && web[1].toLowerCase() === r && !parsed.search) {
    if (decodeURIComponent(web[2]) !== tag) return null;
    return release.assets.find((a) => a.name === decodeURIComponent(web[3])) ?? null;
  }
  return null;
}

/**
 * Verifies a release (its API JSON and its assets downloaded into dir, under
 * their asset names). Returns [{ name, size, sha256 }] for the release notes.
 */
export async function verifyRelease({ release, dir, tag, repo, product, pubkey, android = true, linux = true, maxApkBytes = MAX_APK_BYTES }) {
  const version = tagVersion(tag);
  if (release.tag_name !== tag) throw new ReleaseError(`The release is for ${release.tag_name}, not ${tag}`);
  if (!pubkey) throw new ReleaseError('No updater public key: installed apps could not verify this release');
  const names = releaseAssetNames(product, version);
  const expected = expectedAssetNames(product, version, { android, linux });
  const present = new Map(release.assets.map((a) => [a.name, a]));
  const errors = [];
  if (present.size !== release.assets.length) errors.push('two assets have the same name');
  for (const name of expected) if (!present.has(name)) errors.push(`missing ${name}`);
  for (const name of present.keys()) if (!expected.has(name)) errors.push(`unexpected asset ${name}`);
  for (const asset of release.assets) {
    if (asset.state !== undefined && asset.state !== 'uploaded') errors.push(`${asset.name} is ${asset.state}, not uploaded`);
    if (!(asset.size > 0)) errors.push(`${asset.name} is empty`);
  }
  const apk = present.get(names['android-apk']);
  if (android && apk && apk.size > maxApkBytes) {
    errors.push(`${apk.name} is larger than the ${maxApkBytes} bytes the phone's one-tap update downloads`);
  }
  if (errors.length) throw new ReleaseError(`The release assets of ${tag} are wrong:\n  ${errors.join('\n  ')}`);

  const rows = [];
  for (const asset of release.assets) {
    const path = join(dir, asset.name);
    let size;
    try {
      size = statSync(path).size;
    } catch {
      throw new ReleaseError(`${asset.name} was not downloaded to ${dir}`);
    }
    if (size !== asset.size) throw new ReleaseError(`${asset.name}: downloaded ${size} bytes, the release lists ${asset.size}`);
    rows.push({ name: asset.name, size, sha256: await sha256File(path) });
  }

  const signed = [names['windows-updater'], names['macos-updater']];
  if (linux) signed.push(names['linux-deb'], names['linux-appimage']);
  if (android) signed.push(names['android-apk']);
  for (const file of signed) {
    await checkSignature(join(dir, file), readFileSync(join(dir, `${file}.sig`), 'utf8'), pubkey, file);
  }

  // Each versionless copy is the very file it stands for.
  const sha = new Map(rows.map((row) => [row.name, row.sha256]));
  for (const [alias, role] of Object.entries(ALIAS_ROLES)) {
    if (!expected.has(names[alias])) continue;
    if (sha.get(names[alias]) !== sha.get(names[role])) {
      throw new ReleaseError(`${names[alias]} is not the same file as ${names[role]}`);
    }
    console.log(`  same file: ${names[alias]} = ${names[role]}`);
  }

  let latest;
  try {
    latest = JSON.parse(readFileSync(join(dir, 'latest.json'), 'utf8'));
  } catch (e) {
    throw new ReleaseError(`latest.json does not parse: ${e.message}`);
  }
  verifyLatestJsonShape(latest, version, { linux });
  for (const [platform, entry] of Object.entries(latest.platforms)) {
    const asset = assetForUrl(entry.url, release, repo, tag);
    const wanted = names[PLATFORMS[platform]];
    if (!asset) throw new ReleaseError(`latest.json ${platform}: ${entry.url} is not an asset of this release`);
    if (asset.name !== wanted) throw new ReleaseError(`latest.json ${platform}: points at ${asset.name}, expected ${wanted}`);
    const sig = readFileSync(join(dir, `${wanted}.sig`), 'utf8').trim();
    if (entry.signature.trim() !== sig) throw new ReleaseError(`latest.json ${platform}: the signature differs from ${wanted}.sig`);
    await checkSignature(join(dir, wanted), entry.signature, pubkey, `latest.json ${platform}`);
  }
  console.log(`${tag}: ${rows.length} assets, latest.json and every signature verified`);
  return rows;
}

export function verifyLatestJsonShape(latest, version, { linux = true } = {}) {
  if (typeof latest !== 'object' || latest === null) throw new ReleaseError('latest.json is not an object');
  if (latest.version !== version) throw new ReleaseError(`latest.json is for version ${JSON.stringify(latest.version)}, not ${version}`);
  if (latest.pub_date !== undefined && Number.isNaN(Date.parse(latest.pub_date))) {
    throw new ReleaseError(`latest.json pub_date ${JSON.stringify(latest.pub_date)} is not a date`);
  }
  const platforms = latest.platforms;
  if (typeof platforms !== 'object' || platforms === null) throw new ReleaseError('latest.json has no platforms');
  for (const p of linux ? [...REQUIRED_PLATFORMS, ...LINUX_PLATFORMS] : REQUIRED_PLATFORMS) if (!(p in platforms)) throw new ReleaseError(`latest.json has no ${p} entry`);
  for (const [platform, entry] of Object.entries(platforms)) {
    if (!(platform in PLATFORMS) || (!linux && LINUX_PLATFORMS.includes(platform))) throw new ReleaseError(`latest.json has an unexpected platform ${platform}`);
    if (typeof entry?.url !== 'string' || typeof entry?.signature !== 'string' || !entry.signature.trim()) {
      throw new ReleaseError(`latest.json ${platform} needs a url and a signature`);
    }
  }
}

export function checksumsMarkdown(rows) {
  const lines = ['## SHA-256', '', '| File | SHA-256 |', '| --- | --- |'];
  for (const { name, sha256 } of [...rows].sort((a, b) => a.name.localeCompare(b.name))) {
    lines.push(`| \`${name}\` | \`${sha256}\` |`);
  }
  return `${lines.join('\n')}\n`;
}

/**
 * Whether a release of `tag` may become the latest: only when it is newer
 * than the current latest release (`latest`, empty when there is none). An
 * older release finishing last must not take "latest" from a newer one: the
 * updater would offer the older version.
 */
export function isNewer(tag, latest) {
  const version = tagVersion(tag);
  if (!latest) return true;
  return compareVersions(version, tagVersion(latest)) > 0;
}

// --- After publishing -----------------------------------------------------------

// API asset URLs count against GitHub's anonymous allowance of 60 requests an
// hour per IP address, which hosted runners share, so a credential-free HEAD can
// be refused with nothing wrong with the release.
const ANONYMOUS_LIMIT = "this runner's IP address has used GitHub's anonymous API allowance";

function anonymousLimitSpent(response) {
  if (response.status !== 403 && response.status !== 429) return false;
  return response.headers.get('x-ratelimit-remaining') === '0' || response.headers.get('retry-after') != null;
}

/**
 * Fetches what installed apps fetch. `fetchImpl` and `sleep` are injectable
 * for tests. GitHub serves the new latest.json a few seconds after the
 * release is published, so a stale answer is re-read for up to
 * `attempts` x `delayMs`; a wrong answer after that fails.
 * With `expectLatest` false (a release published without becoming the
 * latest, see isNewer), the release's own latest.json is checked instead and
 * the latest release must be another, newer one.
 */
export async function smoke({
  repo,
  tag,
  product,
  expectLatest = true,
  linux = true,
  fetchImpl = fetch,
  sleep = (ms) => new Promise((r) => setTimeout(r, ms)),
  attempts = 12,
  delayMs = 10_000,
  token,
}) {
  const version = tagVersion(tag);
  const api = (path) =>
    fetchImpl(`https://api.github.com/repos/${repo}${path}`, {
      headers: { Accept: 'application/vnd.github+json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    });
  const endpoint = expectLatest
    ? `https://github.com/${repo}/releases/latest/download/latest.json`
    : `https://github.com/${repo}/releases/download/${tag}/latest.json`;
  let latest;
  let release;
  for (let attempt = 1; ; attempt++) {
    const problems = [];
    const latestResponse = await api('/releases/latest');
    const latestRelease = latestResponse.ok ? await latestResponse.json() : null;
    if (expectLatest) {
      release = latestRelease;
      if (!release) problems.push(`releases/latest answered ${latestResponse.status}`);
      else if (release.tag_name !== tag) problems.push(`the latest release is ${release.tag_name}, not ${tag}`);
    } else {
      const own = await api(`/releases/tags/${tag}`);
      release = own.ok ? await own.json() : null;
      if (!release) problems.push(`releases/tags/${tag} answered ${own.status}`);
      if (latestRelease && !isNewer(latestRelease.tag_name, tag)) {
        problems.push(`the latest release is ${latestRelease.tag_name}, which is not newer than ${tag}`);
      }
    }
    const response = await fetchImpl(endpoint, { redirect: 'follow' });
    if (!response.ok) problems.push(`${endpoint} answered ${response.status}`);
    else {
      const text = await response.text();
      try {
        latest = JSON.parse(text);
        if (latest.version !== version) problems.push(`${endpoint} is version ${JSON.stringify(latest.version)}, not ${version}`);
      } catch {
        problems.push(`${endpoint} is not JSON`);
      }
    }
    if (!problems.length) break;
    if (attempt >= attempts) throw new ReleaseError(`After publishing ${tag}: ${problems.join('; ')}`);
    console.log(`  not yet (${problems.join('; ')}); reading again in ${delayMs / 1000} s`);
    await sleep(delayMs);
  }
  verifyLatestJsonShape(latest, version, { linux });
  // As tauri-plugin-updater downloads it: no credentials, octet-stream.
  const download = async (label, url, asset) => {
    const head = (credentials = {}) =>
      fetchImpl(url, { method: 'HEAD', redirect: 'follow', headers: { Accept: 'application/octet-stream', ...credentials } });
    let response = await head();
    let note = '';
    if (anonymousLimitSpent(response)) {
      if (!token) throw new ReleaseError(`${label}: HEAD ${url} answered ${response.status}: ${ANONYMOUS_LIMIT}, and no GH_TOKEN to check with`);
      response = await head({ Authorization: `Bearer ${token}` });
      note = ` (checked with GH_TOKEN: ${ANONYMOUS_LIMIT})`;
    }
    const length = Number(response.headers.get('content-length'));
    if (response.status !== 200) throw new ReleaseError(`${label}: HEAD ${url} answered ${response.status}${note}`);
    if (length !== asset.size) throw new ReleaseError(`${label}: ${url} serves ${length} bytes, ${asset.name} has ${asset.size}`);
    console.log(`  ${label}: ${asset.name}, 200, ${length} bytes${note}`);
  };
  for (const [platform, entry] of Object.entries(latest.platforms)) {
    const asset = assetForUrl(entry.url, release, repo, tag);
    if (!asset) throw new ReleaseError(`${platform}: ${entry.url} is not an asset of ${tag}`);
    await download(platform, entry.url, asset);
  }
  console.log(`${endpoint} serves ${tag} and every update bundle in it downloads`);
  // The versionless download links README.md and site/ give, which follow
  // the latest release only.
  if (expectLatest && hasAliases(version)) {
    const names = releaseAssetNames(product, version);
    for (const alias of Object.keys(ALIAS_ROLES)) {
      if (!linux && LINUX_ROLES.includes(alias)) continue;
      const asset = release.assets.find((a) => a.name === names[alias]);
      if (!asset) throw new ReleaseError(`${tag} has no ${names[alias]}`);
      await download(alias, `https://github.com/${repo}/releases/latest/download/${encodeURIComponent(names[alias])}`, asset);
    }
    console.log(`Every versionless download link serves ${tag}'s installer`);
  }
}

// --- CLI ------------------------------------------------------------------------

async function main(argv) {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      config: { type: 'string', default: 'app/src-tauri/tauri.conf.json' },
      'pubkey-file': { type: 'string' },
      dir: { type: 'string' },
      out: { type: 'string' },
      version: { type: 'string' },
      tag: { type: 'string' },
      than: { type: 'string', default: '' },
      repo: { type: 'string' },
      'release-json': { type: 'string' },
      'checksums-out': { type: 'string' },
      'not-latest': { type: 'boolean', default: false },
      'no-android': { type: 'boolean', default: false },
      'no-linux': { type: 'boolean', default: false },
    },
  });
  const need = (name) => {
    if (!values[name]) throw new ReleaseError(`--${name} is required`);
    return values[name];
  };
  const [command] = positionals;
  if (command === 'is-newer') {
    console.log(isNewer(need('tag'), values.than) ? 'true' : 'false');
    return;
  }
  if (command === 'smoke') {
    await smoke({
      repo: need('repo'),
      tag: need('tag'),
      product: readConfig(values.config).product,
      expectLatest: !values['not-latest'],
      linux: !values['no-linux'],
      token: process.env.GH_TOKEN || process.env.GITHUB_TOKEN,
    });
    return;
  }
  const { product, pubkey } = readConfig(values.config, values['pubkey-file']);
  if (command === 'artifacts') {
    await verifyArtifacts({ dir: need('dir'), version: need('version'), product, pubkey });
    console.log('The build artifacts are complete and signed');
    return;
  }
  if (command === 'stage') {
    const { files } = await stageRelease({ dir: need('dir'), out: need('out'), tag: need('tag'), repo: need('repo'), product, pubkey });
    console.log(`Staged ${files.join(', ')} in ${values.out}`);
    return;
  }
  if (command === 'release') {
    const release = JSON.parse(readFileSync(need('release-json'), 'utf8'));
    const rows = await verifyRelease({
      release,
      dir: need('dir'),
      tag: need('tag'),
      repo: need('repo'),
      product,
      pubkey,
      android: !values['no-android'],
      linux: !values['no-linux'],
    });
    const markdown = checksumsMarkdown(rows);
    console.log(markdown);
    if (values['checksums-out']) writeFileSync(values['checksums-out'], markdown);
    return;
  }
  throw new ReleaseError('Usage: verify.mjs artifacts|stage|release|is-newer|smoke ...');
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main(process.argv.slice(2)).catch((e) => {
    if (!(e instanceof ReleaseError)) throw e;
    console.error(`::error::${e.message.replace(/\n/g, '%0A')}`);
    process.exit(1);
  });
}
