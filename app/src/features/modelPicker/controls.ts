/**
 * The controls of Settings → Model (buttons, fields, the focus ring), shared by its parts.
 */
import { cn } from '../../lib/utils';

export const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

export const BUTTON = cn(
  'inline-flex items-center justify-center gap-1.5 h-8 px-3 rounded-lg border border-shodh-border bg-shodh-raised text-small font-medium text-shodh-text whitespace-nowrap hover:bg-shodh-raised-2 active:scale-[0.98] transition-colors duration-micro disabled:opacity-50 disabled:pointer-events-none',
  FOCUS_RING,
);

export const PRIMARY_BUTTON = cn(
  'inline-flex items-center justify-center gap-1.5 h-8 px-3 rounded-lg bg-shodh-accent text-small font-semibold text-shodh-on-accent whitespace-nowrap hover:bg-shodh-accent-hover active:scale-[0.98] transition-colors duration-micro disabled:opacity-50 disabled:pointer-events-none',
  FOCUS_RING,
);

export const INPUT = cn(
  'h-9 px-2.5 rounded-lg border border-shodh-border bg-shodh-ground text-small text-shodh-text placeholder:text-shodh-text-faint',
  FOCUS_RING,
);
