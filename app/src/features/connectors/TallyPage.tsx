import React, { useEffect, useRef, useState } from 'react';
import { ArrowLeft, Loader2, RefreshCw } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { StaleNotice } from '../../components/ui/StaleNotice';
import { tr } from '../../i18n/tr';
import { stalePill } from './slackModel';
import { tallyApi } from './tallyApi';
import {
  adviceFor,
  choicesOf,
  portOf,
  problemOf,
  startingChoice,
  tallyPill,
  type TallyCompany,
  type TallyFound,
  type TallyProblem,
  type TallyStatus,
} from './tallyModel';
import { ServiceMark } from './ServiceMark';
import { Callout, DANGER_BUTTON, INPUT, LABEL, OUTLINE_BUTTON, PRIMARY_BUTTON, QUIET_BUTTON, Skeleton, StatusPill } from './ui';
import type { TallyStatusState } from './useTallyStatus';

const CARD = 'rounded-xl border border-shodh-border bg-shodh-surface p-5';

function Spinner() {
  return <Loader2 className="w-4 h-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />;
}

function Advice({ code, port, message }: { code: string; port: number; message?: string }) {
  const { title, todo } = adviceFor(code, port, message);
  return (
    <>
      <p className="m-0 font-medium text-shodh-text">{title}</p>
      {todo && <p className="m-0 mt-0.5">{todo}</p>}
    </>
  );
}

/** The one setting in Tally, then finding it. */
function Setup({
  port,
  onPort,
  problem,
  busy,
  onFind,
}: {
  port: string;
  onPort: (port: string) => void;
  problem: TallyProblem | null;
  busy: boolean;
  onFind: () => void;
}) {
  return (
    <form
      aria-label={tr('connectors.tally.find')}
      className={cn(CARD, 'flex flex-col gap-4')}
      onSubmit={e => {
        e.preventDefault();
        onFind();
      }}
    >
      <ol className="m-0 ps-5 list-decimal flex flex-col gap-1 text-small text-shodh-text-secondary">
        <li>{tr('connectors.tally.step1')}</li>
        <li>{tr('connectors.tally.step2')}</li>
        <li>{tr('connectors.tally.step3')}</li>
      </ol>
      {problem && (
        <Callout tone="warning" role="alert">
          <Advice code={problem.code} port={portOf(port) ?? 0} message={problem.message} />
        </Callout>
      )}
      <div className="flex flex-wrap items-end gap-3">
        <label className="flex flex-col gap-1">
          <span className={LABEL}>{tr('connectors.tally.port')}</span>
          <input
            type="text"
            inputMode="numeric"
            maxLength={5}
            value={port}
            disabled={busy}
            onChange={e => onPort(e.target.value)}
            className={cn(INPUT, 'w-24')}
          />
        </label>
        <button type="submit" className={PRIMARY_BUTTON} disabled={busy}>
          {busy && <Spinner />}
          {busy ? tr('connectors.tally.looking') : problem ? tr('connectors.tally.tryAgain') : tr('connectors.tally.find')}
        </button>
      </div>
      <p className="m-0 text-caption text-shodh-text-muted">{tr('connectors.tally.privacy')}</p>
    </form>
  );
}

