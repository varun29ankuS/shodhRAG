/**
 * What the voice says of an answer: its sentences, in order, without markdown, code, tables,
 * formulas, citation numbers or addresses. What is left out is said to be there, once each.
 *
 * Works on a text that is still being written: unfinished, it gives only the sentences that
 * what follows cannot change, so the result only ever grows (`app/tests/spokenText.test.ts`
 * holds every prefix to that). Pure: no React, no Tauri.
 */
import { spokenNumbers } from './spokenNumbers.ts';

/** What is left out, and what is said for it, once in an answer. */
export const NOTES = {
  code: 'There is code in the answer.',
  table: 'There is a table in the answer.',
  formula: 'There is a formula in the answer.',
  visual: 'There is a drawing in the answer.',
  script: 'Part of the answer is in another script.',
  secret: 'I do not read out passwords.',
} as const;
export type Note = keyof typeof NOTES;

/** Stand in for what was left out until its sentence is known. */
const MARK_OF: Partial<Record<Note, string>> = { code: '\uE000', formula: '\uE001' };
const ANY_MARK = /[\uE000\uE001]/g;

/** Fenced blocks the app draws rather than shows as code. */
const DRAWN = /^(?:diagram|chart|plot|simulation|derivation|symbols|mermaid|svg)$/i;

/** The longest inline construct looked for, in characters: past it the opener is plain text. */
const MAX_SPAN = 600;

type Block = { kind: 'text'; raw: string; open: boolean } | { kind: 'note'; note: Note };

const FENCE = /^\s*(`{3,}|~{3,})\s*([\w-]*)/;
const LIST_ITEM = /^\s*(?:[-*+•]|\d{1,9}[.)])\s+(?:\[[ xX]\]\s+)?/;
const HEADING = /^\s{0,3}#{1,6}\s+/;
const RULE = /^\s*(?:(?:-\s*){3,}|(?:\*\s*){3,}|(?:_\s*){3,}|=+)\s*$/;
const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;
const REFERENCE = /^\s{0,3}\[[^\]]+\]:\s/;
/** A line too short to tell what it starts. */
const UNDECIDED = /^\s*(?:[-*+•>#|`~=_$\\\s]*|\d{1,9}[.)]?|(?:[-*+•]|\d{1,9}[.)])\s+\[?[ xX]?\]?|\[[^\]]*\]?:?)\s*$/;

