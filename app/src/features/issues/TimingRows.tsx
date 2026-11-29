/**
 * The issue page's Reminder and Repeat as label and value rows, like its other properties:
 * a click opens the same popover with their choices. A reminder can also be typed as a
 * date and time; a repeat says its state on one line under it, with its actions.
 */
import React from 'react';
import { InfoPopover } from '../../components/ui/InfoPopover';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { openInTasks } from '../tasks/openInTasks';
import { nextRing, presetReminder, REMINDER_PRESETS, reminderChoice, reminderLabel, reminderStatus } from '../tasks/reminders';
import { ACTION_LABELS, actionsOf, optionIdOf, optionsFromDue, parseDue, seriesState, slotText } from '../tasks/repeat';
import type { RepeatChoice } from '../tasks/repeat';
import { repeatClear, repeatDecide, repeatSet } from '../tasks/repeatApi';
import type { RepeatState } from '../tasks/RepeatField';
import type { TodoItem } from '../tasks/types';
import { PropertyPopover } from './PropertyPopover';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

/** One property row: its label, its value as a button, and its popover when open. */
export function PropertyRowShell({ label, value, disabledTitle, open, onOpen, extra, children }: {
  label: string;
  value: string;
  /** Set when the row cannot be changed now, saying why. */
  disabledTitle?: string;
  open: boolean;
  onOpen: () => void;
  /** Beside the label (an info button). */
  extra?: React.ReactNode;
  /** The popover, drawn while open. */
  children?: React.ReactNode;
}) {
  return (
    <div className="relative flex items-center gap-2 min-w-0">
      <span className="w-20 shrink-0 flex items-center gap-1 min-w-0">
        <span className="text-caption text-shodh-text-muted truncate" title={label}>{label}</span>
        {extra}
      </span>
      <button
        type="button"
        disabled={disabledTitle !== undefined}
        onClick={onOpen}
        aria-expanded={open}
        title={disabledTitle ?? value}
        className={cn('flex-1 min-w-0 h-7 px-1.5 rounded-md inline-flex items-center gap-1.5 text-small text-shodh-text hover:bg-shodh-raised disabled:opacity-60 disabled:hover:bg-transparent', FOCUS_RING)}
      >
        <span className="truncate" title={value}>{value}</span>
      </button>
      {open && children}
    </div>
  );
}

/** A typed reminder: `YYYY-MM-DD HH:MM` (or with a `T`), as stored. */
function typedReminder(text: string): string | null {
  const m = /^(\d{4}-\d{2}-\d{2})[ T](\d{1,2}):(\d{2})$/.exec(text.trim());
  if (!m) return null;
  return `${m[1]}T${m[2].padStart(2, '0')}:${m[3]}`;
}

export function ReminderRow({ task, open, onOpen, onClose, onChange }: {
  task: TodoItem;
  open: boolean;
  onOpen: () => void;
  onClose: () => void;
  /** The new reminder (`YYYY-MM-DDTHH:MM`), or null to remove it. */
  onChange: (reminder: string | null) => void;
}) {
  const ring = nextRing(task);
  const status = reminderStatus(task);
  const value = status === 'none' || !ring ? tr('tasks.timingRows.noReminder')
    : status === 'rang' ? tr('tasks.timingRows.rang')
      : status === 'snoozed' ? tr('tasks.timingRows.snoozedUntil', { when: reminderLabel(ring) })
        : reminderLabel(ring);
  const presets = REMINDER_PRESETS
    .map(p => ({ preset: p, at: presetReminder(task.dueDate, p) }))
    .filter((p): p is { preset: (typeof REMINDER_PRESETS)[number]; at: string } => p.at !== null);
  const pick = (choice: string) => {
    if (choice === 'none') {
      if (task.reminder) onChange(null);
      return;
    }
    const at = choice.startsWith('at:') ? choice.slice(3) : presets.find(p => p.preset.id === choice)?.at ?? null;
    if (at && at !== task.reminder) onChange(at);
  };
  return (
    <PropertyRowShell label={tr('tasks.timingRows.reminder')} value={value} open={open} onOpen={onOpen}>
      <PropertyPopover
        className="absolute top-8 end-0"
        title={tr('tasks.timingRows.reminder')}
        options={[
          { value: 'none', label: tr('tasks.timingRows.noReminder') },
          ...presets.map(p => ({ value: p.preset.id, label: p.preset.label })),
        ]}
        selected={[status === 'none' ? 'none' : reminderChoice(task.reminder, task.dueDate)]}
        create={text => {
          const at = typedReminder(text);
          return at ? { value: `at:${at}`, label: reminderLabel(at) } : null;
        }}
        onPick={pick}
        onClose={onClose}
      />
    </PropertyRowShell>
  );
}

