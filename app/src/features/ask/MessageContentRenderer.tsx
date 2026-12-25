import React, { Suspense, useCallback, useMemo, useRef, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import 'katex/dist/katex.min.css';
import { Check, Copy, Globe } from 'lucide-react';
import { useTheme } from '../../contexts/ThemeContext';
import { cn } from '../../lib/utils';
import { stripChartContent } from '../../utils/artifactExtractor';
import { getArtifactKind } from '../../utils/artifactKind';
import { ChartArtifact } from '../../components/ChartArtifact';
import { CodeHighlight } from '../../components/CodeHighlight';
import { ReviewableSnippet } from '../code/ReviewThisButton';
import { HtmlPreviewBlock } from './HtmlPreviewBlock';
import { isHtmlLanguage } from './htmlPreview';
import { WIDE_BLOCK_CLASS } from './wideBlock';
import { TableArtifact } from '../../components/TableArtifact';
import { ArtifactPreviewCard } from '../../components/ArtifactPreviewCard';
import { ANSWER_MARKDOWN, answerPieces } from './answerPieces';
import type { AnswerPieces } from './answerPieces';
import type { SearchHit } from './types';
import { sourceLabel, webHost } from './searchResults';
import { ChartBlock, MermaidBlock } from './visual/VisualBlocks';
import { DiagramBlock, FigureBlock, PlotBlock, SimulationBlock, SvgBlock } from './visual/lazyBlocks';
import { DerivationBlock, SymbolsBlock } from './visual/MathBlocks';
import { SymbolLayer } from './visual/SymbolLayer';
import { AnswerBlocksContext } from './visual/answerContext';
import type { AnswerBlocks } from './visual/answerContext';
import rehypeSymbols from './visual/rehypeSymbols';
import { useKatexWhenNeeded } from './visual/katexRuntime';
import { safeAnnotate } from './visual/symbolTex';
import { KATEX_SYMBOL_OPTIONS, symbolsInMessage } from './visual/symbols';
import { FocusFrame } from '../focus/FocusFrame';
import { tableRows } from '../focus/focusDom';
import rehypeFocusEquations, { FOCUS_EQUATION_TAG } from '../focus/rehypeFocusEquations';
import { chartTarget, equationTarget, imageTarget, tableTarget } from '../focus/targets';
import { diagramFenceSource, escapeCurrency, isMermaidLanguage, normalizeMathDelimiters, protectMath } from './visual/mathText';
import type { ClaimCheck } from '../agent/events';
import { FLAG_CLOSE, FLAG_OPEN, insertFlagMarkers, isCorrected, parseCitationMarkers } from '../agent/grounding';
import { ClaimFlag, CorrectionNote, InvalidCitation } from '../agent/GroundingFlags';
import type { CiteInstead } from '../agent/GroundingFlags';
import { sourceAnchor } from '../print/printModel';
import { markBudget, placeTextMarks, stripTextMarks } from './visual/marks';
import { DeeperChips, MarkText } from './visual/DeeperMarks';

/** Citation placeholders: ASCII markers that survive markdown parsing. */
const CITE_OPEN = 'XCSHODH';
const CITE_CLOSE = 'XESHODH';
const CITE_PATTERN = new RegExp(`${CITE_OPEN}(\\d+)${CITE_CLOSE}`, 'g');
/** "Go deeper" prose marks: placeholders that survive markdown parsing. */
const MARK_OPEN = 'XMSHODH';
const MARK_CLOSE = 'XNSHODH';
const MARK_TEST = new RegExp(`${MARK_OPEN}\\d+${MARK_CLOSE}`);
const MARK_PATTERN = new RegExp(`${MARK_OPEN}(\\d+)${MARK_CLOSE}`, 'g');
/** Citation, claim-flag and mark placeholders, in one pass. */
const TOKEN_PATTERN = new RegExp(`${CITE_OPEN}(\\d+)${CITE_CLOSE}|${FLAG_OPEN}(\\d+)${FLAG_CLOSE}|${MARK_OPEN}(\\d+)${MARK_CLOSE}`, 'g');

/** A text node's words for a mark's context: placeholders removed. */
function stripForContext(text: string): string {
  return text.replace(TOKEN_PATTERN, '').replace(/\s+/g, ' ').trim();
}

/** Replace every citation marker of `text` with placeholders, one per number. */
function citationPlaceholders(text: string): string {
  const markers = parseCitationMarkers(text);
  let out = '';
  let last = 0;
  for (const m of markers) {
    out += text.slice(last, m.start) + m.numbers.map(n => `${CITE_OPEN}${n}${CITE_CLOSE}`).join('');
    last = m.end;
  }
  return out + text.slice(last);
}

/** A line made only of citation markers. */
function isCitationOnly(line: string): boolean {
  const markers = parseCitationMarkers(line);
  if (markers.length === 0) return false;
  let rest = line;
  for (const m of [...markers].reverse()) rest = rest.slice(0, m.start) + rest.slice(m.end);
  return rest.trim().length === 0;
}

/** Fenced languages drawn as visuals, which draw their own frame. */
const VISUAL_LANGUAGES = new Set(['chart', 'svg', 'plot', 'simulation', 'figure', 'derivation', 'symbols', 'diagram']);
/** The visuals that are wide blocks in an answer (the others read with the text). */
const WIDE_VISUAL_LANGUAGES = new Set(['chart', 'svg', 'plot', 'simulation', 'figure', 'diagram']);

/** Target of a rendered table (header row first). */
function tableFromElement(el: HTMLElement) {
  const table = el.querySelector('table');
  return table ? tableTarget(tableRows(table)) : null;
}

/** Target of a rendered image. */
function imageFromElement(el: HTMLElement) {
  const img = el.querySelector('img');
  return img ? imageTarget(img.getAttribute('src'), img.getAttribute('alt')) : null;
}

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

function CodeCopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch (error) {
      console.error('Failed to copy code:', error);
    }
  };
  return (
    <button
      type="button"
      onClick={handleCopy}
      data-answer-ui=""
      aria-label={copied ? 'Code copied' : 'Copy code'}
      className={cn(
        'inline-flex items-center gap-1 h-6 px-1.5 rounded-md text-caption text-shodh-text-muted hover:bg-shodh-raised-2 hover:text-shodh-text transition-colors duration-micro',
        FOCUS_RING,
      )}
    >
      {copied ? <Check className="w-3 h-3 text-shodh-success" aria-hidden="true" /> : <Copy className="w-3 h-3" aria-hidden="true" />}
      <span>{copied ? 'Copied' : 'Copy'}</span>
    </button>
  );
}

