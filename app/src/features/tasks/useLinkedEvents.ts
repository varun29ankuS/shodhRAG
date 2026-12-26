import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { calendarApi, useCalendarStatus } from '../connectors/calendarApi';
import type { CalendarStatus } from '../connectors/calendarModel';
import type { LinkedEvent } from './linkedEvents';

/** How often the calendar on screen looks for newer copies (the backend fetches old ones only). */
const LOOK_AGAIN_MS = 15 * 60_000;

export interface LinkedEventsState {
  events: LinkedEvent[];
  /** False when a calendar holds more than is shown. */
  complete: boolean;
  error: string | null;
  /** `null` while loading, and when no calendar is linked nothing is shown of it. */
  status: CalendarStatus | null;
  now: number;
  refresh: () => Promise<void>;
}

/** The linked calendars' events from `from` to `to` (`YYYY-MM-DD`), kept current while shown. */
export function useLinkedEvents(from: string, to: string): LinkedEventsState {
  const { status, setStatus, now } = useCalendarStatus();
  const [found, setFound] = useState<{ events: LinkedEvent[]; complete: boolean }>({ events: [], complete: true });
  const [error, setError] = useState<string | null>(null);
  const [round, setRound] = useState(0);
  const any = (status?.calendars.length ?? 0) > 0;

  // Each new status may bring a newer copy, a name or a colour.
  useEffect(() => {
    if (!any) {
      setFound({ events: [], complete: true });
      setError(null);
      return;
    }
    let current = true;
    invoke<{ events: LinkedEvent[]; complete: boolean }>('linked_calendar_events', { from, to })
      .then(next => {
        if (!current) return;
        setFound(next);
        setError(null);
      })
      .catch(err => {
        if (current) setError(String(err));
      });
    return () => {
      current = false;
    };
  }, [any, from, to, status, round]);

  useEffect(() => {
    if (!any) return;
    const timer = window.setInterval(() => {
      if (!document.hidden) setRound(n => n + 1);
    }, LOOK_AGAIN_MS);
    return () => window.clearInterval(timer);
  }, [any]);

  const refresh = useCallback(async () => setStatus(await calendarApi.refresh()), [setStatus]);
  return { ...found, error, status, now, refresh };
}
