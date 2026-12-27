import React from 'react';
import { AtSign } from 'lucide-react';
import { cn } from '../../lib/utils';
import calendar from '../../assets/google-calendar.png';
import gmail from '../../assets/gmail.png';
import tally from '../../assets/tallyprime.svg';
import zotero from '../../assets/zotero.png';

/*
 * The services' own logos, used only to say "this connects to …". Each is its owner's file,
 * copied unaltered to `src/assets` on 2026-12-27 and only ever resized: never recoloured,
 * cropped or turned, in light and dark themes alike, on a white plate, and always next to
 * the service's name.
 *
 * gmail.png            www.gstatic.com/images/branding/productlogos/gmail_2026/v2/web-64dp/logo_gmail_2026_color_2x_web_64dp.png
 * google-calendar.png  www.gstatic.com/images/branding/productlogos/calendar_2026/v2/web-64dp/logo_calendar_2026_color_2x_web_64dp.png
 * zotero.png           www.zotero.org/support/_media/logo/zotero_128x128x32.png (from zotero.org/support/brand)
 * tallyprime.svg       resources.tallysolutions.com/wp-content/themes/tally/assets/images/prime-logo/tally-prime-vertical-logo-no-bg.svg
 *
 * Gmail and Google Calendar are trademarks of Google LLC, Zotero of the Corporation for
 * Digital Scholarship, and Tally and TallyPrime of Tally Solutions Private Limited. Shodh is
 * not affiliated with or endorsed by any of them.
 *
 * "Other email" is no one company's, so it has a sign of Shodh's own.
 */
export type SignedService = 'gmail' | 'email' | 'calendar' | 'zotero' | 'tally';

const LOGO: Record<SignedService, string | null> = { gmail, email: null, calendar, zotero, tally };

export function isSignedService(connector: string): connector is SignedService {
  return Object.prototype.hasOwnProperty.call(LOGO, connector);
}

/** The bare logo, sized by `className`. Decorative: the name is always next to it. */
export function ServiceSign({ service, className }: { service: SignedService; className?: string }) {
  const logo = LOGO[service];
  if (!logo) return <AtSign aria-hidden="true" className={cn('text-[#4c6ef5]', className)} />;
  return <img src={logo} alt="" aria-hidden="true" draggable={false} className={className} />;
}

/** The logo on a white plate, at the other connectors' sizes, so the tiles line up. */
export function ServiceMark({ service, size = 'md' }: { service: SignedService; size?: 'md' | 'lg' }) {
  // TallyPrime's logo is two lines of lettering: it fills the plate to stay readable.
  const mark = service === 'tally'
    ? { md: 'w-9 h-9', lg: 'w-11 h-11' }[size]
    : { md: 'w-6 h-6', lg: 'w-7 h-7' }[size];
  return (
    <span
      aria-hidden="true"
      data-service-mark={service}
      className={cn(
        'shrink-0 inline-flex items-center justify-center bg-white border border-black/10 dark:border-white/10 shadow-sm',
        size === 'lg' ? 'w-12 h-12 rounded-xl' : 'w-10 h-10 rounded-[10px]',
      )}
    >
      <ServiceSign service={service} className={mark} />
    </span>
  );
}
