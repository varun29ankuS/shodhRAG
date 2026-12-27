/**
 * What an Inbox row shows under a notice's two lines: what a suggested automation would do
 * and when, to the letter, and behind "Why" what the notice rests on. The row, its answers
 * and its keys are the Inbox's own (`features/inbox/InboxButton.tsx`).
 */
import { useId, useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { notify } from '../../lib/notify';
import { appRecordKind } from '../ask/searchResults';
import { driveApi } from '../connectors/driveApi';
import { evidenceLink, evidenceWords, whenWords } from './model';
import type { Notice } from './model';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-shodh-surface';

/** A file in Google Drive has no copy here to show: its page is opened. */
function openInDrive(source: string) {
  void driveApi.open(source).catch(error => notify.error(tr('connectors.drive.openFailed'), { description: String(error) }));
}

export function NoticeDetails({ notice, tabbable, onOpen }: {
  notice: Notice;
  /** The row is the selected one: its controls take part in the tab order. */
  tabbable: boolean;
  onOpen: (link: { view: string; target: unknown }) => void;
}) {
  const [why, setWhy] = useState(false);
  const listId = useId();
  const { facts, evidence } = notice;
  const now = Date.now();
  const tabIndex = tabbable ? 0 : -1;
  if (facts.kind !== 'suggested_automation' && evidence.length === 0) return null;
  return (
    <div className="ps-4 flex flex-col gap-1.5 min-w-0" data-testid="notice-details">
      {facts.kind === 'suggested_automation' && (
        <>
          <p className="m-0 rounded-md border border-shodh-border bg-shodh-ground px-2.5 py-1.5 text-small text-shodh-text whitespace-pre-wrap break-words" data-testid="notice-instruction">
            {facts.instruction}
          </p>
          <p className="m-0 text-caption text-shodh-text-secondary" data-testid="notice-when">
            {whenWords(facts, now)}
            {notice.runsOn === 'laptop' && ` · ${tr('shell.notices.thisComputer')}`}
            {notice.runsOn === 'no_model' && <span className="text-shodh-warning">{` · ${tr('shell.notices.needsLocalModel')}`}</span>}
          </p>
        </>
      )}
      {evidence.length > 0 && (
        <>
          <button
            type="button"
            tabIndex={tabIndex}
            aria-expanded={why}
            aria-controls={why ? listId : undefined}
            onClick={() => setWhy(open => !open)}
            className={cn('target-24 self-start inline-flex items-center gap-1 rounded text-caption text-shodh-text-muted hover:text-shodh-text', FOCUS_RING)}
          >
            <ChevronRight className={cn('w-3.5 h-3.5 transition-transform duration-micro motion-reduce:transition-none', why && 'rotate-90')} aria-hidden="true" />
            {tr('shell.notices.why')}
          </button>
          {why && (
            <ul id={listId} className="m-0 p-0 list-none flex flex-col gap-1">
              {evidence.map(item => {
                const words = evidenceWords(item, now);
                const link = evidenceLink(item);
                return (
                  <li key={`${item.kind}:${item.id}`} className="min-w-0 text-caption text-shodh-text-secondary">
                    {link ? (
                      <button
                        type="button"
                        tabIndex={tabIndex}
                        onClick={() => (item.kind === 'file' && appRecordKind(item.id) === 'drive' ? openInDrive(item.id) : onOpen(link))}
                        className={cn('target-24 max-w-full rounded text-start break-words hover:text-shodh-text hover:underline', FOCUS_RING)}
                      >
                        {words}
                      </button>
                    ) : (
                      words
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}
    </div>
  );
}
