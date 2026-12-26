import React from 'react';
import { Loader2, Square, Volume2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { openVoiceSettings, toggleSpeech, useSpeech, useVoiceStatus } from './voice';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

/**
 * Under an answer: reads it aloud, and stops when pressed again. Without the voice it opens
 * Settings where the voice is downloaded.
 */
export function SpeakButton({ speechKey, text }: { speechKey: string; text: string }) {
  const { key, phase } = useSpeech();
  const status = useVoiceStatus();
  const on = key === speechKey;
  const missing = status !== null && !status.installed;
  const label = on ? tr('ask.voice.stop') : missing ? tr('ask.voice.getVoice') : tr('ask.voice.speak');
  const Icon = !on ? Volume2 : phase === 'speaking' ? Square : Loader2;
  return (
    <button
      type="button"
      onClick={() => (missing && !on ? openVoiceSettings() : toggleSpeech(speechKey, text))}
      aria-label={label}
      title={label}
      className={cn(
        'w-8 h-8 inline-flex items-center justify-center rounded-lg hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
        on ? 'text-shodh-accent-text' : 'text-shodh-text-muted',
        FOCUS_RING,
      )}
    >
      <Icon className={cn('w-[15px] h-[15px]', on && phase !== 'speaking' && 'animate-spin motion-reduce:animate-none')} aria-hidden="true" />
    </button>
  );
}