/** The cells' separators, not the ones inside `[[shown|question]]` marks or code. */
function hasPipe(line: string): boolean {
  return line.replace(/\[\[[^[\]]*\]\]/g, '').replace(/`[^`]*`/g, '').includes('|');
}

/**
 * Whether `line`, without a pipe at its start, heads a table: the rule under it says so. A
 * sentence before the first pipe may have been spoken already, so it stays a sentence.
 */
function startsTable(line: string, under: string): boolean {
  return hasPipe(line) && under.includes('|') && TABLE_RULE.test(under) && !/[.!?…।]\s+\S/.test(line.slice(0, line.indexOf('|')));
}

/** The text as paragraphs, list items and headings, with a note where a block is left out. */
function blocksOf(text: string, finished: boolean): Block[] {
  const lines = text.split('\n');
  const blocks: Block[] = [];
  let paragraph: string[] = [];
  const flush = (open: boolean) => {
    if (paragraph.length > 0) blocks.push({ kind: 'text', raw: paragraph.join(' '), open });
    paragraph = [];
  };
  const note = (kind: Note) => {
    flush(false);
    blocks.push({ kind: 'note', note: kind });
  };
  const last = lines.length - 1;
  let i = 0;
  while (i <= last) {
    const line = lines[i];
    const whole = finished || i < last;
    if (!whole && UNDECIDED.test(line)) break;
    const fence = FENCE.exec(line);
    if (fence) {
      if (!whole) break;
      note(DRAWN.test(fence[2]) ? 'visual' : 'code');
      const closing = new RegExp(`^\\s*${fence[1][0]}{${fence[1].length},}\\s*$`);
      i += 1;
      while (i <= last && !closing.test(lines[i])) i += 1;
      i += 1;
      continue;
    }
    const trimmed = line.trim();
    const maths = trimmed.startsWith('$$') ? '$$' : trimmed.startsWith('\\[') ? '\\]' : trimmed.startsWith('\\begin{') ? '\\end{' : null;
    if (maths) {
      if (!whole) break;
      note('formula');
      let rest = trimmed.slice(2);
      while (!rest.includes(maths) && i < last) {
        i += 1;
        rest = lines[i];
      }
      i += 1;
      continue;
    }
    const first = trimmed.startsWith('|');
    // A line with cells may be a table's first: the next line, whole, says so.
    if (!first && !finished && hasPipe(line) && i + 1 >= last) break;
    if (first || (i < last && startsTable(line, lines[i + 1]))) {
      note('table');
      while (i <= last && lines[i].trim() !== '' && (hasPipe(lines[i]) || TABLE_RULE.test(lines[i]))) i += 1;
      // The line being written may still be a row.
      if (!finished && i >= last) break;
      continue;
    }
    if (trimmed === '') flush(false);
    else if (RULE.test(line) || REFERENCE.test(line)) flush(false);
    else {
      let content = line.replace(/^(?:\s*>)+\s?/, '');
      const heading = HEADING.test(content);
      if (heading || LIST_ITEM.test(content)) flush(false);
      content = content.replace(HEADING, '').replace(LIST_ITEM, '').trim();
      if (content) paragraph.push(content);
      if (heading && whole) flush(false);
    }
    i += 1;
  }
  // Stopped early, or at the text's end: more may come to the last paragraph.
  flush(!finished);
  return blocks;
}

/** Where `close` ends the construct whose inside starts at `from`, or -1. */
function closing(raw: string, close: string, from: number): number {
  const at = raw.indexOf(close, from);
  return at >= 0 && at - from <= MAX_SPAN ? at : -1;
}

/** Where a link's address ends: its own brackets come in pairs. */
function addressEnd(raw: string, from: number): number {
  let depth = 0;
  for (let i = from; i < raw.length && i - from <= MAX_SPAN; i += 1) {
    if (raw[i] === '(') depth += 1;
    else if (raw[i] === ')') {
      if (depth === 0) return i;
      depth -= 1;
    }
  }
  return -1;
}

/** Characters that begin nothing. An address begins with an h or a w. */
const PLAIN = /[^\s`\\$![【<hHwW*_~&\uE000\uE001]+/y;

/** Names of one word or a few, and file names, are read; anything else is code. */
function spokenCode(code: string): string {
  const name = code.trim();
  if (/^[A-Za-z][A-Za-z0-9]*(?:[ _-][A-Za-z0-9]+){0,4}$/.test(name)) return name.replace(/[_-]/g, ' ');
  if (/^[A-Za-z][\w-]*\.[A-Za-z][A-Za-z0-9]{0,4}$/.test(name)) return name.replace(/[_-]/g, ' ').replace('.', ' dot ');
  return MARK_OF.code as string;
}

/** A lone variable or number is read; anything else is a formula. */
function spokenMaths(maths: string): string {
  const inside = maths.trim().replace(/\\%/g, '%');
  return /^(?:[A-Za-z]|[-+]?[\d.,]+%?)$/.test(inside) ? inside : (MARK_OF.formula as string);
}

/**
 * A paragraph's words. `open`: more may follow, so it stops before anything that is not
 * closed yet, and says so (`held`).
 */
function wordsOf(raw: string, open: boolean): { text: string; held: boolean } {
  let out = '';
  let i = 0;
  const space = () => {
    if (out !== '' && !out.endsWith(' ')) out += ' ';
  };
  /** The construct is not closed in what is there: wait for it, or take its opener as text. */
  const waits = (from: number) => open && raw.length - from <= MAX_SPAN;
  while (i < raw.length) {
    PLAIN.lastIndex = i;
    const plain = PLAIN.exec(raw);
    if (plain) {
      out += plain[0];
      i += plain[0].length;
      continue;
    }
    const c = raw[i];
    const rest = raw.slice(i, i + MAX_SPAN + 8);
    if (/\s/.test(c)) {
      space();
      i += 1;
      continue;
    }
    if (c === '\uE000' || c === '\uE001') {
      i += 1;
      continue;
    }
    if (c === '`') {
      const run = /^`+/.exec(rest)?.[0] ?? '`';
      if (open && i + run.length >= raw.length) return { text: out, held: true };
      const end = closing(raw, run, i + run.length);
      if (end >= 0) {
        out += spokenCode(raw.slice(i + run.length, end));
        i = end + run.length;
        continue;
      }
      if (waits(i + run.length)) return { text: out, held: true };
      i += run.length;
      continue;
    }
    if (c === '\\') {
      if (i + 1 >= raw.length) {
        if (open) return { text: out, held: true };
        i += 1;
        continue;
      }
      const pair = raw[i + 1] === '(' ? '\\)' : raw[i + 1] === '[' ? '\\]' : null;
      if (pair) {
        const end = closing(raw, pair, i + 2);
        if (end >= 0) {
          out += spokenMaths(raw.slice(i + 2, end));
          i = end + 2;
          continue;
        }
        if (waits(i + 2)) return { text: out, held: true };
      }
      // An escaped character is itself.
      if (!/[\w\s]/.test(raw[i + 1])) out += raw[i + 1];
      else if (/\w/.test(raw[i + 1])) out += raw[i + 1];
      i += 2;
      continue;
    }
    if (c === '$') {
      // "$5", "$5 million", "$5-10" are money; "$5x + 1$" is not.
      const money = /^\$\d[\d,]*(?:\.\d+)?(?:(?:[kKMB]|bn|mn)?(?=[\s.,;:!?)/%*_"'’”\]]|[-–—]\d?)|$)/.exec(rest);
      if (open && /^\$[\d.,]*(?:[kKMB]|bn?|mn?)?$/.test(rest)) return { text: out, held: true };
      if (money) {
        out += '$';
        i += 1;
        continue;
      }
      const wide = raw[i + 1] === '$';
      const mark = wide ? '$$' : '$';
      const end = /\s/.test(raw[i + mark.length] ?? ' ') ? -1 : closing(raw, mark, i + mark.length);
      if (end > i + mark.length && !/\s/.test(raw[end - 1])) {
        out += spokenMaths(raw.slice(i + mark.length, end));
        i = end + mark.length;
        continue;
      }
      if (end < 0 && !/\s/.test(raw[i + mark.length] ?? ' ') && waits(i + mark.length)) return { text: out, held: true };
      i += mark.length;
      continue;
    }
    if (c === '!' && raw[i + 1] === undefined && open) return { text: out, held: true };
    if (c === '[' || (c === '!' && raw[i + 1] === '[')) {
      const image = c === '!';
      const start = image ? i + 1 : i;
      const mark = /^\[\[([^\s[\]|][^[\]|]{0,79})\|[^[\]]{0,400}\]\]/.exec(raw.slice(start, start + 500));
      if (mark) {
        out += mark[1].trim();
        i = start + mark[0].length;
        continue;
      }
      const end = closing(raw, ']', start + 1);
      if (end < 0) {
        if (waits(start + 1)) return { text: out, held: true };
        i = start + 1;
        continue;
      }
      // What follows decides: "(address)" makes it a link.
      if (open && end + 1 >= raw.length) return { text: out, held: true };
      const inside = raw.slice(start + 1, end);
      if (raw[end + 1] === '(') {
        const stop = addressEnd(raw, end + 2);
        if (stop < 0 && waits(end + 2)) return { text: out, held: true };
        if (stop >= 0) {
          if (!image) out += /^\s*(?:https?:\/\/|www\.)/i.test(inside) ? 'the link' : wordsOf(inside, false).text;
          i = stop + 1;
          continue;
        }
      }
      if (/^\s*\^?[\w.-]*\d+(?:\s*[-,–]\s*\d+)*\s*$/.test(inside) || inside.startsWith('^')) {
        // A citation's number, with the space before it.
        out = out.replace(/ $/, '');
        i = end + 1;
        continue;
      }
      out += wordsOf(inside, false).text;
      i = end + 1;
      continue;
    }
    if (c === '【') {
      const end = closing(raw, '】', i + 1);
      if (end < 0 && waits(i + 1)) return { text: out, held: true };
      if (end >= 0) out = out.replace(/ $/, '');
      i = end >= 0 ? end + 1 : i + 1;
      continue;
    }
    if (c === '<') {
      if (open && i + 1 >= raw.length) return { text: out, held: true };
      if (/^<(?:[A-Za-z/!])/.test(rest)) {
        const end = closing(raw, '>', i + 1);
        if (end < 0 && waits(i + 1)) return { text: out, held: true };
        if (end >= 0) {
          const tag = raw.slice(i + 1, end);
          if (/^(?:https?:|mailto:)/i.test(tag)) out += 'the link';
          else space();
          i = end + 1;
          continue;
        }
      }
      out += c;
      i += 1;
      continue;
    }
    // An address starts a word: "https://…", "www.…". It ends where the word does.
    if (/[hHwW]/.test(c) && !/[\p{L}\p{N}]$/u.test(out)) {
      const word = /^\S+/.exec(raw.slice(i))?.[0] ?? '';
      const ends = i + word.length < raw.length;
      if (/^(?:https?:\/\/|www\.)/i.test(word)) {
        if (!ends && open) return { text: out, held: true };
        const kept = /[).,;:!?*_"'\]]+$/.exec(word)?.[0].replace(/[*_]/g, '') ?? '';
        out += `the link${kept}`;
        i += word.length;
        continue;
      }
      if (!ends && open && /^(?:h(?:t(?:t(?:ps?(?::\/?)?)?)?)?|w(?:ww?)?)$/i.test(word)) return { text: out, held: true };
    }
    if (c === '*' || c === '_' || c === '~') {
      if (open && i + 1 >= raw.length) return { text: out, held: true };
      const alone = /\s$/.test(out) && /\s/.test(raw[i + 1] ?? '');
      if (c === '*' && alone && /\d $/.test(out) && /^\*\s+\d/.test(rest)) out += '×';
      else if (c === '~' && raw[i + 1] !== '~' && raw[i - 1] !== '~') out += '~';
      // The "_" of a name joins its words.
      else if (c === '_' && /[A-Za-z0-9]$/.test(out) && /[A-Za-z0-9]/.test(raw[i + 1] ?? '')) out += ' ';
      i += 1;
      continue;
    }
    if (c === '&') {
      const entity = /^&(?:nbsp|amp|lt|gt|quot|#39|#x27);/.exec(rest)?.[0];
      if (entity) {
        out += ({ '&nbsp;': ' ', '&amp;': '&', '&lt;': '<', '&gt;': '>', '&quot;': '"' } as Record<string, string>)[entity] ?? "'";
        i += entity.length;
        continue;
      }
      if (open && /^&[\w#]{0,5}$/.test(rest)) return { text: out, held: true };
    }
    out += c;
    i += 1;
  }
  return { text: out, held: open };
}

/** Words a full stop belongs to rather than ends the sentence with. */
const SHORT_FORM = /(?:^|[\s("'“‘])(?:Mr|Mrs|Ms|Dr|Prof|Sr|Jr|St|Shri|Smt|Rs|No|Nos|Fig|Figs|Eq|Sec|Ch|Vol|pp?|vs|cf|approx|e\.g|i\.e|Pvt|Ltd|Govt|Dept|Inc|Co|Jan|Feb|Mar|Apr|Jun|Jul|Aug|Sept?|Oct|Nov|Dec|[A-Z])\.$/;
const LONGEST = 280;

/**
 * Where the first sentence of `text` ends, or -1 while that is not known. A full stop ends one
 * only once the character after the space is there: "etc. and" goes on.
 */
function sentenceEnd(text: string): number {
  const stops = /[.!?…।]+["'”’)\]\uE000\uE001]*(?=\s+\S)/g;
  for (let m = stops.exec(text); m; m = stops.exec(text)) {
    const end = m.index + m[0].length;
    const next = text.slice(end).trimStart()[0];
    if (/\p{Ll}/u.test(next)) continue;
    if (m[0].startsWith('.') && !m[0].startsWith('..')) {
      const before = text.slice(0, m.index + 1);
      if (SHORT_FORM.test(before)) continue;
      if (/(?:^|\s)\(?\d{1,2}\.$/.test(before) && before.trim().length <= 4) continue;
    }
    if (end > LONGEST) break;
    return end;
  }
  // A sentence that goes on and on is said in parts, so the voice is not kept waiting.
  if (text.length > LONGEST + 40) {
    const head = text.slice(0, LONGEST);
    const cut = Math.max(head.lastIndexOf('; '), head.lastIndexOf(': '), head.lastIndexOf(', '), head.lastIndexOf(' – '), head.lastIndexOf(' — '));
    return cut > 60 ? cut + 1 : Math.max(head.lastIndexOf(' '), 1);
  }
  return -1;
}

const LABEL = '(?:pass(?:word|code|phrase)|passwd|pin(?!\\s*code)|otp|cvv|one[- ]time (?:code|password)|(?:api|secret|private|access|licen[cs]e) key|secret|(?:access |auth )?token|(?:recovery|verification|security) code)';
const SECRET_LABEL = new RegExp(`\\b${LABEL}\\b[^.!?]{0,40}?\\s*(:|=|→|\\bis\\b|\\bwas\\b)\\s*["'“‘(]*(\\S+)`, 'gi');
const SECRET_LABEL_END = new RegExp(`\\b${LABEL}\\b[^.!?]{0,40}?(?::|=)\\s*$`, 'i');

/** Whether a sentence gives a password, a PIN or a key away. */
function tellsSecret(text: string): boolean {
  for (const m of text.matchAll(SECRET_LABEL)) {
    const value = m[2].replace(/[.,;!?"'”’)]+$/, '');
    if (value && (m[1] === ':' || m[1] === '=' || m[1] === '→' || /[\d#@$%^&*!]/.test(value))) return true;
  }
  // A key without a label: "sk-…", or a long run of letters and digits.
  return /\b(?:sk|pk|ghp|gho|xox[abp]|AKIA)[-_ ]?[A-Za-z0-9_-]{12,}/.test(text);
}

const EMOJI = /[\p{Extended_Pictographic}\u{1F1E6}-\u{1F1FF}\u{1F3FB}-\u{1F3FF}\u200D\uFE0F\u20E3]/gu;
const GREEK: Record<string, string> = {
  α: 'alpha', β: 'beta', γ: 'gamma', δ: 'delta', ε: 'epsilon', θ: 'theta', λ: 'lambda', μ: 'mu',
  π: 'pi', σ: 'sigma', τ: 'tau', φ: 'phi', ω: 'omega', Δ: 'delta', Σ: 'sigma', Ω: 'omega',
};

const SHORT_WORDS: [RegExp, string][] = [
  [/\be\.g\.,?/gi, 'for example,'],
  [/\bi\.e\.,?/gi, 'that is,'],
  [/\betc\.(?=,|\s+[a-z])/g, 'and so on'],
  [/\betc\./gi, 'and so on.'],
  [/\bvs\.?(?=\s)/gi, 'versus'],
  [/\bapprox\.(?=\s)/gi, 'approximately'],
  [/\bw\/o\b/gi, 'without'],
  [/\bNo\.\s?(?=\d)/g, 'number '],
  [/\bNos\.\s?(?=\d)/g, 'numbers '],
  [/\bFigs?\.\s?(?=\d)/g, 'figure '],
  [/\bEq\.\s?(?=\d)/g, 'equation '],
  [/\bSec\.\s?(?=\d)/g, 'section '],
  [/\bMr\.(?=\s)/g, 'Mister'],
  [/\bMrs\.(?=\s)/g, 'Missus'],
  [/\bMs\.(?=\s)/g, 'Ms'],
  [/\bDr\.(?=\s)/g, 'Doctor'],
  [/\bProf\.(?=\s)/g, 'Professor'],
  [/\bPvt\.?(?=\s)/g, 'Private'],
  [/\bLtd\b\.?(?=\s)/g, 'Limited'],
  [/\bGovt\b\.?(?=\s)/gi, 'Government'],
  [/\bDept\.(?=\s)/g, 'Department'],
  [/\b(\w+)\/(?=[A-Za-z])/g, '$1 or '],
];

/** One sentence as the voice should read it, or '' when nothing of it can be said. */
function sayable(sentence: string): { text: string; script: boolean } {
  let text = sentence.replace(ANY_MARK, ' ').replace(EMOJI, ' ');
  text = text.replace(/[α-ωΔΣΩ](?![\p{L}])/gu, (c, at: number, all: string) => (/\p{L}/u.test(all[at - 1] ?? '') ? c : ` ${GREEK[c] ?? c} `));
  // Words in another script are left out; a sentence that is mostly such words, whole.
  const words = text.split(/\s+/).filter(word => /\p{L}/u.test(word));
  const other = words.filter(word => /(?!\p{Script=Latin})\p{L}/u.test(word));
  const script = other.length > 0;
  if (other.length * 2 > words.length) return { text: '', script };
  if (script) text = text.split(/\s+/).filter(word => !/(?!\p{Script=Latin})\p{L}/u.test(word)).join(' ');

  text = spokenNumbers(text);
  for (const [short, long] of SHORT_WORDS) text = text.replace(short, long);
  text = text
    .replace(/[A-Za-z]:[\\/](?:[^\s\\/]+[\\/])*([^\s\\/]+)/g, '$1')
    .replace(/\s(?:→|⇒|->|=>)\s/g, ' to ')
    .replace(/≥|>=/g, ' at least ')
    .replace(/≤|<=/g, ' at most ')
    .replace(/≠|!=/g, ' is not ')
    .replace(/≈/g, ' about ')
    .replace(/±/g, ' plus or minus ')
    .replace(/(\d)\s?[×x]\s?(?=\d)/g, '$1 times ')
    .replace(/(\d)\s\+\s(?=\d)/g, '$1 plus ')
    .replace(/(^|\s)~\s?(?=[\d$])/g, '$1about ')
    .replace(/\s=\s/g, ' equals ')
    .replace(/\s>\s/g, ' more than ')
    .replace(/\s<\s/g, ' less than ')
    .replace(/\s&\s/g, ' and ')
    .replace(/\s+[–—-]{1,2}\s+/g, ', ')
    .replace(/—/g, ', ')
    .replace(/(\d)–(?=\d)/g, '$1 to ')
    .replace(/\s\|\s/g, ', ')
    .replace(/[|<>{}~^#\\•→⇒]/g, ' ')
    .replace(/\(\s*\)|\[\s*\]|"\s*"/g, ' ')
    .replace(/\s+/g, ' ')
    .replace(/\s+([.,;:!?…)])/g, '$1')
    .replace(/([,;:])(?:[,;:])+/g, '$1')
    .replace(/,([.!?])/g, '$1')
    .replace(/^[\s,;:.)…-]+/, '')
    .trim();
  if (!/[A-Za-z0-9À-ɏ]/.test(text)) return { text: '', script };
  if (/[:;,–-]$/.test(text)) text = text.replace(/\s*[:;,–-]+$/, '');
  if (!/[.!?…]["'”’)]*$/.test(text)) text += '.';
  return { text, script };
}

/**
 * The sentences to speak of `markdown`. `finished`: nothing more comes. Unfinished, what may
 * still change is left out, and the sentences given stay the first ones of every later call.
 */
export function spokenSentences(markdown: string, finished: boolean): string[] {
  const out: string[] = [];
  const noted = new Set<Note>();
  const note = (kind: Note) => {
    if (noted.has(kind)) return;
    noted.add(kind);
    out.push(NOTES[kind]);
  };
  // A label alone ("Password:"), whose value is in the next block.
  let secretNext = false;
  const say = (sentence: string) => {
    const plain = sentence.replace(ANY_MARK, ' ');
    if (secretNext || tellsSecret(plain)) {
      secretNext = false;
      note('secret');
      return;
    }
    secretNext = SECRET_LABEL_END.test(plain);
    const { text, script } = sayable(sentence);
    if (text) out.push(text);
    if (sentence.includes('\uE000')) note('code');
    if (sentence.includes('\uE001')) note('formula');
    if (script) note('script');
  };
  for (const block of blocksOf(markdown.replace(/\r\n?/g, '\n'), finished)) {
    if (block.kind === 'note') {
      note(block.note);
      continue;
    }
    let { text } = wordsOf(block.raw, block.open);
    text = text.trimStart();
    for (let end = sentenceEnd(text); end > 0; end = sentenceEnd(text)) {
      say(text.slice(0, end));
      text = text.slice(end).trimStart();
    }
    if (!block.open && text.trim()) say(text);
  }
  return out;
}
