import { test } from 'node:test';
import assert from 'node:assert/strict';
import { NOTES, spokenSentences } from '../src/features/voice/spokenText.ts';
import { indianWords, spokenNumbers } from '../src/features/voice/spokenNumbers.ts';

const say = (markdown: string) => spokenSentences(markdown, true);

test('Indian amounts are said in lakh and crore', () => {
  assert.equal(indianWords('245000'), '2 lakh 45 thousand');
  assert.equal(indianWords('12345678'), '1 crore 23 lakh 45 thousand 678');
  assert.equal(indianWords('12000000000'), '1200 crore');
  assert.equal(indianWords('0'), '0');
  const cases: [string, string][] = [
    ['₹2,45,000', '2 lakh 45 thousand rupees'],
    ['₹245000', '2 lakh 45 thousand rupees'],
    ['Rs. 1,500.50', '1 thousand 500 rupees and 50 paise'],
    ['Rs 500/-', '500 rupees'],
    ['INR 10,00,00,000', '10 crore rupees'],
    ['₹2.5 lakh', '2.5 lakh rupees'],
    ['₹3 Cr', '3 crore rupees'],
    ['₹45k', '45 thousand rupees'],
    ['₹1', '1 rupee'],
    ['₹0.50', '50 paise'],
    ['-₹500', 'minus 500 rupees'],
    ['₹5-10 lakh', '5 to 10 lakh rupees'],
    ['₹50,000 to ₹75,000', '50 thousand to 75 thousand rupees'],
    ['₹45,000/month', '45 thousand rupees per month'],
    ['1,23,456 people', '1 lakh 23 thousand 456 people'],
    ['245,000 people', '245,000 people'],
  ];
  for (const [written, spoken] of cases) assert.equal(spokenNumbers(written), spoken, written);
});

test('dates, times, percentages and units are said as words', () => {
  const cases: [string, string][] = [
    ['2026-12-26', '26 December 2026'],
    ['26/12/2026', '26 December 2026'],
    ['05-04-2026', '5 April 2026'],
    ['12/26/2026', '26 December 2026'],
    ['31/02/2026', '31/02/2026'],
    ['14:30', '2:30 PM'],
    ['09:00', '9 AM'],
    ['00:05', '12:05 AM'],
    ['3:30 pm', '3:30 PM'],
    ['12.5%', '12.5 percent'],
    ['10-15%', '10 to 15 percent'],
    ['5 km', '5 kilometres'],
    ['1 km', '1 kilometre'],
    ['60km/h', '60 kilometres per hour'],
    ['20 km/day', '20 kilometres per day'],
    ['16 GB', '16 gigabytes'],
    ['30°C', '30 degrees Celsius'],
    ['version 16:9', 'version 16:9'],
  ];
  for (const [written, spoken] of cases) assert.equal(spokenNumbers(written), spoken, written);
});

test('markdown is not read out', () => {
  assert.deepEqual(say('## Summary\n\nThe **rent** is *due* on `Monday`. See [the lease](https://x.test/a_(b)).'), [
    'Summary.', 'The rent is due on Monday.', 'See the lease.',
  ]);
  assert.deepEqual(say('- one\n- two\n  - three\n1. four\n- [x] done\n\n---\n\n> quoted'), ['one.', 'two.', 'three.', 'four.', 'done.', 'quoted.']);
  assert.deepEqual(say('Ask [[about rent|What is the rent?]] now 🙂.'), ['Ask about rent now.']);
});

test('citation numbers and addresses are left out', () => {
  assert.deepEqual(say('The term is 11 months [1]. It renews [2, 3][4].'), ['The term is 11 months.', 'It renews.']);
  assert.deepEqual(say('It says so.[1] Then more【2】.'), ['It says so.', 'Then more.']);
  assert.deepEqual(say('Open https://example.com/a?b=1, then stop.'), ['Open the link, then stop.']);
  assert.deepEqual(say('See <https://example.com> or www.example.com.'), ['See the link or the link.']);
});

test('code, tables, formulas and drawings are said to be there, once each', () => {
  assert.deepEqual(say('First.\n\n```js\nconst a = 1;\n```\n\nThen.\n\n```\nx\n```\n\nRun `rm -rf /tmp/*` last.'), [
    'First.', NOTES.code, 'Then.', 'Run last.',
  ]);
  assert.deepEqual(say('Rates:\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nDone.'), ['Rates.', NOTES.table, 'Done.']);
  assert.deepEqual(say('a | b\n--- | ---\n1 | 2\n\nDone.'), [NOTES.table, 'Done.']);
  assert.deepEqual(say('Here $x$ is $\\frac{1}{2}$ big.\n\n$$\nE = mc^2\n$$\n\nSo \\(a+b\\) too.'), ['Here x is big.', NOTES.formula, 'So too.']);
  assert.deepEqual(say('```diagram\n{}\n```'), [NOTES.visual]);
  assert.deepEqual(say('```js\nnever closed'), [NOTES.code]);
});

test('money in dollars is money, not a formula', () => {
  assert.deepEqual(say('It costs $5 now and $6 later.'), ['It costs $5 now and $6 later.']);
  assert.deepEqual(say('It is $5 million.'), ['It is $5 million.']);
});

