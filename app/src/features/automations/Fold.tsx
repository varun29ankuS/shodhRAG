import { AnimatePresence, motion, useReducedMotion } from 'framer-motion';
import type React from 'react';
import { DURATION, EASE } from '../../lib/motion';

/**
 * What a row opens: it grows to its height and shrinks away, and is not in the page while
 * closed, so nothing in it takes the keyboard.
 */
export function Fold({ open, children }: { open: boolean; children: React.ReactNode }) {
  const calm = useReducedMotion() === true;
  const time = (seconds: number) => ({ duration: calm ? 0 : seconds, ease: EASE.standard });
  return (
    <AnimatePresence>
      {open && (
        <motion.div
          initial={{ height: 0, opacity: 0 }}
          animate={{ height: 'auto', opacity: 1, transition: time(DURATION.screen) }}
          exit={{ height: 0, opacity: 0, transition: time(DURATION.panel) }}
          className="overflow-hidden"
        >
          {children}
        </motion.div>
      )}
    </AnimatePresence>
  );
}
