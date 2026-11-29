/**
 * A workspace's issue key (`THE` of `THE-12`), in its settings: checked as the backend
 * checks it (`task_db.rs::check_key`), with the id its next issue will be given. Ids
 * given already stay.
 */
import React, { useEffect, useId, useState } from 'react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { notify } from '../../lib/notify';
import { issueKey, setIssueKey } from '../tasks/historyApi';
import { FOCUS_RING, INPUT, LABEL, OUTLINE_BUTTON, SECTION_TITLE } from '../workspaces/ui';

export const ISSUE_KEY_FIELD = 'workspace-issue-key';

/** Why `key` cannot be an issue key, or null when it can (2 to 5 letters or digits, a letter first). */
export function keyProblem(key: string): string | null {
  const k = key.trim().toUpperCase();
  if (!/^[A-Z][A-Z0-9]{1,4}$/.test(k)) return tr('tasks.issueKeyField.keyRule');
  if (k === 'TASK') return tr('tasks.issueKeyField.keyTaken');
  return null;
}

export function IssueKeyField({ workspaceId }: { workspaceId: string }) {
  const id = useId();
  const [stored, setStored] = useState<{ key: string; next: string } | null>(null);
  const [draft, setDraft] = useState('');
  const [saving, setSaving] = useState(false);
  const [unavailable, setUnavailable] = useState(false);

  useEffect(() => {
    let current = true;
    issueKey(workspaceId)
      .then(found => {
        if (!current) return;
        setStored(found);
        setDraft(found.key);
      })
      .catch(err => {
        console.error('The issue key could not be read:', err);
        if (current) setUnavailable(true);
      });
    return () => { current = false; };
  }, [workspaceId]);

  if (unavailable) return null;
  const typed = draft.trim().toUpperCase();
  const problem = typed && typed !== stored?.key ? keyProblem(typed) : null;
  const changed = stored !== null && typed !== stored.key;

  const save = async () => {
    if (!changed || problem) return;
    setSaving(true);
    try {
      await setIssueKey(workspaceId, typed);
      const found = await issueKey(workspaceId);
      setStored(found);
      setDraft(found.key);
    } catch (err) {
      notify.error(tr('tasks.issueKeyField.couldNotSave'), { description: err instanceof Error ? err.message : String(err) });
    } finally {
      setSaving(false);
    }
  };

  return (
    <section data-testid={ISSUE_KEY_FIELD} aria-labelledby={`${id}-title`} className="flex flex-col gap-2">
      <h3 id={`${id}-title`} className={SECTION_TITLE}>{tr('tasks.issueKeyField.issueKey')}</h3>
      <div className="flex items-center gap-2 flex-wrap">
        <label htmlFor={`${id}-key`} className={cn(LABEL, 'sr-only')}>{tr('tasks.issueKeyField.issueKey')}</label>
        <input
          id={`${id}-key`}
          value={draft}
          maxLength={5}
          onChange={e => setDraft(e.target.value.toUpperCase())}
          onKeyDown={e => { if (e.key === 'Enter') { e.preventDefault(); void save(); } }}
          aria-invalid={problem !== null}
          aria-describedby={`${id}-hint`}
          className={cn(INPUT, 'w-28 font-mono uppercase')}
        />
        <button type="button" onClick={() => void save()} disabled={!changed || problem !== null || saving} className={cn(OUTLINE_BUTTON, FOCUS_RING)}>
          {tr('tasks.issueKeyField.save')}
        </button>
        {stored && !changed && <span className="text-small text-shodh-text-muted font-mono">{tr('tasks.issueKeyField.next', { id: stored.next })}</span>}
      </div>
      <p id={`${id}-hint`} className={cn('text-caption', problem ? 'text-shodh-error' : 'text-shodh-text-muted')}>
        {problem ?? tr('tasks.issueKeyField.idsStay')}
      </p>
    </section>
  );
}
