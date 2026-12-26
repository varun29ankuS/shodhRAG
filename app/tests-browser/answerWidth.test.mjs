/**
 * Everything an answer shows is as wide as its text (see `harness.mjs`): what needs more room
 * scrolls inside its own frame. With `SHOTS` set to a folder it leaves a picture there.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { openApp } from './harness.mjs';

const FENCE = '```';
const COLUMNS = Array.from({ length: 14 }, (_, i) => `Measurement ${i + 1}`);
const row = cells => `| ${cells.join(' | ')} |`;
const ANSWER = `The text of the answer, in a paragraph long enough to reach the end of its line and go on to the next one, as answers do.

| Method | Recall |
|---|---|
| A | 0.9 |

${row(COLUMNS)}
${row(COLUMNS.map(() => '---'))}
${row(COLUMNS.map((_, i) => `${i}.25`))}

${FENCE}python
total = ${Array.from({ length: 40 }, (_, i) => `value_${i}`).join(' + ')}
${FENCE}

${FENCE}mermaid
flowchart LR
  ${Array.from({ length: 12 }, (_, i) => `S${i}[Step ${i}] --> S${i + 1}[Step ${i + 1}]`).join('\n  ')}
${FENCE}

The end.
`;

test('tables, code and diagrams are as wide as the text, however much they hold', async t => {
  const { page, problems } = await openApp(t, { context: { viewport: { width: 1600, height: 1000 } } });
  await page.evaluate(async answer => {
    const { drawAnswer } = await import('/tests-browser/answer.page.tsx');
    const { element } = drawAnswer(answer);
    element.id = 'drawn';
    // Over the app, for the picture.
    element.style.cssText += 'position: fixed; left: 450px; top: 0; z-index: 99999; max-height: 100vh; overflow-y: auto; background: var(--c-ground)';
  }, ANSWER);
  const drawn = page.locator('#drawn');
  await drawn.locator('svg[id^="mermaid"], svg.flowchart').first().waitFor();
  const { text, blocks } = await drawn.evaluate(element => {
    const span = e => {
      const { left, right } = e.getBoundingClientRect();
      return [Math.round(left), Math.round(right)];
    };
    const framed = e => {
      let at = e;
      while (at.parentElement && getComputedStyle(at).overflowX === 'visible') at = at.parentElement;
      return at;
    };
    const code = [...element.querySelectorAll('*')].filter(e => e.textContent.includes('value_39')).at(-1);
    return {
      text: span(element.querySelector('p')),
      blocks: [...element.querySelectorAll('table, svg.flowchart'), code].map(e => [e.tagName, span(framed(e))]),
    };
  });
  assert.ok(blocks.length === 4, JSON.stringify(blocks));
  for (const [tag, [left, right]] of blocks) {
    assert.ok(left >= text[0] - 1 && right <= text[1] + 1, `${tag} from ${left} to ${right}, the text from ${text[0]} to ${text[1]}`);
  }
  assert.equal(await drawn.evaluate(e => e.scrollWidth > e.clientWidth), false, 'the answer scrolls sideways');
  if (process.env.SHOTS) {
    mkdirSync(process.env.SHOTS, { recursive: true });
    await page.screenshot({ path: `${process.env.SHOTS}/answer-width.png` });
  }
  assert.deepEqual(problems, []);
});
