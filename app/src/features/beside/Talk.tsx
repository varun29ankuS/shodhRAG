import React, { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { tr } from '../../i18n/tr';
import { ApprovalGroup, FailedApprovals } from '../agent/ApprovalGroup';
import { ApprovalPrompt } from '../agent/ApprovalPrompt';
import { passageHits } from '../agent/citations';
import { isLive, pendingApproval } from '../agent/reducer';
import { Transcript } from '../agent/Transcript';
import { Spinner } from '../agent/StepLine';
import { useAsked } from '../agent/useAsked';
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
  const asked = useAsked(transcript);
  const listed = asked.items;
  const waiting = transcript && isLive(transcript) ? pendingApproval(transcript) : null;
  useLayoutEffect(() => {
    const box = scrollerRef.current;
    if (box && follows.current) box.scrollTop = box.scrollHeight;
  }, [transcript]);
  // Each once, as it comes before the user.
  const told = useRef(new Set<string>());
  const before = listed.length > 0 ? listed.map(step => step.id).join(' ') : waiting?.id ?? '';
  useEffect(() => {
    for (const id of before.split(' ')) {
      if (id === '' || told.current.has(id)) continue;
      told.current.add(id);
      onAsked(id);
    }
  }, [before, onAsked]);
  const decide = (id: string, allow: boolean, forConversation?: boolean, reviewToken?: string) => onAction({
    kind: 'approve',
    id,
    allow,
    ...(forConversation !== undefined ? { forConversation } : {}),
    ...(reviewToken !== undefined ? { reviewToken } : {}),
  });
  return (
    <>
      {/* A list names each step in full itself. */}
      {listed.length === 0 && <div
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
      </div>}
      {listed.length > 0 ? (
        <div className="max-h-[45vh] overflow-y-auto scrollbar-thin">
          <ApprovalGroup items={listed} onRemove={id => decide(id, false)} onDecide={(ids, allow) => onAction({ kind: 'approveAll', ids, allow })} compact />
        </div>
      ) : waiting?.approval ? (
        <div className="max-h-64 overflow-y-auto scrollbar-thin">
          <ApprovalPrompt
            key={waiting.id}
            approval={waiting.approval}
            onDecide={(allow, forConversation, reviewToken) => decide(waiting.id, allow, forConversation, reviewToken)}
            compact
            plain
          />
        </div>
      ) : asked.failed.length > 0 && (
        <FailedApprovals steps={asked.failed} onDismiss={asked.dismissFailed} />
      )}
    </>
  );
}
