/**
 * Shodh's suggestions under an answer (proactive PR 8a): one card per task, decision or
 * fact the answer's `propose_items` made, each with one obvious action, Save. Nothing is
 * saved until the user clicks it; what was done shows on the card in every window
 * (`proposal_commands.rs`, the `proposals-changed` event).
 *
 * - A task saves in Tasks, linked to this chat; Edit changes its title, project and due
 *   date first. A decision or a fact saves in memory.
 * - A decision or fact from an answer that read documents says "From a document".
 * - Cards wait for their answer to end: until then the conversation does not hold them.
 */
import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Check, Lightbulb, Pencil, Undo2, X } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { isLive } from '../agent/reducer';
import type { TranscriptState } from '../agent/reducer';
import type { SearchHit } from './types';
import { listProjects } from '../tasks/historyApi';
import { openInTasks } from '../tasks/openInTasks';
import { requestSettingsSection } from '../memory/navigation';
import { PROPOSALS_CHANGED_EVENT, proposalDismiss, proposalSave, proposalStates, proposalUndismiss } from './proposalApi';
import type { ProposalEdits, ProposalRef } from './proposalApi';
import {
  cardState,
  citationWords,
  headerCount,
  kindLabel,
  openCount,
  proposalStepsOf,
  saveTooltip,
  savedWords,
  sourceWords,
  taskLine,
  viewKey,
  viewsByKey,
} from './proposals';
import type { ProposalItem, ProposalStep, ProposalView } from './proposals';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

const PRIMARY = 'inline-flex items-center gap-1.5 h-7 px-2.5 rounded-md text-small font-semibold bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-micro';
const SECONDARY = 'inline-flex items-center gap-1.5 h-7 px-2 rounded-md text-small text-shodh-text-secondary bg-shodh-raised-2 hover:bg-shodh-pressed hover:text-shodh-text disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-micro';
const ICON_BUTTON = 'inline-flex items-center justify-center h-7 w-7 rounded-md text-shodh-text-muted hover:bg-shodh-pressed hover:text-shodh-text disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-micro';
/** A passage's number, drawn as the answer's citations are (`RunPanel.tsx`'s pill). */
const PILL = 'inline-flex items-center justify-center min-w-6 h-[18px] px-1 rounded-[5px] bg-shodh-pressed text-caption font-bold leading-none tabular-nums text-shodh-text-secondary';
const FIELD = 'h-8 px-2 rounded-md bg-shodh-surface border border-shodh-border text-small text-shodh-text focus:outline-none focus-visible:ring-2 focus-visible:ring-ring';

interface ProposalCardsProps {
  transcript: TranscriptState;
  conversationId: string;
  messageId: string;
  hits: readonly SearchHit[];
  onOpenCitation: (hit: SearchHit, trigger: HTMLElement) => void;
}

/** What one card is doing now, besides its stored state. */
type Busy = { kind: 'saving' } | { kind: 'editing' } | { kind: 'error'; message: string } | null;

function errorText(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  return tr('ask.proposalCards.couldNotSave');
}

export function ProposalCards({ transcript, conversationId, messageId, hits, onOpenCitation }: ProposalCardsProps) {
  const steps = useMemo(() => proposalStepsOf(transcript), [transcript]);
  const [views, setViews] = useState<ProposalView[]>([]);
  const ended = !isLive(transcript);

  const reload = useCallback(() => {
    proposalStates(conversationId)
      .then(setViews)
      .catch(error => console.error('Suggestions: what was done with them could not be read:', error));
  }, [conversationId]);

  useEffect(() => {
    if (steps.length === 0) return undefined;
    reload();
    let disposed = false;
    const offs: Array<() => void> = [];
    const follow = (event: string, matches: (payload: unknown) => boolean) => {
      listen<unknown>(event, e => { if (matches(e.payload)) reload(); })
        .then(off => { if (disposed) off(); else offs.push(off); })
        .catch(error => console.error(`Suggestions: ${event} is not followed:`, error));
    };
    follow(PROPOSALS_CHANGED_EVENT, p => typeof p === 'object' && p !== null && (p as { conversationId?: unknown }).conversationId === conversationId);
    // A saved task deleted in Tasks says so here.
    follow('calendar-changed', () => true);
    return () => {
      disposed = true;
      for (const off of offs) off();
    };
  }, [steps.length, reload, conversationId]);

  const byKey = useMemo(() => viewsByKey(views), [views]);
  if (steps.length === 0) return null;
  const open = openCount(steps, byKey);
  const total = steps.reduce((n, s) => n + s.items.length, 0);

  const replace = (view: ProposalView) =>
    setViews(prev => [...prev.filter(v => viewKey(v.runId, v.stepId, v.idx) !== viewKey(view.runId, view.stepId, view.idx)), view]);
  const forget = (step: ProposalStep, idx: number) =>
    setViews(prev => prev.filter(v => viewKey(v.runId, v.stepId, v.idx) !== viewKey(step.runId, step.stepId, idx)));

  return (
    <section
      data-testid="proposal-cards"
      aria-label={tr('ask.proposalCards.shodhSuggests')}
      className="flex flex-col gap-2 rounded-xl border border-shodh-border bg-shodh-surface p-3"
    >
      <div className="flex items-center gap-2 min-w-0">
        <Lightbulb className="w-4 h-4 shrink-0 text-shodh-accent-text" aria-hidden="true" />
        <h3 className="m-0 text-small font-semibold text-shodh-text">{tr('ask.proposalCards.shodhSuggests')}</h3>
        <span className="flex-1" />
        <span className="text-caption text-shodh-text-muted" aria-live="polite">
          {open === 0 ? tr('ask.proposalCards.suggestedDone', { count: total }) : headerCount(open)}
        </span>
      </div>
      <ul className="m-0 p-0 list-none flex flex-col divide-y divide-shodh-border">
        {steps.flatMap(step =>
          step.items.map(item => (
            <ProposalCard
              key={viewKey(step.runId, step.stepId, item.idx)}
              item={item}
              view={byKey.get(viewKey(step.runId, step.stepId, item.idx))}
              state={cardState(step, item, byKey, ended)}
              target={{ conversationId, messageId, stepId: step.stepId, idx: item.idx }}
              hits={hits}
              onOpenCitation={onOpenCitation}
              onView={replace}
              onUndismissed={() => forget(step, item.idx)}
            />
          )),
        )}
      </ul>
    </section>
  );
}

