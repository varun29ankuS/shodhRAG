/**
 * An issue's page, beside the list (decision 3): its title and description edited in
 * place (Markdown, with a preview), its properties column (each set by the same popover the
 * keys open), sub-issues made inline, relations picked by key or title, the checklist, Ask
 * about it, where it came from, and its History.
 */
import React, { useEffect, useMemo, useRef, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import { ArrowLeft, Check, Copy, Link2, MessageSquare, Plus, Trash2, X } from 'lucide-react';
import { toast } from 'sonner';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { notify } from '../../lib/notify';
import { IS_MAC_PLATFORM, withShortcut } from '../../lib/shortcuts';
import { useChatSession } from '../ask/ChatSessionContext';
import { useTasksStore } from '../tasks/TasksStore';
import { TaskHistory } from '../tasks/TaskHistory';
import { useRepeat } from '../tasks/RepeatField';
import { ReminderRow, RepeatRow } from './TimingRows';
import { AskAboutTask } from '../tasks/TaskDetailSheet';
import { dueLabel } from '../tasks/dueDate';
import { linkTasks, unlinkTasks } from '../tasks/historyApi';
import type { TaskLinkView } from '../tasks/historyApi';
import type { TodoItem } from '../tasks/types';
import { assigneeKey, subIssueProgress } from './model';
import type { IssueIndex } from './model';
import { assigneeLabel, priorityLabel, statusLabel } from './labels';
import { PropertyPopover } from './PropertyPopover';
import type { PropertyOption } from './PropertyPopover';
import { StatusIcon, applyWithUndo, createFor, optionsFor, patchFor, propertyTitle, selectedFor } from './properties';
import type { PropertyContext, PropertyField } from './properties';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';
const SECTION_TITLE = 'text-caption font-semibold uppercase tracking-wide text-shodh-text-muted';

type RelationKind = 'blocks' | 'blockedBy' | 'relates' | 'duplicateOf';

interface IssuePageProps {
  issue: TodoItem;
  index: IssueIndex;
  links: readonly TaskLinkView[];
  ctx: PropertyContext;
  workspaceName: string | null;
  /** A property popover a key asked for (`S`, `P`, …); `seq` grows with each ask. */
  fieldRequest: { field: PropertyField; seq: number } | null;
  onBack: () => void;
  onOpen: (id: string) => void;
}

export const ISSUE_PAGE = 'issue-page';

function useNarrowRef<T extends HTMLElement>(width: number): [React.RefObject<T | null>, boolean] {
  const ref = useRef<T>(null);
  const [narrow, setNarrow] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const observer = new ResizeObserver(entries => setNarrow((entries[0]?.contentRect.width ?? width) < width));
    observer.observe(el);
    return () => observer.disconnect();
  }, [width]);
  return [ref, narrow];
}

function PropertyRow({ field, issue, ctx, open, onOpen, onClose }: {
  field: PropertyField;
  issue: TodoItem;
  ctx: PropertyContext;
  open: boolean;
  onOpen: () => void;
  onClose: () => void;
}) {
  const { updateTask } = useTasksStore();
  const value = (() => {
    switch (field) {
      case 'status': return statusLabel(issue.status);
      case 'priority': return priorityLabel(issue.priority);
      case 'assignee': return assigneeLabel(assigneeKey(issue));
      case 'labels': return issue.tags.join(', ') || tr('tasks.issuePage.none');
      case 'project': return issue.project || tr('tasks.properties.noProject');
      case 'due': return issue.dueDate ? dueLabel(issue.dueDate) : tr('tasks.labels.noDueDate');
    }
  })();
  const pick = (choice: string) => {
    const patch = patchFor(field, choice, issue);
    if (patch) void applyWithUndo([{ task: issue, patch }], updateTask);
  };
  const disabled = field === 'project' && !issue.workspaceId;
  return (
    <div className="relative flex items-center gap-2 min-w-0">
      <span className="w-20 shrink-0 text-caption text-shodh-text-muted truncate" title={propertyTitle(field)}>{propertyTitle(field)}</span>
      <button
        type="button"
        disabled={disabled}
        onClick={onOpen}
        aria-expanded={open}
        title={disabled ? tr('tasks.issuePage.needsWorkspace') : value}
        className={cn('flex-1 min-w-0 h-7 px-1.5 rounded-md inline-flex items-center gap-1.5 text-small text-shodh-text hover:bg-shodh-raised disabled:opacity-60 disabled:hover:bg-transparent', FOCUS_RING)}
      >
        {field === 'status' && <StatusIcon status={issue.status} />}
        <span className="truncate" title={value}>{value}</span>
      </button>
      {open && (
        <PropertyPopover
          className="absolute top-8 end-0"
          title={propertyTitle(field)}
          options={optionsFor(field, [issue], ctx)}
          selected={selectedFor(field, [issue])}
          multiple={field === 'labels'}
          create={createFor(field)}
          onPick={pick}
          onClose={onClose}
        />
      )}
    </div>
  );
}

