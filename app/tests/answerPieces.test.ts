import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { createElement, Fragment } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ReactMarkdown from 'react-markdown';
import rehypeKatex from 'rehype-katex';
import { ANSWER_MARKDOWN, answerPieces } from '../src/features/ask/answerPieces.ts';
import type { AnswerPieces } from '../src/features/ask/answerPieces.ts';
import rehypeSymbols from '../src/features/ask/visual/rehypeSymbols.ts';
import { annotateTex, KATEX_SYMBOL_OPTIONS } from '../src/features/ask/visual/symbols.ts';
import rehypeFocusEquations from '../src/features/focus/rehypeFocusEquations.ts';

/** Constructs whose reading depends on what is around them. */
const CONSTRUCTS: Record<string, string> = {
  paragraphs: 'One line\nand its next.\n\nAnother one  \nwith a break.\n\n\n   Indented three.\n',
  headings: '# One\nText\n## Two ##\n\nUnder\n===\n\nUnder two\n---\n\n---\n\n#no heading\n',
  'a number that becomes a list item': '1. a\n\n2. b\n\n3) c\n\n4 not one\n',
  'a dash that becomes an item, a rule or text': '- a\n\n- b\n\n--\n\n- c\n\n---\n\n* d\n\n**bold**\n',
  'a loose list with nested blocks': '- a\n\n  still a\n\n  ```js\n  x\n\n  y\n  ```\n\n  1. n\n\n     deep\n\nafter\n',
  'a long list': `${Array.from({ length: 12 }, (_, i) => `${i + 1}. item ${i}\n   - sub *${i}*\n`).join('')}\nafter\n`,
  'tasks and tabs': '- [ ] a\n- [x] b\n\n\tcode after a list?\n\n+ c\n\n\td\n',
  'code still open at the next line': '\tcode\n2. a\n\n    c\n\n2. b\n\n- d\n\n-\n\n    e\n2. f\n\n     g\n     \n-\n\nend\n',
  'blocks with nothing between them': '2. y\n  b\n</b>\n* w\n***\n# h\ntext\n```\nc\n```\nmore\n\nend\n',
  'indented code': 'text\n\n    code\n\n    more\n\ntext\n    not code\n',
  quotes: '> a\nlazy\n\n> b\n>\n> - c\n\nafter\n> d\n# e\n',
  tables: 'before\n| a | b |\n|---|--:|\n| 1 | `x\\|y` |\n| 2 |\nstill a row\n\nafter\n\n| not | a |\n| table |\n\n|a|b|\n|-|-|\n# h\n',
  fences: 'a\n```js\nconst x = `1`;\n\n# not a heading\n```\nb\n~~~\n```\n~~~\n\n````md\n```\nin\n```\n````\nend\n',
  'an open fence': 'a\n\n```python\nx = 1\n\n\ny = 2\n',
  'a fence that a list closes': '- a\n  ```\n  open\n\nafter\n\n```\ncode\n```\n',
  'fences left open in lists and quotes': '- a\n  ```\n  x\n\n      \n   \n\nafter\n\n1. b\n   ~~~\n\n\nafter\n\n> ```\n> y\n>\n\nafter\n\n- $$\n  z\n   \n\nafter\n\n- <!-- c\n\n   \nafter\n\n-     code\n\n       \n\nafter\n\n    code\n     \n\nend\n',
  math: 'Inline $a_1 + b$ and\n\n$$\nx = \\frac{1}{2}\n\ny\n$$\n\nthen $c$.\n\n```math\nz^2\n```\n\n$$\nopen\n',
  html: 'a\n<div>\nb\n</div>\n\n<!-- c\n\nd -->\n\n<b>e</b> f\n\n<script>\n\nx\n</script>\ng\n',
  emphasis: 'An **open\n\nbold** end and *one\nmore*, ~~gone~~ and `code\nspan`.\n',
  links: 'See https://example.com/a_b and [x](https://example.com "t") and [none][gone] and [^gone].\n\n![i](a.png)\n',
  placeholders: 'Fact XCSHODH1XESHODH.XFSHODH0XGSHODH\n\n- XMSHODH0XNSHODH XCSHODH2XESHODH\n\n| a |\n|---|\n| XCSHODH3XESHODH |\n',
  'windows line ends': 'a\r\n\r\n- b\r\n- c\r\n\r\n```\r\nd\r\n```\r\ne\r\n',
};

/** Answers whose blocks use each other. */
const DEFINITIONS: Record<string, string> = {
  'a link defined below': 'See [the paper][p] and [p].\n\nMore.\n\n[p]: https://example.com "Paper"\n\nAfter.\n',
  'a link defined in a list': 'See [p].\n\n- a\n\n  [p]: https://example.com\n\nAfter.\n',
  footnotes: 'A claim[^1] and one[^n].\n\nText.\n\n[^1]: The note.\n\n    Its second part.\n\n[^n]: Other, again[^1].\n\nAfter.\n',
};

const dir = join(import.meta.dirname, 'fixtures', 'transcripts');
/** Every answer text of the recorded sessions. */
const RECORDED: Record<string, string> = {};
for (const file of readdirSync(dir)) {
  const collect = (value: unknown, path: string) => {
    if (typeof value === 'string') {
      if (value.length > 60 && /\s/.test(value)) RECORDED[`${file} ${path}`] = value;
    } else if (value && typeof value === 'object') {
      for (const [k, v] of Object.entries(value)) collect(v, `${path}.${k}`);
    }
  };
  collect(JSON.parse(readFileSync(join(dir, file), 'utf8')), '');
}

