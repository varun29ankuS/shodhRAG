import { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Loader2 } from 'lucide-react';
import { onAppSettingsChanged } from '../lib/appSettings';
import { cn } from '../lib/utils';
import { tr } from '../i18n/tr';
import { requestSettingsSection } from '../features/memory/navigation';
import { MODEL_CHANGED_EVENT } from '../features/modelPicker/modelApi';
import type { ReviewToday } from '../features/issues/review';
import { REVIEW_CHANGED_EVENT, reviewSettingsGet, reviewSettingsSet, reviewToday } from '../features/issues/reviewApi';
import { REVIEW_SETTINGS } from '../features/issues/reviewAnchor';
import { helpSwitch, lastReview } from '../features/issues/reviewSettings';
import type { ReviewSettings as Settings, SettingsStatus } from '../features/issues/reviewSettings';
import { SwitchRow } from './PrivacySettings';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

/**
 * Settings → General → Daily review: when it runs, how the last one went, and whether a model
 * helps with it. Only the user can turn that on: it spends a model call a day.
 */
export default function ReviewSettings() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [today, setToday] = useState<ReviewToday | null>(null);
  const [status, setStatus] = useState<SettingsStatus>('ready');
  const [unread, setUnread] = useState(false);
  const mounted = useRef(true);
  /** Only the latest answer about the switch counts: a read begun before a save is old. */
  const turn = useRef(0);

  const load = useCallback(() => {
    const mine = ++turn.current;
    reviewSettingsGet()
      .then(next => {
        if (!mounted.current || mine !== turn.current) return;
        setSettings(next);
        setUnread(false);
      })
      .catch(error => {
        console.error('The daily review settings could not be read:', error);
        if (mounted.current && mine === turn.current) setUnread(true);
      });
    reviewToday()
      .then(next => { if (mounted.current) setToday(next); })
      .catch(error => console.error('The daily review could not be read:', error));
  }, []);

  useEffect(() => {
    mounted.current = true;
    load();
    const unsubscribe = onAppSettingsChanged(load);
    window.addEventListener(MODEL_CHANGED_EVENT, load);
    const changed = listen(REVIEW_CHANGED_EVENT, load);
    changed.catch(error => console.error('The daily review is not followed:', error));
    return () => {
      mounted.current = false;
      unsubscribe();
      window.removeEventListener(MODEL_CHANGED_EVENT, load);
      changed.then(stop => stop()).catch(() => undefined);
    };
  }, [load]);

  const save = async (modelPass: boolean) => {
    setStatus('saving');
    try {
      const next = await reviewSettingsSet(modelPass);
      turn.current += 1;
      if (!mounted.current) return;
      setSettings(next);
      setStatus('ready');
    } catch (error) {
      console.error('The daily review settings could not be saved:', error);
      if (mounted.current) setStatus('failed');
    }
  };

  const view = settings && helpSwitch(settings, status);
  const last = today && lastReview(today, new Date());

  return (
    <div className="flex flex-col gap-4" data-testid={REVIEW_SETTINGS}>
      <div>
        <p className="m-0 flex items-center gap-2 text-body font-semibold text-shodh-text">
          {tr('settings.review.dailyReview')}
          {view?.saving && (
            <span role="status" aria-label={tr('settings.review.saving')} className="inline-flex">
              <Loader2 className="w-4 h-4 text-shodh-info animate-spin motion-reduce:animate-none" aria-hidden="true" />
            </span>
          )}
        </p>
        <p className="m-0 mt-0.5 text-small text-shodh-text-muted">{tr('settings.review.checksTasks')}</p>
        {last && <p className="m-0 mt-0.5 text-small tabular-nums text-shodh-text-muted">{last}</p>}
      </div>
      {unread && !view && (
        <p role="alert" className="m-0 text-small text-shodh-error">
          {tr('settings.review.couldNotLoad')}{' '}
          <button type="button" onClick={load} className={cn('rounded underline', FOCUS_RING)}>{tr('settings.review.tryAgain')}</button>
        </p>
      )}
      {view && (
        <div className="flex flex-col gap-1">
          <div title={tr('settings.review.modelHelpTip')}>
            <SwitchRow
              label={tr('settings.review.modelHelp')}
              description={view.line}
              checked={view.checked}
              disabled={view.disabled}
              onChange={checked => void save(checked)}
            />
          </div>
          {view.toModels && (
            <button type="button" onClick={() => requestSettingsSection('models')} className={cn('self-start rounded text-small text-shodh-accent-text hover:underline', FOCUS_RING)}>
              {tr('settings.review.chooseAModel')}
            </button>
          )}
          {view.model && <p className="m-0 text-small text-shodh-text-secondary break-words">{view.model}</p>}
          {view.sends && <p className="m-0 text-small text-shodh-text-secondary break-words">{view.sends}</p>}
          {view.problem && <p role="alert" className="m-0 text-small text-shodh-error">{view.problem}</p>}
        </div>
      )}
    </div>
  );
}
