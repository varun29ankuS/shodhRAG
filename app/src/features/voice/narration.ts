/**
 * What Shodh says while it works on an answer that is spoken: "Looking through your
 * documents.", "Adding 3 tasks.", "I need your OK for this." Made on this computer from the
 * steps of the answer, without a model.
 *
 * Only a step's tool, its state, how many there are and which of Shodh's own views it opens
 * are read. Its label, arguments and results never are: they hold paths, addresses, searches
 * and other people's words.
 *
 * It is asked again and again, and answers only for this moment. So nothing waits in a queue
 * and nothing outdated is said: what came and went while something else was said is left out.
 *
 * Pure (`app/tests/narration.test.ts`).
 */
import { tr } from '../../i18n/tr.ts';
import { awaitingRetry, isLive, notAnswerBlocks, pendingApproval } from '../agent/reducer.ts';
import type { TranscriptState, TranscriptStep } from '../agent/reducer';
import { askedNow } from '../agent/approvalList.ts';
import type { OpenGroup } from '../agent/approvalList';
import type { Line } from './speech';

/** Work shorter than this is not mentioned. */
export const WORTH_MS = 1_000;
/** With nothing said or written so long after the question, it is acknowledged. */
export const ACKNOWLEDGE_MS = 1_500;
/** Work of the kind said last is not mentioned again so soon. */
export const SAME_KIND_MS = 20_000;
/** Approvals in a row: the user is answering them, and is not told of each. */
export const ASKED_AGAIN_MS = 10_000;

type View = 'artifacts' | 'library' | 'workspaces' | 'connectors' | 'tasks' | 'automations' | 'activity' | 'settings' | 'calendar';

/** The views' lines. Rust's `navigate.rs::VIEWS`, but for the chat itself. */
const VIEW_LINES: Readonly<Record<View, () => string>> = {
  artifacts: () => tr('ask.aloud.openArtifacts'),
  library: () => tr('ask.aloud.openLibrary'),
  workspaces: () => tr('ask.aloud.openWorkspaces'),
  connectors: () => tr('ask.aloud.openConnectors'),
  tasks: () => tr('ask.aloud.openTasks'),
  automations: () => tr('ask.aloud.openAutomations'),
  activity: () => tr('ask.aloud.openActivity'),
  settings: () => tr('ask.aloud.openSettings'),
  calendar: () => tr('ask.aloud.openCalendar'),
};

/** Kinds of work with one line, whatever the number of steps. */
const ONE_LINE = {
  documents: () => tr('ask.aloud.documents'),
  openDocument: () => tr('ask.aloud.openDocument'),
  files: () => tr('ask.aloud.files'),
  changeFiles: () => tr('ask.aloud.changeFiles'),
  code: () => tr('ask.aloud.code'),
  command: () => tr('ask.aloud.command'),
  web: () => tr('ask.aloud.web'),
  papers: () => tr('ask.aloud.papers'),
  mail: () => tr('ask.aloud.mail'),
  draft: () => tr('ask.aloud.draft'),
  computer: () => tr('ask.aloud.computer'),
  chats: () => tr('ask.aloud.chats'),
  tasks: () => tr('ask.aloud.tasks'),
  checkTasks: () => tr('ask.aloud.checkTasks'),
  calendar: () => tr('ask.aloud.calendar'),
  checkCalendar: () => tr('ask.aloud.checkCalendar'),
  automations: () => tr('ask.aloud.automations'),
  workspaces: () => tr('ask.aloud.workspaces'),
  library: () => tr('ask.aloud.library'),
  settings: () => tr('ask.aloud.settings'),
  other: () => tr('ask.aloud.other'),
};

/** Kinds that say how many are added. */
const COUNTED = {
  addTask: (count: number) => (count === 1 ? tr('ask.aloud.addTask') : tr('ask.aloud.addTasks', { count })),
  addEvent: (count: number) => (count === 1 ? tr('ask.aloud.addEvent') : tr('ask.aloud.addEvents', { count })),
};

type Kind = keyof typeof ONE_LINE | keyof typeof COUNTED | `open:${View}`;

/** Work that changed something: when it is over, that is worth saying. */
const CHANGES: ReadonlySet<Kind> = new Set<Kind>(['changeFiles', 'tasks', 'addTask', 'calendar', 'addEvent', 'automations', 'workspaces', 'library']);

/** How Shodh works, not what it does for the user. */
const INTERNAL = /^(update_plan|suggest_mode|load_skill|read_skill_file|organize_conversation|organize_visual|system_status|finish_creation)$/;

