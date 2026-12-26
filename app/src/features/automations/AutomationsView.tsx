/**
 * Automations: instructions Shodh runs on a schedule, when something arrives, or when the
 * user starts one.
 *
 * - One sentence makes one: "What should Shodh do, and when?". The automations' model
 *   drafts it (one call) and it opens as a card to check; without a model, or when the
 *   draft fails, the words are its instruction. Nothing is saved until Save.
 * - One row each, newest first (`AutomationRow`): its eight days on a line, what happens
 *   next in words, its switch. A row opens in place into a card.
 * - With none yet: examples to try, and the templates as rows ready to set up.
 * - The footer: the model automations use, tagged with whose limit it counts against, and
 *   today's model calls.
 */
import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Loader2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import { APP_SETTINGS_CHANGED } from '../../lib/appSettings';
import { agentItemKey, revealAgentItem } from '../../lib/agentHighlight';
import { useNavigationTarget } from '../agent/useNavigationTarget';
import { CallsToday } from '../modelPicker/CallsToday';
import { modelApi, MODEL_CHANGED_EVENT } from '../modelPicker/modelApi';
import type { ModelRef, PickerView } from '../modelPicker/modelTypes';
import { whatsNewApi, WHATS_NEW_CHANGED_EVENT } from '../whatsNew/api';
import { workspacesApi } from '../workspaces/api';
import type { WorkspaceListing } from '../workspaces/types';
import { PageFrame } from '../../components/shell/PageFrame';
import { ViewState } from '../../components/shell/ViewState';
import { AUTOMATIONS_CHANGED_EVENT, automationsApi, errorText, onNewAutomation, takeNewAutomation } from './api';
import { AutomationEditor } from './AutomationEditor';
import type { Choice } from './AutomationEditor';
import { AutomationRow, CARD, OPEN_CARD } from './AutomationRow';
import { Fold } from './Fold';
import { limitTag, modelKey, prefillFromDraft, prefillFromTemplate, prefillFromWords } from './model';
import type { Automation, FormPrefill, Given, Template } from './model';
import { DayNames, FOCUS_RING, LINE_COLUMN, LineOfDays, NAME_COLUMN, PRIMARY, QUIET, ROW_GAP, StartIcon } from './parts';
import { lineOf, nextAfter, scheduleWords } from './timeline';

const EXAMPLES = ['Every weekday at 8am, tell me what is due', 'Every Friday at 5pm, list what I read this week', 'When files arrive, sort them into workspaces'];

/** The last part of a folder's path, as the Library names it. */
function folderName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** The models the automations may use: what the picker already offers, without repeats. */
function modelChoices(view: PickerView | null): { model: ModelRef; name: string }[] {
  if (!view) return [];
  const seen = new Set<string>();
  const out: { model: ModelRef; name: string }[] = [];
  const add = (model: ModelRef | null, name?: string | null) => {
    if (!model || seen.has(modelKey(model))) return;
    seen.add(modelKey(model));
    out.push({ model, name: name || model.model });
  };
  for (const pick of view.picks) add(pick.model, pick.name ? `${pick.label}: ${pick.name}` : null);
  for (const model of view.prefs.favourites) add(model);
  for (const model of view.prefs.recent) add(model);
  for (const m of view.models) if (m.provider === 'lmstudio' || m.provider === 'builtin') add({ provider: m.provider, model: m.id }, m.name);
  return out;
}

function ModelControl({ chosen, onChange }: { chosen: ModelRef | null; onChange: (model: ModelRef | null) => Promise<void> }) {
  const id = useId();
  const [view, setView] = useState<PickerView | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    const load = () => modelApi.view().then(v => live && setView(v)).catch(() => live && setView(null));
    void load();
    const reload = () => void load();
    window.addEventListener(MODEL_CHANGED_EVENT, reload);
    return () => {
      live = false;
      window.removeEventListener(MODEL_CHANGED_EVENT, reload);
    };
  }, []);
  const choices = useMemo(() => {
    const list = modelChoices(view);
    if (chosen && !list.some(c => modelKey(c.model) === modelKey(chosen))) list.unshift({ model: chosen, name: chosen.model });
    return list;
  }, [view, chosen]);
  const chat = view?.active?.model ?? null;
  const tag = limitTag(chosen, chat);
  return (
    <div className="flex items-center gap-2 min-w-0">
      <label htmlFor={id} className="text-small text-shodh-text-muted shrink-0">Model</label>
      <select
        id={id}
        value={modelKey(chosen)}
        disabled={saving}
        onChange={e => {
          const next = choices.find(c => modelKey(c.model) === e.target.value)?.model ?? null;
          setSaving(true);
          setError(null);
          onChange(next)
            .catch(err => setError(errorText(err)))
            .finally(() => setSaving(false));
        }}
        className={cn('h-8 min-w-0 max-w-56 rounded-lg bg-transparent px-2 text-small text-shodh-text hover:bg-shodh-raised', FOCUS_RING)}
      >
        <option value="">Same as chat</option>
        {choices.map(c => (
          <option key={modelKey(c.model)} value={modelKey(c.model)}>{c.name}</option>
        ))}
      </select>
      <span
        className={cn('shrink-0 text-caption', error ? 'text-shodh-error' : 'text-shodh-text-muted')}
        title={error ?? tag.tooltip}
        role={error ? 'alert' : undefined}
      >
        {error ? 'Not changed' : tag.label}
      </span>
    </div>
  );
}