function Description({ issue }: { issue: TodoItem }) {
  const { updateTask } = useTasksStore();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(issue.description);
  useEffect(() => { if (!editing) setDraft(issue.description); }, [issue.description, editing]);
  const save = () => {
    setEditing(false);
    if (draft !== issue.description) void updateTask(issue.id, { description: draft });
  };
  if (editing) {
    return (
      <textarea
        autoFocus
        value={draft}
        onChange={e => setDraft(e.target.value)}
        onBlur={save}
        onKeyDown={e => { if (e.key === 'Escape') { e.stopPropagation(); setDraft(issue.description); setEditing(false); } }}
        aria-label={tr('tasks.issuePage.description')}
        placeholder={tr('tasks.issuePage.addDescription')}
        className="w-full min-h-32 p-2 rounded-lg bg-shodh-raised border border-shodh-border text-small text-shodh-text font-mono focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      />
    );
  }
  return (
    <button
      type="button"
      onClick={() => setEditing(true)}
      aria-label={tr('tasks.issuePage.editDescription')}
      className={cn('w-full text-start rounded-lg p-2 -m-2 hover:bg-shodh-raised', FOCUS_RING)}
    >
      {issue.description.trim() ? (
        <div className="prose-shodh text-small text-shodh-text break-words [&_p]:my-1 [&_ul]:list-disc [&_ul]:ps-5 [&_ol]:list-decimal [&_ol]:ps-5">
          <ReactMarkdown>{issue.description}</ReactMarkdown>
        </div>
      ) : (
        <span className="text-small text-shodh-text-faint">{tr('tasks.issuePage.addDescription')}</span>
      )}
    </button>
  );
}

function SubIssues({ issue, index, onOpen }: { issue: TodoItem; index: IssueIndex; onOpen: (id: string) => void }) {
  const { createTask, updateTask } = useTasksStore();
  const [title, setTitle] = useState('');
  const kids = index.children.get(issue.id) ?? [];
  const progress = subIssueProgress(issue, index);
  const add = async () => {
    const text = title.trim();
    if (!text) return;
    setTitle('');
    const made = await createTask({ title: text, workspaceId: issue.workspaceId ?? null, project: issue.project ?? null });
    if (made) await updateTask(made.id, { parentId: issue.id });
  };
  return (
    <section aria-label={tr('tasks.issuePage.subIssues')} className="flex flex-col gap-1.5">
      <div className="flex items-center gap-2">
        <h3 className={SECTION_TITLE}>{tr('tasks.issuePage.subIssues')}</h3>
        {progress.total > 0 && (
          <>
            <span className="text-caption tabular-nums text-shodh-text-muted">{progress.done}/{progress.total}</span>
            <span className="w-16 h-1 rounded-full bg-shodh-raised overflow-hidden" aria-hidden="true">
              <span className="block h-full bg-shodh-success" style={{ width: `${(progress.done / progress.total) * 100}%` }} />
            </span>
          </>
        )}
      </div>
      <ul className="flex flex-col">
        {kids.map(kid => (
          <li key={kid.id}>
            <button type="button" onClick={() => onOpen(kid.id)} className={cn('w-full h-8 px-1.5 rounded-md flex items-center gap-2 text-start hover:bg-shodh-raised min-w-0', FOCUS_RING)}>
              <StatusIcon status={kid.status} />
              <span className="shrink-0 text-caption font-mono text-shodh-text-faint">{kid.key}</span>
              <span className="min-w-0 truncate text-small text-shodh-text" title={kid.title}>{kid.title}</span>
            </button>
          </li>
        ))}
      </ul>
      <input
        value={title}
        onChange={e => setTitle(e.target.value)}
        onKeyDown={e => { if (e.key === 'Enter') { e.preventDefault(); void add(); } }}
        aria-label={tr('tasks.issuePage.addSubIssue')}
        placeholder={tr('tasks.issuePage.addSubIssue')}
        className="h-8 px-2 rounded-md bg-transparent border border-dashed border-shodh-border text-small text-shodh-text placeholder:text-shodh-text-faint focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      />
    </section>
  );
}