/** The first that fits. A tool that none knows is `other`, and its name is not said. */
const KINDS: readonly (readonly [RegExp, Kind])[] = [
  [/^show_calendar$/, 'open:calendar'],
  [/^show_tasks$/, 'open:tasks'],
  [/^show_audit$/, 'open:activity'],
  [/^search_(documents|library)$/, 'documents'],
  [/^(open|show)_document$/, 'openDocument'],
  [/^(web_search|fetch_url)$/, 'web'],
  [/^(search_papers|find_papers|get_paper|show_paper|paper_graph)$/, 'papers'],
  [/^email_(search|read|status)$/, 'mail'],
  [/^email_(draft|save_draft|send)$/, 'draft'],
  [/^(desktop|screen)_/, 'computer'],
  [/^(search_conversations|open_conversation)$/, 'chats'],
  [/^create_task$/, 'addTask'],
  [/^(list_tasks|task_history|task_review)$/, 'checkTasks'],
  [/^((update|complete|delete|link|unlink)_tasks?|(create|update|delete|list)_projects?)$/, 'tasks'],
  [/^create_event$/, 'addEvent'],
  [/^list_events$/, 'checkCalendar'],
  [/^(update|delete)_event$/, 'calendar'],
  [/^\w+_automations?$/, 'automations'],
  [/^(\w+_workspaces?|add_to_workspace|remove_from_workspace)$/, 'workspaces'],
  [/^(add_folder|set_folder_watch|(list|show|remove|reindex)_sources?|(pause|resume|cancel)_indexing)$/, 'library'],
  [/^(get_settings|show_setting|update_setting)$/, 'settings'],
  [/^(code_(outline|definition|references|dependencies)|review_code|open_code)$/, 'code'],
  [/^(run_command|read_command_output)$/, 'command'],
  [/^(read|grep|glob|list_directory|read_file|list_files)$/, 'files'],
  [/^(write|edit|patch|write_file|edit_file|apply_patch|create_folder)$/, 'changeFiles'],
];

/** `null`: not mentioned at all. */
function kindOf({ tool, args }: Pick<TranscriptStep, 'tool' | 'args'>): Kind | null {
  if (INTERNAL.test(tool)) return null;
  if (tool === 'open_view') {
    const view = typeof args === 'object' && args !== null ? (args as { view?: unknown }).view : null;
    // Rust's `VIEW_ALIASES`; the chat is where the user already is.
    if (view === 'audit') return 'open:activity';
    return typeof view === 'string' && Object.keys(VIEW_LINES).includes(view) ? `open:${view as View}` : null;
  }
  return KINDS.find(([names]) => names.test(tool))?.[1] ?? 'other';
}

function wordsFor(kind: Kind, count: number): string {
  if (kind.startsWith('open:')) return VIEW_LINES[kind.slice('open:'.length) as View]();
  if (kind === 'addTask' || kind === 'addEvent') return COUNTED[kind](count);
  return ONE_LINE[kind as keyof typeof ONE_LINE]();
}

const ACKNOWLEDGED: readonly (() => string)[] = [
  () => tr('ask.aloud.onIt'),
  () => tr('ask.aloud.letMeSee'),
  () => tr('ask.aloud.oneMoment'),
  () => tr('ask.aloud.sure'),
];

/** What waits for the user's yes, by a name of its own. The voice asks nowhere else about approvals. */
export function waitingFor(transcript: TranscriptState): string | null {
  return pendingApproval(transcript)?.id ?? null;
}

/** Steps of one kind, one after the other. */
interface Stretch {
  kind: Kind;
  steps: TranscriptStep[];
}

function stretchesOf(transcript: TranscriptState): Stretch[] {
  const out: Stretch[] = [];
  for (const block of transcript.blocks) {
    // What a step does within itself is its own affair.
    const step = block.kind === 'step' ? transcript.steps[block.stepId] : undefined;
    const kind = step ? kindOf(step) : null;
    if (!step || kind === null) continue;
    const last = out[out.length - 1];
    if (last?.kind === kind) last.steps.push(step);
    else out.push({ kind, steps: [step] });
  }
  return out;
}

const denied = (step: TranscriptStep) => step.approval?.decision === 'denied';
/** It failed for good: not a call the model makes again, and not the user's no. */
const failed = (step: TranscriptStep) => step.status === 'failed' && !denied(step) && !awaitingRetry(step, true);

