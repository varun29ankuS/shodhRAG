/**
 * The filter bar: a chip per filter (status, priority, assignee, label, project, due, has
 * sub-issues, blocked, at risk), each removed by its ×, and Filter to add one. `/` opens it.
 */
import React, { useEffect, useState } from 'react';
import { ListFilter, X } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { IS_MAC_PLATFORM, withShortcut } from '../../lib/shortcuts';
import { PRIORITIES, STATUSES } from '../tasks/types';
import { DUE_WINDOWS, NO_FILTERS, NO_LABEL, NO_PROJECT, toggleFilter } from './model';
import type { DueWindow, IssueFilters, ProjectSummary } from './model';
import { assigneeLabel, dueWindowLabel, priorityLabel, statusLabel } from './labels';
import { PropertyPopover } from './PropertyPopover';
import type { PropertyOption } from './PropertyPopover';
import type { LabelDef } from '../tasks/historyApi';

type ListField = 'status' | 'priority' | 'assignee' | 'label' | 'project';
/** The filters that are on or off, with nothing to pick. */
type FlagField = 'hasSubIssues' | 'blocked' | 'atRisk';
type FilterField = ListField | 'due' | FlagField;
const FIELDS: readonly FilterField[] = ['status', 'priority', 'assignee', 'label', 'project', 'due', 'hasSubIssues', 'blocked', 'atRisk'];
const FLAGS: readonly FlagField[] = ['hasSubIssues', 'blocked', 'atRisk'];
const isFlag = (field: FilterField): field is FlagField => (FLAGS as readonly string[]).includes(field);

function fieldLabel(field: FilterField): string {
  switch (field) {
    case 'status': return tr('tasks.labels.status');
    case 'priority': return tr('tasks.labels.priority');
    case 'assignee': return tr('tasks.labels.assignee');
    case 'label': return tr('tasks.labels.label');
    case 'project': return tr('tasks.labels.project');
    case 'due': return tr('tasks.labels.dueDate');
    case 'hasSubIssues': return tr('tasks.filterBar.hasSubIssues');
    case 'blocked': return tr('tasks.issueList.blocked');
    case 'atRisk': return tr('tasks.projectsList.risk');
  }
}

interface FilterBarProps {
  filters: IssueFilters;
  onChange: (filters: IssueFilters) => void;
  projects: readonly ProjectSummary[];
  labels: readonly LabelDef[];
  people: readonly string[];
  /** Grows each time `/` is pressed: the bar opens its field menu. */
  openSignal: number;
}