function relationLabel(kind: RelationKind): string {
  switch (kind) {
    case 'blocks': return tr('tasks.issuePage.blocks');
    case 'blockedBy': return tr('tasks.issuePage.blockedBy');
    case 'relates': return tr('tasks.issuePage.relatesTo');
    case 'duplicateOf': return tr('tasks.issuePage.duplicateOf');
  }
}

const RELATION_KINDS: readonly RelationKind[] = ['blocks', 'blockedBy', 'relates', 'duplicateOf'];

function Relations({ issue, index, links, onOpen }: { issue: TodoItem; index: IssueIndex; links: readonly TaskLinkView[]; onOpen: (id: string) => void }) {
  const [picking, setPicking] = useState<RelationKind | 'kind' | null>(null);
  const mine = links.filter(l => l.from === issue.id || l.to === issue.id);
  const rows: { kind: RelationKind; link: TaskLinkView; other: { id: string; key: string; title: string } }[] = mine.map(link => {
    const outgoing = link.from === issue.id;
    const other = outgoing ? { id: link.to, key: link.toKey, title: link.toTitle } : { id: link.from, key: link.fromKey, title: link.fromTitle };
    const kind: RelationKind = link.kind === 'blocks' ? (outgoing ? 'blocks' : 'blockedBy') : link.kind === 'duplicate_of' && outgoing ? 'duplicateOf' : 'relates';
    return { kind, link, other };
  });
  const candidates: PropertyOption[] = useMemo(() => [...index.byId.values()]
    .filter(t => t.id !== issue.id)
    .map(t => ({ value: t.id, label: `${t.key ?? ''} ${t.title}`.trim() })), [index, issue.id]);
  const add = async (kind: RelationKind, otherId: string) => {
    try {
      if (kind === 'blockedBy') await linkTasks(otherId, 'blocks', issue.id);
      else await linkTasks(issue.id, kind === 'duplicateOf' ? 'duplicate_of' : kind, otherId);
    } catch (err) {
      notify.error(tr('tasks.issuePage.couldNotLink'), { description: err instanceof Error ? err.message : String(err) });
    }
  };
  const remove = async (link: TaskLinkView) => {
    try {
      await unlinkTasks(link.from, link.kind, link.to);
    } catch (err) {
      notify.error(tr('tasks.issuePage.couldNotUnlink'), { description: err instanceof Error ? err.message : String(err) });
    }
  };
  return (
    <section aria-label={tr('tasks.issuePage.relations')} className="relative flex flex-col gap-1.5">
      <div className="flex items-center gap-2">
        <h3 className={SECTION_TITLE}>{tr('tasks.issuePage.relations')}</h3>
        <button
          type="button"
          onClick={() => setPicking(p => (p ? null : 'kind'))}
          aria-expanded={picking !== null}
          className={cn('h-6 px-1.5 rounded-md inline-flex items-center gap-1 text-caption text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised', FOCUS_RING)}
        >
          <Plus className="w-3 h-3" aria-hidden="true" />
          {tr('tasks.issuePage.addRelation')}
        </button>
      </div>
      {RELATION_KINDS.map(kind => {
        const of = rows.filter(r => r.kind === kind);
        if (of.length === 0) return null;
        return (
          <div key={kind} className="flex flex-col">
            <span className="text-caption text-shodh-text-muted">{relationLabel(kind)}</span>
            <ul>
              {of.map(({ link, other }) => (
                <li key={`${link.from}-${link.kind}-${link.to}`} className="flex items-center gap-1 min-w-0">
                  <button type="button" onClick={() => onOpen(other.id)} className={cn('flex-1 min-w-0 h-8 px-1.5 rounded-md flex items-center gap-2 text-start hover:bg-shodh-raised', FOCUS_RING)}>
                    <Link2 className="w-3.5 h-3.5 shrink-0 text-shodh-text-faint" aria-hidden="true" />
                    <span className="shrink-0 text-caption font-mono text-shodh-text-faint">{other.key}</span>
                    <span className="min-w-0 truncate text-small text-shodh-text" title={other.title}>{other.title}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => void remove(link)}
                    aria-label={tr('tasks.issuePage.removeRelation', { key: other.key })}
                    title={tr('tasks.issuePage.removeRelation', { key: other.key })}
                    className={cn('shrink-0 w-7 h-7 inline-flex items-center justify-center rounded-md text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised', FOCUS_RING)}
                  >
                    <X className="w-3.5 h-3.5" aria-hidden="true" />
                  </button>
                </li>
              ))}
            </ul>
          </div>
        );
      })}
      {picking === 'kind' && (
        <PropertyPopover
          className="absolute top-7 start-0"
          title={tr('tasks.issuePage.addRelation')}
          options={RELATION_KINDS.map(k => ({ value: k, label: relationLabel(k) }))}
          selected={[]}
          onPick={value => setPicking(value as RelationKind)}
          onClose={() => setPicking(p => (p === 'kind' ? null : p))}
        />
      )}
      {picking !== null && picking !== 'kind' && (
        <PropertyPopover
          className="absolute top-7 start-0"
          title={relationLabel(picking)}
          options={candidates}
          selected={[]}
          onPick={value => void add(picking, value)}
          onClose={() => setPicking(null)}
        />
      )}
    </section>
  );
}

