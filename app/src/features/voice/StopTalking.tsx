import React from 'react';
import { VolumeX } from 'lucide-react';
import { tr } from '../../i18n/tr';
import { IS_MAC_PLATFORM, withShortcut } from '../../lib/shortcuts';
import { cn } from '../../lib/utils';

/** Shodh is saying something, and what makes it quiet. */
export interface Talking {
  on: boolean;
  /** The voice only: the answer goes on being written. */
  stop: () => void;
  /** Esc does just this now. */
  esc: boolean;
}

/** Makes the voice quiet, wherever the user is while it speaks. Not the square, which stops the answer. */
export function StopTalking({ stop, esc, className }: Omit<Talking, 'on'> & { className?: string }) {
  const label = tr('ask.voice.stop');
  const title = esc ? withShortcut(label, 'interrupt', IS_MAC_PLATFORM) : label;
  return (
    <button
      type="button"
      onClick={stop}
      aria-label={title}
      title={title}
      data-testid="stop-talking"
      className={cn(
        'inline-flex items-center gap-1.5 h-7 px-2.5 rounded-full whitespace-nowrap text-caption font-medium bg-shodh-accent-soft text-shodh-accent-text hover:bg-shodh-raised transition-colors duration-micro',
        'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-shodh-surface',
        className,
      )}
    >
      <VolumeX className="w-3.5 h-3.5" aria-hidden="true" />
      {label}
    </button>
  );
}
