import React, { useEffect, useState } from 'react';
import { CalendarDays, Columns3, List } from 'lucide-react';
import IssuesView from '../issues/IssuesView';
import { issuesRequestOf, peekIssuesRequest, requestIssues, subscribeIssuesRequest } from '../issues/location';
import { useNavigationTarget } from '../agent/useNavigationTarget';
import { cn } from '../../lib/utils';
import { useChatSession } from '../ask/ChatSessionContext';
import { StaleNotice } from '../../components/ui/StaleNotice';
import { freshness } from '../../lib/freshness';
import TasksCalendar from './TasksCalendar';
import { TasksStoreProvider, useTasksStore } from './TasksStore';
import TaskDetailSheet from './TaskDetailSheet';
import EventDetailSheet from './EventDetailSheet';
import { PageFrame } from '../../components/shell/PageFrame';

export type TasksMode = 'list' | 'board' | 'calendar';

const STORAGE_KEY = 'shodh.tasksMode';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

function readMode(): TasksMode {
  try {
    const stored = window.localStorage.getItem(STORAGE_KEY);
    return stored === 'calendar' || stored === 'board' ? stored : 'list';
  } catch {
    return 'list';
  }
}

function storeMode(mode: TasksMode) {
  try {
    window.localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // Storage unavailable; the choice lasts for this session only.
  }
}

/**
 * Highest agent navigation already applied. Module scope, because the
 * navigation that opens Tasks usually arrives before this view mounts.
 */
let appliedNavSeq = 0;

const MODES: { id: TasksMode; label: string; icon: React.ElementType }[] = [
  { id: 'list', label: 'List', icon: List },
  { id: 'board', label: 'Board', icon: Columns3 },
  { id: 'calendar', label: 'Calendar', icon: CalendarDays },
];

/**
 * Detail sheets for whichever task or event the store has open. In the List and Board an
 * open task is its issue page beside the list (decision 3), so its sheet is the Calendar's.
 */
function DetailSheets({ mode }: { mode: TasksMode }) {
  const { detailTask, detailEvent, closeDetail } = useTasksStore();
  return (
    <>
      <TaskDetailSheet task={mode === 'calendar' ? detailTask : null} onClose={closeDetail} />
      <EventDetailSheet event={detailEvent} onClose={closeDetail} />
    </>
  );
}

/**
 * Tasks: issues and projects in a List or a Board (`features/issues`), with a calendar of
 * the same tasks and events. The choice is remembered per viewer. Every layout shares one
 * store, mounted above the layout switch so edits in flight and pending undo windows
 * survive switching.
 */
export default function TasksView() {
  return (
    <TasksStoreProvider>
      <TasksLayouts />
    </TasksStoreProvider>
  );
}

function TasksLayouts() {
  const [mode, setMode] = useState<TasksMode>(readMode);
  const { navigation } = useChatSession();
  const { tasks, events, error, refresh } = useTasksStore();
  // Each layout shows its own error when it has nothing to show; over a list
  // kept from an earlier read, a failed refresh is said here (lib/freshness).
  const shown = mode === 'calendar' ? tasks.length > 0 || events.length > 0 : tasks.length > 0;
  const stale = freshness(shown, error) === 'stale';

  // The agent opened a specific task: show the list, where it is focused.
  useEffect(() => {
    if (!navigation || navigation.seq <= appliedNavSeq) return;
    appliedNavSeq = navigation.seq;
    if (navigation.view === 'tasks' && navigation.focus) setMode(m => (m === 'calendar' ? 'list' : m));
  }, [navigation]);

  // A request for the issue views (the launch tour, a link) shows the List or Board it
  // names, so the views are mounted to take it even from the Calendar.
  useEffect(() => {
    const follow = () => {
      const layout = peekIssuesRequest()?.layout;
      if (layout) setMode(layout);
    };
    follow();
    return subscribeIssuesRequest(follow);
  }, []);

  // The assistant opened a view, a workspace's issues, a project or an issue (show_tasks):
  // read again first (it may have just made it), then ask the issue views for it, in the
  // List when the Calendar is shown.
  useNavigationTarget('issues', target => {
    const layout = mode === 'calendar' ? 'list' : undefined;
    void refresh().then(() => requestIssues({ ...issuesRequestOf(target), layout }));
  });

  const choose = (next: TasksMode) => {
    setMode(next);
    storeMode(next);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
    e.preventDefault();
    const index = MODES.findIndex(m => m.id === mode);
    const next = MODES[(index + (e.key === 'ArrowRight' ? 1 : -1) + MODES.length) % MODES.length];
    choose(next.id);
    e.currentTarget.querySelector<HTMLButtonElement>(`[data-mode="${next.id}"]`)?.focus();
  };

  return (
    <PageFrame
      fill
      width="full"
      title="Tasks"
      // The layout switch sits on the title row, in its action slot, so the list starts higher.
      action={
        <div
          role="radiogroup"
          aria-label="Tasks layout"
          onKeyDown={handleKeyDown}
          className="inline-flex p-0.5 rounded-lg bg-shodh-raised border border-shodh-border"
        >
          {MODES.map(m => {
            const Icon = m.icon;
            const checked = m.id === mode;
            return (
              <button
                key={m.id}
                type="button"
                role="radio"
                aria-checked={checked}
                tabIndex={checked ? 0 : -1}
                data-mode={m.id}
                onClick={() => choose(m.id)}
                className={cn(
                  'h-7 px-2.5 inline-flex items-center gap-1.5 rounded-md text-small transition-colors duration-micro',
                  checked
                    ? 'bg-shodh-surface text-shodh-text font-semibold shadow-sm'
                    : 'text-shodh-text-muted hover:text-shodh-text',
                  FOCUS_RING,
                )}
              >
                <Icon className="w-3.5 h-3.5" aria-hidden="true" />
                {m.label}
              </button>
            );
          })}
        </div>
      }
    >
      {stale && <StaleNotice error={error} onRetry={() => void refresh()} className="mx-8 mb-3 shrink-0" />}
      <div key={mode === 'calendar' ? 'calendar' : 'issues'} className="shell-view-enter flex-1 min-h-0">
        {mode === 'calendar' ? <TasksCalendar /> : <IssuesView layout={mode} onLayout={choose} />}
      </div>
      <DetailSheets mode={mode} />
    </PageFrame>
  );
}
