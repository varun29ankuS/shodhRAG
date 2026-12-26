/**
 * Settings → General → Daily review: when it last ran or will first run, and the model's help
 * with it: one model call a day, off until the user turns it on.
 *
 * Pure (no React, no Tauri) so Node runs its tests (`app/tests/reviewSettings.test.ts`).
 */
import { formatDate, pluralCategory } from '../../i18n/format.ts';
import { tr } from '../../i18n/tr.ts';
import { reviewTime } from './review.ts';
import type { ReviewToday } from './review.ts';

export type HelpBlock = 'local_only' | 'no_model' | 'unusable';

/** `review/help.rs::ReviewSettings`. */
export interface ReviewSettings {
  modelPass: boolean;
  /** The automations' model, by name; null when none can be used now. */
  model: string | null;
  sharesChat: boolean;
  /** Who receives the issues' titles and details; null: they stay on this computer. */
  sentTo: string | null;
  blocked: HelpBlock | null;
}

const BLOCKS: readonly HelpBlock[] = ['local_only', 'no_model', 'unusable'];

const text = (value: unknown) => (typeof value === 'string' && value.trim() !== '' ? value : null);

/** The command's answer, or null when it is not one. */
export function parseReviewSettings(value: unknown): ReviewSettings | null {
  if (typeof value !== 'object' || value === null) return null;
  const v = value as Record<string, unknown>;
  if (typeof v.modelPass !== 'boolean' || typeof v.sharesChat !== 'boolean') return null;
  // A block this build does not know still keeps the model from helping.
  const blocked = v.blocked === null || v.blocked === undefined ? null : BLOCKS.includes(v.blocked as HelpBlock) ? v.blocked as HelpBlock : 'unusable';
  return { modelPass: v.modelPass, model: text(v.model), sharesChat: v.sharesChat, sentTo: text(v.sentTo), blocked };
}

export type SettingsStatus = 'ready' | 'saving' | 'failed';

export interface HelpSwitch {
  checked: boolean;
  /** One that cannot run can still be turned off. */
  disabled: boolean;
  /** Under the switch's name: what it spends, or why it cannot run. */
  line: string;
  /** Settings → Model is where to put that right. */
  toModels: boolean;
  /** Once on: the model asked, and whether its limit is chat's too. */
  model: string | null;
  /** Where the issues' titles go, when they leave this computer: said before it is turned on too. */
  sends: string | null;
  saving: boolean;
  problem: string | null;
}

export function helpSwitch(settings: ReviewSettings, status: SettingsStatus): HelpSwitch {
  const { blocked, model, modelPass, sentTo, sharesChat } = settings;
  const line = blocked === 'local_only' ? tr('settings.review.offLocalOnly')
    : blocked === 'no_model' ? tr('settings.review.needsAModel')
      : blocked === 'unusable' ? tr('settings.review.modelUnusable')
        : tr('settings.review.oneCallADay');
  return {
    checked: modelPass,
    disabled: status === 'saving' || (blocked !== null && !modelPass),
    line,
    toModels: blocked === 'no_model' || blocked === 'unusable',
    model: blocked || !modelPass || !model ? null : sharesChat ? tr('settings.review.sharesChat', { model }) : model,
    sends: blocked || !sentTo ? null : tr('settings.review.sendsTo', { provider: sentTo }),
    saving: status === 'saving',
    problem: status === 'failed' ? tr('settings.review.couldNotSave') : null,
  };
}

const DAY_MS = 24 * 60 * 60 * 1000;
const clock = (at: Date) => formatDate(at, { hour: '2-digit', minute: '2-digit' });

/** "Checks your tasks at 09:00", its hour (`review/mod.rs`) written as every other time here. */
export function checksTasks(): string {
  return tr('settings.review.checksTasks', { time: clock(new Date(2000, 0, 1, 9)) });
}

/** "First review at 09:00": the time alone when it is the next one, else its day too. */
function firstReview(nextAt: string | null, now: Date): string | null {
  const at = nextAt ? new Date(nextAt) : null;
  if (!at || Number.isNaN(at.getTime())) return null;
  const soon = at.getTime() - now.getTime() < DAY_MS;
  const time = soon ? clock(at) : reviewTime(nextAt, now);
  return tr('settings.review.firstReview', { time });
}

function found(today: ReviewToday): string {
  if (today.state === 'skipped') return tr('settings.review.nothingToReview');
  if (today.total === 0) return tr('settings.review.nothingToFix');
  return pluralCategory(today.total) === 'one'
    ? tr('tasks.review.suggestion', { count: today.total })
    : tr('tasks.review.suggestions', { count: today.total });
}

/** When the review last ran and what it found, or when the first one runs; null when neither is known. */
export function lastReview(today: ReviewToday, now: Date): string | null {
  switch (today.state) {
    case 'never': return firstReview(today.nextAt, now);
    case 'running': return tr('tasks.review.checking');
    case 'failed': return tr('tasks.review.couldNotRun');
    default: {
      const time = reviewTime(today.finishedAt, now);
      return time ? tr('settings.review.lastReview', { time, found: found(today) }) : null;
    }
  }
}
