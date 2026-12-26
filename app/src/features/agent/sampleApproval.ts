/**
 * The approval the launch tour shows in Ask (`launch_probe.rs`, its `email-send` scene): no
 * step waits for it, so answering it only takes it away. `null` outside that scene.
 */
import { useSyncExternalStore } from 'react';
import type { StepApproval } from './reducer';

let sample: StepApproval | null = null;
const listeners = new Set<() => void>();

export function showSampleApproval(next: StepApproval | null): void {
  if (next === sample) return;
  sample = next;
  listeners.forEach(tell => tell());
}

export function useSampleApproval(): StepApproval | null {
  return useSyncExternalStore(
    tell => {
      listeners.add(tell);
      return () => void listeners.delete(tell);
    },
    () => sample,
  );
}