/** The last value whose `key` was the same: equal content keeps one identity between drawings. */
function useSame<T>(value: T, key: (value: T) => string): T {
  const kept = useRef<{ value: T; key: string } | null>(null);
  if (!kept.current || kept.current.value !== value) {
    const next = key(value);
    if (!kept.current || kept.current.key !== next) kept.current = { value, key: next };
  }
  return kept.current.value;
}

interface MarkdownPieceProps {
  text: string;
  components: Record<string, React.FC<any>>;
  rehypePlugins: readonly unknown[];
  /**
   * What `components` read through refs as they draw: how citations and flags show, and
   * this piece's "go deeper" marks. Compared only, so a change draws the piece again.
   */
  inline: unknown;
  marks: string;
}

/** One piece of an answer (`answerPieces`): drawn again only when something in it changes. */
const MarkdownPiece = React.memo(function MarkdownPiece({ text, components, rehypePlugins }: MarkdownPieceProps) {
  return (
    <ReactMarkdown remarkPlugins={ANSWER_MARKDOWN} rehypePlugins={rehypePlugins as never} components={components}>
      {text}
    </ReactMarkdown>
  );
});

export interface MessageContentRendererProps {
  content: string;
  /** Search hits for this answer; `[N]` maps to `hits` entry with number N. */
  hits: readonly SearchHit[];
  artifacts?: any[];
  /** Citation number whose source is currently open in the preview. */
  activeCitation?: number | null;
  onOpenCitation: (hit: SearchHit, trigger: HTMLElement) => void;
  onOpenArtifact?: (artifactId: string) => void;
  /** Smaller type for dense surfaces such as the conversation dock. */
  compact?: boolean;
  /**
   * Turn `[N]` into citation pills (answers). Off for text the reader
   * wrote, where `[1]` stays literal.
   */
  citations?: boolean;
  /**
   * Grounding verdicts on this text's claims; flagged ones get an inline
   * flag after the claim (found by its anchor text).
   */
  claims?: readonly ClaimCheck[];
  /**
   * Rewrites a miscited claim's citation to the passage that supports it
   * ("Cite N instead" next to its flag). Absent where the answer cannot be
   * changed (a running answer, an earlier draft, a read-only view).
   */
  onCiteInstead?: CiteInstead;
  /**
   * Show a citation number with no matching source as flagged even when the
   * answer has no sources at all (agent answers). Otherwise such numbers are
   * dropped when there are no sources.
   */
  flagUnknownCitations?: boolean;
  /**
   * Printing (the PDF print view): citations become plain `[n]` links to the
   * printed Sources list, and numbers without a source stay plain text.
   */
  print?: boolean;
  /**
   * The answer's own blocks (code, tables, charts and diagrams, a previewed page) break
   * out of the text column, up to the wide width (`wideBlock.ts`). Only for an answer in
   * the conversation; a question, a notice or a side thread keeps them in its own box.
   */
  wide?: boolean;
}

