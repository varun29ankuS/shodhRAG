import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Check, Copy } from 'lucide-react';
import { SwitchRow } from '../../components/PrivacySettings';
import { tr } from '../../i18n/tr';
import { onAppSettingsChanged } from '../../lib/appSettings';
import { notify } from '../../lib/notify';
import { cn } from '../../lib/utils';
import { Callout, FOCUS_RING, OUTLINE_BUTTON, PRIMARY_BUTTON } from '../connectors/ui';
import { agoText } from '../recall/recallModel';
import { errorText } from '../tools/api';
import { useWorkspaces } from '../workspaces/WorkspaceContext';
import { CONNECT_BUTTON, LIBRARY_SHARING_CARD, LIBRARY_SHARING_CHANGED, shareState, withWorkspace } from './shareModel';
import type { ConnectStep, LibrarySharingStatus } from './shareModel';

/** Requests arrive in bursts, and one is in the Activity log a moment after it is announced. */
const RELOAD_AFTER_MS = 400;
const COPIED_MS = 2000;
/** "1 minute ago" is counted in minutes. */
const CLOCK_MS = 60_000;
const LABEL = 'm-0 text-small font-medium text-shodh-text-secondary';

/** One app: Connect shows what to copy and where it goes. */
function ConnectApp({ step }: { step: ConnectStep }) {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const panel = useId();

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), COPIED_MS);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(step.text);
      setCopied(true);
    } catch (e) {
      notify.error(tr('settings.librarySharing.notCopied'), { description: errorText(e) });
    }
  };

  return (
    <li className="flex flex-col gap-2 py-2">
      <div className="flex items-center gap-3">
        <span className="min-w-0 flex-1 text-small text-shodh-text">{step.name}</span>
        <button
          type="button"
          className={OUTLINE_BUTTON}
          aria-expanded={open}
          aria-controls={panel}
          aria-label={tr('settings.librarySharing.connectApp', { app: step.name })}
          {...{ [CONNECT_BUTTON]: step.id }}
          onClick={() => setOpen(o => !o)}
        >
          {open ? tr('settings.librarySharing.close') : tr('settings.librarySharing.connect')}
        </button>
      </div>
      <div id={panel} hidden={!open}>
        <div className="flex flex-col gap-2 rounded-lg border border-shodh-border bg-shodh-ground p-3">
          <p className="m-0 text-caption text-shodh-text-muted">
            {step.file
              ? tr('settings.librarySharing.addToFile', { file: step.file, app: step.name })
              : tr('settings.librarySharing.runInTerminal')}
          </p>
          <pre className="m-0 text-caption text-shodh-text font-mono whitespace-pre-wrap break-all select-text">{step.text}</pre>
          <button type="button" className={cn(PRIMARY_BUTTON, 'self-start')} onClick={() => void copy()}>
            {copied ? <Check className="w-3.5 h-3.5" aria-hidden="true" /> : <Copy className="w-3.5 h-3.5" aria-hidden="true" />}
            <span aria-live="polite">{copied ? tr('settings.librarySharing.copied') : tr('settings.librarySharing.copy')}</span>
          </button>
        </div>
      </div>
    </li>
  );
}

/**
 * Settings → Tools & connections, "Library sharing": other AI apps on this computer may
 * search the workspaces picked here. Off until the user turns it on; the app process
 * enforces both (`library_share.rs`), this card only shows and changes them.
 */
