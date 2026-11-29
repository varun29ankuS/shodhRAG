/**
 * The issue list: grouped rows (`model.ts::issueRows`), virtualised so thousands scroll
 * smoothly, as an ARIA grid. A row shows the key, status, title, what blocks it or puts it
 * at risk, its sub-issues done, labels, project, assignee, due date and priority; beside an
 * open issue page the list narrows to key, status and title.
 */
import React, { useEffect, useRef, useState } from 'react';
import { useWindowedList } from '../../hooks/useWindowedList';
import { ChevronDown, ChevronRight, Flag, OctagonAlert, TriangleAlert } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { agentItemKey } from '../../lib/agentHighlight';
import { dueLabel, isOverdue } from '../tasks/dueDate';
import type { TodoItem } from '../tasks/types';
import { assigneeKey, isBlocked, openBlockers, riskOf, subIssueProgress } from './model';
import type { IssueGroup, IssueIndex, IssueRow } from './model';
import { assigneeLabel, priorityLabel, riskLabel, statusLabel, groupingLabel } from './labels';
import { StatusIcon } from './properties';

export const ROW_HEIGHT = 36;

export const PRIORITY_TEXT: Record<string, string> = {
  urgent: 'text-shodh-error',
  high: 'text-shodh-warning',
  medium: 'text-shodh-text-muted',
  low: 'text-shodh-text-faint',
  none: 'text-shodh-text-faint',
};

interface IssueListProps {
  rows: IssueRow[];
  index: IssueIndex;
  now: Date;
  focusedId: string | null;
  selected: ReadonlySet<string>;
  openId: string | null;
  /** All columns; without labels and project (a narrow pane); or key, status and title (beside an issue page). */
  density: 'full' | 'medium' | 'compact';
  projectNames: ReadonlyMap<string, string>;
  labelColors: ReadonlyMap<string, string>;
  /** The title being edited in place (`E`). */
  editingId: string | null;
  onFocusIssue: (id: string) => void;
  onOpen: (id: string) => void;
  onToggleGroup: (groupId: string) => void;
  onRename: (id: string, title: string) => void;
  onEndEdit: () => void;
  label: string;
  /** An issue to bring into view (and focus, when `focus`); `seq` grows with each. */
  rowRequest: { id: string; focus: boolean; seq: number } | null;
}

/** A group header's words: its value as people read it, and how many issues it has. */
export function groupTitle(group: IssueGroup, projectNames: ReadonlyMap<string, string>): string {
  switch (group.grouping) {
    case 'status': return statusLabel(group.value);
    case 'priority': return priorityLabel(group.value);
    case 'assignee': return assigneeLabel(group.value);
    case 'project': return group.value ? projectNames.get(group.value) ?? group.value : tr('tasks.properties.noProject');
    case 'label': return group.value || tr('tasks.issueList.noLabel');
  }
}

function TitleEditor({ issue, onRename, onEndEdit }: { issue: TodoItem; onRename: (id: string, title: string) => void; onEndEdit: () => void }) {
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => { ref.current?.focus(); ref.current?.select(); }, []);
  const save = () => {
    const text = ref.current?.value.trim() ?? '';
    if (text && text !== issue.title) onRename(issue.id, text);
    onEndEdit();
  };
  return (
    <input
      ref={ref}
      defaultValue={issue.title}
      aria-label={tr('tasks.keys.editTitle')}
      onBlur={save}
      onKeyDown={e => {
        if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); save(); }
        if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onEndEdit(); }
      }}
      className="flex-1 min-w-0 h-7 px-1.5 rounded-md bg-shodh-raised border border-shodh-border text-small text-shodh-text focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    />
  );
}

