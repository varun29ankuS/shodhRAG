/** Runs a conversation with the page's microphone and voice. Loaded when the user starts one. */
import { speech } from '../voice/voice';
import { Conversation } from './conversation';
import type { Partner } from './conversation';
import type { Place } from './conversing';
import { ear } from './listen';

export function converse(place: Place, partner: Partner): Conversation {
  const conversation = new Conversation({
    ...ear,
    voice: {
      get: speech.get,
      subscribe: speech.subscribe,
      quiet: speech.quiet,
      hold: on => speech.hold(on, 'microphone'),
    },
    show: place.show,
  }, partner);
  place.run(conversation);
  void conversation.begin();
  return conversation;
}
