/**
 * What the assistant is doing now, in one to three words, for the floating chat's button and
 * header. Read from the answer's own events: a tool it has no words for is "Working".
 * Pure (`app/tests/assistantState.test.ts`).
 */
import { tr } from '../../i18n/tr.ts';
import { currentStep, isLive, pendingApproval } from './reducer.ts';
import type { TranscriptState, TranscriptStep } from './reducer';
import { SEND_TOOL } from './mailOutcome.ts';
import { stepKind } from './workSummary.ts';

export interface AssistantState {
  /** `asks`: it waits for the user. `speaking`: its voice is heard. */
  kind: 'idle' | 'thinking' | 'asks' | 'speaking';
  words: string;
}

function stepWords(step: Pick<TranscriptStep, 'tool' | 'approval'>): string {
  const { tool } = step;
  if (tool === SEND_TOOL) return step.approval?.decision === 'approved' ? tr('ask.state.sendingEmail') : tr('ask.state.preparingEmail');
  // Before `stepKind`, which takes every search for one kind.
  if (/^(web_search|fetch_url)$/.test(tool)) return tr('ask.state.searchingWeb');
  if (tool === 'email_search') return tr('ask.state.searchingEmail');
  if (tool === 'email_draft') return tr('ask.state.writingEmail');
  if (tool === 'email_save_draft') return tr('ask.state.savingDraft');
  if (/^email_(read|status)$/.test(tool)) return tr('ask.state.readingEmail');
  if (/^(desktop|screen)_/.test(tool)) return tr('ask.state.usingComputer');
  if (/^(find|search)_papers$/.test(tool)) return tr('ask.state.findingPapers');
  if (/^search_(documents|library)$/.test(tool)) return tr('ask.state.searchingFiles');
  switch (stepKind(tool)) {
    case 'command': return tr('ask.state.runningCommand');
    case 'search': return tr('ask.state.searching');
    case 'read': return tr('ask.state.reading');
    case 'edit': return tr('ask.state.makingChanges');
    default: return tr('ask.state.working');
  }
}

/** `speaking`: an answer is being read aloud, which outlasts the writing of it. */
export function assistantState(transcript: TranscriptState | null, speaking = false): AssistantState {
  if (transcript === null || !isLive(transcript)) {
    return speaking ? { kind: 'speaking', words: tr('ask.state.speaking') } : { kind: 'idle', words: tr('shell.sidebar.shodh') };
  }
  if (transcript.interrupting) return { kind: 'thinking', words: tr('ask.state.stopping') };
  if (pendingApproval(transcript)) return { kind: 'asks', words: tr('ask.state.needsYou') };
  if (speaking) return { kind: 'speaking', words: tr('ask.state.speaking') };
  if (transcript.status === 'starting') return { kind: 'thinking', words: tr('ask.state.starting') };
  if (transcript.checking) return { kind: 'thinking', words: tr('ask.state.checkingSources') };
  const step = currentStep(transcript);
  if (step) return { kind: 'thinking', words: stepWords(step) };
  const last = transcript.blocks[transcript.blocks.length - 1];
  const writes = last?.kind === 'text' && transcript.thinking.length === 0;
  return { kind: 'thinking', words: writes ? tr('ask.state.writing') : tr('ask.state.thinking') };
}
