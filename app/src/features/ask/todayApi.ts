/** The start screen's brief (`today_brief.rs`), and what makes it out of date. */
import { invoke } from '@tauri-apps/api/core';
import { rowsOf } from './today';
import type { TodayRow } from './today';
import { PROPOSALS_CHANGED_EVENT } from './proposalApi';
import { CONVERSATION_CHANGED_EVENT } from '../../hooks/conversationSync';
import { WHATS_NEW_CHANGED_EVENT } from '../whatsNew/api';
import { AUTOMATIONS_CHANGED_EVENT } from '../automations/api';

/** Each says that something a row counts was written. */
export const TODAY_EVENTS: readonly string[] = [
  'calendar-changed',
  PROPOSALS_CHANGED_EVENT,
  CONVERSATION_CHANGED_EVENT,
  WHATS_NEW_CHANGED_EVENT,
  AUTOMATIONS_CHANGED_EVENT,
];

export async function todayBrief(): Promise<TodayRow[]> {
  return rowsOf(await invoke<unknown>('today_brief'));
}

/** Whether the block is drawn as on a new install (the views tour's `today-empty` scene). */
let asNew = false;
const listeners = new Set<() => void>();

export function showTodayAsNew(on: boolean): void {
  if (asNew === on) return;
  asNew = on;
  listeners.forEach(tell => tell());
}

export const todayAsNew = (): boolean => asNew;

export function subscribeTodayAsNew(tell: () => void): () => void {
  listeners.add(tell);
  return () => {
    listeners.delete(tell);
  };
}