/** Which companies Shodh may read. */
function Picker({
  found,
  before,
  busy,
  onChoose,
  onCancel,
}: {
  found: TallyFound;
  before: readonly TallyCompany[];
  busy: boolean;
  onChoose: (ids: string[]) => void;
  onCancel: () => void;
}) {
  const [chosen, setChosen] = useState<string[]>(() => startingChoice(found, before));
  return (
    <section aria-label={tr('connectors.tally.choose')} className={cn(CARD, 'flex flex-col gap-4')}>
      <fieldset className="m-0 p-0 border-0 flex flex-col gap-2 min-w-0 max-h-72 overflow-y-auto scrollbar-thin">
        <legend className="p-0 mb-2 text-small font-semibold text-shodh-text">{tr('connectors.tally.choose')}</legend>
        {choicesOf(found, before).map(company => (
          <label key={company.id} className="flex items-center gap-2 text-small text-shodh-text">
            <input
              type="checkbox"
              className="w-3.5 h-3.5 accent-[var(--c-accent)] rounded"
              checked={chosen.includes(company.id)}
              onChange={e => setChosen(now => (e.target.checked ? [...now, company.id] : now.filter(id => id !== company.id)))}
            />
            <span className="truncate">{company.name}</span>
            {!company.open && <span className="shrink-0 text-shodh-text-muted">{tr('connectors.tally.closedNow')}</span>}
          </label>
        ))}
      </fieldset>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={PRIMARY_BUTTON} disabled={busy || chosen.length === 0} onClick={() => onChoose(chosen)}>
          {busy && <Spinner />}
          {tr('connectors.tally.allow')}
        </button>
        <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={onCancel}>
          {tr('connectors.tally.cancel')}
        </button>
      </div>
      <p className="m-0 text-caption text-shodh-text-muted">{tr('connectors.tally.privacy')}</p>
    </section>
  );
}

/** The companies Shodh may read, and what can be done about the connection. */
function Connected({
  status,
  busy,
  onChange,
  onCheck,
  onDisconnect,
}: {
  status: TallyStatus;
  busy: boolean;
  onChange: () => void;
  onCheck: () => void;
  onDisconnect: () => void;
}) {
  const [confirming, setConfirming] = useState(false);
  return (
    <>
      {status.problem && (
        <Callout tone={tallyPill(status).tone} role="status">
          <Advice code={status.problem} port={status.port} />
          <button type="button" className={cn(PRIMARY_BUTTON, 'mt-2')} disabled={busy} onClick={onCheck}>
            {busy ? <Spinner /> : <RefreshCw className="w-3.5 h-3.5" aria-hidden="true" />} {tr('connectors.tally.checkAgain')}
          </button>
        </Callout>
      )}
      {status.education && (
        <Callout tone="neutral" role="status">
          <p className="m-0">{tr('connectors.tally.education')}</p>
        </Callout>
      )}
      <section aria-label={tr('connectors.tally.readable')} className={cn(CARD, 'flex flex-col gap-3')}>
        <h3 className="m-0 text-small font-semibold text-shodh-text">{tr('connectors.tally.readable')}</h3>
        <ul className="m-0 p-0 list-none flex flex-col gap-1">
          {status.companies.map(company => (
            <li key={company.id} className="text-small text-shodh-text break-words">{company.name}</li>
          ))}
        </ul>
        <p className="m-0 text-caption text-shodh-text-muted">
          {tr('connectors.tally.readOnly', { port: String(status.port) })} {tr('connectors.tally.privacy')}
        </p>
        <div className="flex flex-wrap items-center gap-2">
          {confirming ? (
            <>
              <span className="text-small text-shodh-text-secondary">{tr('connectors.tally.disconnectQuestion')}</span>
              <button type="button" className={DANGER_BUTTON} disabled={busy} onClick={onDisconnect}>
                {tr('connectors.tally.disconnect')}
              </button>
              <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={() => setConfirming(false)}>
                {tr('connectors.tally.cancel')}
              </button>
            </>
          ) : (
            <>
              <button type="button" className={OUTLINE_BUTTON} disabled={busy} onClick={onChange}>
                {tr('connectors.tally.change')}
              </button>
              <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={() => setConfirming(true)}>
                {tr('connectors.tally.disconnect')}
              </button>
            </>
          )}
        </div>
      </section>
    </>
  );
}

