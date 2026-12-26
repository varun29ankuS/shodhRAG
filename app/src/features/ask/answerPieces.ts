/**
 * The markdown of a running answer in pieces, so only the part still being written is
 * parsed and drawn again. Each piece is a top-level block (a paragraph, a list, a table,
 * a fence) with the blank lines after it, and the pieces joined are the text. Blocks with
 * no blank line between them share a piece: how the second reads can depend on the first.
 * So do indented code and the blocks around it, and a list that ends in code and the next.
 *
 * The blocks come from the parser that draws them, so a piece reads the same alone as in
 * its place. A block closes at the first line of the next one and never opens again, so
 * only the last piece is read again as text is added, and the one before it while that
 * first line is still being written ("1. a", then "2", is a list and a paragraph until the
 * "." arrives).
 *
 * Definitions (`[name]: address`, `[^1]: note`) are used from any block: an answer with
 * one stays whole.
 *
 * Pure module, unit-tested with Node (`app/tests/answerPieces.test.ts`).
 */
import { unified } from 'unified';
import remarkParse from 'remark-parse';
import remarkGfm from 'remark-gfm';
import remarkMath from 'remark-math';

/** The markdown an answer is written in, for the pieces and for drawing them. */
export const ANSWER_MARKDOWN = [remarkGfm, remarkMath];

const parser = unified().use(remarkParse).use(ANSWER_MARKDOWN).freeze();

interface Block {
  text: string;
  /** Holds a definition other blocks may use. */
  defines: boolean;
}

export interface AnswerPieces {
  text: string;
  pieces: readonly string[];
  /** Null while the text has not grown: it is then one piece, not parsed here. */
  blocks: readonly Block[] | null;
}

interface MarkdownNode {
  type: string;
  children?: MarkdownNode[];
}

function defines(node: MarkdownNode): boolean {
  return node.type === 'definition' || node.type === 'footnoteDefinition' || (node.children ?? []).some(defines);
}

/**
 * Whether a list or quote ends in code, math or HTML. One left open there ends with the
 * list, and which empty lines it takes depends on what comes next.
 */
function mayEndOpen(node: MarkdownNode): boolean {
  const last = node.children?.[node.children.length - 1];
  return last !== undefined && (['code', 'math', 'html'].includes(last.type) || mayEndOpen(last));
}

/** A block of code with fences; one only indented is still open at the next line, too. */
const FENCE = /^ {0,3}(?:```|~~~)/;

const BLANK_LINE_INSIDE = /\n[ \t\r]*\n[ \t\r\n]*[^ \t\r\n]/;

/** Whether `text` has something and then an empty line at its end. */
function endsInBlankLine(text: string): boolean {
  const written = text.trimEnd().length;
  return written > 0 && /^[ \t\r]*\n[ \t\r]*\n[ \t\r\n]*$/.test(text.slice(written));
}

/** The top-level blocks of `text`; blocks of `before` that `text` still starts with are kept. */
function blocksOf(text: string, before: readonly Block[]): Block[] {
  // The parser drops a byte order mark at the start of what it reads.
  if (text.includes('\uFEFF')) return [{ text, defines: false }];
  let same = 0;
  const starts: number[] = [];
  for (let at = 0; same < before.length && text.startsWith(before[same].text, at); same++) {
    starts.push(at);
    at += before[same].text.length;
  }
  // The block after a kept one is unchanged too: it is what closed it.
  const settled = before.length > 0 && before[before.length - 1].text.includes('\n') ? 1 : 2;
  const kept = Math.max(0, Math.min(same - 1, before.length - settled));
  const from = kept < starts.length ? starts[kept] : 0;
  const rest = text.slice(from);

  const blocks = before.slice(0, kept);
  // One block that defines nothing: there is nothing to find.
  if (!BLANK_LINE_INSIDE.test(rest) && !rest.includes(']:')) return [...blocks, { text: rest, defines: false }];
  let begin = 0;
  let defining = false;
  let openInside = false;
  for (const node of parser.parse(rest).children) {
    const { offset = 0, column } = node.position?.start ?? { column: 1 };
    // The start of its first line: the indentation is part of the block.
    const at = offset - (column - 1);
    const indented = node.type === 'code' && !FENCE.test(rest.slice(at));
    if (at > begin && !indented && !openInside && endsInBlankLine(rest.slice(begin, at))) {
      blocks.push({ text: rest.slice(begin, at), defines: defining });
      begin = at;
      defining = false;
    }
    defining ||= defines(node);
    openInside = indented || mayEndOpen(node);
  }
  blocks.push({ text: rest.slice(begin), defines: defining });
  return blocks;
}

/**
 * The pieces of `text`, given those it had before. Text that is there from the start
 * (an answer opened again, a printout) is one piece and costs nothing more; it is
 * divided once it grows, and then stays so when the answer ends.
 */
export function answerPieces(text: string, before: AnswerPieces | null): AnswerPieces {
  if (before?.text === text) return before;
  if (!before || (!before.blocks && !text.startsWith(before.text))) return { text, pieces: [text], blocks: null };
  const blocks = blocksOf(text, before.blocks ?? []);
  return { text, pieces: blocks.some(b => b.defines) ? [text] : blocks.map(b => b.text), blocks };
}
