/**
 * Throwaway spike (screen-context plan, Task 0; never merged). The relay receiver: a top-level
 * window of its own (`spike-receiver`, built by `spike_hidden_main.rs`), modelled on the dock. It
 * hears the snapshots main publishes through Rust and acknowledges each at once, with the
 * transcript's text length (so Rust can check the content is whole), its own visibility and its
 * animation-frame count.
 */
import { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';

export const SPIKE_SNAPSHOT_EVENT = 'spike-snapshot';

interface Relayed {
  run: number;
  seq: number;
  snapshot: { transcript: { blocks: Array<{ kind: string; text?: string }> } | null } | null;
}

function textChars(relayed: Relayed): number {
  const blocks = relayed.snapshot?.transcript?.blocks ?? [];
  let chars = 0;
  for (const block of blocks) if (block.kind === 'text' && typeof block.text === 'string') chars += block.text.length;
  return chars;
}

export default function SpikeReceiverView() {
  const [shown, setShown] = useState('waiting');
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    let rafTicks = 0;
    const tick = () => {
      rafTicks += 1;
      if (!disposed) window.requestAnimationFrame(tick);
    };
    window.requestAnimationFrame(tick);
    const ack = (run: number, seq: number, chars: number) =>
      invoke('spike_receiver_ack', {
        ack: { run, seq, chars, receivedAtMs: Date.now(), visibility: document.visibilityState, rafTicks },
      }).catch(error => console.error('Spike: ack failed', error));

    listen<Relayed>(SPIKE_SNAPSHOT_EVENT, event => {
      const relayed = event.payload;
      const chars = textChars(relayed);
      void ack(relayed.run, relayed.seq, chars);
      setShown(`run ${relayed.run} seq ${relayed.seq} chars ${chars}`);
    })
      .then(fn => {
        if (disposed) {
          fn();
          return;
        }
        unlisten = fn;
        // Listening: tell Rust the receiver is up.
        void ack(-1, 0, 0);
      })
      .catch(error => console.error('Spike: could not listen', error));
    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, []);
  return (
    <div style={{ fontFamily: 'monospace', fontSize: 14, padding: 12 }}>
      Spike receiver: {shown}
    </div>
  );
}
