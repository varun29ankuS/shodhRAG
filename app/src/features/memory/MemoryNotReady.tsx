import React from 'react';
import { CircleAlert } from 'lucide-react';

/**
 * "Memory not ready" next to an answer's sources: its memories could not be checked
 * before it started (memory unreadable, or the search model missing or still loading), so
 * memories relevant to the question may be missing from it. The user's rules went in all
 * the same. Nothing about memory is silent: the answer says when memory sat it out.
 */
export function MemoryNotReady() {
  return (
    <span
      className="inline-flex items-center gap-1 text-caption text-shodh-text-muted"
      data-memory-state="not-ready"
      title="Memories relevant to this question could not be checked in time."
    >
      <CircleAlert className="w-3.5 h-3.5" aria-hidden="true" />
      Memory not ready
    </span>
  );
}
