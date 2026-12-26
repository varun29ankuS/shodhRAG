/**
 * A new automation, or a change to one, edited where its row is: the name in the row
 * itself, when it runs and where as one sentence, the instruction, and what a run costs.
 * The row's line shows the runs the sentence would give. Nothing is saved until Save.
 */
import { useEffect, useId, useRef, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import type { WorkspaceListing } from '../workspaces/types';
import { noticesApi } from '../notices/api';
import { automationsApi, errorText } from './api';
import { DEFAULT_WHEN, WEEK_DAYS, WEEK_DAY_LABELS, estimateText, formOf, isEventKind, plannedCalls, planOf } from './model';
import type { Automation, FormPrefill, Given, Run, WhenForm, WhenKind } from './model';
import { FIELD, FOCUS_RING, LINE_COLUMN, LineOfDays, NAME_COLUMN, PRIMARY, QUIET, ROW_GAP, STATUS_COLUMN, SWITCH_COLUMN, StartIcon } from './parts';
import { lineOf, nextAfter, nextWords, scheduleWords } from './timeline';

/** Something the form's When can name: a watched folder, a paper alert. */
export interface Choice {
  id: string;
  name: string;
}

const WHEN_LABELS: Record<WhenKind, string> = {
  daily: 'Every day',
  weekdays: 'Weekdays',
  weekly: 'Every week',
  monthly: 'Every month',
  every_hours: 'Every few hours',
  files_added: 'When files arrive',
  paper_found: 'When an alert finds papers',
  manual: 'When I start it',
};

/** The one chosen stays listed even when it is gone. */
const listed = (choices: Choice[], id: string): Choice[] =>
  id && !choices.some(c => c.id === id) ? [{ id, name: 'No longer there' }, ...choices] : choices;

export function AutomationEditor({ initial, prefill, given, runs, now, workspaces, folders, alerts, onSaved, onCancel }: {
  initial: Automation | null;
  /** What a new automation's form opens with (words, a template, a skill). */
  prefill: FormPrefill | null;
  /** When it runs as it stands: kept to the letter until the user changes it. */
  given: Given | null;
  runs: Run[];
  now: number;
  workspaces: WorkspaceListing[];
  /** The watched folders and paper alerts an automation can be started by. */
  folders: Choice[];
  alerts: Choice[];
  onSaved: (automation: Automation) => void;
  onCancel: () => void;
}) {
  const saysId = useId();
  const nameRef = useRef<HTMLInputElement>(null);
  const [name, setName] = useState(initial?.name ?? prefill?.name ?? '');
  const [instruction, setInstruction] = useState(initial?.instruction ?? prefill?.instruction ?? '');
  const [when, setWhen] = useState<WhenForm>(given ? formOf(given.schedule, given.trigger) : (prefill?.when ?? DEFAULT_WHEN));
  // A single date has no control of its own: it stays until another When is picked.
  const [once, setOnce] = useState(given?.schedule?.kind === 'once');
  const [workspaceId, setWorkspaceId] = useState(initial?.workspaceId ?? prefill?.workspaceId ?? '');
  const [saving, setSaving] = useState(false);
  const [note, setNote] = useState<string | null>(prefill?.note ?? null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => nameRef.current?.focus({ preventScroll: true }), []);

  const plan = once && given ? given : planOf(when, given, new Date(now).toISOString());
  const { schedule, trigger } = 'error' in plan ? { schedule: null, trigger: null } : plan;
  // Answering from what arrived alone only makes sense for a run that something brought.
  const answerOnly = (initial?.answerOnly ?? prefill?.answerOnly ?? false) && !once && isEventKind(when.kind);
  const next = schedule ? nextAfter(schedule, now) : null;
  const missing = 'error' in plan ? plan.error : !name.trim() ? 'Give it a name.' : !instruction.trim() ? 'Say what to do.' : null;
  const change = (patch: Partial<WhenForm>) => {
    setWhen(before => ({ ...before, ...patch }));
    setNote(null);
  };
  const save = async () => {
    if (missing || saving || 'error' in plan) return;
    setSaving(true);
    setError(null);
    // Read again: a repeat of every few hours starts from the moment it is saved.
    const final = once && given ? given : planOf(when, given, new Date().toISOString());
    if ('error' in final) return;
    const draft = { name, instruction, schedule: final.schedule, trigger: final.trigger, workspaceId: workspaceId || null, answerOnly };
    try {
      if (initial) onSaved(await automationsApi.update(initial.id, draft));
      else if (prefill?.noticeId) onSaved(await automationsApi.get(await noticesApi.accept(prefill.noticeId, draft)));
      else onSaved(await automationsApi.create(draft));
    } catch (e) {
      setError(errorText(e));
      setSaving(false);
    }
  };
  const timed = !once && when.kind !== 'manual' && when.kind !== 'every_hours' && !isEventKind(when.kind);
  const places = listed(workspaces.filter(w => !w.archived || w.id === workspaceId).map(w => ({ id: w.id, name: w.name })), workspaceId);
  return (
    <form
      aria-label={initial ? 'Change automation' : 'New automation'}
      onSubmit={e => {
        e.preventDefault();
        void save();
      }}
      onKeyDown={e => {
        if (e.key !== 'Escape' || saving) return;
        e.stopPropagation();
        onCancel();
      }}
    >
      <div className={cn('h-16 px-4 flex items-center', ROW_GAP)}>
        <span className={cn(NAME_COLUMN, 'flex items-center gap-3')}>
          <StartIcon schedule={schedule} trigger={trigger} />
          <input
            ref={nameRef}
            aria-label="Name"
            placeholder="Name"
            value={name}
            maxLength={80}
            onChange={e => setName(e.target.value)}
            className={cn(FIELD, 'h-9 w-full min-w-0 font-medium')}
          />
        </span>
        <span className={cn(LINE_COLUMN, 'h-full')}>
          <LineOfDays line={lineOf({ schedule, next, runs }, now)} now={now} draft />
        </span>
        <span className={cn(STATUS_COLUMN, 'text-small text-shodh-text-secondary tabular-nums')}>{nextWords(next, now)}</span>
        <span className={SWITCH_COLUMN} />
      </div>
      <div className="px-4 pt-1 pb-5 [@media(min-width:860px)]:ps-11 flex flex-col gap-3">
        <div className="flex flex-wrap items-center gap-2 text-body text-shodh-text-muted">
          <select
            aria-label="When"
            value={once ? 'once' : when.kind}
            onChange={e => {
              setOnce(false);
              change({ kind: e.target.value as WhenKind });
            }}
            className={cn(FIELD, 'h-9 max-w-full')}
          >
            {once && given?.schedule && <option value="once">{scheduleWords(given.schedule, now)}</option>}
            {(Object.keys(WHEN_LABELS) as WhenKind[]).map(kind => (
              <option key={kind} value={kind}>{WHEN_LABELS[kind]}</option>
            ))}
          </select>
          {!once && when.kind === 'files_added' && (
            <>
              <span>in</span>
              <select aria-label="Folder" value={when.sourceId} onChange={e => change({ sourceId: e.target.value })} className={cn(FIELD, 'h-9 max-w-64')}>
                <option value="">{folders.length === 0 ? 'No watched folder' : 'Pick a folder'}</option>
                {listed(folders, when.sourceId).map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
              </select>
            </>
          )}
          {!once && when.kind === 'paper_found' && (
            <select aria-label="Paper alert" value={when.alertId} onChange={e => change({ alertId: e.target.value })} className={cn(FIELD, 'h-9 max-w-64')}>
              <option value="">{alerts.length === 0 ? 'No paper alert' : 'Pick an alert'}</option>
              {listed(alerts, when.alertId).map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
            </select>
          )}
          {!once && when.kind === 'weekly' && (
            <span role="group" aria-label="Days" className="inline-flex gap-0.5 p-0.5 rounded-lg bg-shodh-raised">
              {WEEK_DAYS.map(day => {
                const on = when.days.includes(day);
                return (
                  <button
                    key={day}
                    type="button"
                    aria-pressed={on}
                    aria-label={WEEK_DAY_LABELS[day]}
                    title={WEEK_DAY_LABELS[day]}
                    onClick={() => change({ days: on ? when.days.filter(d => d !== day) : [...when.days, day] })}
                    className={cn('w-8 h-8 rounded-md text-small transition-colors duration-micro', on ? 'bg-shodh-text text-shodh-ground font-semibold' : 'text-shodh-text-muted hover:text-shodh-text', FOCUS_RING)}
                  >
                    {WEEK_DAY_LABELS[day][0]}
                  </button>
                );
              })}
            </span>
          )}
          {!once && when.kind === 'monthly' && (
            <>
              <span>on</span>
              <select aria-label="Day" value={String(when.day)} onChange={e => change({ day: e.target.value === 'last' ? 'last' : Number(e.target.value) })} className={cn(FIELD, 'h-9')}>
                {Array.from({ length: 31 }, (_, i) => i + 1).map(d => <option key={d} value={d}>day {d}</option>)}
                <option value="last">the last day</option>
              </select>
            </>
          )}
          {!once && when.kind === 'every_hours' && (
            <>
              <input
                type="number"
                aria-label="Hours"
                min={1}
                max={24}
                value={when.hours || ''}
                onChange={e => change({ hours: Number(e.target.value) })}
                className={cn(FIELD, 'h-9 w-20')}
              />
              <span>hours apart</span>
            </>
          )}
          {timed && (
            <>
              <span>at</span>
              <input type="time" aria-label="Time" value={when.at} onChange={e => change({ at: e.target.value })} className={cn(FIELD, 'h-9')} />
            </>
          )}
          <span>{!isEventKind(when.kind) || once ? 'in' : 'using'}</span>
          <select aria-label="Where" value={workspaceId} onChange={e => setWorkspaceId(e.target.value)} className={cn(FIELD, 'h-9 max-w-64')}>
            <option value="">the whole library</option>
            {places.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </div>
        <textarea
          aria-label="What Shodh should do"
          placeholder="What should Shodh do?"
          value={instruction}
          maxLength={4000}
          rows={4}
          onChange={e => setInstruction(e.target.value)}
          className={cn(FIELD, 'py-2 resize-y leading-relaxed')}
        />
        <div className="flex flex-wrap items-center justify-end gap-2">
          <p id={saysId} className={cn('m-0 flex-1 basis-60 text-small', error ? 'text-shodh-error' : note || missing ? 'text-shodh-warning' : 'text-shodh-text-muted')} role={error || note ? 'alert' : 'status'}>
            {error ?? note ?? missing ?? `${estimateText(schedule, plannedCalls(answerOnly))}. ${answerOnly ? 'It reads only what arrived.' : 'Changes wait for your OK.'}`}
          </p>
          <button type="button" className={cn(QUIET, 'w-24')} disabled={saving} onClick={onCancel}>Cancel</button>
          <button type="submit" className={cn(PRIMARY, 'w-24')} disabled={saving || missing !== null} aria-describedby={saysId}>
            {saving ? <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-label="Saving" /> : 'Save'}
          </button>
        </div>
      </div>
    </form>
  );
}
