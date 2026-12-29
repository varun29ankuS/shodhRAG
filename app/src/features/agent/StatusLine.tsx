import React, { useEffect, useState } from 'react';
import { AlertTriangle } from 'lucide-react';
import { cn } from '../../lib/utils';
import { statusSummary } from './format';
import { useConversationOn } from '../listen/conversing';
import { currentStep, isLive, pendingApproval } from './reducer';
import type { TranscriptState } from './reducer';
import { IS_MAC_PLATFORM, shortcutText } from '../../lib/shortcuts';
import { DEFAULT_SEND_KEY, sendShortcut } from '../../lib/sendKey';
import type { SendKey } from '../../lib/sendKey';

/** Re-renders once a second while `active` (only this component ticks). */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [active]);
  return now;
}

interface StatusLineProps {
  transcript: TranscriptState;
  /** Shown before the run reports its model. */
  fallbackModel: string | null;
  compact?: boolean;
  /** The composer's send key, which also approves (Settings → General). */
  sendKey?: SendKey;
}

/**
 * Sticky run status: state · model · cost (when there is one) · elapsed,
 * with the token counts in its tooltip, and the key hint for whatever the
 * run is waiting on.
 */
export function StatusLine({ transcript, fallbackModel, compact = false, sendKey = DEFAULT_SEND_KEY }: StatusLineProps) {
  const live = isLive(transcript);
  const now = useNow(live);
  // A run that never reported its end (the app closed during it) has no length to show.
  const elapsed = live ? now - transcript.startedAtMs : transcript.durationMs ?? null;
  const model = transcript.model ?? fallbackModel;
  const summary = statusSummary({ model, usage: transcript.usage, elapsedMs: elapsed });
  const approval = pendingApproval(transcript);
  const step = currentStep(transcript);
  const conversing = useConversationOn();

  let hint: string | null = null;
  // One that may be in a list is not promised Enter, which answers no list; its own prompt names it.
  // In a conversation Esc ends that, and says so there.
  if (conversing) hint = transcript.interrupting ? 'Interrupting…' : null;
  else if (approval) hint = approval.tier === 'write' && approval.approval?.together !== true ? `${shortcutText(sendShortcut(sendKey), IS_MAC_PLATFORM)} to approve · Esc to deny` : 'Esc to deny';
  else if (transcript.interrupting) hint = 'Interrupting…';
  else if (live) hint = 'Esc to interrupt';

  // An answer the app closed during says so once, with Continue, under it.
  let state: string | null;
  switch (transcript.status) {
    case 'starting':
      state = 'Starting agent';
      break;
    case 'running':
      state = approval ? 'Waiting for you' : step ? step.label : 'Working';
      break;
    case 'completed':
      state = 'Done';
      break;
    case 'aborted':
      state = transcript.stoppedByClose ? null : 'Interrupted';
      break;
    default:
      state = 'Failed';
  }

  return (
    <div className="flex flex-col gap-1">
      {transcript.warning && (
        <p role="note" className="flex items-center gap-1.5 text-caption text-shodh-warning">
          <AlertTriangle className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span className="min-w-0 truncate" title={transcript.warning}>{transcript.warning}</span>
        </p>
      )}
      <div
        title={summary.title}
        className={cn(
          'flex items-center gap-2 min-w-0 font-mono text-shodh-text-muted',
          compact ? 'text-caption' : 'text-small',
        )}
      >
        <span
          className={cn(
            'w-[7px] h-[7px] rounded-full shrink-0',
            live ? 'bg-shodh-accent-text ask-breathe' : transcript.status === 'completed' ? 'bg-shodh-success' : transcript.status === 'aborted' ? 'bg-shodh-text-faint' : 'bg-shodh-error',
          )}
          aria-hidden="true"
        />
        {state && (
          <>
            <span className={cn('min-w-0 truncate', live ? 'text-shodh-text-secondary' : undefined)} aria-live="polite">
              {state}
            </span>
            <span className="shrink-0 text-shodh-text-faint" aria-hidden="true">·</span>
          </>
        )}
        <span className="min-w-0 truncate tabular-nums">
          {summary.line}
          {summary.tokens && <span className="sr-only">{`, ${summary.tokens}`}</span>}
        </span>
        {hint && <span className="ms-auto ps-2 shrink-0 text-shodh-text-faint">{hint}</span>}
      </div>
    </div>
  );
}

export default StatusLine;
