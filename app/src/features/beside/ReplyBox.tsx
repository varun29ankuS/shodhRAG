import React, { useLayoutEffect } from 'react';
import { ArrowUp, Square } from 'lucide-react';
import { tr } from '../../i18n/tr';
import { cn } from '../../lib/utils';
import { composerKey } from '../../lib/sendKey';
import type { SendKey } from '../../lib/sendKey';
import { IS_MAC } from '../../components/ui/Kbd';

interface ReplyBoxProps {
  boxRef: React.RefObject<HTMLTextAreaElement>;
  value: string;
  placeholder: string;
  sendKey: SendKey;
  /** Nothing can be sent now. */
  blocked: boolean;
  /** An answer is being written: with an empty box the button stops it. */
  running: boolean;
  onChange: (text: string) => void;
  onSend: () => void;
  onStop: () => void;
}

/** One line to type in, which grows to four. */
export function ReplyBox({ boxRef, value, placeholder, sendKey, blocked, running, onChange, onSend, onStop }: ReplyBoxProps) {
  useLayoutEffect(() => {
    const box = boxRef.current;
    if (!box) return;
    box.style.height = 'auto';
    box.style.height = `${Math.min(box.scrollHeight, 92)}px`;
  }, [value, boxRef]);
  const stops = running && value.trim() === '';
  const label = stops ? tr('shell.beside.stop') : tr('shell.beside.send');
  return (
    <div className="flex items-end gap-1.5 rounded-lg border border-shodh-border bg-shodh-ground ps-2.5 pe-1 py-1 focus-within:border-shodh-accent-text">
      <textarea
        ref={boxRef}
        rows={1}
        value={value}
        placeholder={placeholder}
        aria-label={placeholder}
        onChange={event => onChange(event.target.value)}
        onKeyDown={event => {
          if (composerKey(event.nativeEvent, sendKey, IS_MAC) !== 'send') return;
          event.preventDefault();
          if (!blocked && value.trim() !== '') onSend();
        }}
        className="flex-1 min-w-0 resize-none bg-transparent py-1 text-small leading-[1.5] text-shodh-text placeholder:text-shodh-text-muted focus:outline-none"
      />
      <button
        type="button"
        onClick={stops ? onStop : onSend}
        disabled={!stops && (blocked || value.trim() === '')}
        aria-label={label}
        title={label}
        className={cn(
          'shrink-0 w-7 h-7 inline-flex items-center justify-center rounded-lg transition-colors duration-micro disabled:opacity-40',
          'bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover',
          'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-shodh-surface',
        )}
      >
        {stops ? <Square className="w-3 h-3" aria-hidden="true" /> : <ArrowUp className="w-4 h-4" aria-hidden="true" />}
      </button>
    </div>
  );
}