export function FilterBar({ filters, onChange, projects, labels, people, openSignal }: FilterBarProps) {
  const [picking, setPicking] = useState<FilterField | 'field' | null>(null);
  useEffect(() => { if (openSignal > 0) setPicking('field'); }, [openSignal]);

  const projectName = (id: string) => (id === NO_PROJECT ? tr('tasks.properties.noProject') : projects.find(p => p.id === id)?.name ?? id);
  const valueLabel = (field: ListField, value: string): string => {
    switch (field) {
      case 'status': return statusLabel(value);
      case 'priority': return priorityLabel(value);
      case 'assignee': return assigneeLabel(value);
      case 'label': return value === NO_LABEL ? tr('tasks.issueList.noLabel') : value;
      case 'project': return projectName(value);
    }
  };
  const valueOptions = (field: FilterField): PropertyOption[] => {
    switch (field) {
      case 'status': return STATUSES.map(v => ({ value: v, label: statusLabel(v) }));
      case 'priority': return PRIORITIES.map(v => ({ value: v, label: priorityLabel(v) }));
      case 'assignee': return ['me', 'shodh', ...people.map(p => `person:${p}`)].map(v => ({ value: v, label: assigneeLabel(v) }));
      case 'label': return [...labels.map(l => ({ value: l.name, label: l.name, color: l.color })), { value: NO_LABEL, label: tr('tasks.issueList.noLabel') }];
      case 'project': return [...projects.filter(p => !p.archivedAt).map(p => ({ value: p.id, label: p.name })), { value: NO_PROJECT, label: tr('tasks.properties.noProject') }];
      case 'due': return DUE_WINDOWS.map(v => ({ value: v, label: dueWindowLabel(v) }));
      default: return [];
    }
  };

  const chips: { field: FilterField; text: string }[] = [];
  for (const field of ['status', 'priority', 'assignee', 'label', 'project'] as const) {
    if (filters[field].length > 0) chips.push({ field, text: `${fieldLabel(field)}: ${filters[field].map(v => valueLabel(field, v)).join(', ')}` });
  }
  if (filters.due) chips.push({ field: 'due', text: `${fieldLabel('due')}: ${dueWindowLabel(filters.due)}` });
  for (const field of FLAGS) if (filters[field]) chips.push({ field, text: fieldLabel(field) });

  const remove = (field: FilterField) => {
    if (field === 'due') onChange({ ...filters, due: null });
    else if (isFlag(field)) onChange({ ...filters, [field]: false });
    else onChange({ ...filters, [field]: [] });
  };

  const pickField = (value: string) => {
    const field = value as FilterField;
    if (isFlag(field)) {
      onChange({ ...filters, [field]: !filters[field] });
      setPicking(null);
    } else {
      setPicking(field);
    }
  };

  return (
    <div className="relative flex items-center gap-1.5 flex-wrap min-w-0" aria-label={tr('tasks.keys.filter')} role="group">
      {chips.map(chip => (
        <span key={chip.field} className="min-w-0 max-w-[16rem] inline-flex items-center gap-1 h-7 ps-2 pe-1 rounded-full border border-shodh-border bg-shodh-surface text-caption text-shodh-text">
          <span className="truncate" title={chip.text}>{chip.text}</span>
          <button
            type="button"
            onClick={() => remove(chip.field)}
            aria-label={tr('tasks.filterBar.removeFilter', { name: fieldLabel(chip.field) })}
            title={tr('tasks.filterBar.removeFilter', { name: fieldLabel(chip.field) })}
            className="target-24 shrink-0 w-5 h-5 inline-flex items-center justify-center rounded-full text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <X className="w-3 h-3" aria-hidden="true" />
          </button>
        </span>
      ))}
      <button
        type="button"
        onClick={() => setPicking(p => (p ? null : 'field'))}
        aria-expanded={picking !== null}
        title={withShortcut(tr('tasks.keys.filter'), 'issueFilter', IS_MAC_PLATFORM)}
        className={cn(
          'h-7 px-2 inline-flex items-center gap-1.5 rounded-md text-small text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised',
          'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        )}
      >
        <ListFilter className="w-3.5 h-3.5" aria-hidden="true" />
        {tr('tasks.keys.filter')}
      </button>
      {chips.length > 0 && (
        <button
          type="button"
          onClick={() => onChange(NO_FILTERS)}
          className="h-7 px-2 rounded-md text-small text-shodh-text-muted hover:text-shodh-text focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {tr('tasks.filterBar.clear')}
        </button>
      )}
      {picking === 'field' && (
        <PropertyPopover
          className="absolute top-8 start-0"
          title={tr('tasks.keys.filter')}
          options={FIELDS.map(f => ({ value: f, label: fieldLabel(f) }))}
          selected={FIELDS.filter(f => (f === 'due' ? filters.due !== null : isFlag(f) ? filters[f] : filters[f].length > 0))}
          onPick={pickField}
          onClose={() => setPicking(p => (p === 'field' ? null : p))}
        />
      )}
      {picking !== null && picking !== 'field' && (
        <PropertyPopover
          className="absolute top-8 start-0"
          title={fieldLabel(picking)}
          options={valueOptions(picking)}
          multiple={picking !== 'due'}
          selected={picking === 'due' ? (filters.due ? [filters.due] : []) : isFlag(picking) ? [] : filters[picking]}
          onPick={value => {
            if (picking === 'due') onChange({ ...filters, due: filters.due === value ? null : (value as DueWindow) });
            else if (!isFlag(picking)) onChange(toggleFilter(filters, picking, value));
          }}
          onClose={() => setPicking(null)}
        />
      )}
    </div>
  );
}
