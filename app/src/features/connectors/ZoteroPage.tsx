import React, { useEffect, useState } from 'react';
import { ExternalLink, Loader2, RefreshCw } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { tr } from '../../i18n/tr';
import { SetupCard } from '../setup/SetupCard';
import { slackError } from './api';
import { updatedText } from './calendarModel';
import { ConnectorPageFrame } from './ConnectorPageFrame';
import { Callout, DANGER_BUTTON, OUTLINE_BUTTON, PRIMARY_BUTTON, QUIET_BUTTON } from './ui';
import type { ConnectorStatus } from './useConnectorStatus';
import { problemOf, zoteroApi } from './zoteroApi';
import {
  adviceFor,
  chosenLibraries,
  comesAlong,
  connected,
  libraryName,
  papersText,
  partText,
  startingChoice,
  toggled,
  treeOf,
  troubleCount,
  troubleText,
  zoteroPill,
  type ChosenLibrary,
  type LibraryView,
  type Part,
  type ZoteroProblem,
  type ZoteroStatus,
} from './zoteroModel';

const CARD = 'rounded-xl border border-shodh-border bg-shodh-surface p-5';
const CHECK = 'w-3.5 h-3.5 accent-[var(--c-accent)] rounded';

function Spinner() {
  return <Loader2 className="w-4 h-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />;
}

function ProblemText({ problem }: { problem: ZoteroProblem }) {
  const advice = adviceFor(problem);
  return (
    <>
      <p className="m-0">{problem.text}</p>
      {advice && <p className="m-0 mt-0.5">{advice}</p>}
    </>
  );
}

/** Libraries and collections to have in Shodh. */
function Picker({
  libraries,
  before,
  onChoose,
  onCancel,
}: {
  libraries: LibraryView[];
  before: ChosenLibrary[];
  onChoose: (chosen: ChosenLibrary[]) => Promise<void>;
  onCancel: () => void;
}) {
  const [choice, setChoice] = useState<Record<string, Part>>(() => startingChoice(libraries, before));
  const [busy, setBusy] = useState(false);
  const chosen = chosenLibraries(libraries, choice);
  const set = (library: string, part: Part) => setChoice(now => ({ ...now, [library]: part }));
  return (
    <section aria-label={tr('connectors.zotero.choose')} className={cn(CARD, 'flex flex-col gap-4')}>
      {libraries.map(view => {
        const part = choice[view.library] ?? { collections: [] };
        const keys = part === 'whole' ? [] : part.collections;
        return (
          <fieldset key={view.library} className="m-0 p-0 border-0 flex flex-col gap-1.5 min-w-0">
            <legend className="p-0 mb-1.5 text-small font-semibold text-shodh-text">{libraryName(view)}</legend>
            <label className="flex items-center gap-2 text-small text-shodh-text">
              <input type="checkbox" className={CHECK} checked={part === 'whole'} onChange={e => set(view.library, e.target.checked ? 'whole' : { collections: [] })} />
              {tr('connectors.zotero.whole')}
            </label>
            {view.collections.length > 0 && (
              <div className="max-h-72 overflow-y-auto scrollbar-thin flex flex-col gap-1.5">
                {treeOf(view.collections).map(row => {
                  const along = part === 'whole' || comesAlong(view.collections, keys, row.key);
                  return (
                    <label key={row.key} className={cn('flex items-center gap-2 text-small', along ? 'text-shodh-text-muted' : 'text-shodh-text-secondary')} style={{ paddingInlineStart: `${row.depth * 20}px` }}>
                      <input
                        type="checkbox"
                        className={CHECK}
                        checked={along || keys.includes(row.key)}
                        disabled={along}
                        onChange={() => set(view.library, { collections: toggled(view.collections, keys, row.key) })}
                      />
                      <span className="truncate">{row.name}</span>
                    </label>
                  );
                })}
              </div>
            )}
          </fieldset>
        );
      })}
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          className={PRIMARY_BUTTON}
          disabled={busy || chosen.length === 0}
          onClick={() => {
            setBusy(true);
            void onChoose(chosen).finally(() => setBusy(false));
          }}
        >
          {busy && <Spinner />}
          {before.length > 0 ? tr('connectors.zotero.save') : tr('connectors.zotero.add')}
        </button>
        <button type="button" className={QUIET_BUTTON} onClick={onCancel}>
          {tr('connectors.page.cancel')}
        </button>
      </div>
    </section>
  );
}

