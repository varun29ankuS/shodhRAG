/**
 * The projects list: a table of every project (or a workspace's), grouped by workspace and
 * sorted by target date, with status, lead, target date, progress (done of all, from its
 * issues) and what puts it at risk. `N` (or New project) makes one.
 */
import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Plus, TriangleAlert } from 'lucide-react';
import { cn } from '../../lib/utils';
import { agentItemKey } from '../../lib/agentHighlight';
import { tr } from '../../i18n/tr';
import { notify } from '../../lib/notify';
import { formatDate } from '../../i18n/format';
import { IS_MAC_PLATFORM, withShortcut } from '../../lib/shortcuts';
import { createProject } from '../tasks/historyApi';
import type { TodoItem } from '../tasks/types';
import type { WorkspaceListing } from '../workspaces/types';
import { projectProgress, projectRisk, sortProjects } from './model';
import type { IssueIndex, ProjectSummary } from './model';
import { assigneeLabel, projectRiskLabel, projectStatusLabel } from './labels';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

/** A target date as people read it ("5 Dec"), from `YYYY-MM-DD`. */
export function targetText(date: string | null | undefined): string {
  if (!date) return '';
  const [y, m, d] = date.split('-').map(Number);
  if (!y || !m || !d) return date;
  return formatDate(new Date(y, m - 1, d), { day: 'numeric', month: 'short' });
}

export function leadText(lead: ProjectSummary['lead']): string {
  if (!lead) return '';
  return assigneeLabel(lead.kind === 'person' ? `person:${lead.ref ?? ''}` : lead.kind);
}

export function ProgressBar({ done, total }: { done: number; total: number }) {
  const share = total === 0 ? 0 : done / total;
  return (
    <span className="flex items-center gap-2 min-w-0">
      <span className="w-14 h-1.5 shrink-0 rounded-full bg-shodh-raised overflow-hidden" aria-hidden="true">
        <span className="block h-full bg-shodh-success" style={{ width: `${share * 100}%` }} />
      </span>
      <span className="text-caption tabular-nums text-shodh-text-muted shrink-0">{tr('tasks.projectsList.doneOf', { done, total })}</span>
    </span>
  );
}

interface ProjectsListProps {
  projects: readonly ProjectSummary[];
  tasks: readonly TodoItem[];
  index: IssueIndex;
  now: Date;
  workspaces: readonly WorkspaceListing[];
  /** Only this workspace's projects, or every one. */
  workspaceId: string | null;
  /** Grows each time `N` is pressed: the new project field opens. */
  newSignal: number;
  onOpenProject: (id: string) => void;
}

