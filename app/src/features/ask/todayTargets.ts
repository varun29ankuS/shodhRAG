/** Where the "Today" rows that open another view go, as the app's own navigation goes there. */
import type { ViewTab } from '../../lib/viewTabs';
import type { NavigationTarget } from '../agent/events';
import { publishTarget } from '../agent/navigation';
import { openInTasks } from '../tasks/openInTasks';
import type { TodayRow } from './today';

function open(view: ViewTab, target: NavigationTarget | null): void {
  if (target) publishTarget(target);
  window.dispatchEvent(new CustomEvent('switchTab', { detail: view }));
}

/** Review: the user's own issues, the ones the row counts. The one place its target is chosen. */
function reviewTasks(): void {
  open('tasks', { kind: 'issues', view: 'my', workspaceId: null, projectId: null, taskId: null });
}

export function openRow(row: Exclude<TodayRow, { kind: 'suggestions' | 'stopped' }>): void {
  switch (row.kind) {
    case 'tasks':
      reviewTasks();
      return;
    case 'reminders':
      openInTasks({ taskId: row.taskId });
      return;
    case 'automations':
      // Several are found in the list; one opens on its own page.
      open('automations', row.count === 1 ? { kind: 'automation', automationId: row.automationId, runId: null } : null);
      return;
    case 'files':
      open('library', { kind: 'library', section: 'whats_new', item: null });
  }
}
