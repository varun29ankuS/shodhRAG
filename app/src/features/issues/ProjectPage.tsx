/**
 * A project's page: its name, status, lead, target date and description, each edited in
 * place; its progress (counted from its issues) and what puts it at risk; its issues in
 * List or Board; and its History (its own changes and its issues', newest first). Archive
 * hides it and keeps its issues grouped; Delete keeps its issues, which move to No project.
 */
import React, { useEffect, useState } from 'react';
import { Archive, ArchiveRestore, CalendarDays, Trash2, TriangleAlert } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { notify } from '../../lib/notify';
import { deleteProject, projectHistory, updateProject } from '../tasks/historyApi';
import type { ProjectChange, ProjectPatch } from '../tasks/historyApi';
import { historyRows } from '../tasks/history';
import type { TodoItem } from '../tasks/types';
import { PROJECT_STATUSES, projectProgress, projectRisk } from './model';
import type { IssueIndex, ProjectSummary } from './model';
import { projectRiskLabel, projectStatusLabel } from './labels';
import { PropertyPopover } from './PropertyPopover';
import { createFor, optionsFor } from './properties';
import type { PropertyContext } from './properties';
import { ProgressBar, leadText, targetText } from './ProjectsList';
import { dueInDays, storedDayKey } from '../tasks/dueDate';

/** The target date a choice of the date popover gives (`YYYY-MM-DD`), or null for none. */
function targetFor(choice: string): string | null {
  if (choice === '') return null;
  if (choice.startsWith('date:')) return choice.slice(5);
  return storedDayKey(dueInDays(null, choice === 'today' ? 0 : choice === 'tomorrow' ? 1 : 7));
}

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';
const FIELD_BUTTON = cn('h-7 px-2 rounded-md inline-flex items-center gap-1.5 text-small text-shodh-text hover:bg-shodh-raised min-w-0', FOCUS_RING);

interface ProjectPageProps {
  project: ProjectSummary;
  tasks: readonly TodoItem[];
  index: IssueIndex;
  now: Date;
  ctx: PropertyContext;
  workspaceName: string;
  /** Its issues, as the list or the board shows them. */
  issues: React.ReactNode;
  onDeleted: () => void;
}

export const PROJECT_PAGE = 'project-page';

function ProjectHistory({ project }: { project: ProjectSummary }) {
  const [changes, setChanges] = useState<ProjectChange[] | null>(null);
  useEffect(() => {
    let current = true;
    projectHistory(project.id)
      .then(found => { if (current) setChanges(found); })
      .catch(err => {
        console.error('Project history could not be read:', err);
        if (current) setChanges([]);
      });
    return () => { current = false; };
  }, [project.id, project.updatedAt, project.counts]);
  if (!changes) return null;
  if (changes.length === 0) return <p className="px-4 py-3 text-small text-shodh-text-muted">{tr('tasks.projectPage.noChanges')}</p>;
  // `historyRows` takes the oldest first.
  const rows = historyRows([...changes].reverse(), new Date());
  return (
    <ul className="px-4 py-3 flex flex-col gap-1.5">
      {rows.map((row, i) => {
        const change = changes[i];
        return (
          <li key={row.key} className="text-small text-shodh-text-secondary break-words">
            <span className="font-medium text-shodh-text">{row.who}</span>
            {change?.taskKey && <span className="font-mono text-caption text-shodh-text-faint">{` · ${change.taskKey}`}</span>}
            {` · ${row.what}`}
            <span className="text-shodh-text-faint">{` · ${row.when}`}</span>
          </li>
        );
      })}
    </ul>
  );
}