export function ProjectsList({ projects, tasks, index, now, workspaces, workspaceId, newSignal, onOpenProject }: ProjectsListProps) {
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState('');
  const [space, setSpace] = useState<string>(workspaceId ?? workspaces[0]?.id ?? '');
  const [archived, setArchived] = useState(false);
  useEffect(() => { if (newSignal > 0) setCreating(true); }, [newSignal]);
  // A narrow pane leaves out the lead and the risk columns; the risk then shows by the name.
  const rootRef = useRef<HTMLDivElement>(null);
  const [wide, setWide] = useState(true);
  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const observer = new ResizeObserver(entries => setWide((entries[0]?.contentRect.width ?? 800) >= 720));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  useEffect(() => { if (!space && workspaces[0]) setSpace(workspaces[0].id); }, [space, workspaces]);

  const order = useMemo(() => workspaces.map(w => w.id), [workspaces]);
  const listed = sortProjects(
    projects.filter(p => (workspaceId === null || p.workspaceId === workspaceId) && (archived || !p.archivedAt) && order.includes(p.workspaceId)),
    order,
  );
  const byWorkspace = workspaces
    .map(w => ({ workspace: w, projects: listed.filter(p => p.workspaceId === w.id) }))
    .filter(g => g.projects.length > 0);

  const make = async () => {
    const text = name.trim();
    if (!text || !space) return;
    try {
      const made = await createProject(space, text);
      setName('');
      setCreating(false);
      onOpenProject(made.id);
    } catch (err) {
      notify.error(tr('tasks.projectsList.couldNotMake'), { description: err instanceof Error ? err.message : String(err) });
    }
  };

  return (
    <div ref={rootRef} className="flex-1 min-w-0 h-full flex flex-col">
      <div className="px-4 py-2 flex items-center gap-2 border-b border-shodh-border min-w-0">
        <h2 className="min-w-0 truncate text-body font-semibold text-shodh-text" title={tr('tasks.issuesView.projects')}>{tr('tasks.issuesView.projects')}</h2>
        <span className="flex-1" />
        <button
          type="button"
          aria-pressed={archived}
          onClick={() => setArchived(a => !a)}
          className={cn('h-7 px-2 rounded-md text-small', archived ? 'bg-shodh-raised text-shodh-text' : 'text-shodh-text-muted hover:text-shodh-text', FOCUS_RING)}
        >
          {tr('tasks.projectsList.archived')}
        </button>
        <button
          type="button"
          onClick={() => setCreating(true)}
          disabled={workspaces.length === 0}
          title={withShortcut(tr('tasks.keys.newProject'), 'projectNew', IS_MAC_PLATFORM)}
          className={cn('h-7 px-2 rounded-md inline-flex items-center gap-1 text-small text-shodh-text bg-shodh-raised hover:bg-shodh-pressed disabled:opacity-60', FOCUS_RING)}
        >
          <Plus className="w-3.5 h-3.5" aria-hidden="true" />
          {tr('tasks.keys.newProject')}
        </button>
      </div>
      {creating && (
        <div className="px-4 py-2 flex items-center gap-2 border-b border-shodh-border">
          <select
            value={space}
            onChange={e => setSpace(e.target.value)}
            aria-label={tr('tasks.issuePage.workspace')}
            className={cn('h-8 max-w-[10rem] rounded-md bg-shodh-surface border border-shodh-border text-small text-shodh-text px-1', FOCUS_RING)}
          >
            {workspaces.map(w => <option key={w.id} value={w.id}>{w.name}</option>)}
          </select>
          <input
            autoFocus
            value={name}
            onChange={e => setName(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Enter') { e.preventDefault(); void make(); }
              if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setCreating(false); }
            }}
            aria-label={tr('tasks.projectsList.projectName')}
            placeholder={tr('tasks.projectsList.projectName')}
            className="flex-1 min-w-0 h-8 px-2 rounded-md bg-shodh-surface border border-shodh-border-strong text-small text-shodh-text placeholder:text-shodh-text-faint focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          />
        </div>
      )}
      <div className="flex-1 min-h-0 overflow-y-auto">
        {byWorkspace.length === 0 ? (
          <p className="p-6 text-small text-shodh-text-muted text-center">{tr('tasks.projectsList.noProjects')}</p>
        ) : (
          <table className="w-full table-fixed text-small">
            <colgroup>
              <col />
              <col className="w-24" />
              {wide && <col className="w-20" />}
              <col className="w-20" />
              <col className="w-32" />
              {wide && <col className="w-36" />}
            </colgroup>
            <thead className="sr-only">
              <tr>
                <th scope="col">{tr('tasks.projectsList.name')}</th>
                <th scope="col">{tr('tasks.labels.status')}</th>
                {wide && <th scope="col">{tr('tasks.projectsList.lead')}</th>}
                <th scope="col">{tr('tasks.projectsList.target')}</th>
                <th scope="col">{tr('tasks.projectsList.progress')}</th>
                {wide && <th scope="col">{tr('tasks.projectsList.risk')}</th>}
              </tr>
            </thead>
            {byWorkspace.map(({ workspace, projects: own }) => (
              <tbody key={workspace.id}>
                <tr>
                  <th colSpan={wide ? 6 : 4} scope="rowgroup" className="px-4 pt-3 pb-1 text-start text-caption font-semibold uppercase tracking-wide text-shodh-text-faint">
                    <span className="block truncate" title={workspace.name}>{workspace.name}</span>
                  </th>
                </tr>
                {own.map(project => {
                  const progress = projectProgress(project.counts);
                  const risk = projectRisk(project, tasks, index, now);
                  const riskText = risk ? projectRiskLabel(risk) : '';
                  const lead = leadText(project.lead);
                  return (
                    <tr key={project.id} data-agent-item={agentItemKey('project', project.id)} className="border-b border-shodh-border hover:bg-shodh-raised">
                      <td className="ps-4 pe-2 h-10">
                        <span className="flex items-center gap-1.5 min-w-0">
                        {!wide && risk && <TriangleAlert className="w-3 h-3 shrink-0 text-shodh-warning" aria-label={riskText} />}
                        <button
                          type="button"
                          onClick={() => onOpenProject(project.id)}
                          className={cn('max-w-full text-start font-medium text-shodh-text hover:underline rounded-sm block truncate', project.archivedAt && 'text-shodh-text-faint', FOCUS_RING)}
                          title={project.name}
                        >
                          {project.name}
                        </button>
                        </span>
                      </td>
                      <td className="px-2 w-24"><span className="block truncate text-shodh-text-muted" title={projectStatusLabel(project.status)}>{projectStatusLabel(project.status)}</span></td>
                      {wide && <td className="px-2 w-20"><span className="block truncate text-shodh-text-muted" title={lead}>{lead}</span></td>}
                      <td className="px-2 w-20"><span className="block truncate text-shodh-text-muted" title={targetText(project.targetDate)}>{targetText(project.targetDate)}</span></td>
                      <td className="px-2 w-32"><ProgressBar done={progress.done} total={progress.total} /></td>
                      {wide && <td className="pe-4 ps-2 w-36">
                        {risk && (
                          <span className="flex items-center gap-1 min-w-0 text-caption text-shodh-warning">
                            <TriangleAlert className="w-3 h-3 shrink-0" aria-hidden="true" />
                            <span className="truncate" title={riskText}>{riskText}</span>
                          </span>
                        )}
                      </td>}
                    </tr>
                  );
                })}
              </tbody>
            ))}
          </table>
        )}
      </div>
    </div>
  );
}
