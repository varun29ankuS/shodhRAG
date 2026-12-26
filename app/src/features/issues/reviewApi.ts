/** The daily review's commands (`app/src-tauri/src/review/commands.rs`), by their literal names. */
import { invoke } from '@tauri-apps/api/core';
import { tr } from '../../i18n/tr';
import { parseFinding, parseReview } from './review';
import type { ReviewFinding, ReviewToday } from './review';
import { parseReviewSettings } from './reviewSettings';
import type { ReviewSettings } from './reviewSettings';

/** Emitted, with no payload, when a review starts or ends and after every change to its findings. */
export const REVIEW_CHANGED_EVENT = 'review-changed';

function known<T>(value: T | null): T {
  if (value === null) throw new Error(tr('tasks.review.unreadable'));
  return value;
}

/** The latest review and its open findings. */
export async function reviewToday(): Promise<ReviewToday> {
  return known(parseReview(await invoke<unknown>('review_today')));
}

/** Makes the finding's change: `applied`, or `stale` with nothing written. */
export async function reviewApply(findingId: string): Promise<ReviewFinding> {
  return known(parseFinding(await invoke<unknown>('review_apply', { findingId })));
}

/** Puts back what Apply changed. */
export async function reviewUnapply(findingId: string): Promise<ReviewFinding> {
  return known(parseFinding(await invoke<unknown>('review_unapply', { findingId })));
}

/** Hides the finding for 14 days. */
export async function reviewDismiss(findingId: string): Promise<ReviewFinding> {
  return known(parseFinding(await invoke<unknown>('review_dismiss', { findingId })));
}

/** Brings a hidden finding back. */
export async function reviewUndismiss(findingId: string): Promise<ReviewFinding> {
  return known(parseFinding(await invoke<unknown>('review_undismiss', { findingId })));
}

/** The model help's switch, and what it means with the automations' model now. */
export async function reviewSettingsGet(): Promise<ReviewSettings> {
  return known(parseReviewSettings(await invoke<unknown>('review_settings_get')));
}

/** Turns the model's help with the review on or off. */
export async function reviewSettingsSet(modelPass: boolean): Promise<ReviewSettings> {
  return known(parseReviewSettings(await invoke<unknown>('review_settings_set', { modelPass })));
}

/** Makes the review due now. */
export async function reviewRunNow(): Promise<void> {
  await invoke('review_run_now');
}
