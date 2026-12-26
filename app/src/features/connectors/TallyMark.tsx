import React from 'react';
import { BookOpenText } from 'lucide-react';
import { cn } from '../../lib/utils';

/*
 * A sign of Shodh's own, not Tally's logo: Tally's terms give no right to use its marks.
 * The name beside it says which program it is.
 */
export function TallySign({ className }: { className?: string }) {
  return <BookOpenText aria-hidden="true" className={className} />;
}

/** The sign on a plate, in the other connectors' sizes, so the tiles line up. */
export function TallyMark({ size = 'md' }: { size?: 'md' | 'lg' }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        'shrink-0 inline-flex items-center justify-center bg-shodh-raised border border-shodh-border text-shodh-text-secondary',
        size === 'lg' ? 'w-12 h-12 rounded-xl' : 'w-10 h-10 rounded-[10px]',
      )}
    >
      <TallySign className={size === 'lg' ? 'w-6 h-6' : 'w-5 h-5'} />
    </span>
  );
}
