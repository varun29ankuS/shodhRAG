import React, { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { AlertCircle, ListChecks, X } from 'lucide-react';
import { tr } from '../../i18n/tr';
import { announce } from '../../lib/announcer';
import { cn } from '../../lib/utils';
import { previewChanges, previewRows } from './ApprovalPrompt';
import { APPROVAL_SETTLE_MS } from './approvalGuard';
import { groupWords } from './approvalList';
import type { TranscriptStep } from './reducer';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

/** The height of the answers, which stay in view under the list. */
const ANSWERS_PX = 46;

/** An item in full: the same details its own prompt shows, but for the title its label has. */
function Item({ step, onRemove }: { step: TranscriptStep; onRemove: () => void }) {
  const label = step.approval?.label ?? step.label;
  const rows = previewRows(step.approval?.preview).filter(([key, value]) => !((key === 'Title' || key === 'Name') && label.includes(value)));
  const changes = previewChanges(step.approval?.preview);
  return (
    <li className="ask-rise flex items-start gap-2 rounded-lg bg-shodh-raised ps-3 pe-1 py-1.5">
      <div className="min-w-0 flex-1 py-0.5">
        <p className="m-0 text-small font-medium text-shodh-text break-words">{label}</p>
        {(rows.length > 0 || changes.length > 0) && (
          <dl className="m-0 mt-0.5 flex flex-wrap gap-x-3 gap-y-0.5 text-caption">
            {rows.map(([key, value]) => (
              <div key={key} className="min-w-0 max-w-full">
                <dt className="inline text-shodh-text-muted">{key}</dt>{' '}
                <dd className="inline m-0 text-shodh-text break-words whitespace-pre-wrap">{value}</dd>
              </div>
            ))}
            {changes.map(change => (
              <div key={`change:${change.field}`} className="min-w-0 max-w-full">
                <dt className="inline text-shodh-text-muted">{change.field}</dt>{' '}
                <dd className="inline m-0 break-words">
                  <span className="sr-only">{`changes from ${change.before} to ${change.after}`}</span>
                  <span aria-hidden="true">
                    <span className="text-shodh-text-muted line-through decoration-shodh-text-faint">{change.before}</span>
                    <span className="text-shodh-text-faint">{' → '}</span>
                    <span className="text-shodh-text font-medium">{change.after}</span>
                  </span>
                </dd>
              </div>
            ))}
          </dl>
        )}
      </div>
      <button
        type="button"
        // The second click of a double click would remove the one that moved up.
        onClick={event => {
          if (event.detail <= 1) onRemove();
        }}
        aria-label={tr('ask.approvals.removeThis', { what: label })}
        title={tr('ask.approvals.remove')}
        className={cn('shrink-0 w-7 h-7 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-pressed hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}
      >
        <X className="w-3.5 h-3.5" aria-hidden="true" />
      </button>
    </li>
  );
}

interface ApprovalGroupProps {
  /** What waits, at least one. */
  items: readonly TranscriptStep[];
  /** One item taken from the list: it is declined, the others wait on. */
  onRemove: (stepId: string) => void;
  /** The answer to the items `ids`, those that were on screen when the button was pressed. */
  onDecide: (ids: string[], approved: boolean) => void;
  compact?: boolean;
}

/**
 * The approvals of one answer that may be given with one click, each in full. The yes is there
 * once the end of the list was on screen. It never takes the focus: it is always pressed on
 * purpose, by pointer or by key.
 */
export function ApprovalGroup({ items, onRemove, onDecide, compact = false }: ApprovalGroupProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  const endRef = useRef<HTMLDivElement>(null);
  const yesRef = useRef<HTMLButtonElement>(null);
  /** The items whose end was on screen; null before it was looked. */
  const [seen, setSeen] = useState<ReadonlySet<string> | null>(null);
  /** The button as it went down, and for how long it had been that: what joins before it comes up is not meant. */
  const pressed = useRef<{ ids: string[]; read: boolean; since: number } | null>(null);
  const ids = items.map(item => item.id);
  const shown = ids.join(' ');
  const read = seen !== null && ids.every(id => seen.has(id));
  const more = seen !== null && !read;
  const { heading, yes } = groupWords(items);

  useLayoutEffect(() => {
    // The dock may still be scrolled to the end of the prompt before.
    const dock = cardRef.current?.parentElement;
    if (dock) dock.scrollTop = 0;
  }, []);
  useEffect(() => announce(heading), [heading]);

  // Looked at again for each new list: a new item is under the ones already read.
  useEffect(() => {
    const [card, end] = [cardRef.current, endRef.current];
    if (!card || !end) return undefined;
    const watch = new IntersectionObserver(
      ([entry]) => setSeen(had => (entry.isIntersecting ? new Set([...(had ?? []), ...shown.split(' ')]) : had ?? new Set())),
      { root: card.parentElement, rootMargin: `0px 0px -${ANSWERS_PX}px 0px` },
    );
    watch.observe(end);
    return () => watch.disconnect();
  }, [shown]);

  // The list or its button changed under the pointer: a yes counts again after the same wait
  // as at first (`approvalGuard.ts`), and looks it.
  const readAt = useRef(-Infinity);
  useLayoutEffect(() => {
    if (read) readAt.current = performance.now();
    const button = yesRef.current;
    if (!button) return;
    button.classList.remove('approval-settle');
    void button.offsetWidth;
    button.classList.add('approval-settle');
  }, [shown, read]);

  const press = () => {
    pressed.current = { ids, read, since: performance.now() - readAt.current };
  };
  const meant = () => {
    const was = pressed.current ?? { ids, read, since: performance.now() - readAt.current };
    pressed.current = null;
    return was;
  };
  const approve = () => {
    const was = meant();
    if (was.read) {
      if (was.since >= APPROVAL_SETTLE_MS) onDecide(was.ids, true);
      return;
    }
    const dock = cardRef.current?.parentElement;
    dock?.scrollBy({ top: Math.max(40, dock.clientHeight - ANSWERS_PX - 32) });
  };
  const holds = {
    onPointerDown: press,
    onKeyDown: (event: React.KeyboardEvent) => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      // A key held down answers nothing more.
      if (event.repeat) event.preventDefault();
      else press();
    },
  };

  return (
    <div
      ref={cardRef}
      role="group"
      aria-label={heading}
      tabIndex={-1}
      data-testid="approval-group"
      className={cn('ask-rise rounded-xl border border-shodh-warning/60 bg-shodh-surface flex flex-col gap-2.5 focus:outline-none', compact ? 'p-2.5' : 'p-3.5')}
    >
      <p className="m-0 flex items-start gap-2 text-small font-semibold text-shodh-text">
        <ListChecks className="w-4 h-4 mt-px shrink-0 text-shodh-warning" aria-hidden="true" />
        <span className="min-w-0 break-words">{heading}</span>
      </p>
      <ul className="m-0 p-0 list-none flex flex-col gap-1.5">
        {items.map(step => (
          <Item
            key={step.id}
            step={step}
            onRemove={() => {
              // The button goes with its item; the focus stays in the list.
              cardRef.current?.focus({ preventScroll: true });
              onRemove(step.id);
            }}
          />
        ))}
      </ul>
      <div ref={endRef} aria-hidden="true" className="h-px -mt-2.5" />
      <div className={cn('sticky bottom-0 flex flex-wrap items-center gap-2 bg-shodh-surface pt-1', !more && 'rounded-b-xl', compact ? '-mb-2.5 pb-2.5' : '-mb-3.5 pb-3.5')}>
        <button
          ref={yesRef}
          type="button"
          {...holds}
          onClick={approve}
          className={cn(
            'approval-settle inline-flex items-center h-8 px-3 rounded-lg text-small font-semibold transition-colors duration-micro',
            more ? 'bg-shodh-raised-2 text-shodh-text hover:bg-shodh-pressed' : 'bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover',
            FOCUS_RING,
          )}
        >
          {more ? tr('ask.approvals.more') : yes}
        </button>
        <button
          type="button"
          {...holds}
          onClick={() => onDecide(meant().ids, false)}
          className={cn('inline-flex items-center h-8 px-3 rounded-lg text-small font-medium text-shodh-text-secondary bg-shodh-raised-2 hover:bg-shodh-pressed hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}
        >
          {tr('ask.approvals.notNow')}
        </button>
      </div>
    </div>
  );
}

/** Which of what was approved together did not work, and why. */
export function FailedApprovals({ steps, onDismiss }: { steps: readonly TranscriptStep[]; onDismiss: () => void }) {
  return (
    <div role="status" data-testid="approval-failed" className="flex items-start gap-2 rounded-lg border border-shodh-error/60 bg-shodh-surface ps-3 pe-1 py-1.5 text-small">
      <AlertCircle className="w-4 h-4 mt-1 shrink-0 text-shodh-error" aria-hidden="true" />
      <ul className="m-0 p-0 list-none min-w-0 flex-1 py-0.5">
        {steps.map(step => (
          <li key={step.id} className="break-words text-shodh-text">
            {tr('ask.approvals.failed', { what: step.approval?.label ?? step.label })}
            {step.summary && <span className="block text-caption text-shodh-text-muted">{step.summary}</span>}
          </li>
        ))}
      </ul>
      <button
        type="button"
        onClick={onDismiss}
        aria-label={tr('ask.approvals.dismiss')}
        title={tr('ask.approvals.dismiss')}
        className={cn('shrink-0 w-7 h-7 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}
      >
        <X className="w-3.5 h-3.5" aria-hidden="true" />
      </button>
    </div>
  );
}
