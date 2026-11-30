/**
 * An issue's page on the phone (plan PR 7, decision 5): its key and title, the quick
 * changes (status, priority, due date, the checklist) and, read only, its project, owner,
 * parent, sub-issues and links. Each change shows while it saves, or that it waits for
 * the computer; a refusal or failure is said in the note. Planning stays on the computer.
 */
import { useEffect, useState } from 'react';
import { motion } from 'framer-motion';
import { Circle, CircleCheck } from 'lucide-react';
import { BackBar } from '../components/Bars';
import { NotConnected } from '../components/Connection';
import { CALENDAR_CHANGED, useAgenda, type Task } from '../lib/agenda';
import { useLink, useNav } from '../lib/context';
import {
  checklistWords,
  linkRows,
  ownerWords,
  parentOf,
  PRIORITIES,
  priorityWords,
  STATUSES,
  statusWords,
  subIssues,
  type IssueLink,
} from '../lib/issues';
import { pushIn } from '../lib/motion';
import { useRemote } from '../lib/remote';
import { useTaskEdit } from '../lib/taskEdit';
import { dueWords } from './Tasks';

/** A change on its way: the value shown meanwhile, and whether it is saving or waits for the computer. */
interface Pending {
  value: unknown;
  state: 'saving' | 'queued';
}

const LINK_EVENTS = [CALENDAR_CHANGED];

function isTask(value: unknown, id: string): value is Task {
  return typeof value === 'object' && value !== null && (value as { id?: unknown }).id === id && typeof (value as { status?: unknown }).status === 'string';
}

/** The newer of the listed task and the computer's reply to the last change. */
function newer(listed: Task | undefined, reply: Task | null): Task | undefined {
  if (!reply) return listed;
  if (!listed) return reply;
  return (reply.updatedAt ?? '') > (listed.updatedAt ?? '') ? reply : listed;
}

function Hint({ pending }: { pending: Pending | undefined }) {
  if (!pending) return null;
  return (
    <span className="row-sub" role="status">
      {pending.state === 'saving' ? 'Saving…' : 'Sent when it wakes'}
    </span>
  );
}