function Checklist({ issue }: { issue: TodoItem }) {
  const { addSubtask, toggleSubtask, deleteSubtask } = useTasksStore();
  const [title, setTitle] = useState('');
  return (
    <section aria-label={tr('tasks.issuePage.checklist')} className="flex flex-col gap-1.5">
      <h3 className={SECTION_TITLE}>{tr('tasks.issuePage.checklist')}</h3>
      <ul className="flex flex-col">
        {issue.subtasks.map(item => (
          <li key={item.id} className="flex items-center gap-2 min-w-0 h-8">
            <button
              type="button"
              role="checkbox"
              aria-checked={item.completed}
              aria-label={item.title}
              onClick={() => void toggleSubtask(issue.id, item.id)}
              className={cn('target-24 shrink-0 w-4 h-4 rounded border inline-flex items-center justify-center', item.completed ? 'bg-shodh-accent border-shodh-accent text-white' : 'border-shodh-border-strong', FOCUS_RING)}
            >
              {item.completed && <Check className="w-3 h-3" aria-hidden="true" />}
            </button>
            <span className={cn('flex-1 min-w-0 truncate text-small', item.completed ? 'line-through text-shodh-text-faint' : 'text-shodh-text')} title={item.title}>{item.title}</span>
            <button
              type="button"
              onClick={() => void deleteSubtask(issue.id, item.id)}
              aria-label={tr('tasks.issuePage.removeItem', { name: item.title })}
              title={tr('tasks.issuePage.removeItem', { name: item.title })}
              className={cn('shrink-0 w-7 h-7 inline-flex items-center justify-center rounded-md text-shodh-text-faint hover:text-shodh-text hover:bg-shodh-raised', FOCUS_RING)}
            >
              <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          </li>
        ))}
      </ul>
      <input
        value={title}
        onChange={e => setTitle(e.target.value)}
        onKeyDown={e => {
          if (e.key === 'Enter' && title.trim()) {
            e.preventDefault();
            void addSubtask(issue.id, title.trim());
            setTitle('');
          }
        }}
        aria-label={tr('tasks.issuePage.addItem')}
        placeholder={tr('tasks.issuePage.addItem')}
        className="h-8 px-2 rounded-md bg-transparent border border-dashed border-shodh-border text-small text-shodh-text placeholder:text-shodh-text-faint focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      />
    </section>
  );
}