function IssueRowView({ issue, props }: { issue: TodoItem; props: IssueListProps }) {
  const { index, now, density, projectNames, labelColors } = props;
  const compact = density === 'compact';
  const risk = riskOf(issue, index, now);
  const blocked = isBlocked(issue, index);
  const blockers = blocked ? openBlockers(issue, index) : [];
  const kids = subIssueProgress(issue, index);
  const overdue = issue.dueDate ? isOverdue(issue.dueDate, now) && issue.status !== 'completed' && issue.status !== 'canceled' : false;
  const done = issue.status === 'completed' || issue.status === 'canceled';
  const project = issue.projectId ? projectNames.get(issue.projectId) ?? issue.project ?? '' : '';
  const assignee = assigneeLabel(assigneeKey(issue));
  const blockedText = blocked ? tr('tasks.issueList.blockedBy', { key: blockers.map(b => b.key ?? b.title).join(', ') }) : '';
  return (
    <>
      <span role="gridcell" className="min-w-[3rem] max-w-[4.5rem] shrink-0 text-caption font-mono text-shodh-text-faint truncate" title={issue.key ?? ''}>{issue.key ?? ''}</span>
      <span role="gridcell" className="shrink-0 inline-flex text-shodh-text-muted" title={statusLabel(issue.status)}>
        <StatusIcon status={issue.status} />
        <span className="sr-only">{statusLabel(issue.status)}</span>
      </span>
      <span role="gridcell" className="flex-1 min-w-0 flex items-center gap-2">
        {props.editingId === issue.id ? (
          <TitleEditor issue={issue} onRename={props.onRename} onEndEdit={props.onEndEdit} />
        ) : (
          <span className={cn('min-w-0 truncate text-small', done ? 'text-shodh-text-faint line-through' : 'text-shodh-text')} title={issue.title}>
            {issue.title}
          </span>
        )}
        {/* After the title, and the first to give way: they shrink to their icons
            long before the title is cut. */}
        {!compact && kids.total > 0 && (
          <span className="shrink-0 text-caption tabular-nums text-shodh-text-muted" title={tr('tasks.issueList.subIssuesDone', { done: kids.done, total: kids.total })}>
            {kids.done}/{kids.total}
          </span>
        )}
        {!compact && blocked && (
          <span className="min-w-3 shrink-[100] inline-flex items-center gap-1 text-caption text-shodh-error" title={blockedText}>
            <OctagonAlert className="w-3 h-3 shrink-0" aria-hidden="true" />
            <span className="truncate" title={blockedText}>{tr('tasks.issueList.blocked')}</span>
          </span>
        )}
        {!compact && risk && !blocked && (
          <span className="min-w-3 shrink-[100] inline-flex items-center gap-1 text-caption text-shodh-warning" title={riskLabel(risk)}>
            <TriangleAlert className="w-3 h-3 shrink-0" aria-hidden="true" />
            <span className="truncate" title={riskLabel(risk)}>{riskLabel(risk)}</span>
          </span>
        )}
      </span>
      {!compact && (
        <>
          {density === 'full' && <span role="gridcell" className="flex w-36 shrink-0 items-center gap-1 min-w-0 overflow-hidden">
            {issue.tags.slice(0, 2).map(tag => (
              <span key={tag} className="min-w-0 max-w-[4.5rem] inline-flex items-center gap-1 h-5 px-1.5 rounded-full border border-shodh-border text-caption text-shodh-text-muted">
                <span className="w-1.5 h-1.5 rounded-full shrink-0" style={{ backgroundColor: labelColors.get(tag) ?? 'currentColor' }} aria-hidden="true" />
                <span className="truncate" title={tag}>{tag}</span>
              </span>
            ))}
          </span>}
          {density === 'full' && <span role="gridcell" className="w-28 shrink-0 truncate text-caption text-shodh-text-muted" title={project}>{project}</span>}
          <span role="gridcell" className="max-w-[6rem] shrink-0 truncate text-caption text-shodh-text-muted" title={assignee}>{assignee}</span>
          <span role="gridcell" className={cn('max-w-[6rem] shrink-0 truncate text-caption', overdue ? 'text-shodh-error' : 'text-shodh-text-muted')} title={issue.dueDate ? dueLabel(issue.dueDate, now) : ''}>
            {issue.dueDate ? dueLabel(issue.dueDate, now) : ''}
          </span>
          <span role="gridcell" className={cn('w-5 shrink-0 inline-flex justify-center', PRIORITY_TEXT[issue.priority] ?? 'text-shodh-text-faint')} title={priorityLabel(issue.priority)}>
            <Flag className="w-3.5 h-3.5" aria-hidden="true" />
            <span className="sr-only">{priorityLabel(issue.priority)}</span>
          </span>
        </>
      )}
    </>
  );
}

