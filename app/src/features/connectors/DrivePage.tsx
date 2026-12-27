import React, { useCallback, useEffect, useState } from 'react';
import { openUrl } from '@tauri-apps/plugin-opener';
import { ChevronRight, ExternalLink, Loader2, RefreshCw, X } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { tr } from '../../i18n/tr';
import { SetupCard } from '../setup/SetupCard';
import { slackError } from './api';
import { updatedText } from './calendarModel';
import { ConnectorPageFrame, LocalOnlyNotice } from './ConnectorPageFrame';
import { driveApi } from './driveApi';
import {
  choiceOf,
  comesAlong,
  drivePill,
  filesText,
  placeKey,
  toggled,
  troubleCount,
  type Choice,
  type DriveStatus,
  type Parents,
  type Place,
  type Places,
} from './driveModel';
import { Callout, DANGER_BUTTON, FOCUS_RING, OUTLINE_BUTTON, PRIMARY_BUTTON, QUIET_BUTTON } from './ui';
import type { ConnectorStatus } from './useConnectorStatus';

const CARD = 'rounded-xl border border-shodh-border bg-shodh-surface p-5';
const CHECK = 'w-3.5 h-3.5 shrink-0 accent-[var(--c-accent)] rounded';

function Spinner() {
  return <Loader2 className="w-4 h-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />;
}

function openPage(url: string) {
  void openUrl(url).catch(err => notify.error(tr('connectors.page.linkFailed'), { description: slackError(err) }));
}

function openFile(source: string) {
  void driveApi.open(source).catch(err => notify.error(tr('connectors.drive.openFailed'), { description: slackError(err) }));
}

/** What is read, where it stays and where it goes: said before Google's page opens. */
function BeforeSignIn({ status, busy, onSignIn }: { status: DriveStatus; busy: boolean; onSignIn: () => void }) {
  return (
    <section aria-label={tr('connectors.drive.before')} className={cn(CARD, 'flex flex-col gap-4')}>
      <h3 className="m-0 text-small font-semibold text-shodh-text">{tr('connectors.drive.before')}</h3>
      <ul className="m-0 ps-5 list-disc flex flex-col gap-1 text-small text-shodh-text-secondary">
        <li>{tr('connectors.drive.beforeAccess')}</li>
        <li>{tr('connectors.drive.beforeRead')}</li>
        <li>{tr('connectors.drive.beforeKept')}</li>
        <li>{tr('connectors.drive.beforeCloud')}</li>
        <li>{tr('connectors.drive.beforeTraining')}</li>
      </ul>
      {status.signInError && (
        <Callout tone="warning" role="alert">
          <p className="m-0">{`${tr('connectors.drive.signInFailed')}: ${status.signInError}`}</p>
        </Callout>
      )}
      <button type="button" className={cn(PRIMARY_BUTTON, 'self-start')} disabled={busy} onClick={onSignIn}>
        {busy && <Spinner />}
        {tr('connectors.drive.continue')}
      </button>
    </section>
  );
}

interface Choosing {
  everything: boolean;
  chosen: Place[];
  parents: Parents;
  onToggle: (place: Place) => void;
  onInside: (place: Place, inside: readonly Place[]) => void;
}