function Provenance({ issue }: { issue: TodoItem }) {
  const { switchConversation } = useChatSession();
  const suggested = issue.source === 'suggestion';
  const fromChat = (issue.source === 'agent' || suggested) && !!issue.sourceRef;
  const origin = suggested ? tr('tasks.issuePage.suggestedInChat') : issue.source === 'agent' ? tr('tasks.issuePage.madeByShodh') : issue.source === 'document' ? tr('tasks.issuePage.fromADocument') : tr('tasks.issuePage.madeByYou');
  const passages = suggested ? issue.provenance?.passages ?? [] : [];
  return (
    <div className="flex items-center gap-2 flex-wrap text-caption text-shodh-text-muted min-w-0" data-testid="issue-provenance">
      <span className="truncate" title={origin}>{origin}</span>
      {passages.map((passage, i) => {
        const file = passage.file ?? passage.path ?? '';
        const where = passage.page ? tr('tasks.issuePage.filePage', { file, page: passage.page }) : file;
        return (
          <span
            key={`${passage.n ?? i}`}
            title={tr('tasks.issuePage.citedPassage', { n: passage.n ?? i + 1, source: where })}
            className="inline-flex items-center gap-1 h-5 px-1.5 rounded bg-shodh-raised text-shodh-text-secondary max-w-56 min-w-0"
          >
            <span className="font-mono shrink-0">{`[${passage.n ?? i + 1}]`}</span>
            <span className="truncate">{where}</span>
          </span>
        );
      })}
      {fromChat && (
        <button
          type="button"
          onClick={() => {
            if (issue.sourceRef) switchConversation(issue.sourceRef.replace(/^conversation:/, ''));
            window.dispatchEvent(new CustomEvent('switchTab', { detail: 'ask' }));
          }}
          className={cn('shrink-0 h-6 px-1.5 rounded-md inline-flex items-center gap-1 text-shodh-accent hover:bg-shodh-raised', FOCUS_RING)}
        >
          <MessageSquare className="w-3 h-3" aria-hidden="true" />
          {tr('tasks.issuePage.openChat')}
        </button>
      )}
    </div>
  );
}

