/**
 * Settings → General → Personality: how Shodh talks, what it calls the user, and their city.
 * Shodh finds the name and the city itself; what is typed goes before that.
 * Only the user changes these; the assistant has no tool for them.
 */
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { onAppSettingsChanged } from '../../lib/appSettings';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { onPersonalityFound, personalityApi } from './api';
import { LEVELS, MAX_CITY_CHARS, MAX_NAME_CHARS, nextLevel, PERSONALITY_SETTINGS } from './model';
import type { Level, PersonalityPrefs, PersonalitySettings as Settings } from './model';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';
const FIELD = 'h-8 w-56 max-w-full rounded-lg border border-shodh-border bg-shodh-ground px-2 text-small text-shodh-text';

function levelLabel(level: Level): string {
  switch (level) {
    case 'off': return tr('settings.personality.off');
    case 'light': return tr('settings.personality.light');
    case 'playful': return tr('settings.personality.playful');
  }
}

export default function PersonalitySettings() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [unread, setUnread] = useState(false);
  const [saving, setSaving] = useState(0);
  const [failed, setFailed] = useState(false);
  const [notOpened, setNotOpened] = useState(false);
  /** What is typed and not saved yet: a field is saved when it is left. */
  const [typed, setTyped] = useState<Partial<Pick<PersonalityPrefs, 'name' | 'city'>>>({});
  /** Only the latest read counts, and none while a save is under way: it would be older. */
  const turn = useRef(0);
  const pending = useRef(0);
  /** Saves go one after the other, so the last choice is the one that stays. */
  const queue = useRef<Promise<void>>(Promise.resolve());
  const id = useId();
  const [labelId, listId] = [`${id}-label`, `${id}-cities`];

  const load = useCallback(() => {
    const mine = ++turn.current;
    personalityApi
      .get()
      .then(next => {
        if (mine !== turn.current || pending.current > 0) return;
        setSettings(next);
        setUnread(false);
      })
      .catch(error => {
        console.error('The personality could not be read:', error);
        if (mine === turn.current) setUnread(true);
      });
  }, []);

  useEffect(() => {
    load();
    const unsubscribe = [onAppSettingsChanged(load), onPersonalityFound(load)];
    return () => {
      turn.current += 1;
      unsubscribe.forEach(stop => stop());
    };
  }, [load]);

  const prefs = settings?.prefs;
  const unknownCity = !!settings && settings.prefs.city !== '' && !settings.cityKnown && typed.city === undefined && saving === 0;
  const save = (patch: Partial<PersonalityPrefs>) => {
    if (!settings || !prefs) return;
    const wanted = { ...prefs, ...patch };
    // Shown at once; what was kept takes its place after the last save.
    setSettings({ ...settings, prefs: wanted });
    setFailed(false);
    pending.current += 1;
    setSaving(pending.current);
    queue.current = queue.current.then(async () => {
      let kept: Settings | null = null;
      try {
        kept = await personalityApi.set(wanted);
      } catch (error) {
        console.error('The personality could not be saved:', error);
        setFailed(true);
      }
      pending.current -= 1;
      setSaving(pending.current);
      if (pending.current > 0) return;
      if (!kept) return load();
      // It holds every choice before it too, so one that failed is made up for.
      setSettings(kept);
      setFailed(false);
    });
  };

  const saveField = (field: 'name' | 'city', value = typed[field]) => {
    if (value === undefined) return;
    setTyped(({ [field]: _, ...rest }) => rest);
    if (value.trim() !== prefs?.[field]) save({ [field]: value });
  };

  const turnOnLocation = () => {
    setNotOpened(false);
    personalityApi.openLocationSettings().catch(error => {
      console.error('The location settings could not be opened:', error);
      setNotOpened(true);
    });
  };

  const field = (name: 'name' | 'city', label: string, maxLength: number, found: string, unknown?: string) => {
    const value = typed[name] ?? prefs?.[name] ?? '';
    const hint = value === '' && found !== '' ? tr('settings.personality.foundAutomatically') : unknown;
    return (
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-1.5">
        <label htmlFor={`${id}-${name}`} className="text-body font-semibold text-shodh-text">{label}</label>
        <span className="flex max-w-full flex-col gap-1">
          <input
            id={`${id}-${name}`}
            type="text"
            aria-describedby={hint ? `${id}-${name}-hint` : undefined}
            autoComplete="off"
            spellCheck={false}
            maxLength={maxLength}
            list={name === 'city' ? listId : undefined}
            placeholder={found || undefined}
            value={value}
            onChange={e => {
              const { value } = e.target;
              // A city chosen from the list is a whole answer.
              if (name === 'city' && settings?.cities.includes(value)) saveField('city', value);
              else setTyped(t => ({ ...t, [name]: value }));
            }}
            onBlur={() => saveField(name)}
            onKeyDown={e => { if (e.key === 'Enter') saveField(name); }}
            className={cn(FIELD, FOCUS_RING)}
          />
          {hint && <span id={`${id}-${name}-hint`} className="text-caption text-shodh-text-muted">{hint}</span>}
          {name === 'city' && settings?.locationOff && value === '' && (
            <button type="button" onClick={turnOnLocation} className={cn('w-fit rounded text-caption text-shodh-text-muted underline hover:text-shodh-text', FOCUS_RING)}>
              {tr('settings.personality.turnOnLocation')}
            </button>
          )}
          {name === 'city' && notOpened && <span role="alert" className="text-caption text-shodh-error">{tr('settings.personality.couldNotOpen')}</span>}
        </span>
      </div>
    );
  };

  return (
    <div className="flex flex-col gap-4" data-testid={PERSONALITY_SETTINGS}>
      <p id={labelId} className="m-0 flex items-center gap-2 text-body font-semibold text-shodh-text">
        {tr('settings.personality.personality')}
        {saving > 0 && (
          <span role="status" aria-label={tr('settings.personality.saving')} className="inline-flex">
            <Loader2 className="w-4 h-4 text-shodh-info animate-spin motion-reduce:animate-none" aria-hidden="true" />
          </span>
        )}
      </p>
      {unread && !settings && (
        <p role="alert" className="m-0 text-small text-shodh-error">
          {tr('settings.personality.couldNotLoad')}{' '}
          <button type="button" onClick={load} className={cn('rounded underline', FOCUS_RING)}>{tr('settings.personality.tryAgain')}</button>
        </p>
      )}
      {settings && prefs && (
        <>
          <div
            role="radiogroup"
            aria-labelledby={labelId}
            className="inline-flex w-fit flex-wrap gap-1 p-1 rounded-xl bg-shodh-raised-2"
            onKeyDown={e => {
              const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
              if (step === 0) return;
              e.preventDefault();
              const level = nextLevel(prefs.level, step);
              save({ level });
              e.currentTarget.querySelector<HTMLButtonElement>(`[data-level="${level}"]`)?.focus();
            }}
          >
            {LEVELS.map(level => {
              const selected = level === prefs.level;
              return (
                <button
                  key={level}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  data-level={level}
                  tabIndex={selected ? 0 : -1}
                  onClick={() => { if (!selected) save({ level }); }}
                  className={cn(
                    'h-8 px-3.5 rounded-lg text-small font-medium whitespace-nowrap transition-colors duration-micro',
                    selected ? 'bg-shodh-surface text-shodh-text shadow-sm' : 'text-shodh-text-muted hover:text-shodh-text',
                    FOCUS_RING,
                  )}
                >
                  {levelLabel(level)}
                </button>
              );
            })}
          </div>
          {field('name', tr('settings.personality.name'), MAX_NAME_CHARS, settings.foundName)}
          {field('city', tr('settings.personality.city'), MAX_CITY_CHARS, settings.foundCity, unknownCity ? tr('settings.personality.noFestivals') : undefined)}
          <datalist id={listId}>
            {settings.cities.map(city => <option key={city} value={city} />)}
          </datalist>
          {failed && <p role="alert" className="m-0 text-small text-shodh-error">{tr('settings.personality.couldNotSave')}</p>}
        </>
      )}
    </div>
  );
}