/**
 * Renders an assistant answer: markdown prose with inline citation pills,
 * followed by inline charts, tables and other artifact cards.
 *
 * Pipeline:
 * 1. Answers that arrived with backend artifacts: strip their fences (the
 *    artifacts render separately). Otherwise ```mermaid and ```chart fences
 *    render inline as diagrams and charts.
 * 2. Protect code blocks and math from citation rewriting.
 * 3. Collapse citation-only lines into the previous line.
 * 4. Replace `[N]` / `【N†…】` with placeholders that survive markdown parsing.
 * 5. Render markdown, piece by piece while the answer grows (`answerPieces`); text nodes
 *    swap placeholders for citation pills.
 */
export function MessageContentRenderer(props: MessageContentRendererProps) {
  // Content shown for the first time with math waits (hidden, in its final
  // place) for KaTeX's first load instead of showing the LaTeX source.
  return (
    <Suspense
      fallback={(
        <div aria-busy="true" style={{ visibility: 'hidden' }}>
          <MessageContent {...props} mathEnabled={false} />
        </div>
      )}
    >
      <MessageContent {...props} mathEnabled />
    </Suspense>
  );
}

function MessageContent({
  content,
  hits: givenHits,
  artifacts,
  activeCitation = null,
  onOpenCitation: openGivenCitation,
  onOpenArtifact,
  compact = false,
  citations = true,
  claims: givenClaims,
  onCiteInstead,
  flagUnknownCitations = false,
  print = false,
  wide = false,
  mathEnabled,
}: MessageContentRendererProps & { mathEnabled: boolean }) {
  const { theme } = useTheme();
  const isDark = theme === 'dark';

  const hasArtifacts = (artifacts?.length ?? 0) > 0;
  const proseRef = useRef<HTMLDivElement>(null);

  // Finished pieces of a running answer are drawn again when any of these changes, and
  // some hosts pass new ones with the same content for every piece of text.
  const hits = useSame(givenHits, JSON.stringify);
  const claims = useSame(givenClaims, JSON.stringify);
  const openCitationRef = useRef(openGivenCitation);
  openCitationRef.current = openGivenCitation;
  const onOpenCitation = useCallback((hit: SearchHit, trigger: HTMLElement) => openCitationRef.current(hit, trigger), []);

  // Symbol meanings of the whole answer (from its ```symbols blocks), shown on its math.
  const symbols = useSame(useMemo(() => symbolsInMessage(content), [content]), JSON.stringify);
  const symbolsRef = useRef(symbols);
  symbolsRef.current = symbols;
  const hitsByNumber = useMemo(() => {
    const map = new Map<number, SearchHit>();
    for (const hit of hits) map.set(hit.number, hit);
    return map;
  }, [hits]);

  // Which "go deeper" marks render: the first four of the answer, in order.
  const budget = useSame(useMemo(() => markBudget(content), [content]), b => JSON.stringify([b.text, ...b.blocks]));

  const prepared = useMemo(() => {
    // Flags first: their anchors are exact text of the message as written.
    let text = citations && claims && claims.length > 0 ? insertFlagMarkers(content, claims).text : content;

    if (hasArtifacts) {
      text = text.replace(/```(?:chart|table|mermaid|flowchart|sequence|classDiagram|erDiagram|stateDiagram|gantt|gitGraph|journey|form|action)\s*\n[\s\S]*?```/g, '');
      text = stripChartContent(text);
    }

    const codeBlocks: string[] = [];
    text = text.replace(/```[\s\S]*?```/g, match => {
      codeBlocks.push(match);
      return `\x01CODE${codeBlocks.length - 1}\x01`;
    });

    // Prose marks are placed before math and currency handling, so a mark's
    // shown text and question are still the author's words. The placeholders
    // are plain ASCII and pass through the steps below. Over-budget marks (and
    // every mark in text the reader wrote or in a printout) become their shown
    // text here. Fenced code was protected above; placeTextMarks skips inline code.
    const placed = placeTextMarks(text, citations && !print ? budget.text : 0, i => `${MARK_OPEN}${i}${MARK_CLOSE}`);
    text = placed.text;
    const textMarks = placed.marks;

    text = escapeCurrency(normalizeMathDelimiters(text));
    const math = protectMath(text);
    text = math.text;

    if (citations) {
      const lines = text.split('\n');
      const merged: string[] = [];
      for (const line of lines) {
        const trimmed = line.trim();
        if (isCitationOnly(trimmed) && merged.length > 0) {
          merged[merged.length - 1] = `${merged[merged.length - 1].trimEnd()} ${trimmed}`;
        } else {
          merged.push(line);
        }
      }
      text = citationPlaceholders(merged.join('\n'));
    }

    text = math.restore(text);
    text = text.replace(/\x01CODE(\d+)\x01/g, (_, idx: string) => codeBlocks[Number(idx)] ?? '');
    return { text: text.replace(/\n{3,}/g, '\n\n'), textMarks };
  }, [content, hasArtifacts, citations, claims, budget, print]);
  const preprocessed = prepared.text;
  const textMarksRef = useRef(prepared.textMarks);
  textMarksRef.current = prepared.textMarks;
  const answerRef = useRef<AnswerPieces | null>(null);
  answerRef.current = answerPieces(preprocessed, answerRef.current);
  const marksIn = (piece: string) =>
    prepared.textMarks.length === 0 ? '' : JSON.stringify(Array.from(piece.matchAll(MARK_PATTERN), m => prepared.textMarks[Number(m[1])]));

  // KaTeX loads with the first math of the session (`$` is what remark-math
  // reads as math; currency is escaped above). Until then math renders as code.
  const katex = useKatexWhenNeeded(mathEnabled && preprocessed.includes('$'));
  const rehypePlugins = useMemo(
    () => katex
      ? [
          [rehypeSymbols, { annotate: (tex: string, display: boolean) => safeAnnotate(tex, symbols, display) }],
          [katex.rehypeKatex, KATEX_SYMBOL_OPTIONS],
          rehypeFocusEquations,
        ]
      : [],
    [symbols, katex],
  );

  const renderWithCitations = useCallback((text: string): React.ReactNode => {
    if (hitsByNumber.size === 0 && !flagUnknownCitations && !(claims && claims.length > 0) && !MARK_TEST.test(text)) {
      return text.replace(CITE_PATTERN, '');
    }
    const parts: React.ReactNode[] = [];
    let lastIndex = 0;
    for (const match of text.matchAll(TOKEN_PATTERN)) {
      const index = match.index ?? 0;
      if (index > lastIndex) parts.push(text.slice(lastIndex, index));
      lastIndex = index + match[0].length;
      if (match[3] !== undefined) {
        const mark = textMarksRef.current[Number(match[3])];
        if (mark) parts.push(<MarkText key={`mark-${index}`} shown={mark.shown} question={mark.question} context={stripForContext(text)} />);
        continue;
      }
      if (match[2] !== undefined) {
        const check = claims?.[Number(match[2])];
        if (check && isCorrected(check)) {
          parts.push(<CorrectionNote key={`corrected-${index}`} check={check} />);
        } else if (check) {
          const closest = check.closest !== null ? hitsByNumber.get(check.closest) ?? null : null;
          parts.push(
            <ClaimFlag key={`flag-${index}`} check={check} closest={closest} onOpenCitation={onOpenCitation} onCiteInstead={print ? undefined : onCiteInstead} />,
          );
        }
        continue;
      }
      const number = Number(match[1]);
      const hit = hitsByNumber.get(number);
      if (print) {
        parts.push(
          hit ? (
            <a key={`cite-${index}-${number}`} href={`#${sourceAnchor(number)}`} className="print-cite" data-answer-ui="">{`[${number}]`}</a>
          ) : (
            `[${number}]`
          ),
        );
        continue;
      }
      if (hit) {
        const isActive = activeCitation === number;
        // Web sources are untrusted and outside the user's documents: they
        // get an outlined badge and say so to screen readers.
        const isWeb = hit.url !== null;
        parts.push(
          <button
            key={`cite-${index}-${number}`}
            type="button"
            data-answer-ui=""
            data-cite={number}
            onClick={e => onOpenCitation(hit, e.currentTarget)}
            aria-label={`${isWeb ? 'Web source' : 'Source'} ${number}, ${sourceLabel(hit)}`}
            aria-pressed={isActive}
            title={isWeb && hit.url ? `${sourceLabel(hit)} — ${webHost(hit.url)} (opens in your browser)` : sourceLabel(hit)}
            className={cn(
              // Every badge has a 1px border (transparent where none shows), so a web
              // source's outline never resizes the badge as it is opened.
              'target-24 inline-flex items-center justify-center min-w-6 h-[18px] px-1 ms-0.5 rounded-[5px] border align-[3px] text-caption font-bold leading-none tabular-nums transition-colors duration-micro',
              isActive
                ? 'border-shodh-accent bg-shodh-accent text-shodh-on-accent'
                : isWeb
                  ? 'border-dashed border-shodh-info text-shodh-info hover:bg-shodh-raised-2'
                  : 'border-transparent bg-shodh-pressed text-shodh-text-secondary hover:bg-shodh-border-strong hover:text-shodh-text',
              FOCUS_RING,
            )}
          >
            {isWeb && <Globe className="w-2.5 h-2.5 me-0.5" aria-hidden="true" />}
            {number}
          </button>,
        );
      } else if (hitsByNumber.size > 0 || flagUnknownCitations) {
        // Never a working pill: the number matches no source of this answer.
        parts.push(<InvalidCitation key={`invalid-${index}-${number}`} number={number} />);
      }
    }
    if (lastIndex < text.length) parts.push(text.slice(lastIndex));
    return parts.length > 0 ? <>{parts}</> : text;
  }, [hitsByNumber, activeCitation, onOpenCitation, onCiteInstead, claims, flagUnknownCitations, print]);

  const processChildren = useCallback((children: React.ReactNode): React.ReactNode =>
    React.Children.map(children, child => {
      if (typeof child === 'string') return renderWithCitations(child);
      if (React.isValidElement<{ children?: React.ReactNode }>(child) && child.props.children) {
        return React.cloneElement(child, undefined, processChildren(child.props.children));
      }
      return child;
    }), [renderWithCitations]);

  // Fenced blocks get their own memo keyed on the theme only: a new `code`
  // component would remount every visual below it (plot sliders, running
  // simulations) whenever citations or hits change.
  const codeComponents = useMemo<Record<string, React.FC<any>>>(() => ({
    pre: ({ children }) => {
      // Diagrams and charts draw their own frame.
      const child = React.Children.toArray(children)[0];
      const lang = React.isValidElement<{ className?: string }>(child)
        ? /language-([\w-]+)/.exec(child.props.className || '')?.[1] ?? ''
        : '';
      // Charts and diagrams break out of the text column (index.css, .ask-wide); math,
      // derivations and symbol tables read with the text.
      if (WIDE_VISUAL_LANGUAGES.has(lang) || isMermaidLanguage(lang)) return wide ? <div className={WIDE_BLOCK_CLASS}>{children}</div> : <>{children}</>;
      if (VISUAL_LANGUAGES.has(lang) || lang === 'math') return <>{children}</>;
      // Code, and a previewed page, are wide blocks too.
      return <div className={cn('my-4 rounded-xl overflow-hidden border border-shodh-border bg-shodh-surface', wide && WIDE_BLOCK_CLASS)}>{children}</div>;
    },
    code: ({ children, className }) => {
      const match = /language-([\w-]+)/.exec(className || '');
      if (match) {
        const codeString = String(children).replace(/\n$/, '');
        if (isMermaidLanguage(match[1])) return <MermaidBlock source={diagramFenceSource(match[1], codeString)} dark={isDark} />;
        if (match[1] === 'chart') return <><ChartBlock source={codeString} theme={theme} /><DeeperChips lang="chart" source={codeString} /></>;
        if (match[1] === 'svg') return <SvgBlock source={codeString} />;
        if (match[1] === 'plot') return <><PlotBlock source={codeString} /><DeeperChips lang="plot" source={codeString} /></>;
        if (match[1] === 'simulation') return <><SimulationBlock source={codeString} /><DeeperChips lang="simulation" source={codeString} /></>;
        if (match[1] === 'figure') return <FigureBlock source={codeString} />;
        if (match[1] === 'derivation') return <><DerivationBlock source={codeString} /><DeeperChips lang="derivation" source={codeString} /></>;
        if (match[1] === 'symbols') return <><SymbolsBlock source={codeString} /><DeeperChips lang="symbols" source={codeString} /></>;
        if (match[1] === 'diagram') return <DiagramBlock source={codeString} />;
        const block = (reviewButton: React.ReactNode, codeRef?: React.Ref<HTMLDivElement>) => (
          <>
            <div className="flex items-center justify-between ps-3 pe-1.5 h-8 border-b border-shodh-border-subtle bg-shodh-raised">
              <span className="font-mono text-caption uppercase tracking-wider text-shodh-text-muted" data-answer-ui="">{match[1]}</span>
              <span className="inline-flex items-center gap-1" data-answer-ui="">
                {reviewButton}
                <CodeCopyButton text={codeString} />
              </span>
            </div>
            <div ref={codeRef}>
            <CodeHighlight
              code={codeString}
              language={match[1]}
              dark={isDark}
              preTag="div"
              customStyle={{ margin: 0, padding: '14px 16px', fontSize: '13px', lineHeight: 1.6, borderRadius: 0, background: 'transparent' }}
            />
            </div>
          </>
        );
        // Printed answers have no code pane to review in.
        if (print) return <div>{block(null)}</div>;
        // A page drawn inline, with its source one click away (Raw).
        if (isHtmlLanguage(match[1])) {
          return (
            <ReviewableSnippet code={codeString} language={match[1]}>
              {(reviewButton, codeRef) => (
                <HtmlPreviewBlock
                  code={codeString}
                  language={match[1]}
                  actions={<>{reviewButton}<CodeCopyButton text={codeString} /></>}
                  codeRef={codeRef}
                  raw={(
                    <CodeHighlight
                      code={codeString}
                      language={match[1]}
                      dark={isDark}
                      preTag="div"
                      customStyle={{ margin: 0, padding: '14px 16px', fontSize: '13px', lineHeight: 1.6, borderRadius: 0, background: 'transparent' }}
                    />
                  )}
                />
              )}
            </ReviewableSnippet>
          );
        }
        return <ReviewableSnippet code={codeString} language={match[1]}>{block}</ReviewableSnippet>;
      }
      return (
        <code className="px-1.5 py-0.5 rounded-md bg-shodh-raised-2 font-mono text-[0.875em] text-shodh-text">{children}</code>
      );
    },
  }), [isDark, theme, print, wide]);

  // The renderers below must keep their identity: a new renderer is a new
  // component type to ReactMarkdown, which would remount every block of the
  // answer (charts, diagrams, frames) on each citation hover or new citation
  // list. They read the latest citation rendering through this ref instead.
  const processChildrenRef = useRef(processChildren);
  processChildrenRef.current = processChildren;
  const processLatest = useCallback(
    (children: React.ReactNode): React.ReactNode => processChildrenRef.current(children),
    [],
  );

  const markdownComponents = useMemo<Record<string, React.FC<any>>>(() => {
    const processChildren = processLatest;
    return {
      h1: ({ children }) => <h2 className="text-title font-semibold leading-snug text-shodh-text mt-6 mb-2 first:mt-0">{processChildren(children)}</h2>,
      h2: ({ children }) => <h3 className="text-subhead font-semibold leading-snug text-shodh-text mt-5 mb-1.5 first:mt-0">{processChildren(children)}</h3>,
      h3: ({ children }) => <h4 className="text-reading font-semibold text-shodh-text mt-4 mb-1 first:mt-0">{processChildren(children)}</h4>,
      h4: ({ children }) => <h5 className="text-body-lg font-semibold text-shodh-text-secondary mt-3 mb-1 first:mt-0">{processChildren(children)}</h5>,
      h5: ({ children }) => <h6 className="text-body font-semibold text-shodh-text-secondary mt-3 mb-1 first:mt-0">{processChildren(children)}</h6>,
      h6: ({ children }) => <h6 className="text-body font-semibold text-shodh-text-muted mt-3 mb-1 first:mt-0">{processChildren(children)}</h6>,
      p: ({ children }) => <p className="my-3 first:mt-0 last:mb-0">{processChildren(children)}</p>,
      ul: ({ children }) => <ul className="my-3 ps-6 list-disc space-y-1 marker:text-shodh-text-faint">{children}</ul>,
      ol: ({ children }) => <ol className="my-3 ps-6 list-decimal space-y-1 marker:text-shodh-text-faint">{children}</ol>,
      li: ({ children }) => <li className="ps-1">{processChildren(children)}</li>,
      strong: ({ children }) => <strong className="font-semibold text-shodh-text">{processChildren(children)}</strong>,
      em: ({ children }) => <em className="italic">{processChildren(children)}</em>,
      a: ({ href, children }) => (
        <a
          href={href}
          target="_blank"
          rel="noopener noreferrer"
          className={cn('text-shodh-accent-text underline underline-offset-2 decoration-shodh-accent-text/40 hover:decoration-shodh-accent-text rounded-sm', FOCUS_RING)}
        >
          {children}
        </a>
      ),
      ...codeComponents,
      blockquote: ({ children }) => (
        <blockquote className="my-4 ps-4 border-s-2 border-shodh-border-strong text-shodh-text-tertiary">{children}</blockquote>
      ),
      table: ({ children }) => (
        <FocusFrame noun="table" getTarget={tableFromElement} doubleClick={false} placement="above" className={cn('my-4', wide && WIDE_BLOCK_CLASS)}>
          <div className="overflow-x-auto rounded-xl border border-shodh-border">
            <table className="w-full text-body border-collapse">{children}</table>
          </div>
        </FocusFrame>
      ),
      img: ({ src, alt }) => (
        <FocusFrame noun="image" getTarget={imageFromElement} inline className="my-1 max-w-full align-top">
          <img src={src} alt={alt ?? ''} loading="lazy" className="block max-w-full h-auto rounded-lg border border-shodh-border" />
        </FocusFrame>
      ),
      [FOCUS_EQUATION_TAG]: ({ node, children }) => {
        const tex = typeof node?.properties?.dataTex === 'string' ? node.properties.dataTex : '';
        if (!tex) return <>{children}</>;
        return (
          <FocusFrame noun="equation" getTarget={() => equationTarget(tex, symbolsRef.current)}>
            {children}
          </FocusFrame>
        );
      },
      thead: ({ children }) => <thead className="bg-shodh-raised">{children}</thead>,
      th: ({ children }) => (
        <th className="px-3 py-2 text-start font-semibold text-shodh-text border-b border-shodh-border">{processChildren(children)}</th>
      ),
      td: ({ children }) => (
        <td className="px-3 py-2 align-top text-shodh-text-secondary border-b border-shodh-border-subtle">{processChildren(children)}</td>
      ),
      tr: ({ children }) => <tr>{children}</tr>,
      hr: () => <hr className="my-6 border-shodh-border" />,
    };
  }, [codeComponents, processLatest, wide]);

  const citationNumbers = useMemo<ReadonlySet<number> | null>(
    () => (citations ? new Set(hitsByNumber.keys()) : null),
    [citations, hitsByNumber],
  );
  const openCitationNumber = useCallback((n: number, trigger: HTMLElement) => {
    const hit = hitsByNumber.get(n);
    if (hit) onOpenCitation(hit, trigger);
  }, [hitsByNumber, onOpenCitation]);

  const answerBlocks = useMemo<AnswerBlocks>(
    () => ({
      symbols,
      renderInline: text => renderWithCitations(citations ? citationPlaceholders(stripTextMarks(text)) : stripTextMarks(text)),
      // Text the reader wrote and summary cards turn citations off; printouts are not interactive.
      modelAnswer: citations && !print,
      citations: citationNumbers,
      openCitation: citations && !print ? openCitationNumber : null,
      markAllowance: citations && !print ? (source: string) => budget.blocks.get(source.trim()) ?? 0 : () => 0,
    }),
    [symbols, renderWithCitations, citations, print, citationNumbers, openCitationNumber, budget],
  );

  const { charts, tables, others } = useMemo(() => {
    const list = artifacts ?? [];
    return {
      charts: list.filter(a => getArtifactKind(a.artifact_type) === 'chart'),
      tables: list.filter(a => getArtifactKind(a.artifact_type) === 'table'),
      others: list.filter(a => {
        const kind = getArtifactKind(a.artifact_type);
        return kind !== 'chart' && kind !== 'table';
      }),
    };
  }, [artifacts]);

  return (
    <div className="flex flex-col gap-4">
      {preprocessed.trim().length > 0 && (
        <div ref={proseRef} className={cn('relative text-shodh-text-secondary break-words', compact ? 'text-body leading-[1.6]' : 'text-reading leading-[1.75]')}>
          <AnswerBlocksContext.Provider value={answerBlocks}>
            {answerRef.current.pieces.map((piece, i) => (
              // The line break is what the whole answer has between two blocks.
              <React.Fragment key={i}>
                {i > 0 && '\n'}
                <MarkdownPiece text={piece} components={markdownComponents} rehypePlugins={rehypePlugins} inline={renderWithCitations} marks={marksIn(piece)} />
              </React.Fragment>
            ))}
          </AnswerBlocksContext.Provider>
          <SymbolLayer containerRef={proseRef} symbols={symbols} watch={preprocessed} />
        </div>
      )}

      {charts.map(artifact => (
        <FocusFrame key={artifact.id} noun="chart" getTarget={() => chartTarget(String(artifact.content ?? ''), artifact.title)} className={cn(wide && WIDE_BLOCK_CLASS)}>
          <div className="rounded-2xl overflow-hidden border border-shodh-border">
            <ChartArtifact artifact={artifact} theme={theme} />
          </div>
        </FocusFrame>
      ))}

      {tables.map(artifact => (
        <FocusFrame key={artifact.id} noun="table" getTarget={tableFromElement} doubleClick={false} placement="above" className={cn(wide && WIDE_BLOCK_CLASS)}>
          <div className="rounded-2xl overflow-hidden border border-shodh-border">
            <TableArtifact artifact={artifact} theme={theme} />
          </div>
        </FocusFrame>
      ))}

      {others.length > 0 && onOpenArtifact && (
        <div className="flex flex-col gap-2">
          {others.map(artifact => (
            <ArtifactPreviewCard key={artifact.id} artifact={artifact} onClick={() => onOpenArtifact(artifact.id)} />
          ))}
        </div>
      )}
    </div>
  );
}

export default MessageContentRenderer;