export function Issue({ id, now = () => new Date() }: { id: string; now?: () => Date }) {
  const { connected } = useLink();
  const { dispatch } = useNav();
  const agenda = useAgenda();
  const { edit, canEdit } = useTaskEdit();
  const [reply, setReply] = useState<Task | null>(null);
  const [pending, setPending] = useState<Record<string, Pending>>({});
  const tasks = agenda.tasks ?? [];
  const task = newer(
    tasks.find(t => t.id === id),
    reply,
  );
  const links = useRemote(connected ? `links:${id}` : null, desktop => desktop.invoke<IssueLink[]>('task_links', { taskId: id }), LINK_EVENTS);

  // Another issue opened from this one starts with nothing pending.
  useEffect(() => {
    setReply(null);
    setPending({});
  }, [id]);

  /** One change: `field` names what shows it saving; `args` is what is sent. */
  const change = async (field: string, value: unknown, command: string, args: Record<string, unknown>, label: string) => {
    setPending(p => ({ ...p, [field]: { value, state: 'saving' } }));
    const outcome = await edit(command, args, label);
    if (outcome.kind === 'saved' && isTask(outcome.value, id)) setReply(outcome.value);
    setPending(p => {
      const next = { ...p };
      if (outcome.kind === 'queued') next[field] = { value, state: 'queued' };
      else delete next[field];
      return next;
    });
  };

  const name = task ? `“${task.title}”` : '';
  const shown = <T,>(field: string, actual: T): T => (pending[field] ? (pending[field].value as T) : actual);

  return (
    <motion.div className="view" variants={pushIn} initial="hidden" animate="shown" exit="gone">
      <BackBar label="Tasks" title={task?.key ?? null} />
      <div className="scroll">
        {!task && agenda.tasks === null && !connected && <NotConnected what="this issue" />}
        {!task && agenda.tasks === null && connected && (
          <div className="skeleton-lines" aria-busy="true" aria-label="Loading the issue">
            <div className="skeleton skeleton-line" style={{ width: '80%' }} />
            <div className="skeleton skeleton-line" style={{ width: '50%' }} />
          </div>
        )}
        {!task && agenda.tasks !== null && <p className="panel-text panel-quiet">This issue is no longer in Shodh.</p>}
        {task && (
          <>
            <h1 className="title pad">{task.title}</h1>

            <div className="rows issue-fields">
              <label className="row issue-field">
                <span className="row-text">
                  <span className="row-title">Status</span>
                  <Hint pending={pending.status} />
                </span>
                <select
                  value={shown('status', task.status)}
                  disabled={!canEdit || pending.status?.state === 'saving'}
                  onChange={e => {
                    const status = e.target.value;
                    void change('status', status, 'update_task', { id, status }, `Set ${name} to ${statusWords(status)}`);
                  }}
                >
                  {!(STATUSES as readonly string[]).includes(task.status) && <option value={task.status}>{statusWords(task.status)}</option>}
                  {STATUSES.map(s => (
                    <option key={s} value={s}>
                      {statusWords(s)}
                    </option>
                  ))}
                </select>
              </label>
              <label className="row issue-field">
                <span className="row-text">
                  <span className="row-title">Priority</span>
                  <Hint pending={pending.priority} />
                </span>
                <select
                  value={shown('priority', task.priority ?? 'none')}
                  disabled={!canEdit || pending.priority?.state === 'saving'}
                  onChange={e => {
                    const priority = e.target.value;
                    void change('priority', priority, 'update_task', { id, priority }, `Set ${name} to ${priorityWords(priority) ?? 'No priority'}`);
                  }}
                >
                  {task.priority && !(PRIORITIES as readonly string[]).includes(task.priority) && <option value={task.priority}>{task.priority}</option>}
                  {PRIORITIES.map(p => (
                    <option key={p} value={p}>
                      {priorityWords(p) ?? 'No priority'}
                    </option>
                  ))}
                </select>
              </label>
              <label className="row issue-field">
                <span className="row-text">
                  <span className="row-title">Due</span>
                  {pending.due ? <Hint pending={pending.due} /> : <span className="row-sub">{dueWords(task, now()) ?? 'No due date'}</span>}
                </span>
                <span className="date-field">
                  <input
                    type="date"
                    aria-label="Due date"
                    value={shown('due', task.dueDate?.slice(0, 10) ?? '')}
                    disabled={!canEdit || pending.due?.state === 'saving'}
                    onChange={e => {
                      const value = e.target.value;
                      void change('due', value, 'update_task', value ? { id, dueDate: value } : { id, clear: ['due_date'] }, `Move ${name}`);
                    }}
                  />
                </span>
              </label>
            </div>

            {(task.subtasks?.length ?? 0) > 0 && (
              <>
                <div className="label">
                  <span>Checklist</span>
                  <span className="label-note">{checklistWords(task)}</span>
                </div>
                <div className="rows rows-tasks">
                  {(task.subtasks ?? []).map(item => {
                    const field = `item:${item.id}`;
                    const ticked = shown(field, item.completed);
                    return (
                      <button
                        key={item.id}
                        type="button"
                        className={ticked ? 'row task check-done' : 'row task'}
                        role="checkbox"
                        aria-checked={ticked}
                        disabled={!canEdit || pending[field]?.state === 'saving'}
                        onClick={() =>
                          void change(
                            field,
                            !ticked,
                            'phone_subtask_set',
                            { taskId: id, subtaskId: item.id, completed: !ticked },
                            `${ticked ? 'Untick' : 'Tick'} “${item.title}”`,
                          )
                        }
                      >
                        <span className="row-icon">{ticked ? <CircleCheck aria-hidden="true" className="icon" /> : <Circle aria-hidden="true" className="icon" />}</span>
                        <span className="row-text">
                          <span className="row-title">{item.title}</span>
                          <Hint pending={pending[field]} />
                        </span>
                      </button>
                    );
                  })}
                </div>
              </>
            )}

            <div className="label">
              <span>Details</span>
              <span className="label-note">Change on computer</span>
            </div>
            <div className="rows">
              <div className="row issue-field">
                <span className="row-text">
                  <span className="row-title">Project</span>
                </span>
                <span className="row-value">{task.project ?? 'None'}</span>
              </div>
              <div className="row issue-field">
                <span className="row-text">
                  <span className="row-title">Owner</span>
                </span>
                <span className="row-value">{ownerWords(task.owner)}</span>
              </div>
              {task.parentId && <ParentRow task={task} tasks={tasks} onOpen={next => dispatch({ type: 'issue', id: next })} />}
            </div>

            {subIssues(tasks, id).length > 0 && (
              <>
                <div className="label">Sub-issues</div>
                <div className="rows">
                  {subIssues(tasks, id).map(sub => (
                    <button key={sub.id} type="button" className="row" onClick={() => dispatch({ type: 'issue', id: sub.id })}>
                      <span className="row-text">
                        <span className="row-title">{sub.title}</span>
                        <span className="row-sub">{[sub.key, statusWords(sub.status)].filter(Boolean).join(' · ')}</span>
                      </span>
                    </button>
                  ))}
                </div>
              </>
            )}

            <div className="label">Links</div>
            <LinkRows links={links.data} error={links.error} connected={connected} id={id} tasks={tasks} onOpen={next => dispatch({ type: 'issue', id: next })} />
          </>
        )}
      </div>
    </motion.div>
  );
}