export interface Told {
  /** The answer it is about. */
  runId: string | null;
  /** The line that acknowledged the last question: not used twice in a row. */
  acknowledged: number;
  /** Something was said about this answer. */
  any: boolean;
  /** How often the user said more into it, and when that was last seen. */
  added: { count: number; at: number } | null;
  /** The work said last, by its first step, and when. */
  work: { kind: Kind; first: string; at: number } | null;
  /** The approval that was said last, and when. */
  asked: { id: string; at: number } | null;
  /** The approvals that are asked as one list: the user is told of it once, whatever joins it. */
  group: OpenGroup | null;
  /** Failures that were said. */
  failures: readonly string[];
}

export const NOTHING_TOLD: Told = { runId: null, acknowledged: -1, any: false, added: null, work: null, asked: null, group: null, failures: [] };

/**
 * What to say now, when nothing else is being said. `random` (0 to 1) picks among lines that
 * mean the same. `moves`: a view that is opened comes on screen; else it waits for the user
 * (`lib/navigationGate.ts`), and nobody is told that it opens.
 */
export function narrate(before: Told, transcript: TranscriptState, now: number, random: () => number, moves = true): { told: Told; line: Line | null } {
  const same: Told = before.runId === transcript.runId ? before : { ...NOTHING_TOLD, runId: transcript.runId, acknowledged: before.acknowledged };
  const count = transcript.blocks.filter(block => block.kind === 'steer').length;
  const { group } = askedNow(same.group, transcript);
  const added = count === (same.added?.count ?? 0) ? same.added : { count, at: now };
  const told: Told = added === same.added && group === same.group ? same : { ...same, added, group };
  const nothing = { told, line: null };
  if (!isLive(transcript) || transcript.interrupting) return nothing;

  const waits = waitingFor(transcript);
  if (waits !== null) {
    const id = group?.ids.includes(waits) ? group.ids[0] : waits;
    if (told.asked?.id === id) return nothing;
    const asked = { id, at: now };
    // Still being answered, one after the other.
    if (told.asked && now - told.asked.at < ASKED_AGAIN_MS) return { told: { ...told, asked }, line: null };
    return { told: { ...told, any: true, asked }, line: { text: tr('ask.aloud.needsOk'), asks: true } };
  }

  // The answer speaks for itself.
  const last = transcript.blocks[transcript.blocks.length - 1];
  if (last?.kind === 'text' && last.text.trim() !== '' && !notAnswerBlocks(transcript).has(last.id)) return nothing;

  const stretches = stretchesOf(transcript);
  const say = (text: string, change: Partial<Told>) => ({ told: { ...told, any: true, ...change }, line: { text, asks: false } });

  const current = stretches[stretches.length - 1];
  const broken = stretches.flatMap(s => s.steps).filter(step => failed(step) && !told.failures.includes(step.id)).map(step => step.id);
  const failures = broken.length > 0 ? { failures: [...told.failures, ...broken] } : {};

  if (current && current.steps[0].id !== told.work?.first) {
    const newest = current.steps[current.steps.length - 1];
    const opens = current.kind.startsWith('open:');
    // Several quick ones are never seen running, each for itself. A view that opens is on
    // screen at once, and the user sees it change.
    const held = !moves && (opens || current.kind === 'openDocument');
    const going = newest.status === 'running' || ((opens || current.steps.length > 1) && newest.status === 'done' && now - newest.startedAtMs < WORTH_MS);
    const known = told.work !== null && told.work.kind === current.kind && now - told.work.at < SAME_KIND_MS;
    if (going && !held && !known && (opens || now - current.steps[0].startedAtMs >= WORTH_MS)) {
      const line = wordsFor(current.kind, current.steps.filter(step => step.status !== 'failed' && step.status !== 'retried').length);
      const previous = stretches.find(s => s.steps[0].id === told.work?.first);
      const lead = broken.length > 0 ? tr('ask.aloud.failed')
        : previous && CHANGES.has(previous.kind) && previous.steps.every(step => step.status === 'done') ? tr('ask.aloud.done')
          : null;
      return say(lead === null ? line : `${lead} ${line}`, { work: { kind: current.kind, first: current.steps[0].id, at: now }, ...failures });
    }
  }
  if (broken.length > 0) return say(tr('ask.aloud.failed'), failures);

  const busy = current?.steps.some(step => step.status === 'running') ?? false;
  if (!told.any && !busy && now - (told.added?.at ?? transcript.startedAtMs) >= ACKNOWLEDGE_MS) {
    const others = ACKNOWLEDGED.map((_, i) => i).filter(i => i !== told.acknowledged);
    const acknowledged = others[Math.min(others.length - 1, Math.floor(random() * others.length))];
    return say(ACKNOWLEDGED[acknowledged](), { acknowledged });
  }
  return nothing;
}
