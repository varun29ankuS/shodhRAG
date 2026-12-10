/**
 * UI text is short: a label of a few words or one short line (UI audit rule, 2d). A
 * paragraph's detail lives behind an info button (`InfoPopover`) when it matters (privacy,
 * cost, what leaves the computer), or is gone. This fails on any text of
 * `MAX_UI_TEXT` characters or more drawn in JSX outside an info button, so paragraphs
 * cannot creep back. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/copyLength.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { relative } from 'node:path';
import ts from 'typescript';
import { files, srcDir } from './jsxScan.ts';
import { en } from '../src/i18n/en.ts';

/** The length from which UI text is a paragraph. */
const MAX_UI_TEXT = 110;

/** Words, not a class list or a code sample: at least three words separated by spaces. */
const isProse = (value: string) => /\s\w+\s\w+\s/.test(value) && !/^[\w-]+(\s[\w-:[\]/.%]+)+$/.test(value);

/** A string literal's text, or null. */
function literal(node: ts.Node | undefined): string | null {
  return node && (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) ? node.text : null;
}

/**
 * The file's constant texts: `const NAME = '…'`, and the text properties of
 * `const NAME = { key: '…' }`, by `NAME` and `NAME.key`. Text drawn in JSX through one of
 * them is text drawn in JSX.
 */
function constants(sf: ts.SourceFile): Map<string, string> {
  const out = new Map<string, string>();
  const visit = (node: ts.Node) => {
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
      const name = node.name.text;
      const init = ts.isAsExpression(node.initializer) ? node.initializer.expression : node.initializer;
      const text = literal(init);
      if (text !== null) out.set(name, text);
      if (ts.isArrayLiteralExpression(init)) {
        // A list of choices: `NAME[].key` is the longest text any of them gives `key`.
        for (const item of init.elements) {
          if (!ts.isObjectLiteralExpression(item)) continue;
          for (const prop of item.properties) {
            if (ts.isPropertyAssignment(prop) && (ts.isIdentifier(prop.name) || ts.isStringLiteral(prop.name))) {
              const value = literal(prop.initializer);
              const key = `${name}[].${prop.name.text}`;
              if (value !== null && value.length > (out.get(key)?.length ?? -1)) out.set(key, value);
            }
          }
        }
      }
      if (ts.isObjectLiteralExpression(init)) {
        for (const prop of init.properties) {
          if (ts.isPropertyAssignment(prop) && (ts.isIdentifier(prop.name) || ts.isStringLiteral(prop.name))) {
            const value = literal(prop.initializer);
            if (value !== null) out.set(`${name}.${prop.name.text}`, value);
          }
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return out;
}

/**
 * The text a JSX expression draws when it is not written in place: a message read from the
 * catalogue (`tr('key')`), or one of the file's constant texts.
 */
function drawnText(node: ts.Node, consts: Map<string, string>): string | null {
  if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'tr') {
    const key = literal(node.arguments[0]);
    return key !== null && key in en ? (en as Record<string, string>)[key] : null;
  }
  if (ts.isIdentifier(node) && consts.has(node.text)) return consts.get(node.text) ?? null;
  if (ts.isPropertyAccessExpression(node)) {
    if (ts.isIdentifier(node.expression)) {
      const own = consts.get(`${node.expression.text}.${node.name.text}`);
      if (own !== undefined) return own;
    }
    // A choice's text, however it is picked (`MODES.find(…)?.description`, `MODES[i].label`).
    let root: ts.Node = node.expression;
    while (ts.isCallExpression(root) || ts.isPropertyAccessExpression(root) || ts.isElementAccessExpression(root) || ts.isNonNullExpression(root)) root = root.expression;
    if (ts.isIdentifier(root)) return consts.get(`${root.text}[].${node.name.text}`) ?? null;
  }
  return null;
}

/** An SVG shape's geometry attributes: drawn as lines, never read as text. */
const GEOMETRY = new Set(['d', 'points', 'viewBox']);

/** Paragraph-length text drawn in `text`'s JSX outside an info button. */
function paragraphs(file: string, text: string): string[] {
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const consts = constants(sf);
  const out: string[] = [];
  const visit = (node: ts.Node, inJsx: boolean, inInfo: boolean) => {
    if (ts.isJsxAttribute(node) && GEOMETRY.has(node.name.getText(sf))) return;
    const jsx = inJsx || ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node) || ts.isJsxFragment(node);
    const info = inInfo || (ts.isJsxElement(node) && node.openingElement.tagName.getText(sf) === 'InfoPopover');
    let value: string | null = null;
    if (node.kind === ts.SyntaxKind.JsxText) value = node.getText(sf).replace(/\s+/g, ' ').trim();
    else if (jsx && (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node))) value = node.text;
    else if (jsx) value = drawnText(node, consts);
    if (value && !info && value.length >= MAX_UI_TEXT && isProse(value)) {
      out.push(`${file}:${sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1}: ${value.slice(0, 60)}…`);
    }
    ts.forEachChild(node, child => visit(child, jsx, info));
  };
  visit(sf, false, false);
  return out;
}

