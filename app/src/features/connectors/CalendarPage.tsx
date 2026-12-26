import React, { useId, useState } from 'react';
import { openUrl } from '@tauri-apps/plugin-opener';
import { ExternalLink, Loader2, Plus, RefreshCw } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { tr } from '../../i18n/tr';
import { slackError } from './api';
import { calendarApi } from './calendarApi';
import {
  CALENDAR_COLOURS,
  COLOUR_VALUE,
  REMINDERS,
  SERVICES,
  calendarPill,
  colourName,
  needsAddress,
  reminderLabel,
  serviceGuide,
  unreadText,
  updatedText,
  type CalendarStatus,
  type CalendarView,
  type Service,
} from './calendarModel';
import { ConnectorPageFrame, LocalOnlyNotice } from './ConnectorPageFrame';
import { Callout, DANGER_BUTTON, FOCUS_RING, INPUT, OUTLINE_BUTTON, PRIMARY_BUTTON, QUIET_BUTTON } from './ui';
import type { ConnectorStatus } from './useConnectorStatus';

function openLink(url: string) {
  void openUrl(url).catch(err => notify.error(tr('connectors.page.linkFailed'), { description: slackError(err) }));
}

/**
 * The one field an address is typed in. It is hidden like a password, sent once and
 * forgotten; an error leaves it there to correct.
 */