interface CardProps {
  item: ProposalItem;
  view: ProposalView | undefined;
  state: ReturnType<typeof cardState>;
  target: ProposalRef;
  hits: readonly SearchHit[];
  onOpenCitation: (hit: SearchHit, trigger: HTMLElement) => void;
  onView: (view: ProposalView) => void;
  onUndismissed: () => void;
}

function ProposalCard({ item, view, state, target, hits, onOpenCitation, onView, onUndismissed }: CardProps) {
  const [busy, setBusy] = useState<Busy>(null);
  const [edits, setEdits] = useState<ProposalEdits>(() => ({ title: item.text, project: item.task?.project ?? '', due: item.task?.due?.slice(0, 10) ?? '' }));
  const [projects, setProjects] = useState<string[] | null>(null);
  const editing = busy?.kind === 'editing';
  const saving = busy?.kind === 'saving';

  const startEdit = useCallback(() => {
    setBusy({ kind: 'editing' });
    const workspace = item.task?.workspaceId ?? null;
    if (!workspace) {
      setProjects([]);
      return;
    }
    listProjects(workspace)
      .then(list => setProjects(list.filter(p => !p.archivedAt).map(p => p.name)))
      .catch(() => setProjects(item.task?.project ? [item.task.project] : []));
  }, [item.task]);

  const save = (withEdits: ProposalEdits | null) => {
    setBusy({ kind: 'saving' });
    proposalSave(target, withEdits)
      .then(saved => {
        setBusy(null);
        onView(saved);
      })
      .catch(error => setBusy({ kind: 'error', message: errorText(error) }));
  };
  const dismiss = () => {
    setBusy(null);
    proposalDismiss(target)
      .then(onView)
      .catch(error => setBusy({ kind: 'error', message: errorText(error) }));
  };
  const undo = () => {
    proposalUndismiss(target)
      .then(() => onUndismissed())
      .catch(error => setBusy({ kind: 'error', message: errorText(error) }));
  };
  const openSaved = () => {
    if (item.kind === 'task' && view?.savedRef) {
      openInTasks({ taskId: view.savedRef });
    } else {
      requestSettingsSection('memory');
      window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
    }
  };

  if (state === 'dismissed') {
    return (
      <li className="flex items-center gap-2 py-1.5 min-w-0" data-proposal-state="dismissed">
        <span className="min-w-0 truncate text-caption text-shodh-text-muted" title={item.text}>
          {tr('ask.proposalCards.dismissed')}
        </span>
        <button type="button" onClick={undo} title={tr('ask.proposalCards.undoTip')} className={cn(SECONDARY, FOCUS_RING)}>
          <Undo2 className="w-3.5 h-3.5" aria-hidden="true" />
          {tr('ask.proposalCards.undo')}
        </button>
      </li>
    );
  }

  const fromSource = sourceWords(item);
  const line = item.kind === 'task' ? taskLine(item.task) : '';

  return (
    <li className="flex flex-col gap-1.5 py-2 min-w-0" data-proposal-state={state} data-proposal-kind={item.kind}>
      <div className="flex items-start gap-2 min-w-0">
        <span className="shrink-0 mt-0.5 px-1.5 rounded bg-shodh-raised text-caption font-medium text-shodh-text-secondary">{kindLabel(item.kind)}</span>
        {editing ? (
          <input
            autoFocus
            value={edits.title}
            onChange={e => setEdits({ ...edits, title: e.target.value })}
            onKeyDown={e => {
              if (e.key === 'Enter' && edits.title.trim()) { e.preventDefault(); save(edits); }
              if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setBusy(null); }
            }}
            maxLength={200}
            aria-label={tr('ask.proposalCards.title')}
            className={cn(FIELD, 'flex-1 min-w-0')}
          />
        ) : (
          <p className="m-0 flex-1 min-w-0 text-small text-shodh-text break-words">{item.text}</p>
        )}
      </div>

      {editing ? (
        <div className="flex items-center gap-2 flex-wrap">
          <label className="inline-flex items-center gap-1.5 text-caption text-shodh-text-muted">
            {tr('ask.proposalCards.project')}
            <select
              value={edits.project}
              onChange={e => setEdits({ ...edits, project: e.target.value })}
              disabled={projects === null}
              className={cn(FIELD, 'max-w-48')}
            >
              <option value="">{tr('ask.proposalCards.noProject')}</option>
              {(projects ?? []).map(name => <option key={name} value={name}>{name}</option>)}
            </select>
          </label>
          <label className="inline-flex items-center gap-1.5 text-caption text-shodh-text-muted">
            {tr('ask.proposalCards.dueLabel')}
            <input type="date" value={edits.due} onChange={e => setEdits({ ...edits, due: e.target.value })} className={FIELD} />
          </label>
          <span className="flex-1" />
          <button type="button" onClick={() => save(edits)} disabled={!edits.title.trim()} className={cn(PRIMARY, FOCUS_RING)}>
            {tr('ask.proposalCards.save')}
          </button>
          <button type="button" onClick={() => setBusy(null)} className={cn(SECONDARY, FOCUS_RING)}>
            {tr('ask.proposalCards.cancel')}
          </button>
        </div>
      ) : (
        <div className="flex items-center gap-2 flex-wrap min-w-0">
          {line && <span className="min-w-0 truncate text-caption text-shodh-text-secondary" title={line}>{line}</span>}
          {item.citations.map(citation => {
            // The pill the answer cites with: the passage's number, opening it.
            const hit = hits.find(h => h.number === citation.n);
            const tip = tr('ask.proposalCards.passageTip', { n: citation.n, source: citationWords(citation) });
            if (!hit) return <span key={citation.n} title={tip} className={PILL}>{citation.n}</span>;
            return (
              <button
                key={citation.n}
                type="button"
                onClick={e => onOpenCitation(hit, e.currentTarget)}
                title={tip}
                aria-label={tip}
                className={cn('target-24 relative', PILL, 'hover:bg-shodh-border-strong hover:text-shodh-text', FOCUS_RING)}
              >
                {citation.n}
              </button>
            );
          })}
          {fromSource && (
            <span className="text-caption text-shodh-warning" title={tr('ask.proposalCards.fromSourceTip')}>{fromSource}</span>
          )}
          <span className="flex-1" />
          {state === 'saved' || state === 'gone' ? (
            <>
              <span className={cn('inline-flex items-center gap-1 text-caption', state === 'gone' ? 'text-shodh-text-muted' : 'text-shodh-success')}>
                {state === 'saved' && <Check className="w-3.5 h-3.5" aria-hidden="true" />}
                {state === 'gone' ? tr('ask.proposalCards.savedSinceDeleted') : savedWords(item, view)}
              </span>
              {state === 'saved' && (
                <button type="button" onClick={openSaved} title={tr('ask.proposalCards.openTip')} className={cn(SECONDARY, FOCUS_RING)}>
                  {tr('ask.proposalCards.open')}
                </button>
              )}
            </>
          ) : (
            <>
              <button
                type="button"
                onClick={() => (busy?.kind === 'error' && item.kind === 'task' ? startEdit() : save(null))}
                disabled={state === 'waiting' || saving}
                title={state === 'waiting' ? tr('ask.proposalCards.readyWhenTheAnswerEnds') : saveTooltip(item.kind)}
                data-proposal-save={target.idx}
                className={cn(PRIMARY, FOCUS_RING)}
              >
                {saving ? tr('ask.proposalCards.saving') : busy?.kind === 'error' && item.kind === 'task' ? tr('ask.proposalCards.edit') : tr('ask.proposalCards.save')}
              </button>
              {item.kind === 'task' && busy?.kind !== 'error' && (
                <button
                  type="button"
                  onClick={startEdit}
                  disabled={state === 'waiting' || saving}
                  title={tr('ask.proposalCards.editTip')}
                  data-proposal-edit={target.idx}
                  className={cn(SECONDARY, FOCUS_RING)}
                >
                  <Pencil className="w-3.5 h-3.5" aria-hidden="true" />
                  {tr('ask.proposalCards.edit')}
                </button>
              )}
              <button
                type="button"
                onClick={dismiss}
                disabled={state === 'waiting' || saving}
                title={tr('ask.proposalCards.dismiss')}
                aria-label={tr('ask.proposalCards.dismiss')}
                className={cn(ICON_BUTTON, FOCUS_RING)}
              >
                <X className="w-4 h-4" aria-hidden="true" />
              </button>
            </>
          )}
        </div>
      )}

      {busy?.kind === 'error' && (
        <p role="alert" className="m-0 text-caption text-shodh-error break-words">
          {tr('ask.proposalCards.couldNotSaveBecause', { reason: busy.message })}
        </p>
      )}
    </li>
  );
}
