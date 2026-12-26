import React from 'react';

/** Two arcs above the elephant's head (24, 14), near and far. */
const WAVES = ['M20.5 -5.7A20 20 0 0 1 34 -3.3', 'M19.3 -12.6A27 27 0 0 1 37.5 -9.4'];

/**
 * Speaking: sound leaves the elephant's head, one arc after the other. CSS moves it
 * (`.ask-wave`); with reduced motion both arcs stand still.
 */
export function AskVoice() {
  return (
    <svg data-ask-voice="" className="ask-thoughts" aria-hidden="true">
      {WAVES.map((d, i) => <path key={d} d={d} className="ask-wave" style={{ animationDelay: `${i * 0.25}s` }} />)}
    </svg>
  );
}