/** Before it is connected: the one setting in Zotero, then what to add. */
function Setup({ onConnect, busy, problem }: { onConnect: () => void; busy: boolean; problem: ZoteroProblem | null }) {
  return (
    <section aria-label={tr('connectors.zotero.connect')} className={cn(CARD, 'flex flex-col gap-4')}>
      <ol className="m-0 ps-5 list-decimal flex flex-col gap-1 text-small text-shodh-text-secondary">
        <li>{tr('connectors.zotero.step1')}</li>
        <li>{tr('connectors.zotero.step2')}</li>
        <li>{tr('connectors.zotero.step3')}</li>
      </ol>
      {problem && (
        <Callout tone="warning" role="alert">
          <ProblemText problem={problem} />
        </Callout>
      )}
      <div className="flex flex-wrap items-center gap-3">
        <button type="button" className={PRIMARY_BUTTON} disabled={busy} onClick={onConnect}>
          {busy && <Spinner />}
          {problem ? tr('connectors.page.tryAgain') : tr('connectors.zotero.connect')}
        </button>
        <span className="text-caption text-shodh-text-muted">{tr('connectors.zotero.stays')}</span>
      </div>
    </section>
  );
}

function openItem(link: string) {
  void zoteroApi.open(link).catch(err => notify.error(tr('connectors.zotero.openFailed'), { description: slackError(err) }));
}

function TroubleList({ status }: { status: ZoteroStatus }) {
  const count = troubleCount(status.counts);
  if (count === 0) return null;
  return (
    <section aria-label={tr('connectors.zotero.trouble')} className={cn(CARD, 'flex flex-col gap-3')}>
      <h3 className="m-0 text-small font-semibold text-shodh-text">{`${tr('connectors.zotero.trouble')} · ${count.toLocaleString()}`}</h3>
      <ul className="m-0 p-0 list-none max-h-80 overflow-y-auto scrollbar-thin flex flex-col gap-2">
        {status.trouble.map(t => (
          <li key={`${t.link} ${t.file}`} className="flex items-center gap-3">
            <div className="flex-1 min-w-0">
              <p className="m-0 text-small text-shodh-text truncate" title={t.file}>{t.paper}</p>
              <p className="m-0 text-caption text-shodh-text-muted break-words">{troubleText(t.state)}</p>
            </div>
            <button type="button" className={QUIET_BUTTON} onClick={() => openItem(t.link)}>
              <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.zotero.open')}
            </button>
          </li>
        ))}
      </ul>
      {count > status.trouble.length && (
        <p className="m-0 text-caption text-shodh-text-muted">{tr('connectors.zotero.troubleMore', { count: (count - status.trouble.length).toLocaleString() })}</p>
      )}
    </section>
  );
}

