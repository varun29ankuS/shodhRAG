import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';
import { tr } from '../../i18n/tr';
import { cn } from '../../lib/utils';
import type { DockModel } from '../../components/shell/DockPanel';
import { APPROVAL_SETTLE_MS } from '../agent/approvalGuard';
import type { VoiceInput } from '../ask/useVoiceInput';
import type { Inbox } from '../inbox/useInbox';
import { PRIMARY_LABEL, SECONDARY_LABEL } from '../inbox/labels';
import { actionsFor } from '../inbox/model';
import ListenOffer from '../listen/ListenOffer';
import { ConversationRow } from '../listen/ConversationRow';
import { takeWords } from '../listen/takeWords';
import { StopTalking } from '../voice/StopTalking';
import type { Course } from './course';
import { ReadThrough } from './ReadThrough';
import { ReplyBox } from './ReplyBox';
import type { Standing } from './stage';
import { Talk } from './Talk';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-shodh-surface';
const BUTTON = 'inline-flex items-center h-8 px-3 rounded-lg text-small transition-colors duration-micro disabled:opacity-50';
const MAIN = 'font-semibold bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover';
const OTHER = 'font-medium bg-shodh-raised-2 text-shodh-text hover:bg-shodh-pressed';
const QUIET = 'font-medium text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text';

/** All words are there within this time, however many. */
const WORDS_MS = 520;

/** It came by itself, perhaps under the pointer: a press this soon was meant for what was there before. */
const MEANT_MS = 500;

/** The line, word by word; whole at once for a screen reader. */
function Line({ id, text, asked }: { id: string; text: string; asked: boolean }) {
  const words = text.split(/\s+/).filter(Boolean);
  const step = Math.min(34, WORDS_MS / words.length);
  return (
    <p dir="auto" className={cn('m-0 min-w-0 flex-1 text-body leading-[1.45] break-words [text-align:-webkit-match-parent]', asked ? 'line-clamp-2 text-shodh-text-muted' : 'font-medium text-shodh-text')}>
      <span id={id} className="sr-only">{text}</span>
      <span aria-hidden="true">
        {words.map((word, i) => (
          <React.Fragment key={i}>
            <span className="beside-word max-w-full whitespace-normal break-words" style={{ animationDelay: `${Math.round(120 + i * step)}ms` }}>{word}</span>{' '}
          </React.Fragment>
        ))}
      </span>
    </p>
  );
}

export interface BubbleProps {
  course: Course;
  standing: Standing;
  inbox: Pick<Inbox, 'items' | 'busy' | 'primary' | 'secondary'>;
  dock: DockModel;
  boxRef: React.RefObject<HTMLTextAreaElement>;
  /** Nothing can be sent now. */
  blocked: boolean;
  voice: VoiceInput;
  /** Sends the draft, or steers with it. */
  onSay: () => void;
  /** The answer to what was said here has begun. */
  begun: boolean;
  onTaken: () => void;
  onClose: () => void;
  onNotNow: () => void;
  onKeepStill: (() => void) | null;
  onShowMe: () => void;
  onChooseFolder: () => void;
  onOpenChat: () => void;
  onAsked: (stepId: string) => void;
}

/**
 * What Shodh says, the answers to it, and a box to type in. The answers are the Inbox's own; a
 * yes waits until all that it is about was on screen. Esc makes a voice quiet, or closes it, and answers nothing.
 */