export function ProjectPage({ project, tasks, index, now, ctx, workspaceName, issues, onDeleted }: ProjectPageProps) {
  const [tab, setTab] = useState<'issues' | 'history'>('issues');
  const [picking, setPicking] = useState<'status' | 'lead' | 'target' | null>(null);
  const [editingName, setEditingName] = useState(false);
  const [description, setDescription] = useState(project.description);
  const [confirming, setConfirming] = useState(false);
  useEffect(() => { setDescription(project.description); }, [project.description]);
  useEffect(() => { setConfirming(false); setTab('issues'); }, [project.id]);

  const progress = projectProgress(project.counts);
  const risk = projectRisk(project, tasks, index, now);
  const save = async (patch: ProjectPatch) => {
    try {
      await updateProject(project.id, patch);
    } catch (err) {
      notify.error(tr('tasks.projectPage.couldNotSave'), { description: err instanceof Error ? err.message : String(err) });
    }
  };
  const remove = async () => {
    try {
      await deleteProject(project.id);
      onDeleted();
    } catch (err) {
      notify.error(tr('tasks.projectPage.couldNotDelete'), { description: err instanceof Error ? err.message : String(err) });
    }
  };
  const lead = leadText(project.lead) || tr('tasks.projectPage.noLead');
  const leadKey = project.lead ? (project.lead.kind === 'person' ? `person:${project.lead.ref ?? ''}` : project.lead.kind) : '';
  const riskText = risk ? projectRiskLabel(risk) : '';

  return (
    <div data-testid={PROJECT_PAGE} className="flex-1 min-w-0 h-full flex flex-col">
      <div className="px-4 pt-3 pb-2 flex flex-col gap-2 border-b border-shodh-border min-w-0">
        <div className="flex items-center gap-2 min-w-0">
          <span className="shrink-0 max-w-[10rem] truncate text-caption text-shodh-text-muted" title={workspaceName}>{workspaceName}</span>
          <span className="shrink-0 text-caption text-shodh-text-faint" aria-hidden="true">/</span>
          {editingName ? (
            <input
              autoFocus
              defaultValue={project.name}
              aria-label={tr('tasks.projectsList.projectName')}
              onBlur={e => { setEditingName(false); const name = e.currentTarget.value.trim(); if (name && name !== project.name) void save({ name }); }}
              onKeyDown={e => {
                if (e.key === 'Enter') e.currentTarget.blur();
                if (e.key === 'Escape') { e.stopPropagation(); setEditingName(false); }
              }}
              className="flex-1 min-w-0 h-8 px-1.5 rounded-md bg-shodh-raised text-subhead font-semibold text-shodh-text focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            />
          ) : (
            <h2 className="min-w-0 flex">
              <button type="button" onClick={() => setEditingName(true)} title={project.name} className={cn('min-w-0 truncate text-start text-subhead font-semibold text-shodh-text rounded-md px-1 hover:bg-shodh-raised', FOCUS_RING)}>
                {project.name}
              </button>
            </h2>
          )}
        </div>
        <div className="relative flex items-center gap-1 flex-wrap min-w-0">
          <button type="button" aria-expanded={picking === 'status'} onClick={() => setPicking(p => (p === 'status' ? null : 'status'))} className={FIELD_BUTTON} title={tr('tasks.labels.status')}>
            <span className="truncate">{projectStatusLabel(project.status)}</span>
          </button>
          <button type="button" aria-expanded={picking === 'lead'} onClick={() => setPicking(p => (p === 'lead' ? null : 'lead'))} className={FIELD_BUTTON} title={tr('tasks.projectsList.lead')}>
            <span className="truncate" title={lead}>{lead}</span>
          </button>
          <button type="button" aria-expanded={picking === 'target'} onClick={() => setPicking(p => (p === 'target' ? null : 'target'))} className={FIELD_BUTTON} title={tr('tasks.projectsList.target')}>
            <CalendarDays className="w-3.5 h-3.5 shrink-0 text-shodh-text-muted" aria-hidden="true" />
            <span className="truncate">{project.targetDate ? targetText(project.targetDate) : tr('tasks.projectPage.noTarget')}</span>
          </button>
          <ProgressBar done={progress.done} total={progress.total} />
          {risk && (
            <span className="min-w-0 inline-flex items-center gap-1 text-caption text-shodh-warning">
              <TriangleAlert className="w-3 h-3 shrink-0" aria-hidden="true" />
              <span className="truncate" title={riskText}>{riskText}</span>
            </span>
          )}
          <span className="flex-1" />
          <button
            type="button"
            onClick={() => void save({ archived: !project.archivedAt })}
            className={cn('h-7 px-2 rounded-md inline-flex items-center gap-1 text-small text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised', FOCUS_RING)}
          >
            {project.archivedAt ? <ArchiveRestore className="w-3.5 h-3.5" aria-hidden="true" /> : <Archive className="w-3.5 h-3.5" aria-hidden="true" />}
            {project.archivedAt ? tr('tasks.projectPage.restore') : tr('tasks.projectPage.archive')}
          </button>
          <button
            type="button"
            onClick={() => setConfirming(true)}
            className={cn('h-7 px-2 rounded-md inline-flex items-center gap-1 text-small text-shodh-text-muted hover:text-shodh-error hover:bg-shodh-raised', FOCUS_RING)}
          >
            <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
            {tr('tasks.projectPage.delete')}
          </button>
          {picking === 'status' && (
            <PropertyPopover
              className="absolute top-8 start-0"
              title={tr('tasks.labels.status')}
              options={PROJECT_STATUSES.map(s => ({ value: s, label: projectStatusLabel(s) }))}
              selected={[project.status]}
              onPick={status => void save({ status })}
              onClose={() => setPicking(null)}
            />
          )}
          {picking === 'target' && (
            <PropertyPopover
              className="absolute top-8 start-24"
              title={tr('tasks.projectsList.target')}
              options={optionsFor('due', [], ctx).map(o => (o.value === '' ? { ...o, label: tr('tasks.projectPage.noTarget') } : o))}
              selected={project.targetDate ? [] : ['']}
              create={createFor('due')}
              onPick={value => void save({ targetDate: targetFor(value) })}
              onClose={() => setPicking(null)}
            />
          )}
          {picking === 'lead' && (
            <PropertyPopover
              className="absolute top-8 start-24"
              title={tr('tasks.projectsList.lead')}
              options={[{ value: '', label: tr('tasks.projectPage.noLead') }, ...optionsFor('assignee', [], ctx)]}
              selected={[leadKey]}
              create={createFor('assignee')}
              onPick={value => {
                if (!value) void save({ lead: null });
                else if (value.startsWith('person:')) void save({ lead: { kind: 'person', ref: value.slice(7) } });
                else void save({ lead: { kind: value === 'shodh' ? 'shodh' : 'me' } });
              }}
              onClose={() => setPicking(null)}
            />
          )}
        </div>
        {confirming && (
          <div role="alert" className="flex items-center gap-2 flex-wrap rounded-lg border border-shodh-border bg-shodh-raised px-3 py-2">
            <span className="text-small text-shodh-text">{tr('tasks.projectPage.deleteConfirm', { count: progress.total })}</span>
            <span className="flex-1" />
            <button type="button" onClick={() => setConfirming(false)} className={cn('h-7 px-2 rounded-md text-small text-shodh-text-muted hover:text-shodh-text', FOCUS_RING)}>
              {tr('tasks.projectPage.cancel')}
            </button>
            <button type="button" onClick={() => void remove()} className={cn('h-7 px-2 rounded-md text-small text-white bg-shodh-error', FOCUS_RING)}>
              {tr('tasks.projectPage.delete')}
            </button>
          </div>
        )}
        <textarea
          value={description}
          onChange={e => setDescription(e.target.value)}
          onBlur={() => { if (description !== project.description) void save({ description }); }}
          rows={1}
          aria-label={tr('tasks.issuePage.description')}
          placeholder={tr('tasks.issuePage.addDescription')}
          className="w-full resize-none px-1.5 py-1 rounded-md bg-transparent text-small text-shodh-text placeholder:text-shodh-text-faint hover:bg-shodh-raised focus:bg-shodh-raised focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        />
        <div role="tablist" aria-label={project.name} className="flex items-center gap-1">
          {(['issues', 'history'] as const).map(t => (
            <button
              key={t}
              type="button"
              role="tab"
              aria-selected={tab === t}
              onClick={() => setTab(t)}
              className={cn('h-7 px-2 rounded-md text-small', tab === t ? 'bg-shodh-raised text-shodh-text font-medium' : 'text-shodh-text-muted hover:text-shodh-text', FOCUS_RING)}
            >
              {t === 'issues' ? tr('tasks.projectPage.issues') : tr('tasks.issuePage.history')}
            </button>
          ))}
        </div>
      </div>
      <div role="tabpanel" className="flex-1 min-h-0 flex">
        {tab === 'issues' ? issues : <div className="flex-1 min-w-0 overflow-y-auto"><ProjectHistory project={project} /></div>}
      </div>
    </div>
  );
}