function AddressForm({ action, onSend, onCancel }: { action: string; onSend: (address: string) => Promise<void>; onCancel?: () => void }) {
  const [address, setAddress] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const field = useId();
  const send = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await onSend(address);
      setAddress('');
    } catch (err) {
      setError(slackError(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form onSubmit={e => void send(e)} className="flex flex-col gap-2 max-w-xl">
      <label htmlFor={field} className="text-small font-medium text-shodh-text">
        {tr('connectors.calendar.address')}
      </label>
      <div className="flex flex-wrap gap-2">
        <input
          id={field}
          type="password"
          autoComplete="off"
          spellCheck={false}
          data-testid="calendar-address"
          value={address}
          onChange={e => setAddress(e.target.value)}
          placeholder="https://…"
          aria-invalid={error !== null}
          aria-describedby={`${field}-help`}
          className={cn(INPUT, 'flex-1 min-w-[16rem]')}
        />
        <button type="submit" className={PRIMARY_BUTTON} disabled={busy || address.trim() === ''}>
          {busy && <Loader2 className="w-4 h-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
          {action}
        </button>
        {onCancel && (
          <button type="button" className={QUIET_BUTTON} onClick={onCancel}>
            {tr('connectors.page.cancel')}
          </button>
        )}
      </div>
      <p id={`${field}-help`} role={error ? 'alert' : undefined} className={cn('m-0 text-caption', error ? 'text-shodh-error' : 'text-shodh-text-muted')}>
        {error ?? tr('connectors.calendar.addressHelp')}
      </p>
    </form>
  );
}

/** Where to find the address, for one service at a time, then the field. */
function LinkCalendar({ onStatus, onDone }: { onStatus: (status: CalendarStatus) => void; onDone?: () => void }) {
  const [service, setService] = useState<Service>('google');
  const guide = serviceGuide(service);
  return (
    <section aria-label={tr('connectors.calendar.link')} className="flex flex-col gap-4 rounded-xl border border-shodh-border bg-shodh-surface p-5">
      <div role="group" aria-label={tr('connectors.calendar.service')} className="flex flex-wrap gap-1.5">
        {SERVICES.map(s => (
          <button
            key={s}
            type="button"
            aria-pressed={s === service}
            onClick={() => setService(s)}
            className={cn(
              'h-8 px-3 rounded-full border text-small transition-colors duration-micro',
              s === service ? 'border-shodh-accent bg-shodh-accent-soft text-shodh-text' : 'border-shodh-border text-shodh-text-secondary hover:bg-shodh-raised',
              FOCUS_RING,
            )}
          >
            {serviceGuide(s).name}
          </button>
        ))}
      </div>
      <ol className="m-0 ps-5 list-decimal flex flex-col gap-1 text-small text-shodh-text-secondary">
        {guide.steps.map(step => (
          <li key={step}>{step}</li>
        ))}
      </ol>
      {guide.url && (
        <button type="button" className={cn(OUTLINE_BUTTON, 'self-start')} onClick={() => openLink(guide.url as string)}>
          <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.calendar.openService', { service: guide.name })}
        </button>
      )}
      <AddressForm
        action={tr('connectors.calendar.linkAction')}
        onCancel={onDone}
        onSend={async address => {
          onStatus(await calendarApi.add(address));
          notify.success(tr('connectors.calendar.linkedToast'));
          onDone?.();
        }}
      />
    </section>
  );
}

function CalendarRow({ calendar, localOnly, now, onStatus }: { calendar: CalendarView; localOnly: boolean; now: number; onStatus: (status: CalendarStatus) => void }) {
  const [name, setName] = useState(calendar.name);
  const [replacing, setReplacing] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const run = async (action: () => Promise<CalendarStatus>) => {
    setBusy(true);
    try {
      onStatus(await action());
    } catch (err) {
      setName(calendar.name);
      notify.error(tr('connectors.calendar.changeFailed'), { description: slackError(err) });
    } finally {
      setBusy(false);
    }
  };
  const change = (edit: Partial<Pick<CalendarView, 'name' | 'colour' | 'remindMinutes'>>) => {
    const { colour, remindMinutes } = calendar;
    void run(() => calendarApi.change(calendar.id, { name: calendar.name, colour, remindMinutes, ...edit }));
  };
  const rename = () => {
    if (name.trim() === calendar.name) return;
    if (name.trim() === '') setName(calendar.name);
    else change({ name });
  };
  const askAddress = !localOnly && calendar.problem !== null && needsAddress(calendar.problem.kind);
  return (
    <li className="flex flex-col gap-3 rounded-xl border border-shodh-border bg-shodh-surface p-4">
      <div className="flex flex-wrap items-center gap-3">
        <span aria-hidden="true" className="w-3 h-3 rounded-full shrink-0" style={{ background: COLOUR_VALUE[calendar.colour] }} />
        <input
          value={name}
          maxLength={80}
          disabled={busy}
          aria-label={tr('connectors.calendar.name')}
          onChange={e => setName(e.target.value)}
          onBlur={rename}
          onKeyDown={e => {
            if (e.key === 'Enter') e.currentTarget.blur();
          }}
          className={cn(INPUT, 'flex-1 min-w-[10rem] font-medium')}
        />
        <div role="group" aria-label={tr('connectors.calendar.colour')} className="flex items-center gap-1">
          {CALENDAR_COLOURS.map(colour => (
            <button
              key={colour}
              type="button"
              disabled={busy}
              aria-label={colourName(colour)}
              aria-pressed={colour === calendar.colour}
              onClick={() => change({ colour })}
              className={cn('w-6 h-6 rounded-full border-2 inline-flex items-center justify-center', colour === calendar.colour ? 'border-shodh-text' : 'border-transparent', FOCUS_RING)}
            >
              <span className="w-3.5 h-3.5 rounded-full" style={{ background: COLOUR_VALUE[colour] }} />
            </button>
          ))}
        </div>
        <label className="flex items-center gap-2 text-small text-shodh-text-secondary" title={tr('connectors.calendar.reminderHelp')}>
          {tr('connectors.calendar.reminder')}
          <select
            value={calendar.remindMinutes ?? ''}
            disabled={busy}
            onChange={e => change({ remindMinutes: e.target.value === '' ? null : Number(e.target.value) })}
            className={cn(INPUT, 'w-auto')}
          >
            {REMINDERS.map(minutes => (
              <option key={minutes ?? 'off'} value={minutes ?? ''}>
                {reminderLabel(minutes)}
              </option>
            ))}
          </select>
        </label>
      </div>
      {calendar.problem && !localOnly && !replacing && (
        <Callout tone="warning" role="status">
          <p className="m-0">{calendar.problem.text}</p>
          {askAddress && (
            <button type="button" className={cn(PRIMARY_BUTTON, 'mt-2')} onClick={() => setReplacing(true)}>
              {tr('connectors.calendar.newAddress')}
            </button>
          )}
        </Callout>
      )}
      {replacing && (
        <AddressForm
          action={tr('connectors.calendar.saveAddress')}
          onCancel={() => setReplacing(false)}
          onSend={async address => {
            onStatus(await calendarApi.replaceAddress(calendar.id, address));
            setReplacing(false);
          }}
        />
      )}
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <span className="flex-1 min-w-0 text-caption text-shodh-text-muted">
          {calendar.host} · {updatedText(calendar.updated, now)}
          {calendar.unread > 0 && ` · ${unreadText(calendar.unread)}`}
        </span>
        {confirming ? (
          <>
            <span className="text-small text-shodh-text-secondary">{tr('connectors.calendar.removeQuestion')}</span>
            <button type="button" className={DANGER_BUTTON} disabled={busy} onClick={() => void run(() => calendarApi.remove(calendar.id))}>
              {tr('connectors.calendar.remove')}
            </button>
            <button type="button" className={QUIET_BUTTON} onClick={() => setConfirming(false)}>
              {tr('connectors.page.cancel')}
            </button>
          </>
        ) : (
          <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={() => setConfirming(true)}>
            {tr('connectors.calendar.remove')}
          </button>
        )}
      </div>
    </li>
  );
}

export function CalendarPage({ calendar, onBack }: { calendar: ConnectorStatus<CalendarStatus>; onBack: () => void }) {
  const { status, loadError, setStatus, retry, now } = calendar;
  const [adding, setAdding] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const refresh = async () => {
    setRefreshing(true);
    try {
      setStatus(await calendarApi.refresh());
    } catch (err) {
      notify.error(tr('connectors.page.refreshFailed'), { description: slackError(err) });
    } finally {
      setRefreshing(false);
    }
  };
  const linked = status !== null && status.calendars.length > 0;
  return (
    <ConnectorPageFrame
      connector="calendar"
      name={tr('connectors.calendar.title')}
      line={tr('connectors.calendar.line')}
      pill={status ? calendarPill(status) : null}
      loadError={loadError}
      onRetry={retry}
      onBack={onBack}
      actions={
        linked && !status.localOnly ? (
          <button type="button" className={OUTLINE_BUTTON} disabled={refreshing} onClick={() => void refresh()}>
            <RefreshCw className={cn('w-3.5 h-3.5', refreshing && 'animate-spin motion-reduce:animate-none')} aria-hidden="true" /> {tr('connectors.page.refresh')}
          </button>
        ) : null
      }
    >
      {status && (
        <>
          {status.localOnly && <LocalOnlyNotice text={linked ? tr('connectors.calendar.localOnlyLinked') : tr('connectors.calendar.localOnly')} />}
          {linked && (
            <>
              <ul className="m-0 p-0 list-none flex flex-col gap-3">
                {status.calendars.map(c => (
                  <CalendarRow key={c.id} calendar={c} localOnly={status.localOnly} now={now} onStatus={setStatus} />
                ))}
              </ul>
              <p className="m-0 text-caption text-shodh-text-muted">{tr('connectors.calendar.slow')}</p>
            </>
          )}
          {!status.localOnly &&
            (!linked || adding ? (
              <LinkCalendar onStatus={setStatus} onDone={linked ? () => setAdding(false) : undefined} />
            ) : (
              <button type="button" className={cn(OUTLINE_BUTTON, 'self-start')} onClick={() => setAdding(true)}>
                <Plus className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.calendar.linkAnother')}
              </button>
            ))}
        </>
      )}
    </ConnectorPageFrame>
  );
}