/** A new automation, not saved yet. */
interface NewCard {
  seq: number;
  prefill: FormPrefill;
  given: Given | null;
}

function TemplateRow({ template, now, onSetUp }: { template: Template; now: number; onSetUp: () => void }) {
  const { schedule } = template;
  const when = schedule ? scheduleWords(schedule, now) : template.when;
  return (
    <li className={cn(CARD, 'h-16 px-4 flex items-center', ROW_GAP)}>
      <span className={cn(NAME_COLUMN, 'flex items-center gap-3')}>
        <StartIcon schedule={schedule} trigger={template.triggerKind === 'files_added' ? { kind: 'files_added', sourceId: '' } : template.triggerKind ? { kind: 'paper_found', alertId: '' } : null} />
        <span className="min-w-0 flex flex-col">
          <span className="truncate text-body-lg font-medium text-shodh-text" title={template.name}>{template.name}</span>
          <span className="truncate text-small text-shodh-text-muted" title={when}>{when}</span>
        </span>
      </span>
      <span className={cn(LINE_COLUMN, 'h-full')}>
        <LineOfDays line={lineOf({ schedule, next: schedule ? nextAfter(schedule, now) : null, runs: [] }, now)} now={now} draft />
      </span>
      {/* As wide as a row's next run and switch, so the lines end together. */}
      <span className="w-[184px] shrink-0 flex justify-end">
        <button type="button" className={QUIET} title={template.estimate} aria-label={`Set up ${template.name}`} onClick={onSetUp}>Set up</button>
      </span>
    </li>
  );
}

