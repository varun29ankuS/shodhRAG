/**
 * The parts Shodh walks with are the logo's. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/walkParts.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { PARTS } from '../src/lib/walk/parts.ts';

/** The points of an outline of moves, curves and closings, from the svg's top left corner. */
function points(outline: string): [number, number][] {
  const words = outline.match(/[a-zA-Z]|-?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/g) ?? [];
  const found: [number, number][] = [];
  let command = '';
  let at: [number, number] = [0, 0];
  let start = at;
  for (let i = 0; i < words.length;) {
    if (/^[a-zA-Z]/.test(words[i])) command = words[i++];
    if (command === 'z' || command === 'Z') {
      at = start;
      continue;
    }
    assert.match(command, /^[mMcC]$/);
    const own = command === command.toLowerCase() ? at : [0, 0];
    const count = command === 'm' || command === 'M' ? 1 : 3;
    for (let k = 0; k < count; k += 1, i += 2) at = [own[0] + Number(words[i]), own[1] + Number(words[i + 1])], found.push(at);
    if (count === 1) start = at;
  }
  return found;
}

test('every piece of the logo, in its order, in its colour, where it is', () => {
  const svg = readFileSync(new URL('../public/shodh_logo_nobackground.svg', import.meta.url), 'utf8');
  const outer = /<g\b[^>]*transform="matrix\(([^)]*)\)"/.exec(svg)?.[1].split(',').map(Number) ?? [];
  const inner = Number(/<g\b[^>]*transform="translate\(([^)]*)\)"/.exec(svg)?.[1]);
  const pieces = [...svg.matchAll(/<path\b[^>]*>/g)].map(([tag]) => (name: string) => new RegExp(`\\s${name}="([^"]*)"`).exec(tag)?.[1] ?? '');
  assert.equal(pieces.length, 35);
  assert.equal(PARTS.length, pieces.length);
  pieces.forEach((piece, i) => {
    const [id, fill, outline] = PARTS[i];
    assert.equal(`path${id}`, piece('id'));
    assert.equal(fill, (/fill:(#\w{6})/.exec(piece('style'))?.[1] ?? piece('fill')).toLowerCase());
    const [tx, ty] = piece('transform').match(/-?[\d.]+/g)!.map(Number);
    const logo = points(piece('d'));
    const mine = points(outline);
    assert.equal(mine.length, logo.length, `path${id}`);
    logo.forEach(([x, y], k) => {
      const [px, py] = [(x + tx + inner) * outer[0] + outer[4], (y + ty) * outer[3] + outer[5]];
      assert.ok(Math.abs(px - mine[k][0]) <= 0.501 && Math.abs(py - mine[k][1]) <= 0.501, `path${id}, point ${k}`);
    });
  });
});