test('no paragraph of UI text outside an info button', () => {
  const found = files(srcDir, /\.tsx$/).flatMap(file =>
    paragraphs(relative(srcDir, file).replace(/\\/g, '/'), readFileSync(file, 'utf8')),
  );
  assert.deepEqual(found, []);
});

test('the check finds a paragraph in text, a prop or a branch, and lets one behind an info button be', () => {
  const long = 'This sentence is long enough to count as a paragraph of user interface text, which is the thing the check exists to catch.';
  assert.ok(long.length >= MAX_UI_TEXT);
  assert.equal(paragraphs('x.tsx', `<p>${long}</p>`).length, 1);
  assert.equal(paragraphs('x.tsx', `<Row detail="${long}" />`).length, 1);
  assert.equal(paragraphs('x.tsx', `<p>{on ? '${long}' : 'Off'}</p>`).length, 1);
  assert.equal(paragraphs('x.tsx', `<p>Short. <InfoPopover label="About" title="About">${long}</InfoPopover></p>`).length, 0);
  assert.equal(paragraphs('x.tsx', `<p>One short line.</p>`).length, 0);
  // Text read from the catalogue or a constant is drawn text too (the shapes it once missed).
  const key = Object.keys(en).find(k => (en as Record<string, string>)[k].length < 40)!;
  assert.equal(paragraphs('x.tsx', `<p>{tr('${key}')}</p>`).length, 0);
  assert.equal(paragraphs('x.tsx', `const TEXT = { label: 'Run', description: '${long}' };
const X = () => <Row description={TEXT.description} />;`).length, 1);
  assert.equal(paragraphs('x.tsx', `const NOTE = '${long}';
const X = () => <p>{NOTE}</p>;`).length, 1);
  assert.equal(paragraphs('x.tsx', `const MODES = [{ id: 'a', description: 'Short.' }, { id: 'b', description: '${long}' }];
const X = () => <p>{MODES.find(m => m.id === 'a')?.description}</p>;`).length, 1);
  assert.equal(paragraphs('x.tsx', `const NOTE = '${long}';
const X = () => <InfoPopover label="a" title="a">{NOTE}</InfoPopover>;`).length, 0);
  // A path's geometry is not text, however word-like its numbers read; its title still is.
  const geometry = 'M45.751 45.321c-.92.92-1.907 1.73-2.946 2.431a19.941 19.941 0 0 1-2.946-2.431c-.92-.92-1.73-1.907-2.431-2.946a19.936 19.936 0 0 1 2.431-2.947';
  assert.ok(geometry.length >= MAX_UI_TEXT && isProse(geometry));
  assert.equal(paragraphs('x.tsx', `<svg viewBox="0 0 86 85"><path d="${geometry}" /></svg>`).length, 0);
  assert.equal(paragraphs('x.tsx', `<svg><path d="${geometry}" title="${long}" /></svg>`).length, 1);
});
