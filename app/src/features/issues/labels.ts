/**
 * The issue views' words for values: statuses, priorities, project statuses, groupings,
 * orderings, due windows, assignees and risk reasons, read from the catalogue.
 *
 * No React, so Node loads it with the models' tests.
 */
import { tr } from '../../i18n/tr.ts';
import type { DueWindow, Grouping, Ordering, ProjectRisk, RiskReason } from './model.ts';
import { personOf } from './model.ts';

export function statusLabel(status: string): string {
  switch (status) {
    case 'backlog': return tr('tasks.labels.backlog');
    case 'pending': return tr('tasks.labels.todo');
    case 'in_progress': return tr('tasks.labels.inProgress');
    case 'completed': return tr('tasks.labels.done');
    case 'canceled': return tr('tasks.labels.canceled');
    default: return status;
  }
}

export function priorityLabel(priority: string): string {
  switch (priority) {
    case 'urgent': return tr('tasks.labels.urgent');
    case 'high': return tr('tasks.labels.high');
    case 'medium': return tr('tasks.labels.medium');
    case 'low': return tr('tasks.labels.low');
    case 'none': return tr('tasks.labels.noPriority');
    default: return priority;
  }
}

export function projectStatusLabel(status: string): string {
  switch (status) {
    case 'backlog': return tr('tasks.labels.backlog');
    case 'planned': return tr('tasks.labels.planned');
    case 'in_progress': return tr('tasks.labels.inProgress');
    case 'paused': return tr('tasks.labels.paused');
    case 'completed': return tr('tasks.labels.completed');
    case 'canceled': return tr('tasks.labels.canceled');
    default: return status;
  }
}

export function groupingLabel(grouping: Grouping): string {
  switch (grouping) {
    case 'status': return tr('tasks.labels.status');
    case 'priority': return tr('tasks.labels.priority');
    case 'assignee': return tr('tasks.labels.assignee');
    case 'project': return tr('tasks.labels.project');
    case 'label': return tr('tasks.labels.label');
  }
}

export function orderingLabel(ordering: Ordering): string {
  switch (ordering) {
    case 'priority': return tr('tasks.labels.priority');
    case 'due': return tr('tasks.labels.dueDate');
    case 'updated': return tr('tasks.labels.updated');
    case 'created': return tr('tasks.labels.created');
    case 'manual': return tr('tasks.labels.manual');
  }
}

export function dueWindowLabel(window: DueWindow): string {
  switch (window) {
    case 'overdue': return tr('tasks.labels.overdue');
    case 'week': return tr('tasks.labels.thisWeek');
    case 'none': return tr('tasks.labels.noDueDate');
  }
}

/** An assignee key's name: You, Shodh, or the person's. */
export function assigneeLabel(key: string): string {
  if (key === 'me') return tr('tasks.labels.you');
  if (key === 'shodh') return tr('tasks.labels.shodh');
  return personOf(key) || tr('tasks.labels.someone');
}

/** The reason an issue is at risk, as its row says it. */
export function riskLabel(reason: RiskReason): string {
  switch (reason.kind) {
    case 'overdue': return tr('tasks.labels.overdue');
    case 'dueSoon': return tr('tasks.labels.dueSoon');
    case 'blockerLate': return tr('tasks.labels.blockerDueLater', { key: reason.blocker.key ?? reason.blocker.title });
    case 'blockerOverdue': return tr('tasks.labels.blockerOverdue', { key: reason.blocker.key ?? reason.blocker.title });
  }
}

/** The reason a project is at risk. */
export function projectRiskLabel(risk: ProjectRisk): string {
  if (risk.kind === 'dueAfterTarget') return tr('tasks.labels.dueAfterTarget', { key: risk.issue.key ?? risk.issue.title });
  return tr('tasks.labels.issuesAtRisk', { count: risk.count });
}
