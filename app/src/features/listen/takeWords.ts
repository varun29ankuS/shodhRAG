import { tr } from '../../i18n/tr';
import type { Phase } from './take';

/** What a take is doing, beside the box it is for. */
export function takeWords(phase: Phase): string | null {
  switch (phase) {
    case 'idle': return null;
    case 'opening': return tr('ask.listen.opening');
    case 'listening': return tr('ask.listen.listening');
    case 'hearing': return tr('ask.listen.hearing');
    case 'sending': return tr('ask.listen.sending');
  }
}