/** A folder or shared drive to choose, which opens to the folders in it. */
function PlaceRow({ place, name, depth, choosing }: { place: Place; name: string; depth: number; choosing: Choosing }) {
  const [open, setOpen] = useState(false);
  const [inside, setInside] = useState<Place[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { everything, chosen, parents, onToggle, onInside } = choosing;
  const along = everything || comesAlong(chosen, parents, place);
  const pad = { paddingInlineStart: `${depth * 20}px` };
  const list = () => {
    setError(null);
    driveApi.folders(place).then(
      found => {
        onInside(place, found);
        setInside(found);
      },
      err => setError(slackError(err)),
    );
  };
  return (
    <li>
      <div className="flex items-center gap-1.5 min-w-0" style={pad}>
        <button
          type="button"
          aria-expanded={open}
          aria-label={tr('connectors.drive.showFolders', { name })}
          className={cn('shrink-0 w-6 h-6 inline-flex items-center justify-center rounded text-shodh-text-muted hover:text-shodh-text', FOCUS_RING)}
          onClick={() => {
            setOpen(!open);
            if (!open && inside === null) list();
          }}
        >
          <ChevronRight className={cn('w-3.5 h-3.5 transition-transform duration-micro', open ? 'rotate-90' : 'rtl:rotate-180')} aria-hidden="true" />
        </button>
        <label className={cn('min-w-0 flex items-center gap-2 text-small', along ? 'text-shodh-text-muted' : 'text-shodh-text')}>
          <input
            type="checkbox"
            className={CHECK}
            checked={along || chosen.some(c => placeKey(c) === placeKey(place))}
            disabled={along}
            onChange={() => onToggle(place)}
          />
          <span className="truncate" title={name}>{name}</span>
        </label>
      </div>
      {open && (
        inside === null ? (
          <div className="flex items-center gap-2 py-1 text-caption text-shodh-text-muted" style={{ paddingInlineStart: `${depth * 20 + 30}px` }} role="status">
            {error ? (
              <>
                <span className="text-shodh-error">{`${tr('connectors.drive.foldersFailed')}: ${error}`}</span>
                <button type="button" className={QUIET_BUTTON} onClick={list}>{tr('connectors.page.tryAgain')}</button>
              </>
            ) : (
              <>
                <Spinner /> {tr('connectors.page.loading')}
              </>
            )}
          </div>
        ) : inside.length === 0 ? (
          <p className="m-0 py-1 text-caption text-shodh-text-muted" style={{ paddingInlineStart: `${depth * 20 + 30}px` }}>{tr('connectors.drive.noFolders')}</p>
        ) : (
          <ul className="m-0 p-0 list-none">
            {inside.map(child => <PlaceRow key={placeKey(child)} place={child} name={child.name} depth={depth + 1} choosing={choosing} />)}
          </ul>
        )
      )}
    </li>
  );
}

/** What of Drive to have in Shodh. Nothing is chosen for the person. */
function Picker({ before, onChoose, onCancel, onFailed }: {
  before: Choice | null;
  onChoose: (choice: Choice) => Promise<void>;
  onCancel: (() => void) | null;
  /** Google was asked and did not answer: the status may say why. */
  onFailed: () => void;
}) {
  const [places, setPlaces] = useState<Places | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [everything, setEverything] = useState(before?.is === 'everything');
  const [chosen, setChosen] = useState<Place[]>(before?.is === 'places' ? before.places : []);
  const [parents, setParents] = useState<Parents>({});
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => {
    setError(null);
    driveApi.places().then(setPlaces, err => {
      setError(slackError(err));
      onFailed();
    });
  }, [onFailed]);
  useEffect(load, [load]);

  const choice = choiceOf(everything, chosen);
  const nameOf = (place: Place) => (places && placeKey(place) === placeKey(places.mine) ? tr('connectors.drive.myDrive') : place.name);
  const choosing: Choosing = {
    everything,
    chosen,
    parents,
    onToggle: place => setChosen(now => toggled(now, parents, place)),
    onInside: (place, inside) => setParents(now => ({ ...now, ...Object.fromEntries(inside.map(child => [placeKey(child), placeKey(place)])) })),
  };
  const group = (title: string, list: readonly Place[]) =>
    list.length > 0 && (
      <fieldset className="m-0 p-0 border-0 min-w-0">
        <legend className="p-0 mb-1 text-caption font-semibold text-shodh-text-muted">{title}</legend>
        <ul className="m-0 p-0 list-none">
          {list.map(place => <PlaceRow key={placeKey(place)} place={place} name={place.name} depth={0} choosing={choosing} />)}
        </ul>
      </fieldset>
    );
  return (
    <section aria-label={tr('connectors.drive.choose')} className={cn(CARD, 'flex flex-col gap-4')}>
      <h3 className="m-0 text-small font-semibold text-shodh-text">{tr('connectors.drive.choose')}</h3>
      {places ? (
        <>
          <label className="flex items-start gap-2 text-small text-shodh-text">
            <input type="checkbox" className={cn(CHECK, 'mt-0.5')} checked={everything} onChange={e => setEverything(e.target.checked)} />
            <span>
              {tr('connectors.drive.everything')}
              <span className="block text-caption text-shodh-text-muted">{tr('connectors.drive.everythingHelp')}</span>
            </span>
          </label>
          <div className="max-h-96 overflow-y-auto scrollbar-thin flex flex-col gap-3">
            <ul className="m-0 p-0 list-none">
              <PlaceRow place={places.mine} name={tr('connectors.drive.myDrive')} depth={0} choosing={choosing} />
            </ul>
            {group(tr('connectors.drive.shared'), places.shared)}
            {group(tr('connectors.drive.sharedDrives'), places.drives)}
          </div>
          {!everything && chosen.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-caption text-shodh-text-muted">{tr('connectors.drive.chosen')}</span>
              {chosen.map(place => (
                <button
                  key={placeKey(place)}
                  type="button"
                  aria-label={tr('connectors.drive.leaveOut', { name: nameOf(place) })}
                  className={cn('max-w-60 h-6 ps-2 pe-1.5 inline-flex items-center gap-1 rounded-full bg-shodh-raised text-caption text-shodh-text-secondary hover:text-shodh-text', FOCUS_RING)}
                  onClick={() => choosing.onToggle(place)}
                >
                  <span className="truncate">{nameOf(place)}</span>
                  <X className="w-3 h-3 shrink-0" aria-hidden="true" />
                </button>
              ))}
            </div>
          )}
        </>
      ) : error ? (
        <Callout tone="warning" role="alert">
          <p className="m-0">{`${tr('connectors.drive.foldersFailed')}: ${error}`}</p>
          <button type="button" className={cn(OUTLINE_BUTTON, 'mt-2')} onClick={load}>{tr('connectors.page.tryAgain')}</button>
        </Callout>
      ) : (
        <p className="m-0 flex items-center gap-2 text-small text-shodh-text-muted" role="status">
          <Spinner /> {tr('connectors.page.loading')}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          className={PRIMARY_BUTTON}
          disabled={busy || !places || !choice}
          onClick={() => {
            if (!choice) return;
            setBusy(true);
            void onChoose(choice.is === 'places' ? { is: 'places', places: choice.places.map(p => ({ ...p, name: nameOf(p) })) } : choice).finally(() => setBusy(false));
          }}
        >
          {busy && <Spinner />}
          {before ? tr('connectors.drive.save') : tr('connectors.drive.read')}
        </button>
        {onCancel && (
          <button type="button" className={QUIET_BUTTON} onClick={onCancel}>
            {tr('connectors.page.cancel')}
          </button>
        )}
      </div>
    </section>
  );
}

function TroubleList({ status }: { status: DriveStatus }) {
  const count = troubleCount(status.counts);
  if (count === 0) return null;
  return (
    <section aria-label={tr('connectors.drive.trouble')} className={cn(CARD, 'flex flex-col gap-3')}>
      <h3 className="m-0 text-small font-semibold text-shodh-text">{`${tr('connectors.drive.trouble')} · ${count.toLocaleString()}`}</h3>
      <ul className="m-0 p-0 list-none max-h-80 overflow-y-auto scrollbar-thin flex flex-col gap-2">
        {status.trouble.map(t => (
          <li key={t.source} className="flex items-center gap-3">
            <div className="flex-1 min-w-0">
              <p className="m-0 text-small text-shodh-text truncate" title={t.name}>{t.name}</p>
              <p className="m-0 text-caption text-shodh-text-muted break-words">{t.reason}</p>
            </div>
            <button type="button" className={QUIET_BUTTON} onClick={() => openFile(t.source)}>
              <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.drive.open')}
            </button>
          </li>
        ))}
      </ul>
      {count > status.trouble.length && (
        <p className="m-0 text-caption text-shodh-text-muted">{tr('connectors.drive.troubleMore', { count: (count - status.trouble.length).toLocaleString() })}</p>
      )}
    </section>
  );
}

export function DrivePage({ drive, onBack }: { drive: ConnectorStatus<DriveStatus>; onBack: () => void }) {
  const { status, loadError, setStatus, retry, now } = drive;
  const [changing, setChanging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const stage = status?.stage ?? null;
  const on = stage === 'connected';

  // Opening the page looks at Drive again when the last look is old.
  useEffect(() => {
    if (on) void driveApi.sync(false).catch(err => console.error('Google Drive could not be looked at:', err));
    else setChanging(false);
  }, [on]);

  const run = async (action: () => Promise<DriveStatus>) => {
    setBusy(true);
    try {
      setStatus(await action());
      setChanging(false);
      setConfirming(false);
    } catch (err) {
      notify.error(tr('connectors.drive.changeFailed'), { description: slackError(err) });
    } finally {
      setBusy(false);
    }
  };

  const syncing = status !== null && status.progress !== null;
  const choice = status?.choice ?? null;
  return (
    <ConnectorPageFrame
      connector="drive"
      name={tr('connectors.drive.title')}
      line={tr('connectors.drive.line')}
      pill={status ? drivePill(status) : null}
      loadError={loadError}
      onRetry={retry}
      onBack={onBack}
      actions={
        on ? (
          <button type="button" className={OUTLINE_BUTTON} disabled={busy || syncing} onClick={() => void run(() => driveApi.sync(true))}>
            <RefreshCw className={cn('w-3.5 h-3.5', syncing && 'animate-spin motion-reduce:animate-none')} aria-hidden="true" /> {tr('connectors.drive.sync')}
          </button>
        ) : null
      }
    >
      {status && (
        <>
          {stage === 'localOnly' && <LocalOnlyNotice text={tr('connectors.drive.localOnly')} />}
          {status.stillAllowed && stage !== 'signingIn' && (
            <Callout tone="neutral" role="status">
              <p className="m-0">{tr('connectors.drive.stillAllowed')}</p>
              <button type="button" className={cn(OUTLINE_BUTTON, 'mt-2')} onClick={() => openPage(status.connectionsUrl)}>
                {tr('connectors.drive.atGoogle')}
              </button>
            </Callout>
          )}
          {stage === 'signingIn' && (
            <section aria-label={tr('connectors.drive.signingIn')} className={cn(CARD, 'flex flex-wrap items-center gap-3')}>
              <p className="m-0 flex-1 flex items-center gap-2 text-small text-shodh-text" role="status">
                <Spinner /> {tr('connectors.drive.inBrowser')}
              </p>
              <button type="button" className={OUTLINE_BUTTON} disabled={busy} onClick={() => void run(driveApi.cancelSignIn)}>
                {tr('connectors.page.cancel')}
              </button>
            </section>
          )}
          {stage === 'reconnect' && (
            <Callout tone="warning" role="status">
              <p className="m-0">{tr('connectors.drive.ended')}</p>
            </Callout>
          )}
          {(stage === 'notSignedIn' || stage === 'reconnect') && <BeforeSignIn status={status} busy={busy} onSignIn={() => void run(driveApi.signIn)} />}
          {(stage === 'choose' || (on && changing)) && (
            <Picker before={choice} onChoose={chosen => run(() => driveApi.choose(chosen))} onCancel={changing ? () => setChanging(false) : null} onFailed={retry} />
          )}
          {on && status.problem && !syncing && (
            <>
              <SetupCard brief />
              <Callout tone="warning" role="status">
                <p className="m-0">{status.problem}</p>
              </Callout>
            </>
          )}
          {status.progress && (
            <div className="flex flex-col gap-1.5" role="status">
              <p className="m-0 text-small text-shodh-text-secondary truncate">
                {status.progress.total === 0
                  ? tr('connectors.drive.looking')
                  : tr('connectors.drive.reading', { done: status.progress.done.toLocaleString(), total: status.progress.total.toLocaleString(), title: status.progress.title })}
              </p>
              {status.progress.total > 0 && (
                <progress className="w-full h-1.5 accent-[var(--c-accent)]" aria-label={tr('connectors.drive.syncing')} value={status.progress.done} max={status.progress.total} />
              )}
            </div>
          )}
          {status.account && (
            <section aria-label={tr('connectors.drive.inShodh')} className={cn(CARD, 'flex flex-col gap-3')}>
              <p className="m-0 text-small text-shodh-text break-words">{status.account.email || status.account.name}</p>
              {choice && (
                <>
                  <ul className="m-0 p-0 list-none flex flex-col gap-1">
                    {choice.is === 'everything' ? (
                      <li className="text-small text-shodh-text-secondary">{tr('connectors.drive.everything')}</li>
                    ) : (
                      choice.places.map(place => <li key={placeKey(place)} className="text-small text-shodh-text-secondary truncate" title={place.name}>{place.name}</li>)
                    )}
                  </ul>
                  <p className="m-0 text-caption text-shodh-text-muted">
                    {[
                      filesText(status.counts.read),
                      ...(status.counts.waiting > 0 ? [tr('connectors.drive.waiting', { count: status.counts.waiting.toLocaleString() })] : []),
                      updatedText(status.updated, now),
                    ].join(' · ')}
                  </p>
                </>
              )}
              {status.gone.length > 0 && <p className="m-0 text-caption text-shodh-warning break-words">{tr('connectors.drive.gone', { names: status.gone.join(', ') })}</p>}
              <div className="flex flex-wrap items-center gap-2">
                {confirming ? (
                  <>
                    <span className="text-small text-shodh-text-secondary">{tr('connectors.drive.disconnectQuestion')}</span>
                    <button type="button" className={DANGER_BUTTON} disabled={busy} onClick={() => void run(driveApi.disconnect)}>
                      {busy && <Spinner />}
                      {tr('connectors.drive.disconnect')}
                    </button>
                    <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={() => setConfirming(false)}>
                      {tr('connectors.page.cancel')}
                    </button>
                  </>
                ) : (
                  <>
                    {on && !changing && (
                      <button type="button" className={OUTLINE_BUTTON} disabled={busy} onClick={() => setChanging(true)}>
                        {tr('connectors.drive.change')}
                      </button>
                    )}
                    <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={() => setConfirming(true)}>
                      {tr('connectors.drive.disconnect')}
                    </button>
                  </>
                )}
              </div>
            </section>
          )}
          <TroubleList status={status} />
        </>
      )}
    </ConnectorPageFrame>
  );
}