export function Bubble({ course, standing, inbox, dock, boxRef, blocked, voice, onSay, begun, onTaken, onClose, onNotNow, onKeepStill, onShowMe, onChooseFolder, onOpenChat, onAsked }: BubbleProps) {
  const { subject, talking } = course;
  const { snapshot, onAction } = dock;
  const visit = subject?.kind === 'visit' ? subject.visit : null;
  const item = visit ? inbox.items.find(i => i.id === visit.item.id) ?? visit.item : null;
  const lineId = 'beside-line';
  // What the user asked stands over the answer to it.
  const asked = talking && !subject ? snapshot.lastUser?.content.trim() || null : null;
  const line = visit ? visit.line : subject ? tr('shell.beside.whichFolder') : asked ?? tr('shell.beside.need');
  const more = visit?.more ?? null;
  const moreRef = useRef<HTMLDivElement>(null);
  // Read is what was on screen while the bubble was open, not while it was only measured.
  const [seen, setSeen] = useState<{ text: string; at: number } | null>(null);
  const open = course.phase === 'open';
  const read = more === null || seen?.text === more;
  const onSeen = useCallback(() => setSeen(more === null ? null : { text: more, at: performance.now() }), [more]);
  useEffect(() => {
    if (!open) setSeen(null);
  }, [open]);

  const cameAt = useRef(-Infinity);
  useLayoutEffect(() => {
    // Called, it is where the user wants it.
    if (open) cameAt.current = course.held ? -Infinity : performance.now();
    // Only as it opens: it is held by the first press in it.
  }, [open, course.turn]);
  const tooSoon = () => performance.now() - cameAt.current < MEANT_MS;

  const actions = item ? actionsFor(item) : null;
  const busy = item !== null && inbox.busy.has(item.id);
  const yes = () => {
    if (!item) return;
    if (!read) {
      const box = moreRef.current;
      box?.scrollBy({ top: Math.max(40, box.clientHeight - 32) });
      return;
    }
    // The button may just have turned into the yes, under a click already on its way.
    if (more !== null && seen && performance.now() - seen.at < APPROVAL_SETTLE_MS) return;
    inbox.primary(item);
  };
  const showMe = visit?.link && standing !== 'item';
  const heard = takeWords(voice.phase);
  const hush = () => onAction({ kind: 'quiet' });

  return (
    <div
      role="dialog"
      aria-modal="false"
      aria-labelledby={lineId}
      data-testid="beside-bubble"
      inert={!open}
      onFocusCapture={onTaken}
      onPointerDownCapture={() => {
        if (!tooSoon()) onTaken();
      }}
      onMouseDownCapture={event => {
        // The press would move the focus.
        if (tooSoon()) event.preventDefault();
      }}
      onClickCapture={event => {
        if (event.detail === 0 || !tooSoon()) return;
        event.preventDefault();
        event.stopPropagation();
      }}
      onKeyDown={event => {
        // Enter held down presses again and again, also what the button turned into.
        if (event.key === 'Enter' && event.repeat && event.target instanceof HTMLButtonElement) event.preventDefault();
        if (event.key !== 'Escape' || event.nativeEvent.isComposing) return;
        event.preventDefault();
        event.nativeEvent.stopImmediatePropagation();
        if (snapshot.saying) hush();
        else onClose();
      }}
      className="beside-card flex flex-col gap-2.5 overflow-y-auto scrollbar-thin rounded-2xl border border-shodh-border-strong bg-shodh-surface p-3.5"
    >
      <div className="flex items-start gap-2">
        <Line key={`${course.turn}:${line}`} id={lineId} text={line} asked={asked !== null} />
        <button type="button" onClick={onClose} aria-label={tr('shell.beside.close')} title={tr('shell.beside.close')} className={cn('shrink-0 -me-1.5 -mt-1 w-7 h-7 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}>
          <X className="w-3.5 h-3.5" aria-hidden="true" />
        </button>
      </div>
      {more !== null && open && <ReadThrough key={course.turn} text={more} boxRef={moreRef} onSeen={onSeen} />}
      {more !== null && !open && <div className="max-h-40 overflow-hidden px-3 py-2 text-small leading-[1.5] whitespace-pre-wrap break-words">{more}<div className="h-px" /></div>}
      {subject && !talking && (
        <div className="flex flex-wrap items-center gap-1.5">
          {actions?.primary && (
            <button type="button" onClick={yes} disabled={busy} className={cn(BUTTON, read ? cn('approval-settle', MAIN) : OTHER, FOCUS_RING)}>
              {read ? PRIMARY_LABEL[actions.primary]() : tr('shell.beside.more')}
            </button>
          )}
          {subject.kind === 'folder' && (
            <button type="button" onClick={onChooseFolder} className={cn(BUTTON, MAIN, FOCUS_RING)}>{tr('shell.beside.choose')}</button>
          )}
          {showMe && (
            <button type="button" onClick={onShowMe} className={cn(BUTTON, actions?.primary ? OTHER : MAIN, FOCUS_RING)}>{tr('shell.beside.showMe')}</button>
          )}
          {item && actions?.secondary && actions.secondary !== 'dismiss' && (
            <button type="button" onClick={() => inbox.secondary(item)} disabled={busy} className={cn(BUTTON, OTHER, FOCUS_RING)}>
              {SECONDARY_LABEL[actions.secondary]()}
            </button>
          )}
          <button type="button" onClick={onNotNow} className={cn(BUTTON, QUIET, 'first:-ms-3', FOCUS_RING)}>{tr('shell.beside.notNow')}</button>
          {onKeepStill && (
            <button type="button" onClick={onKeepStill} title={tr('shell.beside.keepStillHint')} className={cn(BUTTON, QUIET, 'ms-auto', FOCUS_RING)}>{tr('shell.beside.keepStill')}</button>
          )}
        </div>
      )}
      {talking && <Talk dock={dock} begun={begun} onOpenChat={onOpenChat} onAsked={onAsked} />}
      <div className="flex flex-col gap-1.5 border-t border-shodh-border-subtle pt-2.5">
        {dock.setupCard}
        {dock.composerExtras}
        {snapshot.conversation && <ConversationRow doing={snapshot.conversation} compact shown={open} />}
        {voice.offers && <ListenOffer onClose={voice.closeOffer} />}
        {dock.blockedReason && <p className="m-0 text-caption text-shodh-text-muted">{dock.blockedReason}</p>}
        {(dock.wrapComposer ?? (box => box))(
          <ReplyBox
            boxRef={boxRef}
            value={snapshot.draft}
            placeholder={subject && !talking ? tr('shell.beside.orTellMe') : tr('shell.beside.tellMe')}
            sendKey={snapshot.sendKey}
            blocked={blocked}
            running={snapshot.isStreaming}
            voice={voice}
            onChange={text => onAction({ kind: 'draft', text })}
            onSend={onSay}
            onStop={() => onAction({ kind: 'cancel' })}
          />,
        )}
        <div className="flex items-center justify-between gap-2">
          <p role="status" className="m-0 min-w-0 truncate text-caption text-shodh-text-muted empty:hidden">{heard}</p>
          {heard === null && snapshot.conversation === null && snapshot.saying && <StopTalking stop={hush} esc />}
          <button type="button" onClick={onOpenChat} className={cn('ms-auto shrink-0 h-6 px-1.5 rounded text-caption text-shodh-text-muted hover:text-shodh-text', FOCUS_RING)}>
            {tr('shell.beside.openChat')}
          </button>
        </div>
      </div>
    </div>
  );
}