export function IssueList(props: IssueListProps) {
  const { rows, focusedId, selected, openId, projectNames, onFocusIssue, onOpen, onToggleGroup, rowRequest } = props;
  const [scrollNode, setScrollNode] = useState<HTMLDivElement | null>(null);
  const [listNode, setListNode] = useState<HTMLDivElement | null>(null);
  const indexOf = (id: string | null) => (id === null ? -1 : rows.findIndex(r => r.kind === 'issue' && r.issue.id === id));
  const focusedIndex = indexOf(focusedId);
  const firstIssue = rows.findIndex(r => r.kind === 'issue');
  // The tab stop: the focused issue, else the first one.
  const tabStop = focusedIndex >= 0 ? focusedIndex : firstIssue;
  const windowed = useWindowedList({
    count: rows.length,
    scroller: scrollNode,
    list: listNode,
    estimate: ROW_HEIGHT,
    getKey: i => {
      const row = rows[i];
      return row.kind === 'group' ? row.group.id : `${row.groupId}:${row.issue.id}`;
    },
    // The tab stop and the title being edited stay drawn wherever the list is scrolled.
    keep: [tabStop, indexOf(props.editingId)],
  });
  const revealRow = windowed.reveal;
  // Each request is carried out once: later renders never take the focus back to it.
  const handledRequest = useRef(0);

  // A requested issue (a key moved to it, or the assistant changed it): drawn and scrolled
  // to, then focused when the request says so.
  useEffect(() => {
    if (!rowRequest || rowRequest.seq <= handledRequest.current) return;
    const at = rows.findIndex(r => r.kind === 'issue' && r.issue.id === rowRequest.id);
    // Not listed yet (a view or filter is changing): tried again when the rows change.
    if (at < 0) return;
    handledRequest.current = rowRequest.seq;
    let cancelled = false;
    void revealRow(at, rowRequest.focus ? 'auto' : 'center').then(row => {
      if (cancelled || !rowRequest.focus) return;
      row?.focus();
    });
    return () => { cancelled = true; };
  }, [rowRequest, rows, revealRow]);

  return (
    <div
      ref={setScrollNode}
      role="grid"
      aria-label={props.label}
      aria-rowcount={rows.length}
      aria-multiselectable="true"
      className="h-full overflow-y-auto overflow-x-hidden pb-page-end"
    >
      <div ref={setListNode} className="relative" style={{ height: windowed.total }}>
        {windowed.rows.map(item => {
          const row = rows[item.index];
          const style: React.CSSProperties = { top: item.top };
          if (row.kind === 'group') {
            const title = groupTitle(row.group, projectNames);
            return (
              <div
                key={item.key}
                ref={windowed.virtualizer.measureElement}
                data-index={item.index}
                role="row"
                aria-rowindex={item.index + 1}
                style={style}
                className="absolute start-0 end-0 h-[34px] px-3 flex items-center bg-shodh-ground border-b border-shodh-border"
              >
                <span role="columnheader" className="min-w-0 flex-1 flex">
                  <button
                    type="button"
                    aria-expanded={!row.collapsed}
                    onClick={() => onToggleGroup(row.group.id)}
                    className="min-w-0 inline-flex items-center gap-1.5 h-7 px-1.5 rounded-md text-small font-semibold text-shodh-text hover:bg-shodh-raised focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {row.collapsed ? <ChevronRight className="w-3.5 h-3.5 shrink-0 rtl:rotate-180" aria-hidden="true" /> : <ChevronDown className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />}
                    {row.group.grouping === 'status' && <StatusIcon status={row.group.value} />}
                    <span className="truncate" title={title}>{title}</span>
                    <span className="shrink-0 text-caption font-normal text-shodh-text-muted tabular-nums">{row.group.issues.length}</span>
                    <span className="sr-only">{groupingLabel(row.group.grouping)}</span>
                  </button>
                </span>
              </div>
            );
          }
          const issue = row.issue;
          const focused = issue.id === focusedId;
          return (
            <div
              key={item.key}
              ref={windowed.virtualizer.measureElement}
              data-index={item.index}
              role="row"
              aria-rowindex={item.index + 1}
              aria-selected={selected.has(issue.id)}
              aria-current={issue.id === openId ? 'true' : undefined}
              data-issue-row={issue.id}
              data-agent-item={agentItemKey('task', issue.id)}
              tabIndex={item.index === tabStop ? 0 : -1}
              style={style}
              onFocus={() => onFocusIssue(issue.id)}
              onClick={() => onOpen(issue.id)}
              // Enter opens it too (the view's key); Space opens it as a click does.
              onKeyDown={e => { if (e.key === ' ') { e.preventDefault(); onOpen(issue.id); } }}
              className={cn(
                'absolute start-0 end-0 h-9 px-3 flex items-center gap-3 border-b border-shodh-border cursor-pointer select-none',
                'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring',
                selected.has(issue.id) ? 'bg-shodh-accent-soft' : issue.id === openId || focused ? 'bg-shodh-raised' : 'hover:bg-shodh-raised',
              )}
            >
              <IssueRowView issue={issue} props={props} />
            </div>
          );
        })}
      </div>
    </div>
  );
}
