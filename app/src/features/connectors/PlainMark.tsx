import React from 'react';
import type { LucideIcon } from 'lucide-react';
import { BookMarked, CalendarDays } from 'lucide-react';
import { cn } from '../../lib/utils';

/*
 * Signs of Shodh's own for the calendar and Zotero connectors, not the services' logos:
 * Google's brand rules want approval for its product icons, and Zotero's trademark terms
 * bar use with products that are not affiliated where it could confuse. The names beside
 * the sign say which service it is.
 */
export type PlainConnector = 'calendar' | 'zotero';

const SIGN: Record<PlainConnector, LucideIcon> = { calendar: CalendarDays, zotero: BookMarked };

/** The bare sign, sized by `className`. Decorative: the name is always next to it. */
export function PlainSign({ connector, className }: { connector: PlainConnector; className?: string }) {
  const Sign = SIGN[connector];
  return <Sign aria-hidden="true" className={className} />;
}

/** The sign on a plate, matching the other connectors' sizes, so the tiles line up. */
export function PlainMark({ connector, size = 'md' }: { connector: PlainConnector; size?: 'md' | 'lg' }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        'shrink-0 inline-flex items-center justify-center bg-shodh-raised border border-shodh-border text-shodh-text-secondary',
        size === 'lg' ? 'w-12 h-12 rounded-xl' : 'w-10 h-10 rounded-[10px]',
      )}
    >
      <PlainSign connector={connector} className={size === 'lg' ? 'w-6 h-6' : 'w-5 h-5'} />
    </span>
  );
}