export function ZoteroPage({ zotero, onBack }: { zotero: ConnectorStatus<ZoteroStatus>; onBack: () => void }) {
  const { status, loadError, setStatus, retry, now } = zotero;
  const [libraries, setLibraries] = useState<LibraryView[] | null>(null);
  const [problem, setProblem] = useState<ZoteroProblem | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const on = status !== null && connected(status);

  // Opening the page looks at Zotero again when the last look is old.
  useEffect(() => {
    if (on) void zoteroApi.sync(false).catch(err => console.error('Zotero could not be looked at:', err));
  }, [on]);

  const look = async () => {
    setBusy(true);
    try {
      setLibraries(await zoteroApi.look());
      setProblem(null);
    } catch (err) {
      const why = problemOf(err);
      if (on) notify.error(why.text, { description: adviceFor(why) ?? undefined });
      else setProblem(why);
    } finally {
      setBusy(false);
    }
  };
  const run = async (action: () => Promise<ZoteroStatus>) => {
    setBusy(true);
    try {
      setStatus(await action());
      setLibraries(null);
      setConfirming(false);
    } catch (err) {
      notify.error(tr('connectors.zotero.changeFailed'), { description: slackError(err) });
    } finally {
      setBusy(false);
    }
  };

  const syncing = status !== null && status.progress !== null;
  const shown = on && !syncing ? status.problem : null;
  return (
    <ConnectorPageFrame
      connector="zotero"
      name={tr('connectors.zotero.title')}
      line={tr('connectors.zotero.line')}
      pill={status ? zoteroPill(status) : null}
      loadError={loadError}
      onRetry={retry}
      onBack={onBack}
      actions={
        on ? (
          <button type="button" className={OUTLINE_BUTTON} disabled={busy || syncing} onClick={() => void run(() => zoteroApi.sync(true))}>
            <RefreshCw className={cn('w-3.5 h-3.5', syncing && 'animate-spin motion-reduce:animate-none')} aria-hidden="true" /> {tr('connectors.zotero.sync')}
          </button>
        ) : null
      }
    >
      {status && (
        <>
          {libraries ? (
            <Picker libraries={libraries} before={status.libraries} onChoose={chosen => run(() => zoteroApi.choose(chosen))} onCancel={() => setLibraries(null)} />
          ) : !on ? (
            <Setup onConnect={() => void look()} busy={busy} problem={problem} />
          ) : null}
          {on && (
            <>
              {shown?.kind === 'noSearchModels' && <SetupCard brief />}
              {shown && (
                <Callout tone={shown.kind === 'zotero' && shown.detail === 'closed' ? 'neutral' : 'warning'} role="status">
                  <ProblemText problem={shown} />
                  {shown.kind === 'anotherLibrary' && (
                    <button type="button" className={cn(PRIMARY_BUTTON, 'mt-2')} disabled={busy} onClick={() => void run(zoteroApi.startOver)}>
                      {tr('connectors.zotero.useThis')}
                    </button>
                  )}
                </Callout>
              )}
              {status.progress && (
                <div className="flex flex-col gap-1.5" role="status">
                  <p className="m-0 text-small text-shodh-text-secondary truncate">
                    {status.progress.total === 0
                      ? tr('connectors.zotero.looking')
                      : tr('connectors.zotero.reading', { done: status.progress.done.toLocaleString(), total: status.progress.total.toLocaleString(), title: status.progress.title })}
                  </p>
                  {status.progress.total > 0 && (
                    <progress
                      className="w-full h-1.5 accent-[var(--c-accent)]"
                      aria-label={tr('connectors.zotero.syncing')}
                      value={status.progress.done}
                      max={status.progress.total}
                    />
                  )}
                </div>
              )}
              <section aria-label={tr('connectors.zotero.inShodh')} className={cn(CARD, 'flex flex-col gap-3')}>
                <ul className="m-0 p-0 list-none flex flex-col gap-1">
                  {status.libraries.map(l => (
                    <li key={l.library} className="text-small text-shodh-text">
                      {libraryName(l)} <span className="text-shodh-text-muted">· {partText(l.part)}</span>
                    </li>
                  ))}
                </ul>
                <p className="m-0 text-caption text-shodh-text-muted">
                  {papersText(status.counts.papers)} · {tr('connectors.zotero.pdfs', { count: (status.counts.read + status.counts.inLibrary).toLocaleString() })} · {updatedText(status.updated, now)}
                </p>
                <div className="flex flex-wrap items-center gap-2">
                  {confirming ? (
                    <>
                      <span className="text-small text-shodh-text-secondary">{tr('connectors.zotero.disconnectQuestion')}</span>
                      <button type="button" className={DANGER_BUTTON} disabled={busy} onClick={() => void run(zoteroApi.disconnect)}>
                        {tr('connectors.zotero.disconnect')}
                      </button>
                      <button type="button" className={QUIET_BUTTON} onClick={() => setConfirming(false)}>
                        {tr('connectors.page.cancel')}
                      </button>
                    </>
                  ) : (
                    <>
                      {!libraries && (
                        <button type="button" className={OUTLINE_BUTTON} disabled={busy} onClick={() => void look()}>
                          {tr('connectors.zotero.change')}
                        </button>
                      )}
                      <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={() => setConfirming(true)}>
                        {tr('connectors.zotero.disconnect')}
                      </button>
                    </>
                  )}
                </div>
              </section>
              <TroubleList status={status} />
            </>
          )}
        </>
      )}
    </ConnectorPageFrame>
  );
}
