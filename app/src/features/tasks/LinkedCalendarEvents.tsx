import React, { useState } from 'react';
import { openUrl } from '@tauri-apps/plugin-opener';
import { ExternalLink, RefreshCw } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { tr } from '../../i18n/tr';
import { COLOUR_VALUE, needsAddress, oldestUpdate, updatedText } from '../connectors/calendarModel';
import { requestConnectorPage } from '../connectors/navigation';
import { eventMark } from '../beside/marks';
import { linkedTime, type LinkedEvent } from './linkedEvents';
import type { LinkedEventsState } from './useLinkedEvents';

const BUTTON =
  'inline-flex items-center gap-1 h-7 px-2 rounded-lg text-caption text-shodh-text-secondary hover:bg-shodh-raised disabled:opacity-50 transition-colors duration-micro focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

/** How current the linked calendars are, and the one thing to do about it. */
export function LinkedCalendarsLine({ linked }: { linked: LinkedEventsState }) {
  const [busy, setBusy] = useState(false);
  const { status, error, complete, now } = linked;
  if (!status || status.calendars.length === 0) return null;
  const failing = status.localOnly ? undefined : status.calendars.find(c => c.problem);
  const manage = () => {
    requestConnectorPage({ connector: 'calendar', tab: null });
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'connectors' }));
  };
  const refresh = async () => {
    setBusy(true);
    try {
      await linked.refresh();
    } catch (err) {
      notify.error(tr('connectors.page.refreshFailed'), { description: String(err) });
    } finally {
      setBusy(false);
    }
  };
  const text = error
    ? tr('tasks.linked.failed')
    : failing
      ? `${failing.name}: ${failing.problem?.text}`
      : [updatedText(oldestUpdate(status.calendars), now), complete ? null : tr('tasks.linked.incomplete')].filter(Boolean).join(' · ');
  return (
    <div className="flex items-center gap-2 pt-2 shrink-0 text-caption text-shodh-text-muted" data-testid="linked-calendars-line">
      <span role="status" title={tr('connectors.calendar.slow')} className={cn('min-w-0 truncate', (error || failing) && 'text-shodh-warning')}>
        {text}
      </span>
      {failing?.problem && needsAddress(failing.problem.kind) ? (
        <button type="button" className={BUTTON} onClick={manage}>
          {tr('connectors.calendar.newAddress')}
        </button>
      ) : (
        !status.localOnly && (
          <button type="button" className={BUTTON} disabled={busy} onClick={() => void refresh()}>
            <RefreshCw className={cn('w-3 h-3', busy && 'animate-spin motion-reduce:animate-none')} aria-hidden="true" /> {tr('connectors.page.refresh')}
          </button>
        )
      )}
    </div>
  );
}

/** A linked event of the selected day: opens in place, to read only. */
function LinkedEventRow({ event, day }: { event: LinkedEvent; day: string }) {
  const [open, setOpen] = useState(false);
  const facts = [event.place, event.people.join(', '), event.description].filter(Boolean);
  const marks = [event.tentative && tr('tasks.linked.tentative'), !event.busy && tr('tasks.linked.free'), event.zoneUnknown && tr('tasks.linked.zoneUnknown')].filter(Boolean);
  return (
    <li data-agent-item={eventMark(event.id, event.calendarId)} className="rounded-lg border border-shodh-border border-s-[3px] bg-shodh-surface" style={{ borderInlineStartColor: COLOUR_VALUE[event.colour] }}>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(o => !o)}
        className="w-full flex flex-col px-3 py-2 text-start rounded-lg hover:bg-shodh-raised transition-colors duration-micro focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <span className={cn('text-small text-shodh-text', !open && 'truncate')}>{event.title || tr('tasks.linked.untitled')}</span>
        <span className="text-caption text-shodh-text-faint truncate">
          {linkedTime(event, day)} · {event.calendar}
        </span>
      </button>
      {open && (
        <div className="px-3 pb-2.5 flex flex-col gap-1.5 text-caption text-shodh-text-secondary">
          {marks.length > 0 && <p className="m-0">{marks.join(' · ')}</p>}
          {facts.map((fact, i) => (
            <p key={i} className="m-0 whitespace-pre-wrap break-words max-h-48 overflow-y-auto scrollbar-thin">
              {fact}
            </p>
          ))}
          <p className="m-0 text-shodh-text-faint">{tr('tasks.linked.readOnly')}</p>
          {event.link && (
            <button
              type="button"
              className={cn(BUTTON, 'self-start -ms-2')}
              title={event.link}
              onClick={() => void openUrl(event.link as string).catch(err => notify.error(tr('connectors.page.linkFailed'), { description: String(err) }))}
            >
              <ExternalLink className="w-3 h-3" aria-hidden="true" /> {tr('tasks.linked.open')}
            </button>
          )}
        </div>
      )}
    </li>
  );
}

/** The selected day's linked events, apart from Shodh's own. */
export function LinkedDayEvents({ events, day }: { events: readonly LinkedEvent[]; day: string }) {
  if (events.length === 0) return null;
  return (
    <div className="flex flex-col gap-1.5">
      <h3 className="text-caption font-semibold uppercase tracking-[0.08em] text-shodh-text-faint">{tr('tasks.linked.title')}</h3>
      <ul className="flex flex-col gap-1.5">
        {events.map(event => (
          <LinkedEventRow key={`${event.calendarId}:${event.id}`} event={event} day={day} />
        ))}
      </ul>
    </div>
  );
}
