/**
 * Tasks' issues and projects (plan PR 7): the rail (My issues, Shodh's issues, All issues,
 * Projects, then each workspace with its projects), the toolbar (grouping, ordering,
 * sub-issues, filters), the list or the board, and an issue's page beside them. Every
 * action has its key (`keys.ts`) and its palette entry; keys act only while the focus is
 * here and not in a field. The daily review's strip sits atop the issues (`ReviewStrip.tsx`),
 * not on the projects list, a project's page or an issue page that has the whole width.
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Bot, CheckCircle2, CircleUser, FolderKanban, Layers, ListTodo, Plus } from 'lucide-react';
import { ViewState } from '../../components/shell/ViewState';
import { cn } from '../../lib/utils';
import { agentItemKey, revealAgentItem } from '../../lib/agentHighlight';
import { tr } from '../../i18n/tr';
import { IS_MAC_PLATFORM, withShortcut } from '../../lib/shortcuts';
import { useWorkspaces } from '../workspaces/WorkspaceContext';
import { useTasksStore } from '../tasks/TasksStore';
import type { TodoItem } from '../tasks/types';
import type { TaskPatch } from '../tasks/taskStore';
import {
  GROUPINGS, NO_FILTERS, ORDERINGS, assigneeKey, displayStorageKey, extendSelection,
  filterCount, filterIssues, filtersStorageKey, groupIssues, indexIssues, issueRows, moveFocus,
  defaultDisplayFor, orderView, parseDisplay, parseFilters, personOf, viewIssues,
} from './model';
import type { DisplayOptions, Grouping, IssueFilters, IssuesViewId, Ordering } from './model';
import { KEY_STATE, isTypingTarget, paletteEntries, resolveKey } from './keys';
import type { IssueAction, KeyState } from './keys';
import { groupingLabel, orderingLabel } from './labels';
import { FIRST_PLACE, placeKey, samePlace, subscribeIssuesRequest, takeIssuesRequest } from './location';
import type { IssuesPlace } from './location';
import { publishIssuePalette } from './paletteBridge';
import { useIssuesData } from './useIssuesData';
import { IssueList } from './IssueList';
import { IssueBoard } from './IssueBoard';
import { IssuePage } from './IssuePage';
import { FilterBar } from './FilterBar';
import { PropertyPopover } from './PropertyPopover';
import { applyWithUndo, createFor, optionsFor, patchFor, propertyTitle, selectedFor } from './properties';
import type { PropertyContext, PropertyField } from './properties';
import { ProjectsList } from './ProjectsList';
import { ProjectPage } from './ProjectPage';
import { ReviewStrip } from './ReviewStrip';
import { useReview } from './useReview';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

/** The rail's width (w-52), the list's beside an open issue (w-[26.25rem]), and the least the issue page needs beside it. */
const RAIL_WIDTH = 208;
const LIST_BESIDE_PAGE = 420;
const PAGE_BESIDE_LIST = 520;
/** Below this the review's rows take two lines each. */
const REVIEW_ONE_LINE = 860;

export type IssuesLayout = 'list' | 'board';

function readStored(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStored(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Storage unavailable: the choice lasts for this session only.
  }
}

const FIELD_OF: Partial<Record<IssueAction, PropertyField>> = {
  status: 'status', priority: 'priority', assignee: 'assignee', labels: 'labels', project: 'project', due: 'due',
};

function viewLabel(view: IssuesViewId): string {
  if (view === 'my') return tr('tasks.issuesView.myIssues');
  if (view === 'shodh') return tr('tasks.issuesView.shodhsIssues');
  return tr('tasks.issuesView.allIssues');
}

function RailButton({ active, icon, label, count, onClick, depth = 0, itemKey }: {
  active: boolean; icon?: React.ReactNode; label: string; count?: number; onClick: () => void; depth?: number;
  /** Its `agentItemKey`, so the assistant's show_tasks can highlight it. */
  itemKey: string;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      data-agent-item={itemKey}
      aria-current={active ? 'page' : undefined}
      className={cn(
        'w-full h-8 rounded-md flex items-center gap-2 text-small min-w-0',
        depth === 0 ? 'px-2' : 'ps-7 pe-2',
        active ? 'bg-shodh-raised text-shodh-text font-medium' : 'text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised',
        FOCUS_RING,
      )}
    >
      {icon && <span className="shrink-0 inline-flex">{icon}</span>}
      <span className="flex-1 min-w-0 truncate text-start" title={label}>{label}</span>
      {count !== undefined && count > 0 && <span className="shrink-0 text-caption tabular-nums text-shodh-text-faint">{count}</span>}
    </button>
  );
}

