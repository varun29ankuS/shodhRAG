import React, { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { tr } from '../../i18n/tr';
import { ApprovalPrompt } from '../agent/ApprovalPrompt';
import { passageHits } from '../agent/citations';
import { isLive, pendingApproval } from '../agent/reducer';
import { Transcript } from '../agent/Transcript';
import { Spinner } from '../agent/StepLine';
import type { DockModel } from '../../components/shell/DockPanel';

/** Closer than this to its end, the answer is followed as it is written. */
const FOLLOWS = 24;

interface TalkProps {
  dock: DockModel;
  /** The answer to what was just said has begun: until then the one before is not shown. */
  begun: boolean;
  onOpenChat: () => void;
  /** An approval is before the user here: it is not also gone to. */
  onAsked: (stepId: string) => void;
}

/** The answer in the bubble as it is written, and what it asks. */
export function Talk({ dock, begun, onOpenChat, onAsked }: TalkProps) {
  const { snapshot, onAction } = dock;
  const transcript = begun ? snapshot.transcript : null;
  const scrollerRef = useRef<HTMLDivElement>(null);
  const follows = useRef(true);
  const hits = useMemo(() => passageHits(transcript?.passages ?? []), [transcript?.passages]);
  const waiting = transcript && isLive(transcript) ? pendingApproval(transcript) : null;
  useLayoutEffect(() => {
    const box = scrollerRef.current;
    if (box && follows.current) box.scrollTop = box.scrollHeight;
  }, [transcript]);
  const waitingId = waiting?.id ?? null;
  useEffect(() => {
    if (waitingId) onAsked(waitingId);
  }, [waitingId, onAsked]);
  const decide = (id: string, allow: boolean, forConversation?: boolean, reviewToken?: string) => onAction({
    kind: 'approve',
    id,
    allow,
    ...(forConversation !== undefined ? { forConversation } : {}),
    ...(reviewToken !== undefined ? { reviewToken } : {}),
  });
  return (
    <>
      <div
        ref={scrollerRef}
        role="log"
        aria-label={tr('shell.dockPanel.latestExchange')}
        onScroll={event => {
          const box = event.currentTarget;
          follows.current = box.scrollHeight - box.scrollTop - box.clientHeight < FOLLOWS;
        }}
        className={waiting ? 'max-h-24 overflow-y-auto scrollbar-thin' : 'max-h-[var(--talk,15rem)] overflow-y-auto scrollbar-thin'}
      >
        {transcript ? (
          <Transcript
            transcript={transcript}
            hits={hits}
            onOpenCitation={onOpenChat}
            onDecide={decide}
            onRuntimeInstalled={() => onAction({ kind: 'runtimeInstalled', installed: true })}
            onOpenSettings={() => onAction({ kind: 'openSettings' })}
            compact
            approvalsDocked
          />
        ) : (
          <p className="m-0 flex items-center gap-2 text-small text-shodh-text-muted"><Spinner />{tr('ask.state.thinking')}</p>
        )}
      </div>
      {waiting?.approval && (
        <div className="max-h-64 overflow-y-auto scrollbar-thin">
          <ApprovalPrompt
            key={waiting.id}
            approval={waiting.approval}
            onDecide={(allow, forConversation, reviewToken) => decide(waiting.id, allow, forConversation, reviewToken)}
            compact
            plain
          />
        </div>
      )}
    </>
  );
}
