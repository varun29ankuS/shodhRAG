/**
 * The issue board: a column per status (or priority, assignee, project), its cards dragged
 * between columns, or moved with Alt+Arrow keys. Moving a card sets the property its
 * columns group by. An ARIA grid: each column a group of rows, each card a row.
 */
import React, { useState } from 'react';
import { Flag, OctagonAlert } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { agentItemKey } from '../../lib/agentHighlight';
import { dueLabel } from '../tasks/dueDate';
import type { TodoItem } from '../tasks/types';
import { assigneeKey, isBlocked, subIssueProgress } from './model';
import type { IssueGroup, IssueIndex } from './model';
import { assigneeLabel, priorityLabel, statusLabel } from './labels';
import { StatusIcon } from './properties';
import { groupTitle, PRIORITY_TEXT } from './IssueList';

interface IssueBoardProps {
  groups: IssueGroup[];
  index: IssueIndex;
  now: Date;
  focusedId: string | null;
  selected: ReadonlySet<string>;
  projectNames: ReadonlyMap<string, string>;
  label: string;
  onFocusIssue: (id: string) => void;
  onOpen: (id: string) => void;
  /** Put `issue` in the column of `value`. */
  onMove: (issue: TodoItem, value: string) => void;
}

const DRAG_TYPE = 'application/x-shodh-issue';

function Card({ issue, column, props }: { issue: TodoItem; column: number; props: IssueBoardProps }) {
  const { index, now, focusedId, selected, groups, onFocusIssue, onOpen, onMove } = props;
  const blocked = isBlocked(issue, index);
  const kids = subIssueProgress(issue, index);
  const assignee = assigneeLabel(assigneeKey(issue));
  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!e.altKey || (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight')) return;
    e.preventDefault();
    e.stopPropagation();
    // Inline start is the first column in either reading direction.
    const rtl = getComputedStyle(e.currentTarget).direction === 'rtl';
    const forward = (e.key === 'ArrowRight') !== rtl;
    const next = groups[column + (forward ? 1 : -1)];
    if (next) onMove(issue, next.value);
  };
  return (
    <div
      role="row"
      aria-selected={selected.has(issue.id)}
      data-issue-row={issue.id}
      data-agent-item={agentItemKey('task', issue.id)}
      tabIndex={issue.id === focusedId ? 0 : -1}
      draggable
      onDragStart={e => { e.dataTransfer.setData(DRAG_TYPE, issue.id); e.dataTransfer.effectAllowed = 'move'; }}
      onFocus={() => onFocusIssue(issue.id)}
      onClick={() => onOpen(issue.id)}
      onKeyDown={onKeyDown}
      aria-keyshortcuts="Alt+ArrowLeft Alt+ArrowRight"
      className={cn(
        'rounded-lg border bg-shodh-surface px-2.5 py-2 flex flex-col gap-1 cursor-pointer select-none',
        'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        selected.has(issue.id) ? 'border-shodh-accent' : 'border-shodh-border hover:border-shodh-border-strong',
      )}
    >
      <div role="gridcell" className="flex items-center gap-1.5 min-w-0">
        <span className="text-caption font-mono text-shodh-text-faint shrink-0">{issue.key ?? ''}</span>
        {blocked && (
          <span className="inline-flex items-center gap-1 text-caption text-shodh-error shrink-0" title={tr('tasks.issueList.blocked')}>
            <OctagonAlert className="w-3 h-3" aria-hidden="true" />
            <span className="sr-only">{tr('tasks.issueList.blocked')}</span>
          </span>
        )}
        <span className="flex-1" />
        <span className={cn('shrink-0 inline-flex', PRIORITY_TEXT[issue.priority])} title={priorityLabel(issue.priority)}>
          <Flag className="w-3 h-3" aria-hidden="true" />
          <span className="sr-only">{priorityLabel(issue.priority)}</span>
        </span>
        <span className="shrink-0 inline-flex text-shodh-text-muted" title={statusLabel(issue.status)}>
          <StatusIcon status={issue.status} />
          <span className="sr-only">{statusLabel(issue.status)}</span>
        </span>
      </div>
      <span className="text-small text-shodh-text break-words">{issue.title}</span>
      <div className="flex items-center gap-2 min-w-0 text-caption text-shodh-text-muted">
        <span className="min-w-0 truncate" title={assignee}>{assignee}</span>
        {issue.dueDate && <span className="shrink-0">{dueLabel(issue.dueDate, now)}</span>}
        {kids.total > 0 && <span className="shrink-0 tabular-nums">{kids.done}/{kids.total}</span>}
      </div>
    </div>
  );
}

export function IssueBoard(props: IssueBoardProps) {
  const { groups, projectNames, onMove, index, label } = props;
  const [over, setOver] = useState<string | null>(null);
  return (
    // A flex row, so the columns take their height from what the horizontal scrollbar
    // leaves (a 100% height would count the scrollbar's room too).
    <div role="grid" aria-label={label} className="absolute inset-0 flex overflow-x-auto overflow-y-hidden">
      <div className="flex gap-3 px-3 pb-3 min-w-max min-h-0">
        {groups.map((group, column) => {
          const title = groupTitle(group, projectNames);
          return (
            <div
              key={group.id}
              role="rowgroup"
              aria-label={title}
              onDragOver={e => { if (e.dataTransfer.types.includes(DRAG_TYPE)) { e.preventDefault(); setOver(group.id); } }}
              onDragLeave={() => setOver(prev => (prev === group.id ? null : prev))}
              onDrop={e => {
                e.preventDefault();
                setOver(null);
                const issue = index.byId.get(e.dataTransfer.getData(DRAG_TYPE));
                if (issue) onMove(issue, group.value);
              }}
              className={cn('w-64 shrink-0 min-h-0 flex flex-col rounded-xl bg-shodh-raised', over === group.id && 'ring-2 ring-shodh-accent')}
            >
              <div role="row" className="h-9 px-3 flex items-center gap-1.5 shrink-0">
                <span role="columnheader" className="min-w-0 flex items-center gap-1.5 text-small font-semibold text-shodh-text">
                  {group.grouping === 'status' && <StatusIcon status={group.value} />}
                  <span className="truncate" title={title}>{title}</span>
                  <span className="shrink-0 text-caption font-normal text-shodh-text-muted tabular-nums">{group.issues.length}</span>
                </span>
              </div>
              {/* Relative: the cards' screen-reader labels (absolutely placed) scroll and clip with
                  the column, instead of hanging below it in the board's own hidden overflow. */}
              <div className="relative flex-1 min-h-0 overflow-y-auto px-2 pb-2 flex flex-col gap-2">
                {group.issues.map(issue => <Card key={issue.id} issue={issue} column={column} props={props} />)}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
