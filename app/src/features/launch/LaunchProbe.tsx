/**
 * Listens for the launch test (`launch_probe.rs`). What acts on it (`LaunchProbeHost.tsx`)
 * reaches into most of the app and is used only by the release builds' launch jobs, so it
 * loads with the first event, not at start-up. Events that come before it is ready wait for
 * it, in order.
 */
import React, { Suspense, lazy, useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';

/** Rust → main only (`launch_probe::LAUNCH_PROBE_EVENT`). */
export const LAUNCH_PROBE_EVENT = 'launch-probe';

const LaunchProbeHost = lazy(() => import('./LaunchProbeHost').then(m => ({ default: m.LaunchProbeHost })));

/** Hands every event to `act`, those that waited first. Returns what stops it. */
export type ProbeConnect = (act: (payload: unknown) => void) => () => void;

export function LaunchProbe() {
  const [asked, setAsked] = useState(false);
  const waiting = useRef<unknown[]>([]);
  const acting = useRef<((payload: unknown) => void) | null>(null);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    listen<unknown>(LAUNCH_PROBE_EVENT, event => {
      if (acting.current) {
        acting.current(event.payload);
        return;
      }
      waiting.current.push(event.payload);
      setAsked(true);
    })
      .then(fn => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(error => console.error('Launch probe: could not listen:', error));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const connect = useCallback<ProbeConnect>(act => {
    acting.current = act;
    for (const payload of waiting.current.splice(0)) act(payload);
    return () => {
      acting.current = null;
    };
  }, []);

  if (!asked) return null;
  return (
    <Suspense fallback={null}>
      <LaunchProbeHost connect={connect} />
    </Suspense>
  );
}
