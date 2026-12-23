/** A running answer, drawn in pieces, beside the same answer drawn whole (see `harness.mjs`). */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { waitingAt } from './harness.mjs';

const FENCE = '```';
const ANSWER = `# Findings

The index is **fast** [1], costs $5 and has $n$ points.
[2]

The [[recall|How is recall measured?]] stays high [1][7].

- a loose item

  with \`code [1]\` and a second paragraph [2]

- another

  ${FENCE}js
  const inList = 1;
  ${FENCE}

Next, the cost \\(n \\log n\\):

$$
T(n) = n \\log n + c
$$

| Method | Recall |
|---|---|
| A [1] | 0.9 |
| B | 0.8 |

${FENCE}python
def f(x):

    return x  # [1]
${FENCE}

> A quote
> - with a list

1. one

2. two

${FENCE}symbols
[{"symbol": "n", "meaning": "number of points", "deeper": "How large is n here?"}]
${FENCE}

## After the symbols

A [[second mark|What else?]] with <b>tags</b> and https://example.com/x.

${FENCE}derivation
{"steps": [{"latex": "T = n", "justification": "by [1]"}]}
${FENCE}

---

The end [2].
`;
const CLAIM = {
  messageId: 'm', text: 'The index is fast', anchor: 'The index is **fast** [1]', kind: 'factual', outcome: 'unsupported',
  cited: [1], invalid: [], support: 0, contradiction: null, missingNumbers: [], closest: null, closestScore: null,
};

async function answersPage(t) {
  const at = await waitingAt(t, [], { long: true });
  await at.page.evaluate(async () => {
    const { drawAnswer } = await import('/tests-browser/answer.page.tsx');
    const html = element => {
      const copy = element.cloneNode(true);
      // Ids are made per drawing; a symbol's hover target is placed to a part of a pixel.
      for (const el of copy.querySelectorAll('*')) {
        for (const name of ['id', 'aria-describedby', 'aria-labelledby', 'aria-controls']) if (el.hasAttribute(name)) el.setAttribute(name, '');
        if (el.matches('button[aria-label^="Symbol "]')) el.removeAttribute('style');
      }
      return copy.innerHTML;
    };
    window.answers = {
      drawAnswer,
      /** Null once `drawn` shows what the same answer drawn whole shows; else both. */
      async differs(drawn, content, props) {
        const whole = drawAnswer(content, props);
        try {
          for (const until = performance.now() + 8000; ;) {
            const [a, b] = [html(drawn.element), html(whole.element)];
            if (a === b) return null;
            if (performance.now() > until) {
              let i = 0;
              while (a[i] === b[i]) i += 1;
              return { inPieces: a.slice(Math.max(0, i - 200), i + 300), whole: b.slice(Math.max(0, i - 200), i + 300) };
            }
            await new Promise(requestAnimationFrame);
          }
        } finally {
          whole.remove();
        }
      },
    };
  });
  return at;
}

test('an answer drawn as it arrives shows what it shows drawn whole', async t => {
  const at = await answersPage(t);
  const result = await at.page.evaluate(async ([answer, claim]) => {
    const { drawAnswer, differs } = window.answers;
    const drawn = drawAnswer('');
    const found = [];
    for (let end = 3; ; end += 3) {
      drawn.set({ content: answer.slice(0, end) });
      if (end % 99 === 0) {
        const d = await differs(drawn, answer.slice(0, end));
        if (d) found.push({ end, ...d });
      }
      if (end >= answer.length) break;
    }
    const check = async (name, props) => {
      drawn.set({ content: answer, ...props });
      const d = await differs(drawn, answer, props);
      if (d) found.push({ name, ...d });
    };
    await check('finished', {});
    await check('checked', { claims: [claim] });
    await check('a source open', { claims: [claim], activeCitation: 1 });
    const has = selector => drawn.element.querySelectorAll(selector).length;
    return {
      found: found.slice(0, 2),
      pills: has('[data-cite="1"]'),
      pressed: has('[data-cite="1"][aria-pressed="true"]'),
      marks: has('button[aria-label*="Go deeper:"]'),
      symbols: has('button[aria-label="Symbol n"]'),
      math: has('.katex'),
    };
  }, [ANSWER, CLAIM]);
  assert.deepEqual(result.found, []);
  assert.ok(result.pills > 0);
  assert.equal(result.pressed, result.pills, 'every pill of the open source is pressed');
  assert.equal(result.marks, 2);
  assert.ok(result.symbols >= 3, 'symbols named at the end explain the math before them');
  assert.ok(result.math >= 3);
  assert.deepEqual(at.problems, []);
});

test('what is finished is not drawn again while the answer goes on', async t => {
  const at = await answersPage(t);
  const result = await at.page.evaluate(async answer => {
    const { drawAnswer } = window.answers;
    const drawn = drawAnswer('');
    const start = answer.slice(0, answer.indexOf('- a loose item'));
    for (let end = 3; end < start.length + 3; end += 3) drawn.set({ content: start.slice(0, end) });
    drawn.set({ content: `${start}Then\n\nmore\n\n` });
    const before = drawn.pills[1];
    const first = drawn.element.querySelector('p');
    // Long enough for every drawing of a finished pill to show.
    let text = `${start}Then\n\nmore\n\n`;
    for (let i = 0; i < 100; i++) {
      text += i % 10 === 9 ? '.\n\n' : 'word ';
      drawn.set({ content: text });
    }
    const after = drawn.pills[1];
    drawn.element.querySelector('[data-cite="1"]').click();
    return { before, after, same: first === drawn.element.querySelector('p'), opened: drawn.opened.length, handler: drawn.opened[0] };
  }, ANSWER);
  assert.ok(result.before > 0, 'the pill was drawn');
  assert.equal(result.after, result.before, 'the finished pill was drawn again');
  assert.ok(result.same);
  assert.equal(result.opened, 1);
  assert.ok(result.handler[0] === 1 && result.handler[1] > 100, 'a click uses the newest handler');
  assert.deepEqual(at.problems, []);
});
