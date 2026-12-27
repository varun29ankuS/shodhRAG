import React from 'react';
import { cn } from '../../lib/utils';
import icon from '../../assets/google-drive.png';

/*
 * The Google Drive product icon, used only to say "this connects to Google Drive".
 *
 * Source: Google's own file, copied unaltered to `src/assets/google-drive.png`:
 * https://www.gstatic.com/images/branding/productlogos/drive_2026/v2/web-64dp/logo_drive_2026_color_2x_web_64dp.png
 * (128 by 128 pixels, fetched 2026-12-27). It is only ever resized: never recoloured,
 * cropped or turned, in light and dark themes alike, on a white plate, and always next to
 * the words "Google Drive".
 *
 * Google Drive is a trademark of Google LLC. Shodh is not affiliated with or endorsed by
 * Google.
 */

/** The bare icon, sized by `className`. Decorative: the name "Google Drive" is always next to it. */
export function DriveLogo({ className }: { className?: string }) {
  return <img src={icon} alt="" aria-hidden="true" draggable={false} className={className} />;
}

/** The icon on a white plate, matching the other connectors' sizes, so the tiles line up. */
export function DriveMark({ size = 'md' }: { size?: 'md' | 'lg' }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        'shrink-0 inline-flex items-center justify-center bg-white border border-black/10 dark:border-white/10 shadow-sm',
        size === 'lg' ? 'w-12 h-12 rounded-xl' : 'w-10 h-10 rounded-[10px]',
      )}
    >
      <DriveLogo className={size === 'lg' ? 'w-7 h-7' : 'w-6 h-6'} />
    </span>
  );
}
