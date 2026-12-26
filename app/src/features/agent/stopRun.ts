/** What Stop has to reach: a session that is still starting, the run in it, or nothing. */
export type StopTarget =
  | { kind: 'start'; key: string }
  | { kind: 'run'; sessionId: string }
  | { kind: 'nothing' };

/** Where a question is on its way to the agent. */
export interface StoppableRun {
  /** The session's id, once it has started. */
  sessionId: string | null;
  /** What its session is started under, once it is asked for. */
  startKey: string | null;
  /** The question was sent to the session. */
  sent: boolean;
}

/**
 * Before there is a session the start itself is stopped: a built-in model may be loading
 * for it, which nothing else ends. A session without the question has no run to stop.
 */
export function stopTarget({ sessionId, startKey, sent }: StoppableRun): StopTarget {
  if (sessionId === null) return startKey === null ? { kind: 'nothing' } : { kind: 'start', key: startKey };
  return sent ? { kind: 'run', sessionId } : { kind: 'nothing' };
}