export function RepeatRow({ task, repeat, open, onOpen, onClose }: {
  task: TodoItem;
  repeat: RepeatState;
  open: boolean;
  onOpen: () => void;
  onClose: () => void;
}) {
  const { view, busy, error, run } = repeat;
  const due = parseDue(task.dueDate);
  const options = optionsFromDue(task.dueDate);
  const selected = optionIdOf(view?.schedule, options);
  const state = seriesState(view, due !== null);
  const slot = slotText(view, due !== null, due?.allDay ?? false);
  const actions = actionsOf(state, view);
  const value = view?.label ?? options.find(o => o.id === selected)?.label ?? tr('tasks.timingRows.doesNotRepeat');
  const line = error ?? [slot.word, slot.text].filter(Boolean).join(' ');

  const pick = (id: string) => {
    if (id === selected) return;
    const option = options.find(o => o.id === id);
    if (!option) return;
    void run('menu', () => (option.schedule ? repeatSet(task.id, option.schedule) : repeatClear(task.id)));
  };
  const act = (action: ReturnType<typeof actionsOf>[number]) => {
    if (!view) return;
    if (action === 'open_latest') openInTasks({ taskId: view.latestTaskId });
    else if (action === 'resume') void run(action, () => repeatSet(task.id, view.schedule));
    else void run(action, () => repeatDecide(view.jobId, action as RepeatChoice));
  };

  return (
    <div className="flex flex-col gap-0.5 min-w-0">
      <PropertyRowShell
        label={tr('tasks.timingRows.repeat')}
        value={value}
        disabledTitle={state === 'no-due' ? tr('tasks.timingRows.setADueDateFirst') : busy !== null ? value : undefined}
        open={open}
        onOpen={onOpen}
        extra={(
          <InfoPopover label={tr('tasks.timingRows.aboutRepeat')} title={tr('tasks.timingRows.repeat')}>
            <p>{slot.tooltip}</p>
          </InfoPopover>
        )}
      >
        <PropertyPopover
          className="absolute top-8 end-0"
          title={tr('tasks.timingRows.repeat')}
          options={options.map(o => ({ value: o.id, label: o.label }))}
          selected={[selected]}
          onPick={pick}
          onClose={onClose}
        />
      </PropertyRowShell>
      <p aria-live="polite" title={line || undefined} className={line ? cn('ps-[5.5rem] text-caption truncate', error ? 'text-shodh-error' : 'text-shodh-text-muted') : 'sr-only'}>
        {line}
      </p>
      {actions.length > 0 && (
        <div className="ps-[5.5rem] flex items-center gap-1.5 flex-wrap" role="group" aria-label={tr('tasks.timingRows.repeat')}>
          {actions.map(action => (
            <button
              key={action}
              type="button"
              disabled={busy !== null}
              onClick={() => act(action)}
              className={cn('h-7 px-2 rounded-md border border-shodh-border text-caption text-shodh-text hover:bg-shodh-raised disabled:opacity-60', FOCUS_RING)}
            >
              {ACTION_LABELS[action]}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
