/**
 * Throwaway spike (screen-context plan, Task 0; never merged). Main's side of the hidden-main
 * relay measurement (`spike_hidden_main.rs`). Rust streams `spike-token` events at a token-like
 * cadence into this window; each is reduced into a real transcript (`reduceTranscript`,
 * `text_delta`) and turned into the dock's real snapshot (`snapshotOf`), then published to Rust,
 * which relays it to the `spike-receiver` window:
 *
 * - `direct`: published from the event's own handler, once per state change, no timer and no
 *   animation frame (the timer-free path under test);
 * - `raf`: published at most once an animation frame, the latest state, as `useDockBridge` does
 *   today (the control).
 *
 * Inert unless Rust sends its `hello`, which only the spike's launch does.
 */
import { useEffect } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { initialTranscript, reduceTranscript } from '../agent/reducer';
import type { TranscriptState } from '../agent/reducer';
import { snapshotOf } from '../../lib/dockProtocol';
import type { ChatMessage } from '../ask/types';

export const SPIKE_TOKEN_EVENT = 'spike-token';

type SpikeEvent =
  | { kind: 'hello' }
  | { kind: 'token'; run: number; seq: number; mode: 'direct' | 'raf'; delta: string };

const RUNTIME = {
  status: null,
  statusError: null,
  installed: null,
  installing: false,
  progress: null,
  installError: null,
  installOffline: false,
  justInstalled: null,
  installedAt: null,
};

function snapshotFor(transcript: TranscriptState) {
  const question: ChatMessage = { id: 'spike-q', role: 'user', content: 'Compare graph and IVF indexes for recall.', timestamp: '2026-12-20T00:00:00.000Z' };
  const answer: ChatMessage = { id: 'spike-a', role: 'assistant', content: '', timestamp: '2026-12-20T00:00:01.000Z', transcript };
  return snapshotOf({
    conversationId: 'spike-conversation',
    title: 'Spike',
    messages: [question, answer],
    isStreaming: true,
    streamingConversationId: 'spike-conversation',
    sideRun: null,
    readOnlyConnector: null,
    draft: '',
    dictating: false,
    voiceSupported: false,
    open: true,
    unread: 0,
    theme: 'dark',
    runtime: RUNTIME,
    work: 'research',
    permission: 'ask',
    codeAvailable: false,
    model: { label: 'Spike', ready: true, dot: 'grey', choices: [] },
    sendKey: 'enter',
  });
}

export function SpikeHiddenMainHost(): null {
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    let started = false;
    let rafTicks = 0;
    let run = -1;
    let transcript: TranscriptState = initialTranscript('spike-run', Date.now());
    let latestSeq = 0;
    let frame: number | null = null;

    const tick = () => {
      rafTicks += 1;
      if (!disposed) window.requestAnimationFrame(tick);
    };

    const publish = (seq: number) => {
      const snapshot = snapshotFor(transcript);
      invoke('spike_main_publish', {
        publish: { run, seq, visibility: document.visibilityState, rafTicks, mainAtMs: Date.now(), snapshot },
      }).catch(error => console.error('Spike: publish failed', error));
    };

    listen<SpikeEvent>(SPIKE_TOKEN_EVENT, event => {
      const payload = event.payload;
      if (payload.kind === 'hello') {
        if (!started) {
          started = true;
          window.requestAnimationFrame(tick);
        }
        invoke('spike_main_publish', {
          publish: { run: -1, seq: 0, visibility: document.visibilityState, rafTicks, mainAtMs: Date.now(), snapshot: null },
        }).catch(error => console.error('Spike: hello failed', error));
        return;
      }
      if (payload.run !== run) {
        run = payload.run;
        transcript = initialTranscript(`spike-run-${run}`, Date.now());
        latestSeq = 0;
        if (frame !== null) {
          window.cancelAnimationFrame(frame);
          frame = null;
        }
      }
      transcript = reduceTranscript(transcript, { type: 'text_delta', runId: transcript.runId, messageId: 'm1', delta: payload.delta });
      latestSeq = payload.seq;
      if (payload.mode === 'direct') {
        publish(payload.seq);
        return;
      }
      if (frame !== null) window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => {
        frame = null;
        publish(latestSeq);
      });
    })
      .then(fn => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(error => console.error('Spike: could not listen', error));

    return () => {
      disposed = true;
      if (frame !== null) window.cancelAnimationFrame(frame);
      if (unlisten) unlisten();
    };
  }, []);
  return null;
}
