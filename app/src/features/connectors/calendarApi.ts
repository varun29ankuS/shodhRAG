/** Tauri commands of linked calendars (`connectors/calendar.rs`). */
import { invoke } from '@tauri-apps/api/core';
import { VIEW_CACHE_KEYS } from '../../lib/viewCache';
import { CALENDAR_STATUS_EVENT, type CalendarColour, type CalendarStatus } from './calendarModel';
import { useConnectorStatus, type StatusSource } from './useConnectorStatus';

const SOURCE: StatusSource = {
  cache: VIEW_CACHE_KEYS.calendarStatus,
  read: () => invoke<CalendarStatus>('linked_calendars_status'),
  event: CALENDAR_STATUS_EVENT,
};

export const useCalendarStatus = () => useConnectorStatus<CalendarStatus>(SOURCE);

export const calendarApi = {
  /** The pasted address goes to the password store; no command gives it back. */
  add: (address: string) => invoke<CalendarStatus>('linked_calendars_add', { address }),
  replaceAddress: (id: string, address: string) => invoke<CalendarStatus>('linked_calendars_replace_address', { id, address }),
  change: (id: string, edit: { name: string; colour: CalendarColour; remindMinutes: number | null }) =>
    invoke<CalendarStatus>('linked_calendars_change', { id, edit }),
  remove: (id: string) => invoke<CalendarStatus>('linked_calendars_remove', { id }),
  refresh: () => invoke<CalendarStatus>('linked_calendars_refresh'),
};