/** Tally: the setup until companies are chosen, then the connection. */
export function TallyPage({ tally, onBack }: { tally: TallyStatusState; onBack: () => void }) {
  const { status, loadError, setStatus, retry, sample } = tally;
  const [typed, setTyped] = useState<string | null>(null);
  const [found, setFound] = useState<TallyFound | null>(null);
  const [problem, setProblem] = useState<TallyProblem | null>(null);
  /** The connected page's "Change": the setup again, over the saved choice. */
  const [changing, setChanging] = useState(false);
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const port = typed ?? String(status?.port ?? '');
  const before = status?.companies ?? [];
  const setup = status !== null && (status.state === 'not_connected' || changing);
  const pill = status ? tallyPill(status) : null;

  /** One request at a time; a page closed meanwhile is left alone. */
  const run = async (work: () => Promise<void>, failed: (problem: TallyProblem) => void) => {
    setBusy(true);
    try {
      await work();
    } catch (err) {
      if (mounted.current) failed(problemOf(err));
    } finally {
      if (mounted.current) setBusy(false);
    }
  };
  const look = (wanted: string) => {
    const number = portOf(wanted);
    if (number === null) {
      setProblem({ code: 'bad_port', message: '' });
      return;
    }
    void run(async () => {
      const open = await tallyApi.look(number);
      if (!mounted.current) return;
      setFound(open);
      setProblem(null);
    }, setProblem);
  };
  const leave = () => {
    setFound(null);
    setProblem(null);
    setTyped(null);
    setChanging(false);
  };
  const choose = (ids: string[]) =>
    void run(
      async () => {
        setStatus(await tallyApi.connect(portOf(port) ?? 0, ids));
        if (mounted.current) leave();
      },
      why => {
        // Tally went away between the two steps: back to finding it.
        setFound(null);
        setProblem(why);
      },
    );
  const check = () =>
    void run(async () => setStatus(await tallyApi.check()), why => notify.error(tr('connectors.tally.failed'), { description: why.message }));
  const disconnect = () =>
    void run(
      async () => {
        setStatus(await tallyApi.disconnect());
        if (mounted.current) leave();
      },
      why => notify.error(tr('connectors.tally.failed'), { description: why.message }),
    );

  return (
    <div className="flex flex-col gap-5" data-connector-page="tally">
      <button type="button" data-connectors-back onClick={onBack} className={cn(QUIET_BUTTON, 'self-start -ms-2.5')}>
        <ArrowLeft className="w-3.5 h-3.5 rtl:rotate-180" aria-hidden="true" /> {tr('connectors.tally.back')}
      </button>
      {status && loadError && <StaleNotice error={loadError} onRetry={retry} />}
      <header className="flex items-start gap-3.5">
        <ServiceMark service="tally" size="lg" />
        <div className="flex-1 min-w-0">
          <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
            <h2 className="m-0 text-title font-semibold text-shodh-text">{tr('connectors.tally.title')}</h2>
            {pill && (
              <span role="status" aria-live="polite">
                <StatusPill pill={loadError ? stalePill(pill) : pill} />
              </span>
            )}
          </div>
          <p className="m-0 mt-0.5 text-small text-shodh-text-secondary">{tr('connectors.tally.line')}</p>
        </div>
      </header>
      {!status ? (
        loadError ? (
          <Callout tone="error" role="alert">
            <p className="m-0">{loadError}</p>
            <button type="button" className={cn(OUTLINE_BUTTON, 'mt-2')} onClick={retry}>
              {tr('connectors.tally.tryAgain')}
            </button>
          </Callout>
        ) : (
          <div aria-busy="true" aria-label={tr('connectors.tally.loading')}>
            <Skeleton className="h-48 w-full" />
          </div>
        )
      ) : setup ? (
        found ? (
          <Picker found={found} before={before} busy={busy} onChoose={choose} onCancel={leave} />
        ) : (
          <>
            <Setup port={port} onPort={next => {
                setTyped(next);
                setProblem(null);
              }} problem={sample ? sample.problem : problem} busy={busy} onFind={() => look(port)} />
            {changing && (
              <button type="button" className={cn(QUIET_BUTTON, 'self-start')} disabled={busy} onClick={leave}>
                {tr('connectors.tally.cancel')}
              </button>
            )}
          </>
        )
      ) : (
        <Connected
          status={status}
          busy={busy}
          onChange={() => {
            setChanging(true);
            look(port);
          }}
          onCheck={check}
          onDisconnect={disconnect}
        />
      )}
    </div>
  );
}