export function AutomationsView({ onOpenChat }: { onOpenChat: (conversationId: string) => void }) {
  const [automations, setAutomations] = useState<Automation[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [cards, setCards] = useState<NewCard[]>([]);
  const [open, setOpen] = useState<{ id: string; runId: string | null } | null>(null);
  const [editing, setEditing] = useState<readonly string[]>([]);
  const [focusId, setFocusId] = useState<string | null>(null);
  const [words, setWords] = useState('');
  const [drafting, setDrafting] = useState(false);
  const [model, setModel] = useState<ModelRef | null>(null);
  /** The chat's model; undefined until it is known. */
  const [chatModel, setChatModel] = useState<ModelRef | null | undefined>(undefined);
  const [workspaces, setWorkspaces] = useState<WorkspaceListing[]>([]);
  const [folders, setFolders] = useState<Choice[]>([]);
  const [alerts, setAlerts] = useState<Choice[]>([]);
  const [templates, setTemplates] = useState<Template[]>([]);
  const [now, setNow] = useState(() => Date.now());
  const sentence = useRef<HTMLInputElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const seq = useRef(0);

  const openNew = useCallback((prefill: FormPrefill, given: Given | null = null) => {
    seq.current += 1;
    const card = { seq: seq.current, prefill, given };
    setCards(before => [card, ...before]);
    setOpen(null);
    scroller.current?.scrollTo({ top: 0 });
  }, []);
  const closeCard = (card: NewCard) => setCards(before => before.filter(c => c.seq !== card.seq));

  // What an automation can be started by: the folders What's new watches, the paper alerts.
  const loadWatched = useCallback(() => {
    whatsNewApi
      .list()
      .then(view => {
        setFolders(view.folders.filter(f => f.on).map(f => ({ id: f.sourceId, name: folderName(f.folder) })));
        setAlerts(view.alerts.map(a => ({ id: a.id, name: a.words })));
      })
      .catch(() => {
        setFolders([]);
        setAlerts([]);
      });
  }, []);

  const loadChatModel = useCallback(() => {
    modelApi.view().then(v => setChatModel(v.active?.model ?? null)).catch(() => setChatModel(null));
  }, []);

  const load = useCallback(() => {
    automationsApi
      .list()
      .then(list => {
        setAutomations(list);
        setNow(Date.now());
        setLoadError(null);
      })
      .catch(e => setLoadError(errorText(e)));
  }, []);

  const loadModel = useCallback(() => {
    invoke<{ automations?: { model?: ModelRef | null } }>('get_app_settings')
      .then(s => setModel(s?.automations?.model ?? null))
      .catch(() => setModel(null));
  }, []);

  useEffect(() => {
    load();
    loadModel();
    loadWatched();
    loadChatModel();
    workspacesApi.list().then(setWorkspaces).catch(() => setWorkspaces([]));
    automationsApi.templates().then(setTemplates).catch(() => setTemplates([]));
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    const unlisteners: (() => void)[] = [];
    let live = true;
    for (const [event, handler] of [
      [AUTOMATIONS_CHANGED_EVENT, load],
      [APP_SETTINGS_CHANGED, loadModel],
      [WHATS_NEW_CHANGED_EVENT, loadWatched],
    ] as const) {
      listen(event, () => handler())
        .then(fn => (live ? unlisteners.push(fn) : fn()))
        .catch(() => undefined);
    }
    window.addEventListener(MODEL_CHANGED_EVENT, loadChatModel);
    // A form another view asked for (a skill's "Automate"): waiting, or asked while open.
    const waiting = takeNewAutomation();
    if (waiting) openNew(waiting);
    const stopPrefills = onNewAutomation(() => {
      const asked = takeNewAutomation();
      if (asked) openNew(asked);
    });
    return () => {
      live = false;
      window.clearInterval(timer);
      window.removeEventListener(MODEL_CHANGED_EVENT, loadChatModel);
      stopPrefills();
      unlisteners.forEach(fn => fn());
    };
  }, [load, loadModel, loadWatched, loadChatModel, openNew]);

  useNavigationTarget('automation', target => {
    setOpen({ id: target.automationId, runId: target.runId });
    load();
    revealAgentItem(agentItemKey('automation', target.automationId));
  });

  /** What the backend answered, in place at once; the list is read again behind it. */
  const changed = (automation?: Automation) => {
    if (automation) {
      setAutomations(before => {
        const list = before ?? [];
        return list.some(a => a.id === automation.id) ? list.map(a => (a.id === automation.id ? automation : a)) : [...list, automation];
      });
    }
    load();
  };
  const stopEditing = (id: string) => {
    setEditing(before => before.filter(e => e !== id));
    setFocusId(id);
  };
  const focused = useCallback(() => setFocusId(null), []);

  const canDraft = model !== null || chatModel !== null;
  const setUpWords = async () => {
    const said = words.trim();
    if (!said || drafting) return;
    if (!canDraft) {
      openNew(prefillFromWords(said, null));
      setWords('');
      return;
    }
    setDrafting(true);
    try {
      const drafted = await automationsApi.draft(said);
      openNew(prefillFromDraft(drafted, prefillFromWords(said, null).when), drafted.note ? null : { schedule: drafted.schedule, trigger: drafted.trigger });
    } catch (e) {
      openNew(prefillFromWords(said, errorText(e)));
    }
    setWords('');
    setDrafting(false);
  };
  const setUpTemplate = (template: Template) =>
    openNew(
      prefillFromTemplate(template, {
        folderIds: folders.map(f => f.id),
        alertIds: alerts.map(a => a.id),
        workspaceIds: workspaces.filter(w => !w.archived).map(w => w.id),
      }),
    );

  const none = automations !== null && automations.length === 0;
  const rows = useMemo(() => [...(automations ?? [])].reverse(), [automations]);
  const lists = { workspaces, folders, alerts };

  return (
    <PageFrame
      fill
      title="Automations"
      toolbar={
        <form
          className="w-full h-12 ps-4 pe-2 flex items-center gap-2 rounded-2xl border border-shodh-border bg-shodh-surface transition-colors duration-micro focus-within:border-shodh-accent-text"
          onSubmit={e => {
            e.preventDefault();
            void setUpWords();
          }}
        >
          <input
            ref={sentence}
            aria-label="Describe an automation"
            placeholder="What should Shodh do, and when?"
            value={words}
            maxLength={1000}
            readOnly={drafting}
            autoComplete="off"
            onChange={e => setWords(e.target.value)}
            className="flex-1 min-w-0 h-full bg-transparent text-body-lg text-shodh-text placeholder:text-shodh-text-muted outline-none focus-visible:outline-none"
          />
          {words.trim() && (
            <>
              {canDraft && <span className="shrink-0 text-caption text-shodh-text-muted">1 model call</span>}
              <button type="submit" className={cn(PRIMARY, 'w-20')} disabled={drafting} title="You check it before it is saved">
                {drafting ? <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-label="Reading" /> : 'Set up'}
              </button>
            </>
          )}
        </form>
      }
    >
      <div ref={scroller} className="flex-1 min-h-0 overflow-y-auto scrollbar-thin">
        <div className="mx-auto w-full max-w-5xl px-4 pb-page-end">
          {none && (
            <p className="m-0 px-4 flex flex-wrap gap-x-5 gap-y-1" aria-label="Examples">
              {EXAMPLES.map(example => (
                <button
                  key={example}
                  type="button"
                  className={cn('min-h-6 rounded text-start text-small text-shodh-text-muted underline decoration-shodh-border-strong underline-offset-4 hover:text-shodh-text', FOCUS_RING)}
                  onClick={() => {
                    setWords(example);
                    sentence.current?.focus();
                  }}
                >
                  {example}
                </button>
              ))}
            </p>
          )}
          {loadError && automations === null ? (
            <ViewState kind="error" title="Automations could not be loaded" detail={loadError} onRetry={load} className="mx-4" />
          ) : automations === null ? (
            <ViewState kind="loading" title="Loading automations" className="mx-4" />
          ) : null}
          {loadError && automations !== null && <p className="m-0 px-4 py-2 text-small text-shodh-error" role="alert">{loadError}</p>}
          {(cards.length > 0 || automations !== null) && (
            <div className={cn('flex flex-col gap-1', none ? 'mt-9' : 'mt-5')}>
              <DayNames now={now} />
              {cards.length > 0 && (
                <ul className="m-0 p-0 list-none flex flex-col" aria-label="Not saved yet">
                  {cards.map(card => (
                    <li key={card.seq} className={cn(CARD, OPEN_CARD)}>
                      <Fold open>
                        <AutomationEditor
                          initial={null}
                          prefill={card.prefill}
                          given={card.given}
                          runs={[]}
                          now={now}
                          {...lists}
                          onSaved={a => {
                            closeCard(card);
                            setFocusId(a.id);
                            changed(a);
                          }}
                          onCancel={() => {
                            closeCard(card);
                            sentence.current?.focus({ preventScroll: true });
                          }}
                        />
                      </Fold>
                    </li>
                  ))}
                </ul>
              )}
              {none && cards.length === 0 ? (
                <ul className="m-0 p-0 list-none flex flex-col" aria-label="Ready to set up">
                  {templates.map(t => <TemplateRow key={t.id} template={t} now={now} onSetUp={() => setUpTemplate(t)} />)}
                </ul>
              ) : (
                <ul className="m-0 p-0 list-none flex flex-col" aria-label="Automations">
                  {rows.map(a => (
                    <AutomationRow
                      key={a.id}
                      automation={a}
                      now={now}
                      open={open?.id === a.id}
                      editing={editing.includes(a.id)}
                      runId={open?.id === a.id ? open.runId : null}
                      focus={focusId === a.id}
                      onFocused={focused}
                      {...lists}
                      onToggle={() => setOpen(open?.id === a.id ? null : { id: a.id, runId: null })}
                      onRun={runId => setOpen({ id: a.id, runId })}
                      onEdit={on => (on ? setEditing(before => [...before, a.id]) : stopEditing(a.id))}
                      onChanged={saved => {
                        if (saved) stopEditing(a.id);
                        changed(saved);
                      }}
                      onDeleted={() => {
                        setAutomations(before => before?.filter(x => x.id !== a.id) ?? null);
                        sentence.current?.focus({ preventScroll: true });
                        load();
                      }}
                      onOpenChat={onOpenChat}
                    />
                  ))}
                </ul>
              )}
            </div>
          )}
        </div>
      </div>
      {/* Ends before the floating chat's corner. */}
      <footer className="shrink-0 border-t border-shodh-border">
        <div className="mx-auto w-full max-w-5xl min-h-11 ps-8 pe-40 py-1.5 flex flex-wrap items-center gap-x-6 gap-y-1">
          <ModelControl
            chosen={model}
            onChange={async next => {
              await automationsApi.setModel(next);
              setModel(next);
            }}
          />
          <CallsToday />
        </div>
      </footer>
    </PageFrame>
  );
}
