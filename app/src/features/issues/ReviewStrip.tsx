/**
 * The daily review atop Tasks (proactive PR 8b): one line with its count, opened by a click
 * into a row per suggestion, each with one obvious action. The rules (what puts it on screen,
 * when its rows may change) are in `review.ts`; its data and commands in `useReview.ts`.
 *
 * It is a tab stop apart from the list: Up, Down, Home and End move among its rows, Tab goes
 * through the current row's buttons, Esc closes it. The issue keys stay the list's.
 */
import React, { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { ArrowRight, Check, ChevronDown, ChevronUp, Info, ListChecks, Loader2, RotateCcw, TriangleAlert, X } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { agentItemKey } from '../../lib/agentHighlight';
import { applyTip, fixWords, moreWords, outcomeWords, rowAction, rowDismissal, stripView } from './review';
import type { StripKind, StripRow } from './review';
import type { Review } from './useReview';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring';
const PRIMARY = 'shrink-0 inline-flex items-center gap-1.5 h-7 px-2.5 rounded-md text-small font-semibold bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover aria-disabled:opacity-60 aria-disabled:cursor-default transition-colors duration-micro';
const SECONDARY = 'shrink-0 inline-flex items-center gap-1.5 h-7 px-2 rounded-md text-small text-shodh-text-secondary bg-shodh-raised-2 hover:bg-shodh-pressed hover:text-shodh-text aria-disabled:opacity-60 aria-disabled:cursor-default transition-colors duration-micro';
const ICON_BUTTON = 'shrink-0 inline-flex items-center justify-center h-7 w-7 rounded-md text-shodh-text-muted hover:bg-shodh-pressed hover:text-shodh-text aria-disabled:opacity-60 aria-disabled:cursor-default transition-colors duration-micro';

/** The strip, for the launch tour (`features/launch/LaunchProbeHost.tsx`). */
export const REVIEW_STRIP = 'review-strip';

/** A row's button: the issue, its one action, or its ×. */
type RowControl = 'issue' | 'action' | 'dismiss';
const CONTROL = (control: RowControl) => `[data-review-control="${control}"]`;

/** Focuses a row's `control`, else its action, else its issue. */
function focusRow(row: Element | null | undefined, control: RowControl): void {
  const button = row?.querySelector<HTMLElement>(CONTROL(control))
    ?? row?.querySelector<HTMLElement>(CONTROL('action'))
    ?? row?.querySelector<HTMLElement>(CONTROL('issue'));
  button?.focus();
}

/** The focus is somewhere outside `root`: the user moved it there, and it is never taken back. */
function focusElsewhere(root: Element): boolean {
  const active = document.activeElement;
  return active !== null && active !== document.body && !root.contains(active);
}

function KindIcon({ kind }: { kind: StripKind }) {
  if (kind === 'checking') return <Loader2 className="w-4 h-4 shrink-0 text-shodh-info animate-spin motion-reduce:animate-none" aria-hidden="true" />;
  if (kind === 'failed') return <TriangleAlert className="w-4 h-4 shrink-0 text-shodh-warning" aria-hidden="true" />;
  if (kind === 'suggestions') return <ListChecks className="w-4 h-4 shrink-0 text-shodh-accent-text" aria-hidden="true" />;
  return <Check className="w-4 h-4 shrink-0 text-shodh-text-muted" aria-hidden="true" />;
}

interface ReviewStripProps {
  review: Review;
  /** A narrow pane: a row's reason and change go under its title. */
  stacked: boolean;
  /** Opens an issue's page. */
  onOpen: (id: string) => void;
  /** Shows the issues at risk. */
  onAtRisk: () => void;
}

export function ReviewStrip({ review, stacked, onOpen, onAtRisk }: ReviewStripProps) {
  const { state } = review;
  const view = stripView(state, new Date());
  const rowsId = useId();
  const rootRef = useRef<HTMLElement>(null);
  const toggleRef = useRef<HTMLButtonElement>(null);
  // The focus is in the strip; a button that goes away with it hands it to one that stays.
  const inside = useRef(false);

  useLayoutEffect(() => {
    const root = rootRef.current;
    // A removed button sends no blur, so what is noted here may be out of date.
    if (!root || focusElsewhere(root)) {
      inside.current = false;
      return;
    }
    if (!inside.current || root.contains(document.activeElement)) return;
    root.querySelector<HTMLElement>('button')?.focus({ preventScroll: true });
  });

  if (!view) return null;

  const onKeyDown = (e: React.KeyboardEvent<HTMLElement>) => {
    if (!view.expanded || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      review.toggle();
      toggleRef.current?.focus();
      return;
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Home' && e.key !== 'End') return;
    e.preventDefault();
    const rows = Array.from(e.currentTarget.querySelectorAll('[data-review-row]'));
    const target = e.target as HTMLElement;
    const at = rows.findIndex(row => row.contains(target));
    const control = (target.dataset.reviewControl as RowControl | undefined) ?? 'action';
    if (e.key === 'ArrowUp' && at <= 0) {
      toggleRef.current?.focus();
      return;
    }
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? rows.length - 1 : Math.min(rows.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1));
    focusRow(rows[next], control);
  };

  const hide = (e: React.MouseEvent) => {
    // Hidden by key, the strip hands the focus to the list under it.
    if (e.detail === 0) rootRef.current?.parentElement?.querySelector<HTMLElement>('[data-issue-row][tabindex="0"]')?.focus();
    review.hide();
  };

  const more = view.more > 0 && (
    <button type="button" onClick={onAtRisk} title={tr('tasks.review.moreAtRiskTip')} className={cn('shrink-0 h-7 px-1.5 rounded-md inline-flex items-center text-caption text-shodh-accent-text hover:underline', FOCUS_RING)}>
      {moreWords(view.more)}
    </button>
  );

  return (
    <section
      ref={rootRef}
      aria-label={tr('tasks.review.todaysReview')}
      data-testid={REVIEW_STRIP}
      data-review-state={view.kind}
      data-review-expanded={view.expanded}
      data-agent-item={agentItemKey('issues-view', 'review')}
      onKeyDown={onKeyDown}
      onFocus={() => { inside.current = true; }}
      onBlur={() => { inside.current = false; }}
      className="shrink-0 min-w-0 border-b border-shodh-border bg-shodh-surface"
    >
      <div className="h-9 px-3 flex items-center gap-2 min-w-0">
        <KindIcon kind={view.kind} />
        <span
          aria-live="polite"
          title={view.tip ?? view.text}
          className={cn('min-w-0 truncate text-small tabular-nums', view.canHide ? 'text-shodh-text-muted' : 'font-medium text-shodh-text')}
        >
          {view.text}
        </span>
        {view.help && (
          <span title={view.help.tip} data-review-help className="shrink-0 -ms-1 text-caption text-shodh-text-muted whitespace-nowrap">· {view.help.text}</span>
        )}
        <span className="flex-1" />
        {view.canHide && more}
        {view.newReview && (
          <>
            <span className="shrink-0 text-caption text-shodh-text-secondary">{tr('tasks.review.newReview')}</span>
            <button type="button" onClick={review.show} title={tr('tasks.review.showTip')} className={cn(SECONDARY, FOCUS_RING)}>
              {tr('tasks.review.show')}
            </button>
          </>
        )}
        {view.canRetry && (
          <button type="button" onClick={review.retry} title={view.tip ?? undefined} className={cn(SECONDARY, FOCUS_RING)}>
            <RotateCcw className="w-3.5 h-3.5" aria-hidden="true" />
            {tr('tasks.review.tryAgain')}
          </button>
        )}
        {view.canToggle && (
          <button
            ref={toggleRef}
            type="button"
            onClick={review.toggle}
            aria-expanded={view.expanded}
            aria-controls={view.expanded ? rowsId : undefined}
            title={view.expanded ? undefined : tr('tasks.review.openTip')}
            className={cn(SECONDARY, FOCUS_RING)}
          >
            {view.expanded ? tr('tasks.review.hide') : tr('tasks.review.open')}
            {view.expanded ? <ChevronUp className="w-3.5 h-3.5" aria-hidden="true" /> : <ChevronDown className="w-3.5 h-3.5" aria-hidden="true" />}
          </button>
        )}
        {view.canHide && (
          <button type="button" onClick={hide} aria-label={tr('tasks.review.hideTip')} title={tr('tasks.review.hideTip')} className={cn(ICON_BUTTON, FOCUS_RING)}>
            <X className="w-4 h-4" aria-hidden="true" />
          </button>
        )}
      </div>
      {view.expanded && (
        <>
          <ReviewRows id={rowsId} review={review} stacked={stacked} onOpen={onOpen} />
          {(view.more > 0 || view.note) && (
            <div className="px-3 py-1 flex items-center gap-3 min-w-0 border-t border-shodh-border">
              {more}
              {view.note && <span className="min-w-0 truncate text-caption text-shodh-text-muted" title={view.note}>{view.note}</span>}
            </div>
          )}
        </>
      )}
    </section>
  );
}

function ReviewRows({ id, review, stacked, onOpen }: { id: string; review: Review; stacked: boolean; onOpen: (id: string) => void }) {
  const { state: { rows }, hold } = review;
  const listRef = useRef<HTMLUListElement>(null);
  /** The row Tab enters: the last one focused, else the first. */
  const [current, setCurrent] = useState<string | null>(null);
  const tabStop = rows.some(r => r.finding.id === current) ? current : rows[0]?.finding.id ?? null;
  // Rows leave only while neither the pointer nor the keyboard is among them.
  const pointer = useRef(false);
  const keyboard = useRef(false);
  const focusedAt = useRef<number | null>(null);
  const report = () => hold(pointer.current || keyboard.current);

  useEffect(() => () => hold(false), [hold]);

  // A focused row that left hands the focus to the one now in its place.
  useLayoutEffect(() => {
    const list = listRef.current;
    if (!list || focusElsewhere(list)) {
      focusedAt.current = null;
      return;
    }
    const at = focusedAt.current;
    if (at === null || list.contains(document.activeElement)) return;
    focusRow(list.children[Math.min(at, rows.length - 1)], 'action');
  }, [rows]);

  return (
    <ul
      ref={listRef}
      id={id}
      onPointerEnter={() => { pointer.current = true; report(); }}
      onPointerLeave={() => { pointer.current = false; report(); }}
      onFocus={e => {
        focusedAt.current = Array.from(e.currentTarget.children).findIndex(row => row.contains(e.target));
        keyboard.current = e.target.matches(':focus-visible');
        report();
      }}
      onBlur={e => {
        if (e.currentTarget.contains(e.relatedTarget)) return;
        focusedAt.current = null;
        keyboard.current = false;
        report();
      }}
      // Six rows, then it scrolls; never more than two fifths of a short window.
      className={cn('m-0 p-0 list-none overflow-y-auto border-t border-shodh-border divide-y divide-shodh-border', stacked ? 'max-h-[min(20rem,40vh)]' : 'max-h-[min(14rem,40vh)]')}
    >
      {rows.map(row => (
        <ReviewRow
          key={row.finding.id}
          row={row}
          stacked={stacked}
          tabbable={row.finding.id === tabStop}
          review={review}
          onOpen={onOpen}
          onFocusRow={() => setCurrent(row.finding.id)}
        />
      ))}
    </ul>
  );
}

function ReviewRow({ row, stacked, tabbable, review, onOpen, onFocusRow }: {
  row: StripRow;
  stacked: boolean;
  tabbable: boolean;
  review: Review;
  onOpen: (id: string) => void;
  onFocusRow: () => void;
}) {
  const { finding, phase, busy, error } = row;
  const action = rowAction(row);
  const dismissal = rowDismissal(row);
  const outcome = outcomeWords(row);
  const fix = fixWords(finding.fix);
  const issue = finding.key ?? finding.title;
  const tabIndex = tabbable ? 0 : -1;

  const act = (e: React.MouseEvent) => {
    // Apply becomes Undo under the pointer: a double click applies once.
    if (busy || e.detail > 1) return;
    if (action === 'apply') review.apply(finding.id);
    else if (action === 'undo') review.undo(finding.id);
    else if (action === 'answer') onOpen(finding.subjectId);
  };
  const dismiss = (e: React.MouseEvent<HTMLButtonElement>) => {
    if (busy || e.detail > 1) return;
    // The × goes away with the click: the row's action (Undo next) keeps the focus.
    focusRow(e.currentTarget.closest('[data-review-row]'), 'action');
    if (dismissal === 'close') review.close(finding.id);
    else review.dismiss(finding.id);
  };

  const actionLabel = action === 'apply' ? tr('tasks.review.apply') : action === 'answer' ? tr('tasks.review.answer') : tr('tasks.review.undo');
  const actionTip = action === 'apply' ? applyTip(finding.fix) : action === 'answer' ? tr('tasks.review.answerTip') : tr('tasks.review.undoTip');
  const dismissTip = dismissal === 'close' ? tr('tasks.review.close') : tr('tasks.review.dismissTip');

  // The model's words, when it had better ones; the rule's stay on hover.
  const reason = finding.words ?? finding.reason;
  // What the row says: why it is here and what Apply does; then what was done, in the same place.
  const words = error !== null ? (
    <span role="alert" title={error} className="flex-1 min-w-0 truncate text-caption text-shodh-error">{error}</span>
  ) : outcome !== null ? (
    <span role="status" className={cn('flex-1 min-w-0 flex items-center gap-1 text-caption', phase === 'applied' ? 'text-shodh-success' : 'text-shodh-text-muted')}>
      {phase === 'applied' && <Check className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />}
      <span className="min-w-0 truncate" title={outcome}>{outcome}</span>
    </span>
  ) : (
    <>
      {finding.rule === 'model' && (
        <span title={tr('tasks.review.modelTip')} className="shrink-0 px-1.5 rounded-full bg-shodh-raised-2 text-caption text-shodh-text-secondary">{tr('tasks.review.model')}</span>
      )}
      <span className={cn('min-w-0 flex items-center gap-1', !stacked && 'flex-1')}>
        <span title={reason} className="min-w-0 truncate text-caption text-shodh-text-secondary">{reason}</span>
        {finding.words && (
          <span title={finding.reason} role="img" aria-label={finding.reason} className="shrink-0 inline-flex text-shodh-text-muted">
            <Info className="w-3.5 h-3.5" aria-hidden="true" />
          </span>
        )}
      </span>
      {fix && (
        <span className={cn('shrink-0 inline-flex items-center gap-1 text-caption text-shodh-text whitespace-nowrap', !stacked && 'w-40')}>
          <ArrowRight className="w-3.5 h-3.5 shrink-0 text-shodh-text-muted rtl:rotate-180" aria-hidden="true" />
          {fix}
        </span>
      )}
    </>
  );

  return (
    <li
      data-review-row={finding.id}
      data-review-phase={phase}
      data-review-rule={finding.rule}
      onFocus={onFocusRow}
      className={cn('px-3 flex items-center gap-3 min-w-0', stacked ? 'min-h-[3.25rem] py-1' : 'h-9')}
    >
      <div className={cn('flex-1 min-w-0 flex', stacked ? 'flex-col' : 'items-center gap-3')}>
        <button
          type="button"
          tabIndex={tabIndex}
          data-review-control="issue"
          onClick={() => onOpen(finding.subjectId)}
          className={cn('min-w-0 h-6 px-1 -mx-1 rounded-md inline-flex items-center gap-2 text-start hover:underline', stacked ? 'max-w-full self-start' : 'flex-1', FOCUS_RING)}
        >
          {finding.key && <span className="shrink-0 text-caption font-mono text-shodh-text-muted">{finding.key}</span>}
          <span className="min-w-0 truncate text-small text-shodh-text" title={finding.title}>{finding.title}</span>
        </button>
        <div className={cn('min-w-0 flex items-center gap-2', !stacked && 'flex-1')}>{words}</div>
      </div>
      <div className="shrink-0 min-w-28 flex items-center justify-end gap-1">
        {action && (
          <button
            type="button"
            tabIndex={tabIndex}
            data-review-control="action"
            onClick={act}
            aria-disabled={busy || undefined}
            aria-label={tr('tasks.review.rowAction', { action: actionLabel, issue })}
            title={actionTip}
            className={cn(action === 'undo' ? SECONDARY : PRIMARY, FOCUS_RING)}
          >
            {actionLabel}
          </button>
        )}
        {/* Without a ×, its room stays: the action keeps its place when Apply becomes Undo. */}
        {!dismissal && <span className="shrink-0 w-7" aria-hidden="true" />}
        {dismissal && (
          <button
            type="button"
            tabIndex={tabIndex}
            data-review-control="dismiss"
            onClick={dismiss}
            aria-disabled={busy || undefined}
            aria-label={dismissTip}
            title={dismissTip}
            className={cn(ICON_BUTTON, FOCUS_RING)}
          >
            <X className="w-4 h-4" aria-hidden="true" />
          </button>
        )}
      </div>
    </li>
  );
}