export function IssuePage({ issue, index, links, ctx, workspaceName, fieldRequest, onBack, onOpen }: IssuePageProps) {
  const { updateTask, deleteTask } = useTasksStore();
  const repeat = useRepeat(issue.id);
  const [openField, setOpenField] = useState<PropertyField | 'reminder' | 'repeat' | null>(null);
  const [editingTitle, setEditingTitle] = useState(false);
  const [rootRef, tight] = useNarrowRef<HTMLDivElement>(640);
  const stacked = tight;

  useEffect(() => { if (fieldRequest) setOpenField(fieldRequest.field); }, [fieldRequest]);
  useEffect(() => { setOpenField(null); setEditingTitle(false); }, [issue.id]);

  const copyKey = () => {
    if (!issue.key) return;
    void navigator.clipboard.writeText(issue.key).then(
      () => toast(tr('tasks.issuePage.copied', { key: issue.key ?? '' })),
      () => notify.error(tr('tasks.issuePage.couldNotCopy')),
    );
  };

  const fields: PropertyField[] = ['status', 'priority', 'assignee', 'labels', 'project', 'due'];
  const properties = (
    <div className={cn('flex flex-col gap-1', stacked ? 'w-full' : 'w-60 shrink-0')}>
      {fields.map(field => (
        <PropertyRow
          key={field}
          field={field}
          issue={issue}
          ctx={ctx}
          open={openField === field}
          onOpen={() => setOpenField(f => (f === field ? null : field))}
          onClose={() => setOpenField(f => (f === field ? null : f))}
        />
      ))}
      <ReminderRow
        task={issue}
        open={openField === 'reminder'}
        onOpen={() => setOpenField(f => (f === 'reminder' ? null : 'reminder'))}
        onClose={() => setOpenField(f => (f === 'reminder' ? null : f))}
        onChange={reminder => void updateTask(issue.id, { reminder })}
      />
      <RepeatRow
        task={issue}
        repeat={repeat}
        open={openField === 'repeat'}
        onOpen={() => setOpenField(f => (f === 'repeat' ? null : 'repeat'))}
        onClose={() => setOpenField(f => (f === 'repeat' ? null : f))}
      />
      <div className="flex items-center gap-2 min-w-0">
        <span className="w-20 shrink-0 text-caption text-shodh-text-muted truncate" title={tr('tasks.issuePage.workspace')}>{tr('tasks.issuePage.workspace')}</span>
        <span className="min-w-0 truncate text-small text-shodh-text px-1.5" title={workspaceName ?? tr('tasks.issuePage.none')}>{workspaceName ?? tr('tasks.issuePage.none')}</span>
      </div>
    </div>
  );

  return (
    <div ref={rootRef} data-testid={ISSUE_PAGE} className="h-full flex flex-col min-w-0">
      <div className="h-11 px-4 flex items-center gap-2 border-b border-shodh-border shrink-0 min-w-0">
        <button
          type="button"
          onClick={onBack}
          title={withShortcut(tr('tasks.keys.backToList'), 'issueBack', IS_MAC_PLATFORM)}
          aria-label={tr('tasks.keys.backToList')}
          className={cn('shrink-0 w-7 h-7 inline-flex items-center justify-center rounded-md text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised', FOCUS_RING)}
        >
          <ArrowLeft className="w-4 h-4 rtl:rotate-180" aria-hidden="true" />
        </button>
        <button
          type="button"
          onClick={copyKey}
          title={tr('tasks.issuePage.copyId')}
          className={cn('shrink-0 h-7 px-1.5 rounded-md inline-flex items-center gap-1 text-caption font-mono text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised', FOCUS_RING)}
        >
          {issue.key}
          <Copy className="w-3 h-3" aria-hidden="true" />
        </button>
        <span className="flex-1" />
        <button
          type="button"
          onClick={() => deleteTask(issue.id)}
          className={cn('shrink-0 h-7 px-2 rounded-md inline-flex items-center gap-1 text-small text-shodh-text-muted hover:text-shodh-error hover:bg-shodh-raised', FOCUS_RING)}
        >
          <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
          {tr('tasks.projectPage.delete')}
        </button>
      </div>
      <div className="flex-1 min-h-0 overflow-y-auto">
        <div className={cn('px-5 py-4 flex gap-6', stacked ? 'flex-col' : 'flex-row items-start')}>
          <div className="flex-1 min-w-0 flex flex-col gap-5">
            {editingTitle ? (
              <input
                autoFocus
                defaultValue={issue.title}
                aria-label={tr('tasks.keys.editTitle')}
                onBlur={e => { setEditingTitle(false); const t = e.currentTarget.value.trim(); if (t && t !== issue.title) void updateTask(issue.id, { title: t }); }}
                onKeyDown={e => {
                  if (e.key === 'Enter') e.currentTarget.blur();
                  if (e.key === 'Escape') { e.stopPropagation(); setEditingTitle(false); }
                }}
                className="w-full text-title font-semibold bg-shodh-raised rounded-md px-1.5 text-shodh-text focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              />
            ) : (
              <h2 className="text-title font-semibold text-shodh-text break-words">
                <button
                  type="button"
                  onClick={() => setEditingTitle(true)}
                  title={withShortcut(tr('tasks.keys.editTitle'), 'issueEditTitle', IS_MAC_PLATFORM)}
                  className={cn('text-start rounded-md -mx-1.5 px-1.5 hover:bg-shodh-raised break-words', FOCUS_RING)}
                >
                  {issue.title}
                </button>
              </h2>
            )}
            {stacked && properties}
            <Description issue={issue} />
            <SubIssues issue={issue} index={index} onOpen={onOpen} />
            <Relations issue={issue} index={index} links={links} onOpen={onOpen} />
            <Checklist issue={issue} />
            <AskAboutTask task={issue} />
            <div className="flex flex-col gap-1.5">
              <Provenance issue={issue} />
              <TaskHistory task={issue} />
            </div>
          </div>
          {!stacked && properties}
        </div>
      </div>
    </div>
  );
}
