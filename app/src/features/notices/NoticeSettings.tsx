/**
 * Settings → General → Notices: which things Shodh says by itself, and when. Only the user
 * changes these; the assistant has no tool for them.
 */
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { SwitchRow } from '../../components/PrivacySettings';
import { onAppSettingsChanged } from '../../lib/appSettings';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { noticesApi } from './api';
import { ARRIVALS, parseArrival, prepChoices } from './model';
import type { Arrival, NoticePrefs, NoticeSettings as Settings } from './model';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';
const FIELD = 'h-8 rounded-lg border border-shodh-border bg-shodh-ground px-2 text-small text-shodh-text disabled:opacity-50';

const ARRIVAL_LABEL: Record<Arrival, () => string> = {
  walk: () => tr('settings.notices.arrivalWalk'),
  appear: () => tr('settings.notices.arrivalAppear'),
  wait: () => tr('settings.notices.arrivalWait'),
};

export default function NoticeSettings() {
  const arrivalId = useId();
  const [settings, setSettings] = useState<Settings | null>(null);
  const [unread, setUnread] = useState(false);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  /** The time while it is typed: saved when the field is left. */
  const [briefAt, setBriefAt] = useState<string | null>(null);
  /** Only the latest answer counts: a read begun before a save is old. */
  const turn = useRef(0);

  const load = useCallback(() => {
    const mine = ++turn.current;
    noticesApi
      .settings()
      .then(next => {
        if (mine !== turn.current) return;
        setSettings(next);
        setUnread(false);
      })
      .catch(error => {
        console.error('The notices’ settings could not be read:', error);
        if (mine === turn.current) setUnread(true);
      });
  }, []);

  useEffect(() => {
    load();
    const unsubscribe = onAppSettingsChanged(load);
    return () => {
      turn.current += 1;
      unsubscribe();
    };
  }, [load]);

  const run = async (work: () => Promise<Settings>) => {
    setSaving(true);
    setFailed(false);
    try {
      const next = await work();
      turn.current += 1;
      setSettings(next);
    } catch (error) {
      console.error('The notices’ settings could not be saved:', error);
      setFailed(true);
    } finally {
      setSaving(false);
      setBriefAt(null);
    }
  };

  const prefs = settings?.prefs;
  const save = (patch: Partial<NoticePrefs>) => {
    if (prefs) void run(() => noticesApi.save({ ...prefs, ...patch }));
  };
  const saveTime = () => {
    if (briefAt && briefAt !== prefs?.briefAt) save({ briefAt });
    else setBriefAt(null);
  };

  return (
    <div className="flex flex-col gap-4" data-testid="notice-settings">
      <p className="m-0 flex items-center gap-2 text-body font-semibold text-shodh-text" title={tr('settings.notices.threeADay')}>
        {tr('settings.notices.notices')}
        {saving && (
          <span role="status" aria-label={tr('settings.notices.saving')} className="inline-flex">
            <Loader2 className="w-4 h-4 text-shodh-info animate-spin motion-reduce:animate-none" aria-hidden="true" />
          </span>
        )}
      </p>
      {unread && !settings && (
        <p role="alert" className="m-0 text-small text-shodh-error">
          {tr('settings.notices.couldNotLoad')}{' '}
          <button type="button" onClick={load} className={cn('rounded underline', FOCUS_RING)}>{tr('settings.notices.tryAgain')}</button>
        </p>
      )}
      {settings && prefs && (
        <>
          <div className="flex items-center justify-between gap-6">
            <label htmlFor={arrivalId} className="min-w-0 text-body font-semibold text-shodh-text">{tr('settings.notices.arrival')}</label>
            <select
              id={arrivalId}
              value={prefs.arrival}
              disabled={saving}
              onChange={e => save({ arrival: parseArrival(e.target.value) })}
              className={cn(FIELD, 'shrink-0', FOCUS_RING)}
            >
              {ARRIVALS.map(arrival => (
                <option key={arrival} value={arrival}>{ARRIVAL_LABEL[arrival]()}</option>
              ))}
            </select>
          </div>
          <SwitchRow
            label={tr('settings.notices.brief')}
            checked={prefs.brief}
            disabled={saving}
            onChange={brief => save({ brief })}
            control={
              <input
                type="time"
                aria-label={tr('settings.notices.briefAt')}
                value={briefAt ?? prefs.briefAt}
                disabled={saving || !prefs.brief}
                onChange={e => setBriefAt(e.target.value)}
                onBlur={saveTime}
                onKeyDown={e => { if (e.key === 'Enter') saveTime(); }}
                className={cn(FIELD, FOCUS_RING)}
              />
            }
          />
          <SwitchRow
            label={tr('settings.notices.prep')}
            checked={prefs.prep}
            disabled={saving}
            onChange={prep => save({ prep })}
            control={
              <select
                aria-label={tr('settings.notices.prepBefore')}
                value={prefs.prepMinutes}
                disabled={saving || !prefs.prep}
                onChange={e => save({ prepMinutes: Number(e.target.value) })}
                className={cn(FIELD, FOCUS_RING)}
              >
                {prepChoices(prefs.prepMinutes).map(count => (
                  <option key={count} value={count}>{tr('settings.notices.minutesBefore', { count })}</option>
                ))}
              </select>
            }
          />
          <SwitchRow label={tr('settings.notices.clashes')} checked={prefs.clashes} disabled={saving} onChange={clashes => save({ clashes })} />
          <SwitchRow label={tr('settings.notices.mail')} checked={prefs.mail} disabled={saving} onChange={mail => save({ mail })} />
          <SwitchRow label={tr('settings.notices.suggestions')} checked={prefs.suggestions} disabled={saving} onChange={suggestions => save({ suggestions })} />
          <SwitchRow label={tr('settings.notices.cloudModel')} checked={prefs.cloudModel} disabled={saving || !prefs.suggestions} onChange={cloudModel => save({ cloudModel })} />
          <SwitchRow label={tr('settings.notices.unread')} checked={prefs.unread} disabled={saving} onChange={unreadOn => save({ unread: unreadOn })} />
          {settings.refused > 0 && (
            <p className="m-0 text-small text-shodh-text-muted">
              {tr('settings.notices.turnedDown', { count: settings.refused })}{' '}
              <button type="button" disabled={saving} onClick={() => void run(noticesApi.askAgain)} className={cn('rounded text-shodh-accent-text hover:underline disabled:opacity-50', FOCUS_RING)}>
                {tr('settings.notices.askAgain')}
              </button>
            </p>
          )}
          {failed && <p role="alert" className="m-0 text-small text-shodh-error">{tr('settings.notices.couldNotSave')}</p>}
        </>
      )}
    </div>
  );
}
