/**
 * The user's own edits of tasks and events on the phone: sent now while the computer is
 * connected, or kept in the outbox until it wakes (lib/queue.tsx). Each says how it went,
 * so the screen that made it shows it saving, waiting, or the error.
 */
import { useCallback } from 'react';
import { useAgenda } from './agenda';
import { useLink, useNote } from './context';
import { errorText } from './link';
import { canQueue, useQueue } from './queue';

/** How an edit went: saved (with the computer's reply), kept for later, or failed (already said). */
export type EditOutcome = { kind: 'saved'; value: unknown } | { kind: 'queued' } | { kind: 'failed' };

/** What a new task or event says it came from: the outbox item that made it, so a resend is recognised. */
const MAKES = new Set(['create_task', 'create_event']);

export function useTaskEdit() {
  const { connected, status, desktop } = useLink();
  const agenda = useAgenda();
  const queue = useQueue();
  const { show } = useNote();
  const queueable = canQueue(status);
  const reload = agenda.reload;

  const edit = useCallback(
    async (command: string, args: Record<string, unknown>, label: string): Promise<EditOutcome> => {
      const id = crypto.randomUUID();
      const withRef = MAKES.has(command) ? { ...args, sourceRef: `phone:${id}` } : args;
      try {
        if (connected) {
          const value = await desktop.invoke(command, withRef);
          reload();
          return { kind: 'saved', value };
        }
        if (queueable) {
          await queue.add({ kind: 'edit', command, args: withRef, label }, id);
          show('Saved on your phone. It is sent when your computer wakes.');
          return { kind: 'queued' };
        }
        show('Not connected', 'problem');
      } catch (e) {
        show(errorText(e), 'problem');
      }
      return { kind: 'failed' };
    },
    [connected, desktop, queueable, queue, reload, show],
  );

  return { edit, canEdit: connected || queueable };
}
