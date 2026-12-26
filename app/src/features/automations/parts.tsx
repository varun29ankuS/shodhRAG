/**
 * What an automation's row and its editor share: the button and field styles, the widths of
 * the row's columns (the day names above them line up by the same ones), the line, the
 * on/off switch and the icon of what starts it.
 */
import type React from 'react';
import { Clock, FileText, Folder, Hand } from 'lucide-react';
import { cn } from '../../lib/utils';
import { formatDate } from '../../i18n/format';
import type { EventTrigger, Schedule } from './model';
import { PAST_DAYS, SHOWN_DAYS, midnight, position, windowStart } from './timeline';
import type { Line } from './timeline';

export const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

const BUTTON = cn(
  'h-8 px-3 inline-flex items-center justify-center gap-1.5 rounded-lg text-small whitespace-nowrap shrink-0 transition-colors duration-micro disabled:opacity-50',
  FOCUS_RING,
);
export const QUIET = cn(BUTTON, 'bg-shodh-raised text-shodh-text-secondary hover:bg-shodh-pressed hover:text-shodh-text');
export const PRIMARY = cn(BUTTON, 'bg-shodh-accent text-shodh-on-accent font-semibold hover:bg-shodh-accent-hover');
export const FIELD = cn('rounded-lg bg-shodh-raised px-3 text-body text-shodh-text placeholder:text-shodh-text-muted', FOCUS_RING);

/** The row's columns. The line needs room for its days' names: in a narrow window it goes, and the name has it. */
export const NAME_COLUMN = 'min-w-0 flex-1 [@media(min-width:1000px)]:flex-none [@media(min-width:1000px)]:w-44 [@media(min-width:1100px)]:w-60';
export const LINE_COLUMN = 'hidden [@media(min-width:1000px)]:block flex-1 min-w-0';
export const STATUS_COLUMN = 'w-32 shrink-0';
export const SWITCH_COLUMN = 'w-9 shrink-0';
export const ROW_GAP = 'gap-5';

/** The eight days over the lines. */
export function DayNames({ now }: { now: number }) {
  const start = windowStart(now);
  return (
    <div className={cn('flex items-center px-4 text-caption text-shodh-text-muted', ROW_GAP)} aria-hidden="true">
      <span className={NAME_COLUMN} />
      <span className={LINE_COLUMN}>
        <span className="grid grid-cols-8 text-center">
          {Array.from({ length: SHOWN_DAYS }, (_, i) => (
            <span key={i} className={cn(i === PAST_DAYS && 'font-semibold text-shodh-text')}>
              {i === PAST_DAYS ? 'Today' : formatDate(midnight(start, i), { weekday: 'short' })}
            </span>
          ))}
        </span>
      </span>
      <span className={STATUS_COLUMN} />
      <span className={SWITCH_COLUMN} />
    </div>
  );
}

/**
 * One automation's eight days (`.automation-line` in index.css). Decorative: the same facts
 * are in the row's words and in its list of runs.
 */
export function LineOfDays({ line, now, off = false, draft = false }: { line: Line; now: number; off?: boolean; draft?: boolean }) {
  const at = (percent: number) => ({ '--at': `${percent}%` }) as React.CSSProperties;
  return (
    <span className="automation-line" data-off={off || undefined} data-draft={draft || undefined} style={at(position(now, windowStart(now)))} aria-hidden="true">
      <span className="automation-rail" data-stream={(line.stream && !off) || undefined} />
      <span className="automation-past" />
      {line.marks.map(mark => (
        <span key={mark.key} className="automation-mark" data-kind={mark.kind} style={at(mark.at)} title={mark.title} />
      ))}
    </span>
  );
}

export function StartIcon({ schedule, trigger }: { schedule: Schedule | null; trigger: EventTrigger | null }) {
  const Icon = schedule ? Clock : trigger?.kind === 'files_added' ? Folder : trigger ? FileText : Hand;
  return <Icon className="w-4 h-4 shrink-0 text-shodh-text-muted" aria-hidden="true" />;
}

/** On or off, in neutral colours: orange and amber are kept for runs and what needs the user. */
export function OnSwitch({ name, on, disabled, onChange }: { name: string; on: boolean; disabled: boolean; onChange: () => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={name}
      title={on ? 'Turn off' : 'Turn on'}
      disabled={disabled}
      onClick={onChange}
      className={cn('target-24 relative w-9 h-5 shrink-0 rounded-full transition-colors duration-panel disabled:opacity-50', on ? 'bg-shodh-text-secondary' : 'bg-shodh-pressed', FOCUS_RING)}
    >
      <span
        aria-hidden="true"
        className={cn('absolute top-[3px] w-3.5 h-3.5 rounded-full transition-[inset-inline-start,background-color] duration-panel ease-standard', on ? 'start-[19px] bg-shodh-ground' : 'start-[3px] bg-shodh-text-muted')}
      />
    </button>
  );
}
