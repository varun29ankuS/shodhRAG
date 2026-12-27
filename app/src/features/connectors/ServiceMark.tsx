import React from 'react';
import type { LucideIcon } from 'lucide-react';
import { AtSign, BookMarked, BookOpenText, CalendarDays, Mail } from 'lucide-react';
import { cn } from '../../lib/utils';

/*
 * Signs of Shodh's own for services whose logos it may not show, each in a colour of its
 * own that is not the service's: Google wants its approval for the Gmail and Calendar
 * icons, Zotero's trademark terms bar use with products that are not affiliated, and
 * Tally's terms give no right to use its marks. The name beside the sign says which
 * service it is.
 */
export type SignedService = 'gmail' | 'email' | 'calendar' | 'zotero' | 'tally';

const SIGN: Record<SignedService, { icon: LucideIcon; color: string }> = {
  gmail: { icon: Mail, color: '#d6336c' },
  email: { icon: AtSign, color: '#4c6ef5' },
  calendar: { icon: CalendarDays, color: '#0c8577' },
  zotero: { icon: BookMarked, color: '#7a4fd0' },
  tally: { icon: BookOpenText, color: '#b45309' },
};

export function isSignedService(connector: string): connector is SignedService {
  return Object.prototype.hasOwnProperty.call(SIGN, connector);
}

/** The bare sign in its colour, sized by `className`. Decorative: the name is always next to it. */
export function ServiceSign({ service, className }: { service: SignedService; className?: string }) {
  const { icon: Icon, color } = SIGN[service];
  return <Icon aria-hidden="true" className={className} style={{ color }} />;
}

/** The sign in white on a plate of its colour, at the other connectors' sizes, so the tiles line up. */
export function ServiceMark({ service, size = 'md' }: { service: SignedService; size?: 'md' | 'lg' }) {
  const { icon: Icon, color } = SIGN[service];
  return (
    <span
      aria-hidden="true"
      data-service-mark={service}
      className={cn(
        'shrink-0 inline-flex items-center justify-center text-white shadow-sm',
        size === 'lg' ? 'w-12 h-12 rounded-xl' : 'w-10 h-10 rounded-[10px]',
      )}
      style={{ backgroundColor: color }}
    >
      <Icon className={size === 'lg' ? 'w-7 h-7' : 'w-6 h-6'} />
    </span>
  );
}