test('words in another script are left out and said to be so once', () => {
  assert.deepEqual(say('The word नमस्ते means hello. यह एक वाक्य है। And धन्यवाद means thanks.'), [
    'The word means hello.', NOTES.script, 'And means thanks.',
  ]);
  assert.deepEqual(say('नमस्ते दोस्त'), [NOTES.script]);
  assert.deepEqual(say('Café and naïve stay, α is said.'), ['Café and naïve stay, alpha is said.']);
});

test('sentences end where they end', () => {
  assert.deepEqual(say('Dr. Rao paid Rs. 500 to A. Kumar, e.g. on Monday. Then he left! Did he? Yes.'), [
    'Doctor Rao paid 500 rupees to A. Kumar, for example, on Monday.', 'Then he left!', 'Did he?', 'Yes.',
  ]);
  assert.deepEqual(say('Version 3.5 is out. See Fig. 2 etc. and go on.'), ['Version 3.5 is out.', 'See figure 2 and so on and go on.']);
  const long = say(`${'word, '.repeat(120)}end.`);
  assert.ok(long.length > 1 && long.every(s => s.length < 340));
});

test('passwords, PINs and keys are never read out', () => {
  for (const secret of [
    'Your password is hunter2.', 'Password: correcthorse', 'The OTP is 482913.', '**PIN:** 4821', 'api key = abc',
    'Your password is `hunter2`.', 'Use sk-abcdefghijklmnop1234 there.', '- Password:\n- hunter2',
  ]) {
    const said = say(secret).join(' ');
    assert.ok(said.includes(NOTES.secret), secret);
    assert.doesNotMatch(said, /hunter|correcthorse|482913|4821|abc/, secret);
  }
  assert.deepEqual(say('The password is required. PIN code: 560001.'), ['The password is required.', 'PIN code: 560001.']);
});

test('nothing to say is nothing', () => {
  for (const empty of ['', '  \n', '---', '[1]', '***', '🙂', '...']) assert.deepEqual(say(empty), [], empty);
});

const ANSWERS = [
  '## Rent\n\nThe rent is **₹2,45,000** a month [1]. It is due on 05/04/2026, i.e. in *April* [2, 3].\n\n- First: see [the lease](https://x.test/l) now. Good.\n- Second: `npm run x --y` it.\n\n1. One\n2. Two\n\nEnd.',
  'Costs | here\n--- | ---\n1 | 2\n\nAfter | that. Yes.\n\n| a |\n|---|\n| b |\nText after. More.',
  'Take $x$ and $5 million, or $5-10. Then \\(a + b\\) is $$c$$ done. An unclosed $a and [b and `c. Next one. Last',
  'First. ```inline``` x. <b>Bold</b> a < b. Go to https://a.test/x. And www.b.test now. Snake_case * star 3 * 4. End.',
  'यह है। The word नमस्ते. Mixed. 😀 Ok.\n\n```js\na. B\n```\nAfter code. Done.\n***\nMore',
  'Password: hunter2. Your PIN is 1234. Fine.\n\n- Token:\n- abc123\n\nThe end. Really.',
  '> A quote. With two.\n\n$$\nx = 1\n$$\n\nHi [[rent|Why?]] there. Yes! 14:30. Next?\n\n---\nTail & co &amp; more. X',
  `${'A clause that goes on, '.repeat(30)}and ends. Then this.`,
];

test('what is said of an answer being written only ever grows, at every character', () => {
  for (const answer of ANSWERS) {
    const whole = say(answer);
    let most = 0;
    for (let n = 0; n <= answer.length; n += 1) {
      const part = spokenSentences(answer.slice(0, n), false);
      assert.deepEqual(part, whole.slice(0, part.length), `${JSON.stringify(answer.slice(0, n))}`);
      assert.ok(part.length >= most, 'nothing is taken back');
      most = part.length;
    }
    assert.ok(most > 0, 'speech starts before the answer ends');
  }
});

test('the same holds for any mixture of what markdown is made of', () => {
  const bits = [
    'a. ', 'B', '\n', '\n\n', '- ', '1. ', '|', '| a | b |\n', '|---|\n', '```', '```js\n', '`', '$', '$5', '$$', '\\(', '\\)',
    '\\[', '\\]', '[1]', '[', '](', '(', ')', ']', 'https://x.y/z ', 'www.a ', '*', '**', '_', '~', '<b>', '<', '>', '₹2,45,000',
    '. ', '? ', 'X ', 'word ', 'नम ', '। ', 'password: ', 'is 1234 ', '&amp;', '&', ' ', '# ', '===\n', '---\n', '\\', '【1】',
    '[[a b|c]]', '[[', 'e.g. ', 'Dr. ', 'etc. ', '14:30', '5 km', 'http', 'h', '!', '![', '🙂', '- [ ] ', '> ', '%', ', ',
  ];
  let seed = 7;
  const next = (below: number) => {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff;
    return Math.floor((seed / 0x7fffffff) * below) % below;
  };
  for (let round = 0; round < 3000; round += 1) {
    let answer = '';
    for (let n = 1 + next(14); n > 0; n -= 1) answer += bits[next(bits.length)];
    const whole = say(answer);
    for (let n = 0; n <= answer.length; n += 1) {
      const part = spokenSentences(answer.slice(0, n), false);
      assert.deepEqual(part, whole.slice(0, part.length), JSON.stringify([answer, n]));
    }
  }
});
