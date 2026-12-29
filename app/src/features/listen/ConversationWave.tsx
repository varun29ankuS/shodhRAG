import React, { useEffect, useRef } from 'react';
import { tr } from '../../i18n/tr';
import { cn } from '../../lib/utils';
import { IS_MAC_PLATFORM, withShortcut } from '../../lib/shortcuts';
import { voiceSound } from '../voice/voice';
import { conversationTalk } from './conversing';
import type { ConversationActs } from './ConversationRow';
import type { Doing } from './doing';
import { loudness } from './sound';

const BARS = 21;
const MIDDLE = (BARS - 1) / 2;
/** A bar that is still, of the full height. */
const STILL = 0.14;
/** Samples of Shodh's voice looked at in a frame. */
const LOOKED_AT = 1024;
/** How fast a bar follows: the share of the way left after a second. */
const SETTLES = 1e-6;

const WORDS: Readonly<Record<Doing, () => string>> = {
  opening: () => tr('ask.listen.opening'),
  listening: () => tr('ask.talk.listening'),
  thinking: () => tr('ask.talk.thinking'),
  speaking: () => tr('ask.talk.speaking'),
  waits: () => tr('ask.talk.needsClick'),
};

/** Highest in the middle, and almost flat at the ends. */
const shape = (bar: number) => Math.cos((Math.PI * (bar - MIDDLE)) / (BARS + 3)) ** 2;

/**
 * What the conversation is doing: the user's loudness from the middle outwards, a slow swell
 * while Shodh thinks, its voice while it speaks, and flat where it needs a click. The bars are
 * moved by hand, by their transform alone; with reduced motion each state stands still.
 * `hears`: the microphone and the voice are this window's; elsewhere the bars move by the state
 * alone. `chip`: by itself, and not in a message box. `esc`: that key ends it now.
 */
export default function ConversationWave({ doing, compact, acts, hears, chip = false, esc = true }: { doing: Doing; compact: boolean; acts: ConversationActs; hears: boolean; chip?: boolean; esc?: boolean }) {
  const bars = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    const spans = [...(bars.current?.children ?? [])] as HTMLElement[];
    const motion = window.matchMedia('(prefers-reduced-motion: reduce)');
    const now = spans.map(() => STILL);
    const draw = (bar: number, height: number) => {
      now[bar] = height;
      spans[bar].style.transform = `scaleY(${height.toFixed(3)})`;
    };
    const still = () => {
      const rest: Record<Doing, (bar: number) => number> = {
        opening: () => STILL,
        listening: bar => STILL + 0.4 * shape(bar) * (bar % 2 === 0 ? 1 : 0.5),
        thinking: bar => STILL + 0.16 * shape(bar),
        speaking: bar => STILL + 0.8 * shape(bar) * (bar % 2 === 0 ? 1 : 0.65),
        waits: () => STILL,
      };
      spans.forEach((_, bar) => draw(bar, rest[doing](bar)));
    };
    if (doing === 'waits' || doing === 'opening') {
      still();
      return undefined;
    }

    // The latest first; the middle bar is now.
    const heard = Array.from({ length: MIDDLE + 1 }, () => 0);
    const deafen = hears && doing === 'listening' ? conversationTalk()?.onLevel(level => {
      heard.unshift(level);
      heard.length = MIDDLE + 1;
    }) : undefined;
    const voice = new Float32Array(LOOKED_AT);
    let loud = 0;
    let frame = 0;
    let last = performance.now();
    const move = (at: number) => {
      const passed = Math.min(0.1, (at - last) / 1000);
      last = at;
      const share = 1 - SETTLES ** passed;
      const t = at / 1000;
      if (doing === 'speaking') loud += ((!hears ? 0.6 : voiceSound(voice) ? loudness(voice) : 0) - loud) * share;
      for (let bar = 0; bar < BARS; bar += 1) {
        const away = Math.abs(bar - MIDDLE);
        const goal = doing === 'listening' ? hears ? heard[away] * (1 - 0.05 * away) : 0.22 * (0.5 + 0.5 * Math.sin(t * 3 - away * 0.6)) * shape(bar)
          : doing === 'thinking' ? 0.3 * (0.5 + 0.5 * Math.sin(t * 2.2 - bar * 0.45)) * shape(bar)
            : loud * shape(bar) * (0.62 + 0.38 * Math.sin(t * 9 + bar * 1.7) * Math.cos(t * 5.3 - bar * 0.9));
        draw(bar, now[bar] + (STILL + (1 - STILL) * goal - now[bar]) * share);
      }
      frame = requestAnimationFrame(move);
    };
    const begin = () => {
      cancelAnimationFrame(frame);
      if (motion.matches) still();
      else frame = requestAnimationFrame(move);
    };
    begin();
    motion.addEventListener('change', begin);
    return () => {
      motion.removeEventListener('change', begin);
      cancelAnimationFrame(frame);
      deafen?.();
    };
  }, [doing, hears]);

  const speaking = doing === 'speaking';
  const label = tr('ask.talk.stopSpeaking');
  const ends = esc ? withShortcut(tr('ask.talk.stop'), 'interrupt', IS_MAC_PLATFORM) : tr('ask.talk.stop');
  return (
    <div data-conversation="" data-testid="conversation-wave" data-doing={doing} className={cn('flex items-center gap-2.5 min-w-0', chip ? 'ps-1.5 pe-1 h-9' : compact ? 'px-2 pt-2' : 'px-3 pt-3')}>
      <button
        type="button"
        onClick={acts.interrupt}
        disabled={!speaking}
        aria-label={label}
        title={speaking ? label : undefined}
        className={cn(
          'talk-wave min-w-0 overflow-hidden inline-flex items-center justify-center h-8 px-1.5 rounded-lg text-shodh-accent-text transition-opacity duration-micro enabled:hover:bg-shodh-accent-soft',
          'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
          (doing === 'waits' || doing === 'opening') && 'opacity-50',
        )}
      >
        <span ref={bars} aria-hidden="true">
          {Array.from({ length: BARS }, (_, i) => <span key={i} style={{ transform: `scaleY(${STILL})` }} />)}
        </span>
      </button>
      <p role="status" className={cn('m-0 min-w-0 truncate text-caption', doing === 'waits' ? 'font-semibold text-shodh-text' : 'text-shodh-text-muted')}>{WORDS[doing]()}</p>
      <button
        type="button"
        onClick={acts.end}
        aria-label={ends}
        title={ends}
        data-testid="conversation-end"
        className={cn(
          'ms-auto shrink-0 inline-flex items-center gap-1.5 h-7 px-2.5 rounded-full whitespace-nowrap text-caption font-semibold bg-shodh-accent-soft text-shodh-accent-text hover:bg-shodh-raised transition-colors duration-micro',
          'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        )}
      >
        {tr('ask.talk.end')}
        {esc && <kbd aria-hidden="true" className="font-mono font-normal opacity-80">{tr('ask.emailPrompt.esc')}</kbd>}
      </button>
    </div>
  );
}