export default function LibrarySharing() {
  const { workspaces, status: listStatus, error: listError } = useWorkspaces();
  const [status, setStatus] = useState<LibrarySharingStatus | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [now, setNow] = useState(() => new Date());
  const headingId = useId();
  // The answer to the latest question wins, whichever comes back last.
  const asked = useRef(0);

  const load = useCallback(() => {
    const mine = ++asked.current;
    invoke<LibrarySharingStatus>('library_sharing_status')
      .then(next => {
        if (mine !== asked.current) return;
        setStatus(next);
        setLoadError(null);
        setNow(new Date());
      })
      .catch(e => {
        if (mine === asked.current) setLoadError(errorText(e));
      });
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    let timer: number | undefined;
    const soon = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(load, RELOAD_AFTER_MS);
    };
    load();
    listen(LIBRARY_SHARING_CHANGED, soon)
      .then(fn => { if (disposed) fn(); else unlisten = fn; })
      .catch(e => { if (!disposed) setLoadError(errorText(e)); });
    // Local-only mode turned on or off elsewhere.
    const unsubscribe = onAppSettingsChanged(soon);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      unlisten?.();
      unsubscribe();
    };
  }, [load]);

  useEffect(() => {
    const clock = window.setInterval(() => setNow(new Date()), CLOCK_MS);
    return () => window.clearInterval(clock);
  }, []);

  const save = async (enabled: boolean, picked: string[]) => {
    setSaving(true);
    try {
      const next = await invoke<LibrarySharingStatus>('set_library_sharing', { enabled, workspaces: picked });
      asked.current += 1;
      setStatus(next);
      setNow(new Date());
    } catch (e) {
      notify.error(tr('settings.librarySharing.notSaved'), { description: errorText(e) });
      load();
    } finally {
      setSaving(false);
    }
  };

  if (!status) {
    return loadError ? <p role="alert" className="m-0 text-small text-shodh-error">{loadError}</p> : null;
  }

  const state = shareState(status, workspaces.map(w => w.id));
  return (
    <section
      aria-label={tr('settings.librarySharing.librarySharing')}
      data-testid={LIBRARY_SHARING_CARD}
      className="flex flex-col gap-4 rounded-xl border border-shodh-border bg-shodh-surface p-4"
    >
      <SwitchRow
        label={tr('settings.librarySharing.librarySharing')}
        description={state === 'localOnly' ? tr('settings.librarySharing.offInLocalOnlyMode') : tr('settings.librarySharing.otherAppsMaySend')}
        checked={status.enabled && !status.localOnly}
        disabled={saving || status.localOnly}
        onChange={enabled => void save(enabled, status.workspaces)}
      />
      {loadError && <p role="alert" className="m-0 text-small text-shodh-error">{loadError}</p>}
      {state === 'starting' && <p role="status" className="m-0 text-small text-shodh-text-muted">{tr('settings.librarySharing.starting')}</p>}
      {state === 'error' && (
        <Callout tone="error" role="alert">
          <p className="m-0 break-words">{tr('settings.librarySharing.notWorking', { why: status.error ?? '' })}</p>
        </Callout>
      )}
      {state !== 'off' && state !== 'localOnly' && (
        <>
          <div role="group" aria-labelledby={`${headingId}-workspaces`} className="flex flex-col gap-2">
            <p id={`${headingId}-workspaces`} className={LABEL}>{tr('settings.librarySharing.sharedWorkspaces')}</p>
            {listStatus === 'error' && <p role="alert" className="m-0 text-small text-shodh-error">{listError}</p>}
            {listStatus === 'loading' && <p role="status" className="m-0 text-small text-shodh-text-muted">{tr('settings.librarySharing.loading')}</p>}
            {listStatus === 'ready' && workspaces.length === 0 && (
              <p className="m-0 text-small text-shodh-text-muted">{tr('settings.librarySharing.noWorkspaces')}</p>
            )}
            {workspaces.length > 0 && (
              <div className="flex flex-wrap gap-x-5 gap-y-2">
                {workspaces.map(w => (
                  <label key={w.id} className="inline-flex items-center gap-2 min-w-0 max-w-full text-small text-shodh-text">
                    <input
                      type="checkbox"
                      checked={status.workspaces.includes(w.id)}
                      disabled={saving}
                      onChange={e => void save(true, withWorkspace(status.workspaces, w.id, e.target.checked))}
                      className={cn('w-3.5 h-3.5 shrink-0 accent-shodh-accent', FOCUS_RING)}
                    />
                    <span className="min-w-0 break-words">{w.name}</span>
                  </label>
                ))}
              </div>
            )}
            {state === 'nothingPicked' && workspaces.length > 0 && (
              <p role="status" className="m-0 text-small text-shodh-warning">{tr('settings.librarySharing.nothingShared')}</p>
            )}
          </div>

          <div className="flex flex-col gap-1">
            <p id={`${headingId}-connect`} className={LABEL}>{tr('settings.librarySharing.connectAnApp')}</p>
            <ul aria-labelledby={`${headingId}-connect`} className="m-0 p-0 list-none flex flex-col divide-y divide-shodh-border">
              {status.connect.map(step => <ConnectApp key={step.id} step={step} />)}
            </ul>
          </div>

          <div className="flex flex-col gap-1.5">
            <p id={`${headingId}-seen`} className={LABEL}>{tr('settings.librarySharing.lastConnected')}</p>
            {status.apps.length === 0 ? (
              <p className="m-0 text-small text-shodh-text-muted">{tr('settings.librarySharing.noneYet')}</p>
            ) : (
              <ul aria-labelledby={`${headingId}-seen`} className="m-0 p-0 list-none flex flex-col gap-1">
                {status.apps.map(app => (
                  <li key={app.name} className="flex items-baseline gap-3 text-small">
                    <bdi className="min-w-0 flex-1 break-words text-shodh-text">{app.name}</bdi>
                    <span className="shrink-0 text-caption text-shodh-text-muted">{agoText(app.lastSeen, now)}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </>
      )}
    </section>
  );
}