function ParentRow({ task, tasks, onOpen }: { task: Task; tasks: readonly Task[]; onOpen: (id: string) => void }) {
  const parent = parentOf(tasks, task);
  if (!parent) {
    return (
      <div className="row issue-field">
        <span className="row-text">
          <span className="row-title">Parent</span>
        </span>
        <span className="row-value">Not on this phone</span>
      </div>
    );
  }
  return (
    <button type="button" className="row issue-field" onClick={() => onOpen(parent.id)}>
      <span className="row-text">
        <span className="row-title">Parent</span>
      </span>
      <span className="row-value">{[parent.key, parent.title].filter(Boolean).join(' · ')}</span>
    </button>
  );
}

function LinkRows({
  links,
  error,
  connected,
  id,
  tasks,
  onOpen,
}: {
  links: IssueLink[] | undefined;
  error: string | null;
  connected: boolean;
  id: string;
  tasks: readonly Task[];
  onOpen: (id: string) => void;
}) {
  if (!connected) return <p className="panel-text panel-quiet">Shown when connected.</p>;
  if (error !== null) return <p className="panel-text">{`Links could not be read: ${error}`}</p>;
  if (links === undefined) {
    return (
      <div className="skeleton-lines" aria-busy="true" aria-label="Loading the links">
        <div className="skeleton skeleton-line" style={{ width: '70%' }} />
      </div>
    );
  }
  const rows = linkRows(links, id);
  if (rows.length === 0) return <p className="panel-text panel-quiet">No links.</p>;
  return (
    <div className="rows">
      {rows.map(row => {
        const here = tasks.some(t => t.id === row.id);
        const text = (
          <span className="row-text">
            <span className="row-title">{row.title}</span>
            <span className="row-sub">{`${row.words} · ${row.key}`}</span>
          </span>
        );
        return here ? (
          <button key={`${row.words}:${row.id}`} type="button" className="row" onClick={() => onOpen(row.id)}>
            {text}
          </button>
        ) : (
          <div key={`${row.words}:${row.id}`} className="row">
            {text}
          </div>
        );
      })}
    </div>
  );
}
