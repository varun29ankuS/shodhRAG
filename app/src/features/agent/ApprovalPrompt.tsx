import React, { useEffect, useId, useLayoutEffect, useMemo, useRef } from 'react';
import { ShieldAlert } from 'lucide-react';
import { cn } from '../../lib/utils';
import { useConversationOn } from '../listen/conversing';
import type { StepApproval } from './reducer';
import { DiffView } from '../workspaces/DiffView';
import { parseDiff } from '../workspaces/model';
import { REVIEW_BLOCK_KEYS, reviewTokenFor, unreviewedFiles } from './reviewList';
import { revealHidden } from './hiddenChars';
import { CodeDiff } from '../code/CodeDiff';
import { parseFileChanges } from '../code/diffModel';
import { emailPreview, isEmailPreview } from './emailPreview';
import { EmailPrompt } from './EmailPrompt';
import { ReviewThisButton } from '../code/ReviewThisButton';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function humanKey(key: string): string {
  const spaced = key.replace(/_/g, ' ').replace(/([a-z])([A-Z])/g, '$1 $2');
  return spaced.charAt(0).toUpperCase() + spaced.slice(1).toLowerCase();
}

function displayValue(value: unknown): string {
  if (value === null || value === undefined || value === '') return '—';
  // Text someone else wrote: characters that hide or reorder text are shown.
  if (typeof value === 'string') return revealHidden(value);
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  if (Array.isArray(value)) {
    if (value.length === 0) return 'none';
    return value
      .map(item => (isRecord(item) && typeof item.title === 'string'
        ? `${item.title}${item.completed === true ? ' (done)' : ''}`
        : displayValue(item)))
      .join(', ');
  }
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

export interface FieldChange {
  field: string;
  before: string;
  after: string;
}

/** `changes: [{field, before, after}]` from an update's preview. */
export function previewChanges(preview: unknown): FieldChange[] {
  if (!isRecord(preview) || !Array.isArray(preview.changes)) return [];
  return preview.changes
    .filter(isRecord)
    .filter(c => typeof c.field === 'string')
    .map(c => ({
      field: humanKey(c.field as string),
      before: displayValue(c.before),
      after: displayValue(c.after),
    }));
}

/** Preview key of a code diff (an edit, a write, a push): a list of file changes. */
const CODE_DIFF = 'codeDiff';

/** Text rows the code diff shows better: folded under "The change as text" when the diff is there. */
const SHOWN_BY_DIFF = ['replace', 'with', 'content'];

/** The preview as label/value rows (without `changes`); non-object previews become one row. */
export function previewRows(preview: unknown): Array<[string, string]> {
  if (isRecord(preview)) {
    return Object.entries(preview)
      // Shown as their own blocks: field changes, an instruction diff and a code diff.
      .filter(([k]) => k !== 'changes' && k !== 'instructionsDiff' && k !== 'diff' && k !== CODE_DIFF && k !== ALLOW_FOR_CONVERSATION && k !== ALLOW_FOR_CONVERSATION_NOTE && !REVIEW_BLOCK_KEYS.includes(k))
      .filter(([, v]) => v !== null && v !== undefined && v !== '' && v !== false)
      .map(([k, v]) => [humanKey(k), displayValue(v)]);
  }
  if (preview === null || preview === undefined) return [];
  return [['Details', displayValue(preview)]];
}

/** Preview key of the yes a prompt offers for the rest of the conversation (web tools only). */
const ALLOW_FOR_CONVERSATION = 'allowForConversation';
/** Preview key of what that yes lets happen without asking. */
const ALLOW_FOR_CONVERSATION_NOTE = 'allowForConversationNote';

/** What the conversation-wide yes lets happen, if the prompt says. */
export function conversationAllowanceNote(preview: unknown): string | null {
  if (!isRecord(preview)) return null;
  const note = preview[ALLOW_FOR_CONVERSATION_NOTE];
  return typeof note === 'string' && note.trim() !== '' ? note : null;
}

/** What the prompt offers to allow for the rest of the conversation, if anything. */
export function conversationAllowance(preview: unknown): string | null {
  if (!isRecord(preview)) return null;
  const offer = preview[ALLOW_FOR_CONVERSATION];
  return typeof offer === 'string' && offer.trim() !== '' ? offer : null;
}

function isTextEntry(element: Element | null): boolean {
  if (!element) return false;
  const tag = element.tagName;
  return tag === 'TEXTAREA' || tag === 'INPUT' || (element as HTMLElement).isContentEditable;
}

interface ApprovalPromptProps {
  approval: StepApproval;
  /**
   * `forConversation`: the user chose the prompt's yes for the rest of the
   * conversation. `reviewToken`: the prompt showed every file it lists as
   * changed without review, so approving marks them reviewed.
   */
  onDecide: (approved: boolean, forConversation?: boolean, reviewToken?: string) => void;
  compact?: boolean;
  /** In Shodh's bubble: it takes no focus, and Enter and Esc are not its answers, so it names no keys. */
  plain?: boolean;
}

/**
 * Inline approval for a write or destructive step. Deny with Esc (handled by
 * the hosting view, so it never also interrupts the run). For a write step
 * the Approve button takes focus (Enter approves) unless the user is typing;
 * a destructive step focuses Deny, so approving it is always deliberate.
 */
export function ApprovalPrompt({ approval, onDecide, compact = false, plain = false }: ApprovalPromptProps) {
  const promptRef = useRef<HTMLDivElement>(null);
  const approveRef = useRef<HTMLButtonElement>(null);
  // The keys are the conversation's while one is on.
  const keys = !useConversationOn() && !plain;
  const denyRef = useRef<HTMLButtonElement>(null);
  const pending = approval.decision === 'pending';
  const destructive = approval.tier === 'destructive';
  const allRows = useMemo(() => previewRows(approval.preview), [approval.preview]);
  const changes = previewChanges(approval.preview);
  const diff = isRecord(approval.preview) ? parseDiff(approval.preview.instructionsDiff) : null;
  const codeDiff = useMemo(() => (isRecord(approval.preview) ? parseFileChanges(approval.preview[CODE_DIFF]) : null), [approval.preview]);
  const textLabels = SHOWN_BY_DIFF.map(humanKey);
  // With a diff, the change's own text rows stay as a fallback, folded.
  const asText = codeDiff ? allRows.filter(([key]) => textLabels.includes(key)) : [];
  const rows = codeDiff ? allRows.filter(([key]) => !textLabels.includes(key)) : allRows;
  const allowance = conversationAllowance(approval.preview);
  const allowanceNote = conversationAllowanceNote(approval.preview);
  const allowanceNoteId = useId();
  const unreviewed = unreviewedFiles(approval.preview);
  // The whole list is rendered below, so this prompt may send the token.
  const reviewToken = reviewTokenFor(approval.preview, true);

  // The dock may still be scrolled to the end of the prompt before: what is asked is
  // shown before the buttons that answer it.
  useLayoutEffect(() => {
    const dock = promptRef.current?.parentElement;
    if (dock) dock.scrollTop = 0;
  }, []);

  useEffect(() => {
    // The mail prompt has a focus of its own: its No.
    if (plain || !pending || isEmailPreview(approval.preview)) return;
    if (isTextEntry(document.activeElement)) return;
    (destructive ? denyRef : approveRef).current?.focus({ preventScroll: true });
  }, [plain, pending, destructive, approval.preview]);

  if (!pending) {
    return (
      <p className={cn('text-caption', approval.decision === 'approved' ? 'text-shodh-success' : 'text-shodh-text-muted')}>
        {approval.decision === 'approved' ? 'You approved this.' : 'You declined this.'}
      </p>
    );
  }

  if (isEmailPreview(approval.preview)) {
    // The whole message is on screen, so this prompt, and only this one, may send the token.
    const mail = emailPreview(approval.preview);
    const token = reviewTokenFor(approval.preview, mail !== null);
    return (
      <EmailPrompt
        promptRef={promptRef}
        mail={mail}
        onYes={mail && token ? () => onDecide(true, false, token) : null}
        onNo={() => onDecide(false)}
        compact={compact}
        plain={plain}
      />
    );
  }

  return (
    <div
      ref={promptRef}
      role="group"
      aria-label={`Approval needed: ${approval.label}`}
      // A key held down answers one prompt, not the ones that follow it.
      onKeyDown={e => {
        if (e.repeat && (e.key === 'Enter' || e.key === ' ') && e.target instanceof HTMLButtonElement) e.preventDefault();
      }}
      className={cn(
        'ask-rise rounded-xl border bg-shodh-surface flex flex-col gap-2.5',
        destructive ? 'border-shodh-error/60' : 'border-shodh-warning/60',
        compact ? 'p-2.5' : 'p-3.5',
      )}
    >
      <div className="flex items-start gap-2">
        <ShieldAlert
          className={cn('w-4 h-4 mt-px shrink-0', destructive ? 'text-shodh-error' : 'text-shodh-warning')}
          aria-hidden="true"
        />
        <div className="min-w-0">
          <p className="text-small font-semibold text-shodh-text break-words">{approval.label}</p>
          <p className="text-caption text-shodh-text-muted">
            {destructive ? 'This removes data. It needs your approval.' : 'This changes your data. It needs your approval.'}
          </p>
        </div>
      </div>
      {rows.length > 0 && (
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-lg bg-shodh-raised px-3 py-2 text-small">
          {rows.map(([key, value]) => (
            <React.Fragment key={key}>
              <dt className="text-shodh-text-muted whitespace-nowrap">{key}</dt>
              <dd className="text-shodh-text break-words whitespace-pre-wrap min-w-0 max-h-64 overflow-y-auto scrollbar-thin">{value}</dd>
            </React.Fragment>
          ))}
        </dl>
      )}
      {changes.length > 0 && (
        <dl
          aria-label="Changes"
          className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-lg bg-shodh-raised px-3 py-2 text-small"
        >
          {changes.map(change => (
            <React.Fragment key={change.field}>
              <dt className="text-shodh-text-muted whitespace-nowrap">{change.field}</dt>
              <dd className="min-w-0 break-words">
                <span className="sr-only">{`changes from ${change.before} to ${change.after}`}</span>
                <span aria-hidden="true">
                  <span className="text-shodh-text-muted line-through decoration-shodh-text-faint">{change.before}</span>
                  <span className="text-shodh-text-faint">{' → '}</span>
                  <span className="text-shodh-text font-medium">{change.after}</span>
                </span>
              </dd>
            </React.Fragment>
          ))}
        </dl>
      )}
      {unreviewed.length > 0 && (
        <div className="rounded-lg bg-shodh-raised px-3 py-2 text-small">
          <p className="m-0 mb-1 text-shodh-text-muted">{`Changed without your review (${unreviewed.length})`}</p>
          <ul
            aria-label="Files changed without your review"
            className="m-0 p-0 list-none max-h-40 overflow-y-auto flex flex-col gap-0.5 font-mono text-caption"
          >
            {unreviewed.map(file => (
              <li key={file} className="text-shodh-text break-all">{file}</li>
            ))}
          </ul>
        </div>
      )}
      {diff && <DiffView lines={diff} label="Proposed change to the instructions" />}
      {codeDiff && (
        <CodeDiff
          changes={codeDiff}
          label={`The code this changes: ${approval.label}`}
          maxHeight={compact ? 260 : 380}
          actions={
            <ReviewThisButton
              subject={() => ({ kind: 'diff', title: approval.label, changes: codeDiff, workspaceId: null, selection: null })}
            />
          }
        />
      )}
      {asText.length > 0 && (
        <details className="rounded-lg bg-shodh-raised px-3 py-2 text-small">
          <summary className="cursor-pointer text-caption text-shodh-text-secondary">The change as text</summary>
          <dl className="mt-1 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
            {asText.map(([key, value]) => (
              <React.Fragment key={key}>
                <dt className="text-shodh-text-muted whitespace-nowrap">{key}</dt>
                <dd className="text-shodh-text break-words whitespace-pre-wrap min-w-0 max-h-64 overflow-y-auto scrollbar-thin">{value}</dd>
              </React.Fragment>
            ))}
          </dl>
        </details>
      )}
      <div className="flex items-center gap-2">
        <button
          ref={approveRef}
          type="button"
          onClick={() => onDecide(true, false, reviewToken)}
          className={cn(
            'approval-settle inline-flex items-center gap-2 h-8 px-3 rounded-lg text-small font-semibold transition-colors duration-micro',
            destructive
              ? 'bg-shodh-error text-white hover:opacity-90'
              : 'bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover',
            FOCUS_RING,
          )}
        >
          Approve
          {!destructive && keys && <kbd className="font-mono text-caption opacity-80">Enter</kbd>}
        </button>
        {allowance && !destructive && (
          <button
            type="button"
            onClick={() => onDecide(true, true)}
            title="Shodh will not ask again for this in this conversation. Closing the conversation ends it."
            aria-describedby={allowanceNote ? allowanceNoteId : undefined}
            className={cn(
              'approval-settle inline-flex items-center gap-2 h-8 px-3 rounded-lg text-small font-medium text-shodh-text bg-shodh-raised-2 hover:bg-shodh-pressed transition-colors duration-micro',
              FOCUS_RING,
            )}
          >
            {allowance}
          </button>
        )}
        <button
          ref={denyRef}
          type="button"
          onClick={() => onDecide(false)}
          className={cn(
            'inline-flex items-center gap-2 h-8 px-3 rounded-lg text-small font-medium text-shodh-text-secondary bg-shodh-raised-2 hover:bg-shodh-pressed hover:text-shodh-text transition-colors duration-micro',
            FOCUS_RING,
          )}
        >
          Deny
          {keys && <kbd className="font-mono text-caption opacity-70">Esc</kbd>}
        </button>
      </div>
      {allowance && allowanceNote && !destructive && (
        <p id={allowanceNoteId} className="text-caption text-shodh-text-muted">{allowanceNote}</p>
      )}
    </div>
  );
}

export default ApprovalPrompt;
