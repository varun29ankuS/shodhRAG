/**
 * The microphone's sound made ready for the listening model (features/listen/sound). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/listenSound.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Resampler, loudness } from '../src/features/listen/sound.ts';

const tone = (hertz: number, rate: number, seconds: number, loud = 0.5) =>
  Float32Array.from({ length: Math.round(rate * seconds) }, (_, i) => loud * Math.sin((2 * Math.PI * hertz * i) / rate));
const rms = (sound: Float32Array) => Math.sqrt(sound.reduce((sum, s) => sum + s * s, 0) / sound.length);

function resampled(sound: Float32Array, from: number, to: number, block: (i: number) => number = () => 1920): Float32Array {
  const resampler = new Resampler(from, to);
  const out: number[] = [];
  for (let at = 0, i = 0; at < sound.length; i++) {
    const length = block(i);
    out.push(...resampler.push(sound.subarray(at, at + length)));
    at += length;
  }
  out.push(...resampler.end());
  return Float32Array.from(out);
}

for (const from of [48_000, 44_100, 96_000, 22_050, 16_000, 8_000]) {
  test(`a voice's tones come through at 16 kHz as they were, from ${from}`, () => {
    for (const hertz of [120, 440, 3000]) {
      const out = resampled(tone(hertz, from, 0.5), from, 16_000);
      assert.ok(Math.abs(out.length - 8_000) <= 2, `${out.length} samples for half a second`);
      const wanted = tone(hertz, 16_000, 0.5);
      let worst = 0;
      for (let i = 200; i < 7_800; i++) worst = Math.max(worst, Math.abs(out[i] - wanted[i]));
      assert.ok(worst < 0.01, `${hertz} Hz is off by ${worst}`);
    }
  });
}

test('what 16 kHz cannot carry is gone, not folded into the voice', () => {
  for (const hertz of [9_500, 12_000, 15_900, 20_000]) {
    const out = resampled(tone(hertz, 48_000, 0.5), 48_000, 16_000);
    assert.ok(rms(out.subarray(200, 7_800)) < 0.002, `${hertz} Hz: ${rms(out.subarray(200, 7_800))}`);
  }
});

test('blocks of any length join without a seam', () => {
  const sound = tone(700, 44_100, 0.4);
  const whole = resampled(sound, 44_100, 16_000, () => sound.length);
  assert.deepEqual(resampled(sound, 44_100, 16_000, i => [1, 7, 128, 0, 1764, 333][i % 6]), whole);
});

test('a steady level stays that level, and silence stays silence', () => {
  const out = resampled(new Float32Array(4_410).fill(0.25), 44_100, 16_000);
  for (const sample of out.subarray(100, 1_400)) assert.ok(Math.abs(sample - 0.25) < 1e-5);
  assert.ok(resampled(new Float32Array(4_800), 48_000, 16_000).every(sample => sample === 0));
});

test('loudness goes from a quiet room to a voice close by', () => {
  assert.equal(loudness(new Float32Array(0)), 0);
  assert.equal(loudness(new Float32Array(640)), 0);
  assert.equal(loudness(tone(200, 16_000, 0.04, 1)), 1);
  const [soft, loud] = [loudness(tone(200, 16_000, 0.04, 0.02)), loudness(tone(200, 16_000, 0.04, 0.2))];
  assert.ok(soft > 0 && soft < loud && loud < 1, `${soft} ${loud}`);
});

test('the worklet is a file of the app, as the release’s content policy allows', () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
  const path = /const WORKLET = '(\/[\w-]+\.js)';/.exec(read('../src/features/listen/microphone.ts'))?.[1];
  assert.ok(path);
  assert.match(read(`../public${path}`), /registerProcessor\('listening-tap'/);
  assert.match(read('../src/features/listen/microphone.ts'), /new AudioWorkletNode\(context, 'listening-tap'\)/);
  assert.match(JSON.parse(read('../src-tauri/tauri.conf.json')).app.security.csp['script-src'], /'self'/);
});