/** An inline field for a new issue's title: Enter makes it in the current workspace and project. */
function NewIssueField({ onCreate, onDone }: { onCreate: (title: string) => void; onDone: () => void }) {
  const [title, setTitle] = useState('');
  return (
    <input
      autoFocus
      value={title}
      onChange={e => setTitle(e.target.value)}
      onBlur={onDone}
      onKeyDown={e => {
        if (e.key === 'Enter' && title.trim()) { e.preventDefault(); onCreate(title.trim()); setTitle(''); }
        if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onDone(); }
      }}
      aria-label={tr('tasks.keys.newIssue')}
      placeholder={tr('tasks.issuesView.issueTitle')}
      className="mx-3 my-2 h-9 px-3 rounded-lg bg-shodh-surface border border-shodh-border-strong text-small text-shodh-text placeholder:text-shodh-text-faint focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    />
  );
}

export default function IssuesView({ layout, onLayout }: { layout: IssuesLayout; onLayout: (layout: IssuesLayout) => void }) {
  const store = useTasksStore();
  const { tasks, loading, error, refresh, detailTask, openTask, closeDetail, updateTask, createTask, focusRequest } = store;
  const { workspaces, byId: workspaceById } = useWorkspaces();
  const data = useIssuesData();
  const review = useReview();
  const openReview = review.open;
  const [place, setPlace] = useState<IssuesPlace>(FIRST_PLACE);
  const stored = placeKey(place);
  const [display, setDisplay] = useState<DisplayOptions>(() => parseDisplay(readStored(displayStorageKey(stored.view, stored.workspaceId)), defaultDisplayFor(stored.view)));
  const [filters, setFilters] = useState<IssueFilters>(() => parseFilters(readStored(filtersStorageKey(stored.view, stored.workspaceId))));
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const [rowRequest, setRowRequest] = useState<{ id: string; focus: boolean; seq: number } | null>(null);
  /** Focus an issue by key: drawn, scrolled to and focused. */
  const focusIssue = useCallback((id: string | null) => {
    if (!id) return;
    setFocusedId(id);
    setRowRequest(prev => ({ id, focus: true, seq: (prev?.seq ?? 0) + 1 }));
  }, []);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const anchorRef = useRef<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [popover, setPopover] = useState<{ field: PropertyField; ids: string[] } | null>(null);
  const [pageField, setPageField] = useState<{ field: PropertyField; seq: number } | null>(null);
  const [filterSignal, setFilterSignal] = useState(0);
  const [newProjectSignal, setNewProjectSignal] = useState(0);
  const [creating, setCreating] = useState(false);
  const keyState = useRef<KeyState>(KEY_STATE);
  const rootRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(1000);
  const now = useMemo(() => new Date(), [tasks]);
  // A narrow pane leaves out the labels and project columns.
  const narrow = width < 900;

  // Display options and filters are kept per place on this computer.
  const placeRef = useRef(place);
  placeRef.current = place;
  const switchPlace = useCallback((next: IssuesPlace) => {
    if (samePlace(placeRef.current, next)) return;
    placeRef.current = next;
    const key = placeKey(next);
    setPlace(next);
    setDisplay(parseDisplay(readStored(displayStorageKey(key.view, key.workspaceId)), defaultDisplayFor(key.view)));
    setFilters(parseFilters(readStored(filtersStorageKey(key.view, key.workspaceId))));
    setSelected(new Set());
  }, []);
  const changeDisplay = (next: DisplayOptions) => {
    setDisplay(next);
    writeStored(displayStorageKey(stored.view, stored.workspaceId), JSON.stringify(next));
  };
  const changeFilters = (next: IssueFilters) => {
    setFilters(next);
    writeStored(filtersStorageKey(stored.view, stored.workspaceId), JSON.stringify(next));
  };

  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const observer = new ResizeObserver(entries => setWidth(entries[0]?.contentRect.width ?? 1000));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const index = useMemo(() => indexIssues(tasks, data.modelLinks), [tasks, data.modelLinks]);
  const projectNames = useMemo(() => new Map(data.projects.map(p => [p.id, p.name])), [data.projects]);
  const labelColors = useMemo(() => new Map(data.labels.map(l => [l.name, l.color])), [data.labels]);
  const people = useMemo(() => [...new Set(tasks.map(t => personOf(assigneeKey(t))).filter((n): n is string => !!n))].sort(), [tasks]);
  const ctx: PropertyContext = { projects: data.projects, labels: data.labels, people };

  const scoped = useMemo(() => {
    if (place.kind === 'project') return tasks.filter(t => t.projectId === place.projectId);
    if (place.kind === 'view' && place.workspaceId) return tasks.filter(t => t.workspaceId === place.workspaceId);
    return tasks;
  }, [tasks, place]);
  const inView = useMemo(() => (place.kind === 'view' ? viewIssues(place.view, scoped, index) : scoped), [place, scoped, index]);
  const shown = useMemo(() => filterIssues(inView, filters, index, now), [inView, filters, index, now]);
  const ordered = useMemo(() => orderView(place.kind === 'view' ? place.view : null, shown, display.ordering, index), [shown, display.ordering, place, index]);
  const boardGrouping: Exclude<Grouping, 'label'> = display.grouping === 'label' ? 'status' : display.grouping;
  const groups = useMemo(
    () => groupIssues(ordered, layout === 'board' ? boardGrouping : display.grouping, { showSubIssues: display.showSubIssues, projectNames }),
    [ordered, layout, boardGrouping, display.grouping, display.showSubIssues, projectNames],
  );
  const rows = useMemo(() => issueRows(groups, collapsed), [groups, collapsed]);
  const orderIds = useMemo(() => (layout === 'board'
    ? groups.flatMap(g => g.issues.map(t => t.id))
    : rows.flatMap(r => (r.kind === 'issue' ? [r.issue.id] : []))), [layout, groups, rows]);
  // Read by a request applied from outside, which is not re-subscribed on every list change.
  const orderIdsRef = useRef(orderIds);
  orderIdsRef.current = orderIds;

  const openId = detailTask?.id ?? null;
  const targets = useCallback((focused: string | null = focusedId): TodoItem[] => {
    const ids = selected.size > 0 ? [...selected] : focused ? [focused] : openId ? [openId] : [];
    return ids.map(id => index.byId.get(id)).filter((t): t is TodoItem => !!t);
  }, [selected, focusedId, openId, index]);

  const applyField = useCallback((field: PropertyField, value: string, issues: TodoItem[]) => {
    const changes = issues.map(task => ({ task, patch: patchFor(field, value, task) }))
      .filter((c): c is { task: TodoItem; patch: TaskPatch } => c.patch !== null);
    void applyWithUndo(changes, updateTask);
  }, [updateTask]);

  const currentWorkspace = place.kind === 'view' ? place.workspaceId
    : place.kind === 'project' ? data.projects.find(p => p.id === place.projectId)?.workspaceId ?? null
      : place.workspaceId;
  const currentProject = place.kind === 'project' ? data.projects.find(p => p.id === place.projectId) ?? null : null;

  const createIssue = async (title: string) => {
    const made = await createTask({ title, workspaceId: currentWorkspace, project: currentProject?.name ?? null });
    if (made && place.kind === 'view' && place.view === 'shodh') await updateTask(made.id, { owner: { kind: 'shodh' } });
    if (made) focusIssue(made.id);
  };

  /** Carries out `action`; `rowId` is the row the key was pressed on, when it was. */
  const run = useCallback((action: IssueAction, rowId: string | null = null) => {
    const focused = rowId ?? focusedId;
    const field = FIELD_OF[action];
    if (field) {
      const issues = targets(focused);
      if (issues.length === 0) return;
      if (openId && selected.size === 0) setPageField(prev => ({ field, seq: (prev?.seq ?? 0) + 1 }));
      else setPopover({ field, ids: issues.map(t => t.id) });
      return;
    }
    switch (action) {
      case 'newIssue': setCreating(true); return;
      case 'down':
      case 'up': focusIssue(moveFocus(orderIds, focusedId, action === 'down' ? 1 : -1)); return;
      case 'extendDown':
      case 'extendUp': {
        const next = moveFocus(orderIds, focusedId, action === 'extendDown' ? 1 : -1);
        if (!next) return;
        const anchor = anchorRef.current ?? focusedId ?? next;
        anchorRef.current = anchor;
        focusIssue(next);
        setSelected(extendSelection(orderIds, anchor, next));
        return;
      }
      case 'select':
        if (!focused) return;
        anchorRef.current = focused;
        setSelected(prev => {
          const next = new Set(prev);
          if (next.has(focused)) next.delete(focused);
          else next.add(focused);
          return next;
        });
        return;
      case 'open': if (focused) openTask(focused); return;
      case 'back':
        if (openId) {
          closeDetail();
          focusIssue(openId);
        } else setSelected(new Set());
        return;
      case 'editTitle':
        if (focused && !openId) setEditingId(focused);
        return;
      case 'newProject':
        switchPlace({ kind: 'projects', workspaceId: currentWorkspace });
        setNewProjectSignal(n => n + 1);
        return;
      case 'filter': setFilterSignal(n => n + 1); return;
      case 'goMy': closeDetail(); switchPlace(FIRST_PLACE); return;
      case 'goProjects': closeDetail(); switchPlace({ kind: 'projects', workspaceId: null }); return;
      case 'goBoard': onLayout('board'); return;
      case 'assignShodh': applyField('assignee', 'shodh', targets(focused)); return;
      case 'assignMe': applyField('assignee', 'me', targets(focused)); return;
      default: return;
    }
  }, [targets, openId, selected.size, orderIds, focusedId, focusIssue, openTask, closeDetail, switchPlace, currentWorkspace, onLayout, applyField]);
  const runRef = useRef(run);
  runRef.current = run;

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.defaultPrevented || popover || creating || editingId) return;
    const target = e.target as HTMLElement;
    if (isTypingTarget(target) || target.closest('[role="dialog"]')) return;
    const { action, state } = resolveKey(e.nativeEvent, keyState.current, IS_MAC_PLATFORM);
    const waiting = state.pendingGo;
    keyState.current = state;
    if (waiting) { e.preventDefault(); return; }
    if (!action) return;
    // Enter and Esc keep their meaning on a button or link of their own.
    if ((action === 'open' || action === 'back') && target.closest('button, a') && !target.closest('[data-issue-row]')) return;
    // A key acts on the row that has the focus, even before the view has noted it.
    const rowId = target.closest<HTMLElement>('[data-issue-row]')?.dataset.issueRow ?? null;
    if (rowId && rowId !== focusedId) setFocusedId(rowId);
    e.preventDefault();
    run(action, rowId);
  };

  // The palette offers the same actions while this view is shown, and "Open issue KEY".
  const hasIssue = selected.size > 0 || focusedId !== null || openId !== null;
  useEffect(() => {
    publishIssuePalette({
      commands: paletteEntries(hasIssue, IS_MAC_PLATFORM).map(entry => ({
        id: entry.action,
        label: entry.label,
        hint: entry.hint,
        run: () => runRef.current(entry.action),
      })),
      issues: tasks.filter(t => t.key).map(t => ({ id: t.id, key: t.key ?? '', title: t.title, run: () => openTask(t.id) })),
    });
  }, [hasIssue, tasks, openTask]);
  useEffect(() => () => publishIssuePalette(null), []);

  // Requests from outside (the launch tour, a link): a place, a layout, a grouping, an issue.
  useEffect(() => {
    const apply = () => {
      const request = takeIssuesRequest();
      if (!request) return;
      if (request.place) switchPlace(request.place);
      if (request.layout) onLayout(request.layout);
      if (request.grouping) setDisplay(d => ({ ...d, grouping: request.grouping ?? d.grouping }));
      if (request.filters) setFilters({ ...NO_FILTERS, ...request.filters });
      if (request.review) {
        openReview();
        // The review is over the issues: from a project or the projects list, over My issues.
        if (!request.taskId) closeDetail();
        if (!request.place && placeRef.current.kind !== 'view') switchPlace(FIRST_PLACE);
      }
      const taskId = request.taskId;
      if (taskId) {
        openTask(taskId);
        // An issue the current view leaves out is shown in All issues, unfiltered.
        if (!request.place && !orderIdsRef.current.includes(taskId)) {
          switchPlace({ kind: 'view', view: 'all', workspaceId: null });
          setFilters(NO_FILTERS);
        }
        setFocusedId(taskId);
        setRowRequest(prev => ({ id: taskId, focus: false, seq: (prev?.seq ?? 0) + 1 }));
      } else if (request.place) closeDetail();
      if (request.highlight) {
        revealAgentItem(agentItemKey(request.highlight.kind, request.highlight.id), {
          missed: tr('tasks.issuesView.notShown'),
        });
      }
    };
    apply();
    return subscribeIssuesRequest(apply);
  }, [switchPlace, onLayout, openTask, closeDetail, openReview]);

  // The assistant pointed at an issue: shown (All issues, unfiltered, when the current
  // view leaves it out) and drawn before its highlight looks for it.
  const appliedFocus = useRef(focusRequest?.seq ?? 0);
  useEffect(() => {
    if (!focusRequest || focusRequest.seq <= appliedFocus.current || !focusRequest.taskId) return;
    appliedFocus.current = focusRequest.seq;
    const id = focusRequest.taskId;
    if (!orderIds.includes(id)) {
      switchPlace({ kind: 'view', view: 'all', workspaceId: null });
      setFilters(NO_FILTERS);
    }
    setFocusedId(id);
    setRowRequest(prev => ({ id, focus: false, seq: (prev?.seq ?? 0) + 1 }));
  }, [focusRequest, orderIds, switchPlace]);

  const counts = useMemo(() => ({
    my: viewIssues('my', tasks, index).length,
    shodh: viewIssues('shodh', tasks, index).length,
  }), [tasks, index]);
  const activeProjects = data.projects.filter(p => !p.archivedAt);
  // An open issue sits beside the list only where the list keeps a usable width
  // (LIST_BESIDE_PAGE beside PAGE_BESIDE_LIST); else the page has the whole width, and
  // Back gives the list back with the issue focused in it.
  const pageAlone = openId !== null && width < LIST_BESIDE_PAGE + PAGE_BESIDE_LIST;
  const railHidden = openId !== null && width < RAIL_WIDTH + LIST_BESIDE_PAGE + PAGE_BESIDE_LIST;
  // Drawn once it is known whether the review's strip is above them, so it never pushes them down.
  const stripSettled = place.kind !== 'view' || review.state.opened;
  const backToList = () => {
    const id = openId;
    closeDetail();
    if (id) focusIssue(id);
  };

  const rail = (
    <nav aria-label={tr('tasks.issuesView.issuesAndProjects')} className="w-52 shrink-0 h-full overflow-y-auto border-e border-shodh-border px-2 py-2 flex flex-col gap-0.5">
      {(['my', 'shodh', 'all'] as const).map(view => (
        <RailButton
          key={view}
          active={place.kind === 'view' && place.view === view && place.workspaceId === null}
          icon={view === 'my' ? <CircleUser className="w-4 h-4" aria-hidden="true" /> : view === 'shodh' ? <Bot className="w-4 h-4" aria-hidden="true" /> : <ListTodo className="w-4 h-4" aria-hidden="true" />}
          label={viewLabel(view)}
          count={view === 'all' ? undefined : counts[view]}
          itemKey={agentItemKey('issues-view', view)}
          onClick={() => { closeDetail(); switchPlace({ kind: 'view', view, workspaceId: null }); }}
        />
      ))}
      <RailButton
        active={place.kind === 'projects' && place.workspaceId === null}
        icon={<FolderKanban className="w-4 h-4" aria-hidden="true" />}
        label={tr('tasks.issuesView.projects')}
        itemKey={agentItemKey('issues-view', 'projects')}
        onClick={() => { closeDetail(); switchPlace({ kind: 'projects', workspaceId: null }); }}
      />
      {workspaces.length > 0 && <div className="mt-3 mb-1 px-2 text-caption font-semibold uppercase tracking-wide text-shodh-text-faint">{tr('tasks.issuesView.workspaces')}</div>}
      {workspaces.map(w => (
        <div key={w.id} className="flex flex-col gap-0.5">
          <RailButton
            active={place.kind === 'view' && place.workspaceId === w.id}
            icon={<Layers className="w-4 h-4" aria-hidden="true" />}
            label={w.name}
            itemKey={agentItemKey('issues-workspace', w.id)}
            onClick={() => { closeDetail(); switchPlace({ kind: 'view', view: 'all', workspaceId: w.id }); }}
          />
          {activeProjects.filter(p => p.workspaceId === w.id).map(p => (
            <RailButton
              key={p.id}
              depth={1}
              active={place.kind === 'project' && place.projectId === p.id}
              label={p.name}
              itemKey={agentItemKey('project', p.id)}
              onClick={() => { closeDetail(); switchPlace({ kind: 'project', projectId: p.id }); }}
            />
          ))}
        </div>
      ))}
    </nav>
  );

  const popoverIssues = popover ? popover.ids.map(id => index.byId.get(id)).filter((t): t is TodoItem => !!t) : [];
  const emptyText = filterCount(filters) > 0 ? tr('tasks.issuesView.noneMatch')
    : place.kind === 'view' && place.view === 'my' ? tr('tasks.issuesView.nothingAssignedToYou')
      : place.kind === 'view' && place.view === 'shodh' ? tr('tasks.issuesView.nothingForShodh')
        : tr('tasks.issuesView.noIssuesYet');

  const listTitle = place.kind === 'view'
    ? (place.workspaceId ? workspaceById(place.workspaceId)?.name ?? viewLabel(place.view) : viewLabel(place.view))
    : tr('tasks.projectPage.issues');

  const issuesPane = (
    <div className={cn('h-full flex flex-col min-w-0', openId ? 'w-[26.25rem] shrink-0 border-e border-shodh-border' : 'flex-1')}>
      {!openId && (
        <div className="px-3 py-2 flex items-center gap-2 flex-wrap border-b border-shodh-border min-w-0">
          <h2 className="min-w-0 truncate text-body font-semibold text-shodh-text" title={listTitle}>{listTitle}</h2>
          <span className="flex-1" />
          <label className="inline-flex items-center gap-1 text-caption text-shodh-text-muted">
            {tr('tasks.issuesView.group')}
            <select
              value={layout === 'board' ? boardGrouping : display.grouping}
              onChange={e => changeDisplay({ ...display, grouping: e.target.value as Grouping })}
              className={cn('h-7 rounded-md bg-shodh-surface border border-shodh-border text-small text-shodh-text px-1', FOCUS_RING)}
            >
              {GROUPINGS.filter(g => layout === 'list' || g !== 'label').map(g => <option key={g} value={g}>{groupingLabel(g)}</option>)}
            </select>
          </label>
          <label className="inline-flex items-center gap-1 text-caption text-shodh-text-muted">
            {tr('tasks.issuesView.order')}
            <select
              value={display.ordering}
              onChange={e => changeDisplay({ ...display, ordering: e.target.value as Ordering })}
              className={cn('h-7 rounded-md bg-shodh-surface border border-shodh-border text-small text-shodh-text px-1', FOCUS_RING)}
            >
              {ORDERINGS.map(o => <option key={o} value={o}>{orderingLabel(o)}</option>)}
            </select>
          </label>
          <label className="h-7 px-1 inline-flex items-center gap-1.5 text-small text-shodh-text-muted cursor-pointer">
            <input
              type="checkbox"
              checked={display.showSubIssues}
              onChange={() => changeDisplay({ ...display, showSubIssues: !display.showSubIssues })}
              className={cn('w-4 h-4 accent-shodh-accent', FOCUS_RING)}
            />
            {tr('tasks.issuesView.subIssues')}
          </label>
          <div className="basis-full min-w-0 flex items-start gap-2">
            <button
              type="button"
              onClick={() => setCreating(true)}
              title={withShortcut(tr('tasks.keys.newIssue'), 'issueNew', IS_MAC_PLATFORM)}
              className={cn('shrink-0 h-7 px-2 rounded-md inline-flex items-center gap-1 text-small text-shodh-text bg-shodh-raised hover:bg-shodh-pressed', FOCUS_RING)}
            >
              <Plus className="w-3.5 h-3.5" aria-hidden="true" />
              {tr('tasks.keys.newIssue')}
            </button>
            <div className="flex-1 min-w-0">
              <FilterBar filters={filters} onChange={changeFilters} projects={data.projects} labels={data.labels} people={people} openSignal={filterSignal} />
            </div>
          </div>
        </div>
      )}
      {creating && <NewIssueField onCreate={title => void createIssue(title)} onDone={() => setCreating(false)} />}
      <div className="relative flex-1 min-h-0 min-w-0">
        {loading && tasks.length === 0 ? (
          <ViewState kind="loading" title={tr('tasks.issuesView.loadingTasks')} />
        ) : error && tasks.length === 0 ? (
          <ViewState kind="error" title={tr('tasks.issuesView.tasksCouldNotBeLoaded')} detail={error} onRetry={() => void refresh()} />
        ) : ordered.length === 0 ? (
          <ViewState kind="empty" icon={CheckCircle2} title={emptyText} />
        ) : layout === 'board' && !openId ? (
          <IssueBoard
            groups={groups}
            index={index}
            now={now}
            focusedId={focusedId}
            selected={selected}
            projectNames={projectNames}
            label={listTitle}
            onFocusIssue={setFocusedId}
            onOpen={openTask}
            onMove={(issue, value) => {
              const field: PropertyField = boardGrouping;
              const choice = boardGrouping === 'project' ? (value ? projectNames.get(value) ?? '' : '') : value;
              applyField(field, choice, [issue]);
            }}
          />
        ) : (
          <IssueList
            rows={rows}
            index={index}
            now={now}
            focusedId={focusedId}
            selected={selected}
            openId={openId}
            density={openId !== null ? 'compact' : narrow ? 'medium' : 'full'}
            projectNames={projectNames}
            labelColors={labelColors}
            editingId={editingId}
            label={listTitle}
            onFocusIssue={setFocusedId}
            onOpen={openTask}
            onToggleGroup={id => setCollapsed(prev => {
              const next = new Set(prev);
              if (next.has(id)) next.delete(id);
              else next.add(id);
              return next;
            })}
            onRename={(id, title) => void updateTask(id, { title })}
            onEndEdit={() => setEditingId(null)}
            rowRequest={rowRequest}
          />
        )}
        {popover && (
          <PropertyPopover
            className="absolute top-2 end-4"
            title={propertyTitle(popover.field)}
            options={optionsFor(popover.field, popoverIssues, ctx)}
            selected={selectedFor(popover.field, popoverIssues)}
            multiple={popover.field === 'labels'}
            create={createFor(popover.field)}
            onPick={value => applyField(popover.field, value, popoverIssues)}
            onClose={() => {
              setPopover(null);
              rootRef.current?.querySelector<HTMLElement>(`[data-issue-row="${CSS.escape(focusedId ?? '')}"]`)?.focus();
            }}
          />
        )}
      </div>
    </div>
  );

  const openedWorkspace = detailTask?.workspaceId ? workspaceById(detailTask.workspaceId)?.name ?? null : null;
  let main: React.ReactNode;
  if (place.kind === 'projects' && !openId) {
    main = (
      <ProjectsList
        projects={data.projects}
        tasks={tasks}
        index={index}
        now={now}
        workspaces={workspaces}
        workspaceId={place.workspaceId}
        newSignal={newProjectSignal}
        onOpenProject={id => switchPlace({ kind: 'project', projectId: id })}
      />
    );
  } else if (place.kind === 'project' && currentProject && !openId) {
    main = (
      <ProjectPage
        project={currentProject}
        tasks={scoped}
        index={index}
        now={now}
        ctx={ctx}
        workspaceName={workspaceById(currentProject.workspaceId)?.name ?? ''}
        issues={issuesPane}
        onDeleted={() => switchPlace({ kind: 'projects', workspaceId: currentProject.workspaceId })}
      />
    );
  } else {
    main = (
      <div className="flex-1 min-w-0 h-full flex flex-col">
        {place.kind === 'view' && !pageAlone && (
          <ReviewStrip
            review={review}
            stacked={width - (railHidden ? 0 : RAIL_WIDTH) < REVIEW_ONE_LINE}
            onOpen={openTask}
            onAtRisk={() => {
              closeDetail();
              switchPlace({ kind: 'view', view: 'all', workspaceId: null });
              setFilters({ ...NO_FILTERS, atRisk: true });
            }}
          />
        )}
        <div className="flex-1 min-h-0 min-w-0 flex">
          {!pageAlone && (stripSettled ? issuesPane : <div className="flex-1" />)}
          {detailTask && (pageAlone || stripSettled) && (
            <div className="flex-1 min-w-0 h-full">
              <IssuePage
                issue={detailTask}
                index={index}
                links={data.links}
                ctx={ctx}
                workspaceName={openedWorkspace}
                fieldRequest={pageField}
                onBack={backToList}
                onOpen={openTask}
              />
            </div>
          )}
        </div>
      </div>
    );
  }

  return (
    <div ref={rootRef} onKeyDown={onKeyDown} className="h-full flex min-h-0 min-w-0">
      {!railHidden && rail}
      {main}
      <span className="sr-only" aria-live="polite">{selected.size > 0 ? tr('tasks.issuesView.selected', { count: selected.size }) : ''}</span>
    </div>
  );
}