/** Every construct after every other one, in an order that is the same each time. */
function mixed(): string[] {
  const parts = Object.values(CONSTRUCTS).map(t => t.replace(/\r/g, ''));
  let seed = 7;
  const next = (n: number) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return Math.floor((seed / 2147483648) * n);
  };
  return Array.from({ length: 40 }, () => Array.from({ length: 5 }, () => parts[next(parts.length)] + ['', '\n', '  '][next(3)]).join(''));
}

const symbols = [{ symbol: 'x', meaning: 'the unknown', definedAt: null }, { symbol: 'a_1', meaning: 'the first', definedAt: null }];
const REHYPE = [
  [rehypeSymbols, { annotate: (tex: string) => annotateTex(tex, symbols).tex }],
  [rehypeKatex, KATEX_SYMBOL_OPTIONS],
  rehypeFocusEquations,
];
const draw = (text: string) => createElement(ReactMarkdown, { remarkPlugins: ANSWER_MARKDOWN, rehypePlugins: REHYPE as never, children: text });
const whole = (text: string) => renderToStaticMarkup(draw(text));
/** As `MessageContentRenderer` puts the pieces together. */
const inPieces = (pieces: readonly string[]) =>
  renderToStaticMarkup(createElement(Fragment, null, ...pieces.map((p, i) => createElement(Fragment, { key: i }, i > 0 && '\n', draw(p)))));

/** The answer read in one go, in pieces. */
const fresh = (text: string) => answerPieces(text, { text: '', pieces: [''], blocks: [] });

/** `text` arriving `step` characters at a time; `see` gets each state and the one before. */
function arrive(text: string, step: number, see: (now: AnswerPieces, before: AnswerPieces) => void): AnswerPieces {
  let now = answerPieces('', null);
  for (let end = 1; ; end += step) {
    const before = now;
    now = answerPieces(text.slice(0, end), before);
    see(now, before);
    if (end >= text.length) return now;
  }
}

test('the pieces are the text, and the same however it arrived', () => {
  const check = (name: string, text: string, step: number) => {
    const end = arrive(text, step, now => {
      assert.equal(now.pieces.join(''), now.text, name);
      assert.deepEqual(now.pieces, fresh(now.text).pieces, `${name}: ${JSON.stringify(now.text.slice(-60))}`);
    });
    assert.equal(end.text, text);
  };
  for (const [name, text] of Object.entries({ ...CONSTRUCTS, ...DEFINITIONS })) check(name, text, 1);
  mixed().forEach((text, i) => check(`mixed ${i}`, text, 23));
  for (const [name, text] of Object.entries(RECORDED)) check(name, text, 17);
});

test('only the last piece changes as text is added, and the one before until its first line is there', () => {
  for (const [name, text] of [...Object.entries(CONSTRUCTS), ...mixed().slice(0, 10).map((t, i) => [`mixed ${i}`, t])]) {
    arrive(text, 1, (now, before) => {
      const done = before.pieces.slice(0, before.pieces.at(-1)!.includes('\n') ? -1 : -2);
      assert.deepEqual(now.pieces.slice(0, done.length), done, name);
    });
  }
  const long = Array.from({ length: 50 }, (_, i) => `Paragraph ${i}.\n\n`).join('');
  assert.equal(arrive(long, 9, () => undefined).pieces.length, 50);
});

test('text changed in the middle is read again from there', () => {
  const all = Object.values(CONSTRUCTS).join('\n');
  const at = fresh(all);
  for (let i = 0; i < all.length; i += 13) {
    for (const edited of [`${all.slice(0, i)}XFSHODH1XGSHODH${all.slice(i)}`, all.slice(0, i) + all.slice(i + 2), `${all.slice(0, i)}\n\n${all.slice(i)}`]) {
      assert.deepEqual(answerPieces(edited, at).pieces, fresh(edited).pieces, `at ${i}`);
    }
  }
});

test('an answer in pieces is drawn as it is whole', () => {
  let divided = 0;
  const check = (name: string, text: string) => {
    const { pieces } = fresh(text);
    if (pieces.length > 1) divided += 1;
    assert.equal(inPieces(pieces), whole(text), name);
  };
  for (const [name, text] of Object.entries({ ...CONSTRUCTS, ...DEFINITIONS })) {
    for (let end = text.length; end > 0; end -= 7) check(name, text.slice(0, end));
  }
  mixed().forEach((text, i) => check(`mixed ${i}`, text));
  for (const [name, text] of Object.entries(RECORDED)) check(name, text);
  assert.ok(divided > 100, `${divided} divided`);
});

test('an answer with definitions stays whole', () => {
  for (const text of Object.values(DEFINITIONS)) assert.deepEqual(fresh(text).pieces, [text]);
});

test('text that has not grown is one piece, and an ended answer stays divided', () => {
  const text = 'One.\n\nTwo.\n\nThree.\n';
  const opened = answerPieces(text, null);
  assert.deepEqual(opened.pieces, [text]);
  // A claim flag put into an answer that was opened finished.
  assert.equal(answerPieces(text.replace('Two', 'Two!'), opened).pieces.length, 1);
  const grown = answerPieces(`${text}\nFour.`, opened);
  assert.equal(grown.pieces.length, 4);
  assert.equal(answerPieces(grown.text, grown), grown);
  assert.equal(answerPieces(grown.text.replace('Two', 'Two!'), grown).pieces.length, 4);
});
