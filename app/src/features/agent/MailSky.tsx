import { useEffect, useRef } from 'react';
import type { Flight } from './plane';
import type { Mail } from './outbox';
import { useOutbox } from './useOutbox';

const fetchPlane = () => import('./plane');
/** A plane that takes this long to fetch would leave long after the click: it does not. */
const TOO_LATE_MS = 1000;

/** Where the plane is caught when it comes home: the words that say why, or the assistant. */
function home(): { x: number; y: number } | null {
  for (const mark of Array.from(document.querySelectorAll('[data-mail-home]'))) {
    const box = mark.getBoundingClientRect();
    if (box.width > 0) return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  }
  return null;
}

/**
 * Lets a paper plane go for each email the user sends with a click, and tells it how the
 * email went. Nothing waits for it, and it draws nothing for reduced motion.
 */
export function MailSky() {
  const { expecting, mails } = useOutbox();
  const flights = useRef(new Map<string, Flight | null>());
  const latest = useRef<readonly Mail[]>(mails);
  latest.current = mails;

  useEffect(() => {
    if (expecting) fetchPlane().catch(error => console.error('The paper plane could not be loaded:', error));
  }, [expecting]);

  useEffect(() => {
    const known = flights.current;
    for (const mail of mails) {
      if (known.has(mail.id)) {
        if (mail.phase !== 'sending') known.get(mail.id)?.settle(mail.phase);
        continue;
      }
      known.set(mail.id, null);
      if (mail.phase !== 'sending' || document.hidden || window.matchMedia('(prefers-reduced-motion: reduce)').matches) continue;
      const pressedAt = performance.now();
      fetchPlane()
        .then(({ launch }) => {
          if (!known.has(mail.id) || document.hidden || performance.now() - pressedAt > TOO_LATE_MS) return;
          const flight = launch({ from: mail.from, light: document.documentElement.dataset.theme === 'light', home });
          known.set(mail.id, flight);
          const now = latest.current.find(m => m.id === mail.id);
          if (now && now.phase !== 'sending') flight.settle(now.phase);
        })
        .catch(error => console.error('The paper plane could not be loaded:', error));
    }
    for (const id of Array.from(known.keys())) if (!mails.some(mail => mail.id === id)) known.delete(id);
  }, [mails]);

  useEffect(() => {
    const known = flights.current;
    return () => {
      known.forEach(flight => flight?.stop());
      known.clear();
    };
  }, []);
  return null;
}
