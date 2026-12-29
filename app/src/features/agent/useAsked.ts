import { useCallback, useMemo, useRef, useState } from 'react';
import { askedNow } from './approvalList';
import type { Asked, OpenGroup } from './approvalList';
import type { TranscriptState } from './reducer';

/** What `transcript` asks the user now, its list staying the same list while it is open. */
export function useAsked(transcript: TranscriptState | null): Asked & { dismissFailed: () => void } {
  const group = useRef<OpenGroup | null>(null);
  /** Failures the user has put away. */
  const [put, setPut] = useState<ReadonlySet<string>>(new Set());
  const asked = useMemo(() => {
    const next = askedNow(group.current, transcript);
    group.current = next.group;
    return next;
  }, [transcript]);
  const failed = useMemo(() => asked.failed.filter(step => !put.has(step.id)), [asked, put]);
  const dismissFailed = useCallback(() => setPut(had => new Set([...had, ...asked.failed.map(step => step.id)])), [asked]);
  return { ...asked, failed, dismissFailed };
}
