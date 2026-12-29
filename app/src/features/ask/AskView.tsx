import React, { Suspense, lazy, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowUpRight, Check, Copy, CornerLeftUp, FileDown, FileText, FolderPlus, Globe, MessagesSquare, Play, RotateCcw } from 'lucide-react';
import { useTheme } from '../../contexts/ThemeContext';
import { invoke } from '@tauri-apps/api/core';
import { cn } from '../../lib/utils';
import { COLUMN_GUTTER_PX, TEXT_COLUMN_PX } from './textColumn';
import { QuestionRail } from './QuestionRail';
import { BuildInCreatorCard } from './BuildInCreatorCard';
import { asksToBuild } from './buildRequest';
import { confirmCreator } from '../agent/agentModes';
import { currentQuestion, railQuestions, railShown } from './questionDots';
import { ModelNotice } from '../connection/ModelNotice';
import type { ViewTab } from '../../lib/viewTabs';
import { AgentComposer } from '../agent/AgentComposer';
import { ConnectorConversationView, SeedNotice } from '../connectors/ConnectorConversationView';
import { continueSeed, readSeed, seedGoesWithNextQuestion } from '../connectors/conversations';
import type { AgentComposerHandle, PastedImage } from '../agent/AgentComposer';
import { passageHits } from '../agent/citations';
import { answerText, canContinue, pendingApproval, isLive } from '../agent/reducer';
import type { ClaimCheck } from '../agent/events';
import type { CorrectionOutcome } from '../agent/grounding';
import { CORRECTION_BUSY, CORRECTION_NOT_RECORDED, CorrectionGuard, applyAuditedCorrection, citationCorrection, citeSuggested, sameCorrection } from '../agent/grounding';
import { recordCitationCorrection } from '../audit/api';
import type { TranscriptState, TranscriptStep } from '../agent/reducer';
import { SetupCard } from '../setup/SetupCard';
import { useQueuedQuestion } from '../setup/useQueuedQuestion';
import { setCodeMode } from '../../lib/appSettings';
import { sendBlock } from './sendBlock';
import { matchesShortcut } from '../../lib/shortcuts';
import { StatusLine } from '../agent/StatusLine';
import { SuggestionsBadge } from '../memory/SuggestionsBadge';
import { requestSettingsSection } from '../memory/navigation';
import { TurnMemoryLines } from '../memory/TurnMemoryLines';
import { UsedMemoriesChip } from '../memory/UsedMemoriesChip';
import { linesOfRuns, runIdsOf, turnIdsOf } from '../memory/turnMemories';
import { useTurnMemories } from '../memory/useTurnMemories';
import { Transcript } from '../agent/Transcript';
import { FocusAnchorProvider, useFocus } from '../focus/focusHost';
import type { FocusThread } from '../focus/focusTypes';
import { sourceTarget } from '../focus/targets';
import { activeRootThreads, descendantCount, nodeLabel } from '../focus/threadTree';
import { FOCUS_OVERLAY_SELECTOR } from '../focus/focusDom';
import type { SideSummaryRef } from '../focus/summary';
import { UserText } from './UserText';
import { useChatSession } from './ChatSessionContext';
import { useDraft } from './useDraft';
import { useConversation } from './useConversation';
import { useVoiceInput } from './useVoiceInput';
import { LevelMark } from '../listen/LevelMark';
import { SpeakButton } from '../voice/SpeakButton';
import { speech, speechKey, useSpeech } from '../voice/voice';
import { useSendOptions } from './useSendOptions';
import { AttachmentChips, FileRefChip, useChatFileScope, useImageAttachments } from './AttachmentChips';
import type { ConversationFile } from './fileQuestion';
import { attachedContextOf, attachmentLabel, composerAttachments } from './imageAttachments';
import { composerFiles, fileNameOfPath, limitedToFiles, replaceFilePrefix } from './fileQuestion';
import { missingIndexedFiles, reportMissingFiles } from './fileQuestionApi';
import { questionIndexBefore } from './messageStore';
import { composerDrafts } from './draftStore';
import type { AskDraftRequest } from './fileQuestion';
import type { FallbackRun } from './ChatSessionContext';
import type { ProviderErrorActions } from '../modelPicker/ProviderErrorCard';
import { MessageContentRenderer } from './MessageContentRenderer';
import { RunChip } from './RunChip';
import { useNavigationTarget } from '../agent/useNavigationTarget';
import { firstUseStore } from '../../lib/firstUse';
import { useFirstUse } from '../../lib/useFirstUse';
import { WelcomeCard } from '../welcome/WelcomeCard';
import { appRecordKind, citedNumbers, documentHit, fileExtensionOf, formatLocation, groupSources, shownPath, sourceLabel, toSearchHits, webHost } from './searchResults';
import type { SourceGroup } from './searchResults';
import { openExternal } from '../agent/WebSources';
import { notify } from '../../lib/notify';
import { clearReveal, pendingReveal, requestReveal, subscribeReveal } from '../visuals/reveal';
import type { MessageReveal } from '../visuals/reveal';
import { scrollBehavior } from './viewer/sourceAccess';
import type { ChatMessage, SearchHit, SendOptions } from './types';
import { useWorkspaces } from '../workspaces/WorkspaceContext';
import type { SearchedSources } from '../library/reconcile';
import { SnippetDropZone } from '../research/SnippetDropZone';
import { exportPdf } from '../print/exportPdf';
import { answerTitle, buildPrintDocument } from '../print/printModel';
import { COMPOSER_INSERT_EVENT, onWindowEvent, takePendingInserts } from '../research/snippetBus';
import { appendToDraft } from '../research/snippetModel';
import { ModelChip } from '../modelPicker/ModelChip';
import { createPortal } from 'react-dom';
import { CodeBranchChip, useCodeStatus } from '../agent/CodeBranchChip';
import { ModePicker } from '../agent/ModePicker';
import { useConversationModes } from './useConversationModes';
import { useSearchAll } from './searchAllStore';
import { useSendKey } from '../../hooks/useSendKey';
import { ApprovalPrompt } from '../agent/ApprovalPrompt';
import { ApprovalGroup, FailedApprovals } from '../agent/ApprovalGroup';
import { useAsked } from '../agent/useAsked';
import { MailNotice } from '../agent/MailNotice';
import { onlyInItsPrompt } from '../agent/emailPreview';
import { showSampleApproval, useSampleApproval } from '../agent/sampleApproval';
import { ControlBar } from './ControlBar';
import { RUN_LOCKED_REASON } from '../agent/composerRow';
import { TokensSavedChip } from '../codeIntel/TokensSavedChip';
import { CodeMapChip } from '../codeIntel/CodeMapChip';
import { DesignCheckChip } from '../code/DesignCheckChip';
import { ModeActions } from '../agent/ModeActions';
import { CreatorFinishCard } from '../artifacts/CreatorFinishCard';
import { CHANGE_DRAFT, finishCard } from '../artifacts/model';
import { PLAN_APPROVED_TEXT, modeSuggestion } from '../agent/agentModes';
import type { AgentMode } from '../agent/agentModes';
import { DiagramHostContext } from './visual/diagramHost';
import type { ConversationLogHandle } from './ConversationLog';
import { CONVERSATION_TOP_PX, MESSAGE_INDEX_ATTR } from './windowLayout';
import { ToolsChip } from '../tools/ToolsChip';
import { readLibraryKind, starterPrompts } from './starterPrompts';
import { stripTextMarks } from './visual/marks';
import type { LibraryKind } from './starterPrompts';
import { tr } from '../../i18n/tr';
import { ProposalCards } from './ProposalCards';
import { goOnStep } from './today';
import type { GoOnRequest, TodayRow } from './today';
import { openRow } from './todayTargets';

// The artifact side panel (editors, previews) loads when an artifact is first opened.
// The windowed conversation (and its virtualizer) loads with the first
// conversation that has messages, not at startup.
const ConversationLog = lazy(() => import('./ConversationLog'));
// Find in the conversation loads with the first Ctrl+F.
const ConversationFind = lazy(() => import('./ConversationFind').then(m => ({ default: m.ConversationFind })));
// What needs the user, on the start screen: loads once a new chat is on screen.
const TodayBlock = lazy(() => import('./TodayBlock').then(m => ({ default: m.TodayBlock })));
// A cited source's document, and its viewers, load when one is first opened.
const ListenOffer = lazy(() => import('../listen/ListenOffer'));
const ConversationWave = lazy(() => import('../listen/ConversationWave'));
const SourcePreview = lazy(() => import('./SourcePreview').then(m => ({ default: m.SourcePreview })));
const EnhancedArtifactPanel = lazy(() => import('../../components/EnhancedArtifactPanel').then(m => ({ default: m.EnhancedArtifactPanel })));

/** Room kept below the conversation before the composer is measured. */
const COMPOSER_SPACE_FALLBACK = 190;
/** Space between the last answer's actions and the composer's fade. */
const COMPOSER_GAP = 16;

/** Where a new chat's heading starts: near the middle of a tall window, at the top of a small one. */
const EMPTY_CHAT_TOP = 'clamp(16px, calc(50vh - 330px), 200px)';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

const VISIBLE_SOURCE_CHIPS = 6;

/** The question rail's width (its dots' targets) and its top, clear of the find box. */
const RAIL_WIDTH_PX = 24;
const RAIL_TOP_PX = 64;

/** Citation targets of a message: its run's passages, or legacy search results. */
export function messageHits(message: ChatMessage): SearchHit[] {
  return message.transcript ? passageHits(message.transcript.passages) : toSearchHits(message.searchResults);
}

/** The latest agent transcript in a conversation. */
export function latestTranscript(messages: readonly ChatMessage[]): TranscriptState | null {
  for (let i = messages.length - 1; i >= 0; i--) {
    const t = messages[i].transcript;
    if (t) return t;
  }
  return null;
}

export interface AskSource {
  id: string;
  name: string;
  selected: boolean;
  status: string;
}

export interface AskViewProps {
  sources: readonly AskSource[];
  /** What answers search, in indexed files (`searchedSources`, shared with the top bar). */
  searched: SearchedSources;
  llmStatus: { connected: boolean; model: string; provider: string };
  onNavigate: (tab: ViewTab) => void;
  /** Pick a folder for the Library: it is indexed, and its new files are found. */
  onAddFolder: () => void;
  /** Starts the welcome's tour of the app. */
  onShowAround: () => void;
  /** Pick an image whose text is read (OCR) and attached to the next question. */
  onPickImage?: () => void;
  /** An image was pasted into the composer: its text is read and attached to the next question. */
  onPasteImage?: (image: PastedImage) => void;
  /** A file is being dragged over the window. */
  isDraggingFile?: boolean;
  dropHandlers?: Pick<React.HTMLAttributes<HTMLElement>, 'onDrop' | 'onDragOver' | 'onDragEnter' | 'onDragLeave'>;
  /** Text another view wants in the composer; applied once per `seq`. */
  draftRequest?: AskDraftRequest | null;
  /** The draft request was placed in the composer. */
  onDraftApplied?: () => void;
  /** Ask's slot in the top bar, for the conversation's context (Code branch, code map, tools). */
  topBarSlot?: HTMLElement | null;
}

interface PreviewTarget {
  messageId: string;
  hit: SearchHit;
}

/** Preview key for documents the agent opened (not tied to a message). */
const AGENT_DOCUMENT_PREVIEW = 'agent-document';

const FILE_BADGE_CLASS: Record<string, string> = {
  pdf: 'bg-shodh-raised-2 text-shodh-error',
  doc: 'bg-shodh-raised-2 text-shodh-info',
  docx: 'bg-shodh-raised-2 text-shodh-info',
  xls: 'bg-shodh-raised-2 text-shodh-success',
  xlsx: 'bg-shodh-raised-2 text-shodh-success',
  csv: 'bg-shodh-raised-2 text-shodh-success',
  ppt: 'bg-shodh-raised-2 text-shodh-warning',
  pptx: 'bg-shodh-raised-2 text-shodh-warning',
};

function FileBadge({ path }: { path: string }) {
  const record = appRecordKind(path);
  const ext = record ?? fileExtensionOf(path);
  if (!ext) return null;
  const badge = record === 'calendar' ? 'cal' : record === 'zotero' ? 'zot' : record === 'drive' ? 'drv' : record ?? ext.slice(0, 4);
  return (
    <span
      className={cn(
        'px-1 py-0.5 rounded text-caption font-bold uppercase leading-none tracking-wide',
        FILE_BADGE_CLASS[ext] ?? 'bg-shodh-raised-2 text-shodh-text-muted',
      )}
      aria-hidden="true"
    >
      {badge}
    </span>
  );
}

function SourceChips({
  groups,
  activeFile,
  onOpen,
}: {
  groups: SourceGroup[];
  activeFile: string | null;
  onOpen: (hit: SearchHit, trigger: HTMLElement) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  if (groups.length === 0) return null;
  const visible = expanded ? groups : groups.slice(0, VISIBLE_SOURCE_CHIPS);
  const hidden = groups.length - visible.length;

  return (
    <ul className="flex flex-wrap gap-2" aria-label={tr('ask.askView.sources')}>
      {visible.map(group => {
        const where = formatLocation(group.primary);
        const isActive = activeFile === group.sourceFile;
        return (
          <li key={group.sourceFile} className="min-w-0 max-w-full">
            <button
              type="button"
              onClick={e => onOpen(group.primary, e.currentTarget)}
              aria-pressed={isActive}
              title={group.primary.url ? `${sourceLabel(group.primary)} — ${group.primary.url} (opens in your browser)` : appRecordKind(group.sourceFile) ? sourceLabel(group.primary) : shownPath(group.primary)}
              className={cn(
                'inline-flex items-center gap-2 h-8 max-w-full ps-2 pe-3 rounded-[10px] border text-shodh-text transition-colors duration-micro',
                isActive
                  ? 'bg-shodh-accent-soft border-shodh-accent/60'
                  : 'bg-shodh-surface border-shodh-border hover:bg-shodh-raised',
                FOCUS_RING,
              )}
            >
              {group.primary.url ? (
                <Globe className="w-3.5 h-3.5 shrink-0 text-shodh-info" aria-hidden="true" />
              ) : (
                <FileBadge path={group.sourceFile} />
              )}
              <span className="text-small truncate">{sourceLabel(group.primary)}</span>
              {group.primary.url && (
                <span className="text-caption text-shodh-text-faint whitespace-nowrap inline-flex items-center gap-0.5">
                  {webHost(group.primary.url)}
                  <ArrowUpRight className="w-3 h-3" aria-hidden="true" />
                </span>
              )}
              {where && <span className="text-caption text-shodh-text-faint whitespace-nowrap">{where}</span>}
              {group.hits.length > 1 && (
                <span className="text-caption text-shodh-text-faint whitespace-nowrap">{`· ${group.hits.length} passages`}</span>
              )}
            </button>
          </li>
        );
      })}
      {hidden > 0 && (
        <li>
          <button
            type="button"
            onClick={() => setExpanded(true)}
            className={cn(
              'h-8 px-3 rounded-[10px] text-small text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
              FOCUS_RING,
            )}
          >
            {`${hidden} more`}
          </button>
        </li>
      )}
    </ul>
  );
}

function CopyAnswerButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);
  useEffect(() => () => {
    if (timerRef.current !== null) window.clearTimeout(timerRef.current);
  }, []);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      timerRef.current = window.setTimeout(() => setCopied(false), 2000);
    } catch (error) {
      console.error('Failed to copy answer:', error);
    }
  };
  return (
    <button
      type="button"
      onClick={copy}
      aria-label={copied ? 'Answer copied' : 'Copy answer'}
      title={copied ? 'Copied' : 'Copy'}
      className={cn(
        'w-8 h-8 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
        FOCUS_RING,
      )}
    >
      {copied ? <Check className="w-[15px] h-[15px] text-shodh-success" aria-hidden="true" /> : <Copy className="w-[15px] h-[15px]" aria-hidden="true" />}
    </button>
  );
}

/** Export → PDF of one answer, printed as the app shows it, with its sources. */
function ExportPdfButton({ message, question, hits }: { message: ChatMessage; question: string | null; hits: readonly SearchHit[] }) {
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    try {
      const fromQuestion = question ? answerTitle(question, '') : '';
      await exportPdf(buildPrintDocument({
        title: fromQuestion || answerTitle(stripTextMarks(message.content)),
        subtitle: fromQuestion ? null : 'Answer from Shodh',
        createdAt: message.timestamp,
        markdown: message.content,
        hits,
      }));
    } finally {
      setBusy(false);
    }
  };
  return (
    <button
      type="button"
      onClick={() => void run()}
      disabled={busy}
      aria-label={tr('ask.askView.exportThisAnswerAsPdf')}
      title={tr('ask.askView.exportAsPdf')}
      className={cn(
        'w-8 h-8 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text disabled:opacity-40 disabled:cursor-wait transition-colors duration-micro',
        FOCUS_RING,
      )}
    >
      <FileDown className="w-[15px] h-[15px]" aria-hidden="true" />
    </button>
  );
}

/** "2 replies about Revenue by quarter": reopens that side discussion. */
function ThreadChips({ threads, onOpen }: { threads: readonly FocusThread[]; onOpen: (thread: FocusThread, trigger: HTMLElement) => void }) {
  // Nested (drill-down) discussions open from their root; the chip counts them.
  const withReplies = activeRootThreads(threads);
  if (withReplies.length === 0) return null;
  return (
    <ul className="flex flex-wrap gap-2" aria-label={tr('ask.askView.sideDiscussions')}>
      {withReplies.map(thread => (
        <li key={thread.id} className="min-w-0 max-w-full">
          <button
            type="button"
            onClick={e => onOpen(thread, e.currentTarget)}
            title={tr('ask.askView.reopenThisSideDiscussion')}
            className={cn(
              'inline-flex items-center gap-1.5 h-7 max-w-full px-2.5 rounded-full border border-shodh-border bg-shodh-surface text-caption text-shodh-text-secondary hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
              FOCUS_RING,
            )}
          >
            <MessagesSquare className="w-3.5 h-3.5 shrink-0 text-shodh-accent-text" aria-hidden="true" />
            <span className="truncate">{nodeLabel(thread)}</span>
            {(() => {
              const deeper = descendantCount(threads, thread.id);
              return deeper > 0 ? <span className="shrink-0 text-shodh-text-muted">{` · ${deeper} deeper`}</span> : null;
            })()}
          </button>
        </li>
      ))}
    </ul>
  );
}

interface AssistantMessageProps {
  /** Conversation the message belongs to (anchors side discussions). */
  conversationId: string | null;
  message: ChatMessage;
  /** The question this answers (the user message before it), for the PDF title. */
  question: string | null;
  activeCitation: number | null;
  activeFile: string | null;
  canRetry: boolean;
  /** The newest message of the conversation: a provider failure may retry or fall back by itself. */
  latest: boolean;
  onOpenSource: (messageId: string, hit: SearchHit, trigger: HTMLElement) => void;
  onOpenArtifact: (artifactId: string) => void;
  onRetry: (message: ChatMessage, fallback?: FallbackRun | null) => void;
  /** Continue an answer Shodh closed during (the newest only). */
  onContinue: (message: ChatMessage) => void;
  onDecide: (stepId: string, approved: boolean, forConversation?: boolean, reviewToken?: string) => void;
  onRuntimeInstalled: () => void;
  onOpenSettings: () => void;
  onOpenThread: (messageId: string, thread: FocusThread, trigger: HTMLElement) => void;
  /** "Cite N instead" on a miscited claim of this answer. */
  onCiteInstead: (messageId: string, check: ClaimCheck) => Promise<boolean>;
  /** Name of a workspace, by id (where a memory the answer was given applies). */
  workspaceName: (id: string) => string | undefined;
  /**
   * The conversation's mode, given to the newest answer only (null for the others):
   * it shows "Approve plan" after a Plan answer and the mode the assistant suggested.
   */
  agentMode: AgentMode | null;
  /** Sending is not possible right now (an answer runs elsewhere). */
  modeActionsDisabled: boolean;
  onApprovePlan: (mode: AgentMode) => void;
  onSwitchMode: (mode: AgentMode) => void;
  /** Change something (a Creator answer's finish card): the composer starts a change. */
  onChangeCreation: () => void;
}

/** How long an answer reached with "Go to message" stays highlighted. */
const REVEAL_HIGHLIGHT_MS = 2_400;

function AssistantMessageView({
  conversationId,
  message,
  question,
  activeCitation,
  activeFile,
  canRetry,
  latest,
  onOpenSource,
  onOpenArtifact,
  onRetry,
  onContinue,
  onDecide,
  onRuntimeInstalled,
  onOpenSettings,
  onOpenThread,
  onCiteInstead,
  workspaceName,
  agentMode,
  modeActionsDisabled,
  onApprovePlan,
  onSwitchMode,
  onChangeCreation,
}: AssistantMessageProps) {
  const transcript = message.transcript;
  const passages = transcript?.passages;
  const searchResults = message.searchResults;
  const hits = useMemo(
    () => (passages ? passageHits(passages) : toSearchHits(searchResults)),
    [passages, searchResults],
  );
  const groups = useMemo(() => groupSources(hits, citedNumbers(message.content)), [hits, message.content]);
  const running = transcript ? isLive(transcript) : message.run?.status === 'running';
  // The mode the assistant suggested in this answer (a button; it never switches).
  const suggestion = useMemo(() => {
    if (!transcript || !agentMode) return null;
    const steps = transcript.blocks.flatMap(b => (b.kind === 'step' && transcript.steps[b.stepId] ? [transcript.steps[b.stepId]] : []));
    return modeSuggestion(steps, agentMode);
  }, [transcript, agentMode]);
  // Keyed to the mode the answer was written in, never to the picker now.
  const planDone = transcript?.agentMode === 'plan' && transcript.status === 'completed' && message.content.trim().length > 0;
  // A Creator answer's finish card: what it built and the choices it made.
  const finished = useMemo(() => {
    if (!transcript || transcript.agentMode !== 'creator') return null;
    const steps = transcript.blocks.flatMap(b => (b.kind === 'step' && transcript.steps[b.stepId] ? [transcript.steps[b.stepId]] : []));
    return finishCard(steps);
  }, [transcript]);
  // Depend on the id only: the message object changes on every streamed
  // frame, and a new callback would rebuild the markdown component map.
  const messageId = message.id;
  // Web sources open in the browser; documents open in the source viewer.
  const handleOpen = useCallback(
    (hit: SearchHit, trigger: HTMLElement) => {
      if (hit.url) {
        void openExternal(hit.url);
        return;
      }
      onOpenSource(messageId, hit, trigger);
    },
    [messageId, onOpenSource],
  );

  const openThread = useCallback(
    (thread: FocusThread, trigger: HTMLElement) => onOpenThread(messageId, thread, trigger),
    [messageId, onOpenThread],
  );

  const citeInstead = useCallback(
    (check: ClaimCheck) => onCiteInstead(messageId, check),
    [messageId, onCiteInstead],
  );

  // Retry and fallback after a provider failure, on the newest answer only
  // (older answers never retry by themselves). Stable while the answer stays
  // the newest, so a countdown is not restarted by re-renders.
  const messageRef = useRef(message);
  messageRef.current = message;
  const providerActions = useMemo<ProviderErrorActions | null>(
    () => (latest && canRetry
      ? {
          questionKey: `${conversationId ?? ''}|${question ?? messageId}`,
          onRetry: (override, from, names) =>
            onRetry(messageRef.current, override && from ? { override, from, ...(names ?? {}) } : null),
        }
      : null),
    [latest, canRetry, conversationId, question, messageId, onRetry],
  );

  const article = (
    <article
      // Focused by code when an answer is revealed (a jump from a citation or the rail).
      tabIndex={-1}
      className="group/msg flex flex-col gap-4 rounded-xl outline-none data-[revealed=true]:ring-2 data-[revealed=true]:ring-shodh-accent data-[revealed=true]:ring-offset-4 data-[revealed=true]:ring-offset-shodh-ground"
      aria-busy={running}
      // Selected text in a finished answer can be asked about (features/focus/SelectionAsk).
      data-ask-scope={!running && conversationId ? 'answer' : undefined}
      data-conversation-id={conversationId ?? undefined}
      data-message-id={messageId}
    >
      {transcript ? (
        <>
          <Transcript
            transcript={transcript}
            hits={hits}
            activeCitation={activeCitation}
            onOpenCitation={handleOpen}
            onDecide={onDecide}
            onRuntimeInstalled={onRuntimeInstalled}
            onOpenSettings={onOpenSettings}
            providerActions={providerActions}
            onCiteInstead={conversationId ? citeInstead : undefined}
            approvalsDocked
          />
          {conversationId && (
            <ProposalCards
              transcript={transcript}
              conversationId={conversationId}
              messageId={messageId}
              hits={hits}
              onOpenCitation={handleOpen}
            />
          )}
        </>
      ) : (
        <>
          {message.run && <RunChip run={message.run} metadata={message.metadata} passageCount={hits.length} />}

          {message.image && (
            <img
              src={message.image}
              alt={tr('ask.askView.imageYouAdded')}
              className="max-w-full max-h-[400px] object-contain rounded-xl border border-shodh-border"
            />
          )}

          {message.content.length > 0 && (
            <div>
              <MessageContentRenderer
                content={message.content}
                hits={hits}
                artifacts={running ? undefined : message.artifacts}
                activeCitation={activeCitation}
                onOpenCitation={handleOpen}
                onOpenArtifact={onOpenArtifact}
              />
            </div>
          )}

          {message.run?.status === 'failed' && (
            <p role="alert" className="text-body leading-relaxed text-shodh-error">
              {`The answer could not be completed: ${message.run.error ?? 'unknown error'}`}
            </p>
          )}

          {message.run?.status === 'cancelled' && message.content.length === 0 && (
            <p className="text-body text-shodh-text-muted">{tr('ask.askView.youStoppedThisAnswerBefore')}</p>
          )}
        </>
      )}

      {latest && canRetry && canContinue(transcript) && (
        <div>
          <button
            type="button"
            onClick={() => onContinue(message)}
            title={tr('ask.askView.goOnFromWhereIt')}
            className={cn(
              'inline-flex h-8 items-center gap-1.5 rounded-lg border border-shodh-border bg-shodh-raised px-3 text-small font-medium text-shodh-text hover:border-shodh-accent hover:text-shodh-accent-text transition-colors duration-micro',
              FOCUS_RING,
            )}
          >
            <Play className="w-3.5 h-3.5" aria-hidden="true" />
            {tr('ask.askView.continue')}
          </button>
        </div>
      )}

      {!running && <SourceChips groups={groups} activeFile={activeFile} onOpen={handleOpen} />}

      {!running && transcript?.memoryIds && transcript.memoryIds.length > 0 && (
        <UsedMemoriesChip
          runId={transcript.runId}
          ids={transcript.memoryIds}
          workspaceName={workspaceName}
          onOpenSettings={onOpenSettings}
        />
      )}

      {!running && message.threads && <ThreadChips threads={message.threads} onOpen={openThread} />}

      {!running && finished && conversationId && (
        <CreatorFinishCard
          conversationId={conversationId}
          card={finished}
          onChange={onChangeCreation}
          disabled={modeActionsDisabled}
        />
      )}

      {!running && agentMode && (
        <ModeActions
          mode={agentMode}
          plan={planDone}
          suggestion={suggestion}
          disabled={modeActionsDisabled}
          onApprovePlan={onApprovePlan}
          onSwitch={onSwitchMode}
        />
      )}

      {!running && (
        <div className="flex items-center gap-0.5 opacity-60 group-hover/msg:opacity-100 focus-within:opacity-100 transition-opacity duration-micro">
          {message.content.trim().length > 0 && <SpeakButton speechKey={speechKey(message)} text={stripTextMarks(message.content)} />}
          {message.content.length > 0 && <CopyAnswerButton text={stripTextMarks(message.content)} />}
          {message.content.trim().length > 0 && <ExportPdfButton message={message} question={question} hits={hits} />}
          {(message.run || transcript) && (
          <button
            type="button"
            onClick={() => onRetry(message)}
            disabled={!canRetry}
            aria-label={tr('ask.askView.retryAskTheSameQuestion')}
            title={tr('ask.askView.retry')}
            className={cn(
              'w-8 h-8 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-micro',
              FOCUS_RING,
            )}
          >
            <RotateCcw className="w-[15px] h-[15px]" aria-hidden="true" />
          </button>
          )}
        </div>
      )}
    </article>
  );

  // Visuals in a finished answer can open the focus pop-out, anchored here.
  return (
    <FocusAnchorProvider conversationId={conversationId} messageId={messageId} enabled={!running}>
      {article}
    </FocusAnchorProvider>
  );
}

// Answers re-render only when their own props change: the composer's draft
// lives in AskView, and re-rendering every answer (markdown, math, citations)
// on each keystroke made typing lag in long conversations.
const AssistantMessage = React.memo(AssistantMessageView);

/**
 * A summary brought back from a side discussion: a card (not a plain
 * bubble) that renders its equations and diagrams and reopens the
 * discussion it came from.
 */
const SideSummaryCard = React.memo(function SideSummaryCard({
  summary,
  content,
  canOpen,
  onOpen,
}: {
  summary: SideSummaryRef;
  content: string;
  canOpen: boolean;
  onOpen: (summary: SideSummaryRef, trigger: HTMLElement) => void;
}) {
  return (
    <div className="flex justify-end">
      <section
        aria-label={`From a side discussion about ${summary.label}`}
        className="w-full max-w-[560px] min-w-0 rounded-[18px] border border-shodh-border bg-shodh-surface px-4 py-3 flex flex-col gap-2"
      >
        <header className="flex items-center gap-2 min-w-0 text-caption text-shodh-text-muted">
          <CornerLeftUp className="w-3.5 h-3.5 shrink-0 text-shodh-accent-text" aria-hidden="true" />
          <span className="truncate">
            {tr('ask.askView.fromASideDiscussionAbout')}<span className="text-shodh-text-secondary">{summary.label}</span>
          </span>
          <button
            type="button"
            onClick={e => onOpen(summary, e.currentTarget)}
            disabled={!canOpen}
            title={canOpen ? 'Reopen the side discussion' : 'This side discussion is no longer available'}
            className={cn(
              'ms-auto shrink-0 inline-flex items-center gap-1 h-6 px-2 rounded-full border border-shodh-border text-caption text-shodh-text-secondary hover:bg-shodh-raised hover:text-shodh-text disabled:opacity-45 disabled:cursor-not-allowed transition-colors duration-micro',
              FOCUS_RING,
            )}
          >
            <MessagesSquare className="w-3 h-3" aria-hidden="true" />
            {tr('ask.askView.openDiscussion')}
          </button>
        </header>
        <div className="text-body-lg leading-[1.55] text-shodh-text">
          <UserText text={content} markdown />
        </div>
      </section>
    </div>
  );
});

function SystemNotice({ message }: { message: ChatMessage }) {
  return (
    <div className="mx-auto max-w-[560px] w-full rounded-xl border border-shodh-border-subtle bg-shodh-surface px-4 py-3 text-body flex flex-col gap-3">
      {message.image && (
        <img
          src={message.image}
          alt={tr('ask.askView.imageYouAdded')}
          className="max-w-full max-h-[400px] object-contain rounded-lg border border-shodh-border self-start"
        />
      )}
      <MessageContentRenderer content={message.content} hits={[]} onOpenCitation={() => undefined} />
    </div>
  );
}

const NONE_LISTED: readonly TranscriptStep[] = [];

/**
 * The Ask screen: empty state with a centered composer, or the conversation
 * (centred 800px column) with a floating composer and a source preview
 * slide-over.
 */
export function AskView({ sources, searched, llmStatus, onNavigate, onAddFolder, onShowAround, onPickImage, onPasteImage, isDraggingFile = false, dropHandlers, draftRequest = null, onDraftApplied, topBarSlot = null }: AskViewProps) {
  const { theme } = useTheme();
  const session = useChatSession();
  const { messages, isStreaming, streamingConversationId, sideRun, send, retry, continueAnswer, cancel, steer, approve, approveAll, setRuntimeInstalled, updateMessage } = session;
  const focus = useFocus();

  // Kept per conversation outside this view, which unmounts on every view switch.
  const [draft, setDraft] = useDraft(session.activeConversationId);
  // Text read from images, sent with the next question as the user's own context.
  const attachments = useImageAttachments(session.activeConversationId);
  // The file the next question is about ("Ask about this file"): its search limit.
  // "About <file>": the file stays the chat's search limit until its chip is removed.
  const saveAboutFile = useCallback((file: ConversationFile | null) => {
    const id = session.activeConversationId;
    if (id) session.updateConversationMeta(id, { aboutFile: file ?? undefined }, file ? 'The file this chat is about' : 'Removing the file');
  }, [session.activeConversationId, session.updateConversationMeta]);
  const fileScope = useChatFileScope(session.activeConversationId, session.activeConversation?.aboutFile, saveAboutFile);
  const aboutFile = fileScope.file;
  const [preview, setPreview] = useState<PreviewTarget | null>(null);
  const [openArtifactId, setOpenArtifactId] = useState<string | null>(null);
  const previewTriggerRef = useRef<HTMLElement | null>(null);
  const composerRef = useRef<AgentComposerHandle>(null);
  const scrollerRef = useRef<HTMLDivElement>(null);
  // The composer floats over the end of the conversation; the conversation
  // keeps that much room below its last answer (the composer grows with a
  // wrapped toolbar, notices and long drafts), so nothing hides behind it.
  // A callback ref: the composer mounts after the first render (while the
  // conversation loads), so measuring starts whenever it appears.
  const [composerArea, setComposerArea] = useState<HTMLDivElement | null>(null);
  const [composerSpace, setComposerSpace] = useState(COMPOSER_SPACE_FALLBACK);
  useLayoutEffect(() => {
    if (!composerArea || typeof ResizeObserver === 'undefined') return;
    const measure = () => setComposerSpace(Math.ceil(composerArea.getBoundingClientRect().height) + COMPOSER_GAP);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(composerArea);
    return () => observer.disconnect();
  }, [composerArea]);

  // Start the agent runtime while the question is being typed (it is not
  // started with the app); once per draft, and again after a mode or
  // conversation change since those use another session.
  const { prewarm } = session;
  const hasDraft = draft.trim().length > 0;
  useEffect(() => {
    if (hasDraft) prewarm();
  }, [hasDraft, prewarm]);

  // "Include this source when answering": the same options as the dock's replies.
  const sendOptions: SendOptions = useSendOptions(sources);

  // What the answer works on (Research, Code, Creator) and its permission, per
  // conversation: one hook for Ask and both floating chats.
  const modes = useConversationModes();
  const mode = modes.conversationMode;
  const codeModeEnabled = modes.codeAvailable;
  const agentMode: AgentMode | null = modes.agentMode;
  const changeAgentMode = modes.changeAgentMode;
  const cycleAgentMode = modes.cycle;
  // Mode and model stay as they are while an answer runs (Stop, then change them).
  const runLock = isStreaming ? RUN_LOCKED_REASON : null;
  const { sendKey } = useSendKey();
  const codeWorkspaceId = mode === 'code' ? session.activeConversation?.workspaceId ?? null : null;
  const diagramHost = useMemo(() => ({ codeWorkspaceId }), [codeWorkspaceId]);
  // The code folder's state (Code mode): its problem blocks Send; its branch shows in the top bar.
  const codeStatus = useCodeStatus(session.activeConversationId, session.activeConversation?.workspaceId ?? null, mode, isStreaming);
  const codeProblem = codeStatus.status?.problem ?? null;
  const { setStatus: setCodeStatus } = codeStatus;
  const clearCodeBranch = useCallback(() => setCodeStatus(prev => (prev ? { ...prev, branch: null } : prev)), [setCodeStatus]);
  // "Approve plan · <mode>": the mode changes first; the approval is sent once the
  // conversation answers in that mode, so the plan never runs in Plan mode's session.
  const [planApproval, setPlanApproval] = useState<{ conversationId: string; mode: AgentMode } | null>(null);
  const approvePlan = useCallback((next: AgentMode) => {
    const id = session.activeConversationId;
    if (!id) return;
    changeAgentMode(next);
    setPlanApproval({ conversationId: id, mode: next });
  }, [session.activeConversationId, changeAgentMode]);

  const busyElsewhere = (streamingConversationId !== null && !isStreaming) || sideRun !== null;
  // A question asked before the search models and the answer engine are in place
  // waits for them (and starts their download) instead of failing.
  const queued = useQueuedQuestion(session.activeConversationId);
  const blocked = sendBlock({
    waiting: queued.waiting,
    agentMode,
    sideRunLabel: sideRun?.label ?? null,
    busyElsewhere,
    conversationMode: mode,
    codeModeEnabled,
    codeProblem,
    streaming: isStreaming,
  });
  const blockedReason = blocked?.reason ?? null;
  // "Turn on Code mode" beside the reason: the same setting as Settings → Privacy,
  // turned on by the user's click (the agent cannot call it).
  const [turningOnCode, setTurningOnCode] = useState(false);
  const turnOnCodeMode = useCallback(() => {
    setTurningOnCode(true);
    setCodeMode(true)
      .catch((error: unknown) => {
        notify.error('Code mode could not be turned on', {
          description: error instanceof Error ? error.message : String(error),
        });
      })
      .finally(() => setTurningOnCode(false));
  }, []);
  const blockedAction = blocked?.fix === 'turnOnCodeMode'
    ? { label: 'Turn on Code mode', onClick: turnOnCodeMode, busy: turningOnCode }
    : null;

  // Whether there is anything to search, as the sources chip reads it
  // (`librarySourcesChip`), so the empty state never shows beside "All sources · N".
  const hasSources = searched.hasSources;
  // Starter questions fit the library: papers get methods, results and
  // comparisons. Read again when the sources change (a folder added or
  // finished indexing); the general questions show until it is known.
  const [libraryKind, setLibraryKind] = useState<LibraryKind | null>(null);
  const readySourcesKey = sources.filter(s => s.status === 'ready').map(s => s.id).join('|');
  const showStarters = messages.length === 0 && hasSources;
  useEffect(() => {
    if (!showStarters) return;
    let cancelled = false;
    invoke<unknown>('library_profile')
      .then(profile => {
        if (!cancelled) setLibraryKind(readLibraryKind(profile));
      })
      .catch(() => {
        // The index is not open yet or could not be read: keep the general questions.
      });
    return () => {
      cancelled = true;
    };
  }, [showStarters, readySourcesKey]);
  // In a workspace chat, answers search only the workspace's sources unless "Search all my
  // library" is on for the next question (it switches off again once that is sent).
  const { byId: workspaceById } = useWorkspaces();
  const workspaceName = useCallback((id: string) => workspaceById(id)?.name, [workspaceById]);
  const workspace = workspaceById(session.activeConversation?.workspaceId);
  const [searchAll, setSearchAll] = useSearchAll(session.activeConversationId);

  // Reset per-conversation UI when the conversation changes.
  const conversationId = session.activeConversationId;
  useEffect(() => {
    setPreview(null);
    setOpenArtifactId(null);
    setSearchAll(false);
    setFindOpen(false);
    setFindIndex(null);
    setRevealIndex(null);
  }, [conversationId]);

  // The conversation is windowed (ConversationLog): only the messages in
  // view are mounted. These keep a message mounted wherever the view is.
  const [findOpen, setFindOpen] = useState(false);
  const [findIndex, setFindIndex] = useState<number | null>(null);
  const [revealIndex, setRevealIndex] = useState<number | null>(null);
  const [focusedIndex, setFocusedIndex] = useState<number | null>(null);
  const previewIndex = useMemo(
    () => (preview ? messages.findIndex(m => m.id === preview.messageId) : -1),
    [preview, messages],
  );
  const keepMounted = useMemo(
    () => [focusedIndex, previewIndex, findIndex, revealIndex],
    [focusedIndex, previewIndex, findIndex, revealIndex],
  );
  // The scroller as state: the window attaches to it once it is in the document.
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const setScrollerRef = useCallback((el: HTMLDivElement | null) => {
    scrollerRef.current = el;
    setScroller(el);
  }, []);
  const windowRef = useRef<ConversationLogHandle>(null);

  // The conversation's scrollbar: the question rail sits left of it, in the gutter wide
  // blocks leave.
  const [hostBox, setHostBox] = useState({ width: 0, scrollbar: 0 });
  useEffect(() => {
    if (!scroller) return;
    const measure = () => {
      const width = scroller.clientWidth;
      const scrollbar = scroller.offsetWidth - scroller.clientWidth;
      setHostBox(prev => (prev.width === width && prev.scrollbar === scrollbar ? prev : { width, scrollbar }));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(scroller);
    return () => observer.disconnect();
  }, [scroller]);

  // The message holding keyboard focus stays mounted while it is scrolled away.
  const onFocusIn = useCallback((e: React.FocusEvent<HTMLDivElement>) => {
    const item = (e.target as HTMLElement).closest<HTMLElement>(`[${MESSAGE_INDEX_ATTR}]`);
    setFocusedIndex(item ? Number(item.getAttribute(MESSAGE_INDEX_ATTR)) : null);
  }, []);
  const onFocusOut = useCallback((e: React.FocusEvent<HTMLDivElement>) => {
    if (!(e.relatedTarget instanceof Node) || !e.currentTarget.contains(e.relatedTarget)) setFocusedIndex(null);
  }, []);

  /** Bring the message at `index` into view and return its element once mounted. */
  const revealMessage = useCallback(async (index: number): Promise<HTMLElement | null> => {
    // The window may still be loading (first conversation with messages).
    for (let frame = 0; frame < 120 && !windowRef.current; frame++) {
      await new Promise(resolve => requestAnimationFrame(resolve));
    }
    return windowRef.current ? windowRef.current.reveal(index) : null;
  }, []);

  // Ctrl+F finds in the whole conversation (unmounted answers included), in
  // place of the browser's find, which only sees what is mounted. Dialogs
  // over the conversation (source preview, palette, pop-out) keep their own.
  useEffect(() => {
    if (messages.length === 0) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!matchesShortcut(e, 'findInChat')) return;
      const target = e.target instanceof Element ? e.target : null;
      if (target?.closest(`[role="dialog"], [aria-modal="true"], ${FOCUS_OVERLAY_SELECTOR}`)) return;
      e.preventDefault();
      setFindOpen(true);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [messages.length]);
  const firstVisibleIndex = useCallback(() => windowRef.current?.firstVisibleIndex() ?? 0, []);

  // The question dots rail: one dot per question, the one in view filled (read once a
  // frame while the conversation scrolls).
  const questions = useMemo(() => railQuestions(messages), [messages]);
  const [inView, setInView] = useState(0);
  useEffect(() => {
    if (!scroller) return;
    let frame = 0;
    const update = () => {
      frame = 0;
      setInView(windowRef.current?.firstVisibleIndex() ?? 0);
    };
    const onScroll = () => {
      if (!frame) frame = requestAnimationFrame(update);
    };
    scroller.addEventListener('scroll', onScroll, { passive: true });
    frame = requestAnimationFrame(update);
    return () => {
      scroller.removeEventListener('scroll', onScroll);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [scroller, messages.length, conversationId]);
  const jumpToQuestion = useCallback((index: number) => {
    void revealMessage(index);
  }, [revealMessage]);
  const closeFind = useCallback(() => {
    setFindOpen(false);
    setFindIndex(null);
    composerRef.current?.focus();
  }, []);

  // Messages already shown do not rise again when they remount (window
  // scrolls); new ones, and those of a conversation as it opens, do.
  const shownRef = useRef<{ conversationId: string | null; ids: Set<string> }>({ conversationId: null, ids: new Set() });
  const wasShown = useCallback((id: string) => shownRef.current.ids.has(id), []);
  useEffect(() => {
    if (shownRef.current.conversationId !== conversationId) {
      shownRef.current = { conversationId, ids: new Set() };
    }
    for (const m of messages) shownRef.current.ids.add(m.id);
  }, [messages, conversationId]);

  // "Go to message" from the gallery: scroll to that answer once it is shown.
  const [reveal, setReveal] = useState<MessageReveal | null>(() => pendingReveal());
  const revealTimerRef = useRef<{ timer: number; target: HTMLElement } | null>(null);
  useEffect(() => subscribeReveal(setReveal), []);
  useEffect(() => () => {
    const shown = revealTimerRef.current;
    if (shown) {
      window.clearTimeout(shown.timer);
      delete shown.target.dataset.revealed;
    }
  }, []);
  useEffect(() => {
    if (!reveal || reveal.conversationId !== conversationId) return;
    const index = messages.findIndex(m => m.id === reveal.messageId);
    if (index < 0) {
      // The view may still show the previous conversation's messages: wait
      // while the stored conversation has the answer.
      const stored = session.activeConversation?.id === reveal.conversationId ? session.activeConversation.messages : null;
      if (!stored || stored.some(m => m.id === reveal.messageId)) return;
      clearReveal(reveal);
      setReveal(null);
      notify.info('That answer is no longer in this conversation');
      return;
    }
    clearReveal(reveal);
    setReveal(null);
    setRevealIndex(index);
    void revealMessage(index).then(item => {
      const target = item?.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(reveal.messageId)}"]`) ?? item;
      if (!target) return;
      target.scrollIntoView({ block: 'start', behavior: scrollBehavior() });
      target.setAttribute('tabindex', '-1');
      target.focus({ preventScroll: true });
      const previous = revealTimerRef.current;
      if (previous) {
        window.clearTimeout(previous.timer);
        delete previous.target.dataset.revealed;
      }
      target.dataset.revealed = 'true';
      revealTimerRef.current = {
        target,
        timer: window.setTimeout(() => {
          delete target.dataset.revealed;
          revealTimerRef.current = null;
          setRevealIndex(null);
        }, REVEAL_HIGHLIGHT_MS),
      };
    });
  }, [reveal, conversationId, messages, session.activeConversation, revealMessage]);

  const latest = useMemo(() => latestTranscript(messages), [messages]);
  const liveTranscript = isStreaming && latest && isLive(latest) ? latest : null;
  // What was remembered or learned from each turn, read live by the answer's run id.
  const turnIds = useMemo(() => turnIdsOf(messages.flatMap(m => runIdsOf(m.transcript))), [messages]);
  const turnMemories = useTurnMemories(conversationId, turnIds);
  const waitingStep = liveTranscript ? pendingApproval(liveTranscript) : null;
  const waitingStepId = waitingStep?.id ?? null;
  // Several at once are one list, with one yes that only a press on it gives.
  const asked = useAsked(latest);
  const listed = liveTranscript ? asked.items : NONE_LISTED;
  const alone = listed.length > 0 ? null : waitingStep;
  const sampleApproval = useSampleApproval();

  // Esc makes the voice quiet; when none is heard, it denies a pending approval or else
  // interrupts the running answer.
  // The source preview handles Esc first (capture phase) and marks it handled.
  useEffect(() => {
    if (!isStreaming) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      e.preventDefault();
      const heard = speech.get().phase === 'speaking';
      speech.quiet();
      if (heard) return;
      if (listed.length > 0) approveAll(listed.map(step => step.id), false);
      else if (waitingStepId) approve(waitingStepId, false);
      else cancel();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [isStreaming, cancel, approve, approveAll, listed, waitingStepId]);

  // The conversation shown now, read after the file check (a switch meanwhile cancels the send).
  const shownConversationRef = useRef(session.activeConversationId);
  shownConversationRef.current = session.activeConversationId;
  const checkingFileRef = useRef(false);
  const submit = useCallback(() => {
    const text = draft.trim();
    if (!text || isStreaming || busyElsewhere || checkingFileRef.current) return;
    // The typed words and the attached image text go out separately; both are kept
    // until the question is accepted.
    const conversationId = session.activeConversationId;
    const options = { ...sendOptions, searchAll: workspace !== null && searchAll };
    // Sends this conversation's composer as it is when it runs (a question waiting for
    // setup may be edited meanwhile); clears it only when the send was accepted.
    const sendComposer = (): boolean => {
      const current = composerDrafts.get(conversationId).trim();
      if (!current) return true;
      const queuedFile = composerFiles.get(conversationId);
      const attached = composerAttachments.get(conversationId);
      const accepted = send(
        current,
        limitedToFiles(options, queuedFile ? [queuedFile.path] : []),
        { attachedContext: attachedContextOf(attached) },
      );
      if (!accepted) return false;
      // Whoever asks has found the way: the welcome is not offered again.
      firstUseStore().dismiss('welcome');
      composerDrafts.set(conversationId, '');
      composerAttachments.consume(conversationId, attached);
      // The chat stays about the file (its chip and the conversation keep it).
      if (queuedFile) fileScope.keep(queuedFile);
      return true;
    };
    // Before Shodh is ready the question waits for setup, and is sent from wherever the
    // user is then.
    if (queued.hold(sendComposer)) return;
    // A question about a file goes with the file as its search limit, not in its text.
    const file = composerFiles.get(conversationId);
    const go = () => {
      if (!sendComposer()) return;
      setSearchAll(false);
      composerRef.current?.focus();
    };
    if (!file) {
      go();
      return;
    }
    // A file removed or renamed since it was chosen is said plainly, before the question
    // is sent to search nothing.
    checkingFileRef.current = true;
    void missingIndexedFiles([file.path])
      .then(missing => {
        if (shownConversationRef.current !== conversationId) return;
        if (missing.length === 0) go();
        else reportMissingFiles(missing, false, fileScope.remove);
      })
      .finally(() => {
        checkingFileRef.current = false;
      });
  }, [draft, isStreaming, busyElsewhere, send, sendOptions, workspace, searchAll, session.activeConversationId, queued.hold, fileScope]);

  // A plan approved in another mode is sent once the conversation answers in that mode
  // (the next render after the switch), as a question of the user's own.
  useEffect(() => {
    if (!planApproval) return;
    if (planApproval.conversationId !== session.activeConversationId) {
      setPlanApproval(null);
      return;
    }
    if (session.activeConversation?.agentMode !== planApproval.mode) return;
    setPlanApproval(null);
    if (isStreaming || busyElsewhere) return;
    if (send(PLAN_APPROVED_TEXT, sendOptions)) composerRef.current?.focus();
  }, [planApproval, session.activeConversationId, session.activeConversation?.agentMode, isStreaming, busyElsewhere, send, sendOptions]);

  // Change something on a Creator answer's finish card: the next request changes the build.
  const changeCreation = useCallback(() => {
    setDraft(CHANGE_DRAFT);
    composerRef.current?.focus();
  }, [setDraft]);

  const submitSteer = useCallback(() => {
    const text = draft.trim();
    if (!text || !isStreaming) return;
    if (!steer(text)) return;
    setDraft('');
    composerRef.current?.focus();
  }, [draft, setDraft, isStreaming, steer]);

  const { key: sayingKey, phase: saying } = useSpeech();
  // Talking into the draft (the composer shows the microphone it is given).
  const voice = useVoiceInput({
    text: draft,
    setText: setDraft,
    chat: session.activeConversationId,
    blocked: blockedReason !== null || (isStreaming && liveTranscript?.status !== 'running'),
    asks: waitingStepId !== null,
    send: isStreaming ? submitSteer : submit,
    offer: 'here',
  });
  const conversation = useConversation({
    text: draft,
    setText: setDraft,
    chat: session.activeConversationId,
    blocked: blockedReason !== null,
    starting: isStreaming && liveTranscript?.status !== 'running',
    asks: waitingStepId !== null,
    busy: isStreaming,
    send: isStreaming ? submitSteer : submit,
  });

  const approveWaiting = useCallback(() => {
    if (waitingStepId) approve(waitingStepId, true);
  }, [approve, waitingStepId]);

  // Edited artifacts are stored with the message that produced them.
  const saveArtifact = useCallback((artifactId: string, content: string) => {
    const owner = messages.find(m => Array.isArray(m.artifacts) && m.artifacts.some(a => a.id === artifactId));
    if (!owner || !owner.artifacts) return;
    updateMessage(owner.id, {
      artifacts: owner.artifacts.map(a => (a.id === artifactId ? { ...a, content } : a)),
    });
  }, [messages, updateMessage]);

  // "Cite N instead": the user moves a miscited claim's citation to the passage the check found
  // supporting it; the answer is saved with the conversation like any other edit. Read through a
  // ref so the callback stays the same while answers stream (every answer is memoised on it).
  const messagesRef = useRef(messages);
  messagesRef.current = messages;
  const [welcome, dismissWelcome] = useFirstUse('welcome');
  const correctionsRef = useRef(new CorrectionGuard());
  const citeInstead = useCallback(async (messageId: string, check: ClaimCheck): Promise<boolean> => {
    const rewriteOf = () => {
      const owner = messagesRef.current.find(m => m.id === messageId);
      return owner?.transcript && !isLive(owner.transcript) ? citeSuggested(owner.transcript, check) : null;
    };
    const rewrite = rewriteOf();
    const conversationId = session.activeConversationId;
    if (!rewrite || !conversationId) {
      notify.error('This citation could not be changed', { description: 'The statement is no longer in the answer as it was checked.' });
      return false;
    }
    const guard = correctionsRef.current;
    if (!guard.claim(messageId)) {
      notify.info(CORRECTION_BUSY);
      return false;
    }
    let outcome: CorrectionOutcome;
    try {
      // Audit first: the answer changes only once Activity has the record, and then from its
      // latest state, never over a change made in between.
      outcome = await applyAuditedCorrection(
        () => recordCitationCorrection(citationCorrection(rewrite, conversationId)),
        () => {
          const latest = rewriteOf();
          if (!latest || !sameCorrection(rewrite, latest)) return false;
          updateMessage(messageId, { content: answerText(latest.transcript), transcript: latest.transcript });
          return true;
        },
      );
    } finally {
      guard.release(messageId);
    }
    if (outcome === 'not_recorded') {
      notify.error(CORRECTION_NOT_RECORDED);
      return false;
    }
    if (outcome !== 'applied') {
      notify.error('This citation could not be changed', { description: 'The answer changed while the correction was recorded.' });
      return false;
    }
    // The flag and its button are gone; say what changed (toasts are a live region).
    notify.success(`Now cites passage ${check.suggested}`);
    return true;
  }, [updateMessage, session.activeConversationId]);

  const markRuntimeInstalled = useCallback(() => setRuntimeInstalled(true), [setRuntimeInstalled]);
  const openSettings = useCallback(() => onNavigate('settings'), [onNavigate]);
  const openMemorySettings = useCallback(() => {
    requestSettingsSection('memory');
    onNavigate('settings');
  }, [onNavigate]);

  const applyStarter = useCallback((prompt: string) => {
    setDraft(prompt);
    composerRef.current?.focus();
  }, [setDraft]);

  // A snippet (or other context) sent to the composer, e.g. "Add to chat":
  // appended to the draft, also when Ask mounts after the request.
  const insertContext = useCallback((text: string) => {
    setDraft(prev => appendToDraft(prev, text));
    requestAnimationFrame(() => composerRef.current?.focus());
  }, [setDraft]);
  useEffect(() => {
    const drain = () => {
      for (const insert of takePendingInserts()) {
        const file = insert.file;
        if (!file) {
          insertContext(insert.text);
          continue;
        }
        // Asking about another file replaces the question about the previous one, so the
        // text and the chip name the same file.
        const previous = composerFiles.get(conversationId);
        setDraft(current => replaceFilePrefix(current, previous, insert.text) ?? appendToDraft(current, insert.text));
        composerFiles.set(conversationId, { ...file, prefix: insert.text });
        requestAnimationFrame(() => composerRef.current?.focus());
      }
    };
    drain();
    return onWindowEvent<unknown>(COMPOSER_INSERT_EVENT, drain);
  }, [insertContext, setDraft, conversationId]);

  // A draft or file chosen before the conversations loaded belongs to the first one shown.
  useEffect(() => {
    if (!conversationId) return;
    composerDrafts.adoptUnassigned(conversationId);
    composerFiles.adoptUnassigned(conversationId);
  }, [conversationId]);

  // e.g. "Ask about this file" from the Library: prefill, then let the user finish the question.
  const appliedDraftSeq = useRef(0);
  useEffect(() => {
    if (!draftRequest || draftRequest.seq === appliedDraftSeq.current) return;
    appliedDraftSeq.current = draftRequest.seq;
    applyStarter(draftRequest.text);
    composerFiles.set(conversationId, draftRequest.file ? { ...draftRequest.file, prefix: draftRequest.text } : null);
    onDraftApplied?.();
  }, [draftRequest, applyStarter, onDraftApplied, conversationId]);

  const openSource = useCallback((messageId: string, hit: SearchHit, trigger: HTMLElement) => {
    previewTriggerRef.current = trigger;
    setPreview({ messageId, hit });
  }, []);

  // The agent asked to show a document (show_document).
  useNavigationTarget('document', target => {
    previewTriggerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setPreview({ messageId: AGENT_DOCUMENT_PREVIEW, hit: documentHit(target.path, target.page, target.passage) });
  });

  const openThread = useCallback((messageId: string, thread: FocusThread, trigger: HTMLElement) => {
    focus?.openFocus({
      target: thread.anchor.target,
      conversationId: thread.anchor.conversationId,
      parentMessageId: messageId,
      threadId: thread.id,
      trigger,
    });
  }, [focus]);

  const focusPreview = useCallback((trigger: HTMLElement) => {
    if (!focus || !preview) return;
    focus.openFocus({
      target: sourceTarget(preview.hit, sourceLabel(preview.hit)),
      conversationId,
      // A document the agent showed belongs to no answer: kept on the conversation.
      parentMessageId: preview.messageId === AGENT_DOCUMENT_PREVIEW ? null : preview.messageId,
      trigger,
    });
  }, [focus, preview, conversationId]);

  const summaryThreadExists = useCallback((summary: SideSummaryRef): boolean =>
    Boolean(conversationId && focus?.findThread(conversationId, summary.parentMessageId, summary.threadId)),
  [focus, conversationId]);

  const openSummaryThread = useCallback((summary: SideSummaryRef, trigger: HTMLElement) => {
    if (!focus || !conversationId) return;
    const thread = focus.findThread(conversationId, summary.parentMessageId, summary.threadId);
    if (!thread) return;
    focus.openFocus({
      target: thread.anchor.target,
      conversationId,
      parentMessageId: summary.parentMessageId,
      threadId: thread.id,
      trigger,
    });
  }, [focus, conversationId]);

  const closePreview = useCallback(() => {
    setPreview(null);
    const trigger = previewTriggerRef.current;
    previewTriggerRef.current = null;
    if (trigger && trigger.isConnected) trigger.focus();
  }, []);

  const handleRetry = useCallback((message: ChatMessage, fallback: FallbackRun | null = null) => {
    // A question about a file is retried only while the file is still indexed.
    const index = messagesRef.current.findIndex(m => m.id === message.id);
    const asked = index >= 0 ? messagesRef.current[questionIndexBefore(messagesRef.current, index)] : undefined;
    const files = asked?.aboutFiles ?? [];
    if (files.length === 0) {
      retry(message.id, sendOptions, fallback);
      return;
    }
    void missingIndexedFiles(files).then(missing => {
      if (missing.length === 0) retry(message.id, sendOptions, fallback);
      else reportMissingFiles(missing, true);
    });
  }, [retry, sendOptions]);

  const handleContinue = useCallback((message: ChatMessage) => {
    continueAnswer(message.id, sendOptions);
  }, [continueAnswer, sendOptions]);

  const previewSiblings = useMemo(() => {
    if (!preview) return [];
    const message = messages.find(m => m.id === preview.messageId);
    return message ? messageHits(message).filter(h => h.sourceFile === preview.hit.sourceFile) : [];
  }, [preview, messages]);

  const allArtifacts = useMemo(
    () => messages.flatMap(m => (Array.isArray(m.artifacts) ? m.artifacts : [])),
    [messages],
  );


  const composer = (autoFocus: boolean) => (
    <SnippetDropZone onInsert={insertContext}>
      <ControlBar />
      {(voice.offers || conversation.offers) && (
        <Suspense fallback={null}>
          <div className="mb-2">
            <ListenOffer
              conversation={!voice.offers}
              onClose={() => {
                voice.closeOffer();
                conversation.closeOffer();
              }}
            />
          </div>
        </Suspense>
      )}
      <AgentComposer
        id="ask-composer"
        ref={composerRef}
        value={draft}
        onChange={setDraft}
        onSubmit={submit}
        onSteer={submitSteer}
        onStop={cancel}
        onApprove={alone?.tier === 'write' && !onlyInItsPrompt(alone.approval?.preview) ? approveWaiting : undefined}
        running={isStreaming}
        canSteer={liveTranscript?.status === 'running'}
        approvalPending={waitingStepId !== null}
        blockedReason={blockedReason}
        blockedAction={blockedAction}
        placeholder={messages.length === 0 ? 'Ask about your files…' : 'Ask a follow-up…'}
        onCycleMode={conversationId && !isStreaming ? cycleAgentMode : undefined}
        sendKey={sendKey}
        approvalDock={alone?.approval ? (
          <ApprovalPrompt
            key={alone.id}
            approval={alone.approval}
            onDecide={(approved, forConversation, reviewToken) => approve(alone.id, approved, forConversation, reviewToken)}
          />
        ) : listed.length > 0 ? (
          <ApprovalGroup items={listed} onRemove={id => approve(id, false)} onDecide={approveAll} />
        ) : sampleApproval ? (
          <ApprovalPrompt approval={sampleApproval} onDecide={() => showSampleApproval(null)} />
        ) : asked.failed.length > 0 ? (
          <FailedApprovals steps={asked.failed} onDismiss={asked.dismissFailed} />
        ) : <MailNotice conversationId={conversationId} />}
        voice={{ supported: voice.supported, phase: voice.phase, toggle: voice.toggle, mark: <LevelMark /> }}
        conversation={{
          supported: conversation.supported,
          on: conversation.doing !== null,
          toggle: () => {
            voice.closeOffer();
            conversation.toggle();
          },
          view: conversation.doing && (
            <Suspense fallback={<div className="h-11" />}><ConversationWave doing={conversation.doing} compact={false} /></Suspense>
          ),
        }}
        talking={{ on: sayingKey !== null, stop: speech.quiet, esc: saying === 'speaking' || !isStreaming }}
        modeControl={(
          <ModePicker
            work={modes.work}
            permission={modes.permission}
            codeAvailable={codeModeEnabled}
            onPickWork={modes.pickWork}
            onPickPermission={changeAgentMode}
            answerRunning={isStreaming}
            lockedReason={runLock}
          />
        )}
        modelControl={<ModelChip answerRunning={isStreaming} onOpenSettings={() => onNavigate('settings')} lockedReason={runLock} />}
        onPickImage={onPickImage}
        onPasteImage={onPasteImage}
        attachments={(
          <>
            {aboutFile && <FileRefChip conversationId={session.activeConversationId} file={aboutFile} onRemove={fileScope.remove} />}
            <AttachmentChips conversationId={session.activeConversationId} attachments={attachments} />
          </>
        )}
        autoFocus={autoFocus}
      />
    </SnippetDropZone>
  );

  // The conversation's context in the top bar (Ask's slot, left of its actions): the Code
  // branch with Discard, the code map and the tools this chat can use.
  const topBarContext = topBarSlot && createPortal(
    <>
      {conversationId && codeStatus.status && (
        <CodeBranchChip
          conversationId={conversationId}
          status={codeStatus.status}
          answerRunning={isStreaming}
          onDiscarded={clearCodeBranch}
        />
      )}
      {mode === 'code' && codeWorkspaceId && <CodeMapChip workspaceId={codeWorkspaceId} />}
      <ToolsChip
        workspaceId={session.activeConversation?.workspaceId ?? null}
        mode={mode}
        answerRunning={isStreaming}
        onOpenSettings={section => {
          requestSettingsSection(section);
          onNavigate('settings');
        }}
      />
    </>,
    topBarSlot,
  );

  const dropOverlay = isDraggingFile && (
    <div
      className="ask-fade-in absolute inset-3 z-30 flex items-center justify-center rounded-[18px] border-2 border-dashed border-shodh-accent bg-shodh-ground/80 pointer-events-none"
      aria-hidden="true"
    >
      <div className="text-center">
        <p className="text-body-lg font-semibold text-shodh-text">{tr('ask.askView.dropToIndex')}</p>
        <p className="mt-1 text-small text-shodh-text-muted">{tr('ask.askView.pdfWordExcelPowerpointText')}</p>
      </div>
    </div>
  );

  const canRetry = streamingConversationId === null && sideRun === null;

  // A Today row's button. A stopped answer is gone on with as its own Continue does it, once
  // its conversation is the one shown.
  const [goOn, setGoOn] = useState<GoOnRequest | null>(null);
  const actOnToday = useCallback((row: TodayRow) => {
    if (row.kind === 'suggestions') {
      session.switchConversation(row.conversationId);
      requestReveal(row.conversationId, row.messageId);
    } else if (row.kind === 'stopped') {
      session.switchConversation(row.conversationId);
      setGoOn({ conversationId: row.conversationId, messageId: row.messageId });
    } else {
      openRow(row);
    }
  }, [session]);
  useEffect(() => {
    if (!goOn) return;
    const last = messages[messages.length - 1];
    const step = goOnStep(goOn, {
      conversationId: session.activeConversationId,
      stored: session.activeConversation?.messages.slice(-1)[0]?.id ?? null,
      shown: last?.id ?? null,
      free: canRetry,
    });
    if (step === 'wait') return;
    setGoOn(null);
    if (step === 'go' && last) handleContinue(last);
  }, [goOn, messages, session.activeConversationId, session.activeConversation, canRetry, handleContinue]);

  // A new Creator chat with the request in its message box, for the user to send.
  const buildInCreator = useCallback((request: string) => {
    const id = session.createConversation();
    confirmCreator(id);
    session.updateConversationMeta(id, { agentMode: 'creator' });
    composerDrafts.set(id, request);
  }, [session]);

  const renderMessage = (message: ChatMessage, index: number): React.ReactNode => {
    if (message.role === 'user') {
      const summary = message.sideSummary;
      if (summary) {
        return (
          <SideSummaryCard
            summary={summary}
            content={message.content}
            canOpen={summaryThreadExists(summary)}
            onOpen={openSummaryThread}
          />
        );
      }
      // What the message asked Shodh to remember, saved with its answer's run (or an
      // earlier try of it, before a Retry).
      const next = messages[index + 1];
      const asked = next?.role === 'assistant' ? linesOfRuns(turnMemories, runIdsOf(next.transcript), 'asked') : undefined;
      // What Shodh said and the user answered is shown quoted; other attached text as a chip.
      const quoted = (message.attachedContext ?? []).filter(item => item.origin === 'notice');
      const attached = (message.attachedContext ?? []).filter(item => item.origin !== 'notice');
      const bubble = (
        <div className="flex justify-end">
          <div className="max-w-[520px] min-w-0 px-4 py-2.5 rounded-[18px] bg-shodh-raised-2 text-body-lg leading-[1.55] text-shodh-text">
            {quoted.map((item, i) => (
              <blockquote key={i} data-testid="answered-notice" className="m-0 mb-1.5 ps-2.5 border-s-2 border-shodh-border-strong text-small text-shodh-text-secondary whitespace-pre-wrap break-words line-clamp-4" title={item.text.slice(0, 400)}>
                {item.text}
              </blockquote>
            ))}
            <UserText text={message.content} />
            {message.aboutFiles && message.aboutFiles.length > 0 && (
              <ul aria-label={tr('ask.askView.answerLimitedTo')} className="m-0 mt-2 p-0 list-none flex flex-wrap gap-1.5">
                {message.aboutFiles.map(path => (
                  <li
                    key={path}
                    className="inline-flex items-center gap-1.5 h-6 max-w-full px-2 rounded-full bg-shodh-surface text-caption text-shodh-text-secondary"
                  >
                    <FileText className="w-3 h-3 shrink-0 text-shodh-accent-text" aria-hidden="true" />
                    <span className="truncate">{fileNameOfPath(path)}</span>
                  </li>
                ))}
              </ul>
            )}
            {attached.length > 0 && (
              <ul aria-label={tr('ask.askView.sentWithThisQuestion')} className="m-0 mt-2 p-0 list-none flex flex-wrap gap-1.5">
                {attached.map((item, i) => (
                  <li
                    key={i}
                    title={item.text.slice(0, 400)}
                    className="inline-flex items-center gap-1.5 h-6 max-w-full px-2 rounded-full bg-shodh-surface text-caption text-shodh-text-secondary"
                  >
                    <FileText className="w-3 h-3 shrink-0 text-shodh-accent-text" aria-hidden="true" />
                    <span className="truncate">{attachmentLabel(item)}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </div>
      );
      if (!asked || asked.length === 0) return bubble;
      return (
        <div className="flex flex-col gap-1.5">
          {bubble}
          <TurnMemoryLines lines={asked} align="end" onReview={openMemorySettings} />
        </div>
      );
    }
    if (message.role === 'system') {
      return <SystemNotice message={message} />;
    }
    const isPreviewed = preview?.messageId === message.id;
    // What was learned from this turn (after the answer), or suggested from it.
    const learned = linesOfRuns(turnMemories, runIdsOf(message.transcript), 'learned');
    const answer = (
      <AssistantMessage
        conversationId={conversationId}
        message={message}
        question={index > 0 && messages[index - 1].role === 'user' ? messages[index - 1].content : null}
        activeCitation={isPreviewed ? preview.hit.number : null}
        activeFile={isPreviewed ? preview.hit.sourceFile : null}
        canRetry={canRetry}
        latest={index === messages.length - 1}
        onOpenSource={openSource}
        onOpenArtifact={setOpenArtifactId}
        onRetry={handleRetry}
        onContinue={handleContinue}
        onDecide={approve}
        onRuntimeInstalled={markRuntimeInstalled}
        onOpenSettings={openSettings}
        onOpenThread={openThread}
        onCiteInstead={citeInstead}
        workspaceName={workspaceName}
        agentMode={index === messages.length - 1 ? agentMode : null}
        modeActionsDisabled={index === messages.length - 1 && (isStreaming || busyElsewhere)}
        onApprovePlan={approvePlan}
        onSwitchMode={changeAgentMode}
        onChangeCreation={changeCreation}
      />
    );
    // The answer's status ("Done · model · $ · time") under the answer it belongs to; the
    // newest answer also carries what its run produced (design check, tokens saved) and the
    // memories waiting for review.
    const newest = index === messages.length - 1;
    const statusRow = message.transcript && (
      <div data-testid="answer-status" className="flex flex-wrap items-center gap-x-2 gap-y-1.5 min-w-0">
        <div className="min-w-0 flex-1">
          <StatusLine transcript={message.transcript} fallbackModel={newest && llmStatus.connected ? llmStatus.model : null} sendKey={sendKey} />
        </div>
        {newest && conversationId && mode === 'code' && (
          <TokensSavedChip
            conversationId={conversationId}
            answerRunning={isStreaming}
            onOpenActivity={() => onNavigate('activity')}
          />
        )}
        {newest && conversationId && (mode === 'code' || agentMode === 'creator') && (
          <DesignCheckChip
            conversationId={conversationId}
            workspaceId={agentMode === 'creator' ? null : codeWorkspaceId ?? null}
            creates={agentMode === 'creator'}
            answerRunning={isStreaming}
          />
        )}
        {newest && <SuggestionsBadge onOpen={openMemorySettings} />}
      </div>
    );
    // Finding K: a request to build a page or an app, answered in Ask, which cannot build
    // one. The card hands the user's words to a new Creator chat.
    const asked = index > 0 && messages[index - 1].role === 'user' ? messages[index - 1].content : null;
    const buildCard = asked && message.transcript && !isLive(message.transcript) && message.transcript.agentMode !== 'creator' && asksToBuild(asked) ? (
      <BuildInCreatorCard codeAvailable={codeModeEnabled} onBuild={() => buildInCreator(asked)} onOpenSettings={openSettings} />
    ) : null;
    if ((!learned || learned.length === 0) && !statusRow && !buildCard) return answer;
    return (
      <div className="flex flex-col gap-2">
        {answer}
        {buildCard}
        {statusRow}
        {learned && learned.length > 0 && <TurnMemoryLines lines={learned} align="start" onReview={openMemorySettings} />}
      </div>
    );
  };

  // A conversation that happened in Slack or Telegram: read-only, with Continue in Ask.
  const activeConversation = session.activeConversation;
  if (activeConversation?.source) {
    const continueInAsk = (conversation: NonNullable<typeof activeConversation>) => {
      const seed = continueSeed(conversation);
      if (seed) session.createSeededConversation(seed);
    };
    return <ConnectorConversationView conversation={activeConversation} onContinue={continueInAsk} />;
  }
  // A chat continued from one: what its first question carries.
  const seed = readSeed(activeConversation?.seed);
  const seedNotice = seed && activeConversation && seedGoesWithNextQuestion(seed, messages) && (
    <SeedNotice
      label={seed.label}
      connector={seed.connector}
      messages={seed.messages}
      onRemove={() => session.updateConversationMeta(activeConversation.id, { seed: undefined }, 'Removing the continued conversation')}
    />
  );

  // A new chat: the heading and what to try, above the message box. The box is the same
  // element, at the same place at the bottom, before and after the first message (UI
  // structure audit, rule 3): nothing the user just used moves when they send.
  const empty = messages.length === 0;
  // Known to be a new chat, not one whose messages are still being read. What Today has to say
  // shows under the welcome too; its offer to watch a folder waits, as the welcome has its own.
  const startScreen = empty && session.conversationsLoaded && (activeConversation?.messages.length ?? 0) === 0;
  const emptyChat = (
    // Placed from the top, by the window's height: what arrives below (Today) grows downward
    // and moves nothing already drawn.
    <div className="min-h-full flex items-start justify-center px-7 pb-6" style={{ paddingTop: EMPTY_CHAT_TOP }} data-testid="ask-empty">
      <div className="ask-rise w-full flex flex-col gap-7" style={{ maxWidth: TEXT_COLUMN_PX }}>
        {welcome ? (
          <WelcomeCard onShowAround={() => { dismissWelcome(); onShowAround(); }} onDismiss={dismissWelcome} />
        ) : (
          <h1 className="m-0 text-center text-display font-semibold tracking-[-0.01em] text-shodh-text">
            {tr('ask.askView.askAnythingAboutYourFiles')}
          </h1>
        )}
        <SetupCard brief waiting={queued.waiting} onCancelWaiting={queued.cancel} />
        {seedNotice}
        {welcome ? null : !hasSources ? (
          <div className="flex flex-col items-center gap-3 text-center">
            <p className="text-body text-shodh-text-muted">
              {tr('ask.askView.shodhAnswersFromTheFiles')}
            </p>
            <button
              type="button"
              onClick={() => onNavigate('library')}
              className={cn(
                'inline-flex items-center gap-2 h-9 px-4 rounded-[9px] bg-shodh-accent text-shodh-on-accent text-small font-semibold hover:bg-shodh-accent-hover transition-colors duration-micro',
                FOCUS_RING,
              )}
            >
              <FolderPlus className="w-4 h-4" aria-hidden="true" />
              {tr('ask.askView.addAFolder')}
            </button>
          </div>
        ) : (
          <ul className="grid grid-cols-1 sm:grid-cols-2 gap-2.5" aria-label={tr('ask.askView.starterQuestions')}>
            {starterPrompts(libraryKind).map(prompt => (
              <li key={prompt}>
                <button
                  type="button"
                  onClick={() => applyStarter(prompt)}
                  className={cn(
                    'w-full h-full text-start px-4 py-3 rounded-[14px] border border-shodh-border bg-shodh-surface text-body leading-snug text-shodh-text-secondary hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
                    FOCUS_RING,
                  )}
                >
                  {prompt}
                </button>
              </li>
            ))}
          </ul>
        )}
        {startScreen && (
          <Suspense fallback={null}>
            <TodayBlock hasFolder={sources.length > 0 || welcome} canGoOn={canRetry} onAct={actOnToday} onAddFolder={onAddFolder} />
          </Suspense>
        )}
      </div>
    </div>
  );

  return (
    <section aria-label={tr('ask.askView.ask')} className="relative h-full flex flex-col bg-shodh-ground" {...dropHandlers}>
      {dropOverlay}
      <div
        ref={setScrollerRef}
        onFocus={onFocusIn}
        onBlur={onFocusOut}
        className="flex-1 overflow-y-auto scrollbar-thin"
        // A new chat keeps the scrollbar's room, so rows that arrive later (Today) and need
        // it do not move the heading and starters sideways.
        style={{ paddingTop: CONVERSATION_TOP_PX, paddingBottom: composerSpace, scrollbarGutter: empty ? 'stable' : undefined }}
      >
        {empty ? emptyChat : (
        <DiagramHostContext.Provider value={diagramHost}>
          <Suspense fallback={null}>
            <ConversationLog
              ref={windowRef}
              scroller={scroller}
              conversationId={conversationId}
              messages={messages}
              keep={keepMounted}
              bottomSpace={composerSpace}
              wasShown={wasShown}
              renderMessage={renderMessage}
            />
          </Suspense>
        </DiagramHostContext.Provider>
        )}
      </div>

      {railShown(questions.length) && (
        <QuestionRail
          questions={questions}
          current={currentQuestion(questions, inView)}
          onJump={jumpToQuestion}
          // In the gutter right of the conversation, below the find box,
          // above the message box.
          style={{
            insetInlineEnd: hostBox.scrollbar + (COLUMN_GUTTER_PX - RAIL_WIDTH_PX) / 2,
            top: RAIL_TOP_PX,
            bottom: composerSpace,
          }}
        />
      )}

      {findOpen && (
        <div className="absolute top-3 end-6 z-20">
          <Suspense fallback={null}>
            <ConversationFind
              messages={messages}
              firstVisibleIndex={firstVisibleIndex}
              reveal={revealMessage}
              onTarget={setFindIndex}
              onClose={closeFind}
            />
          </Suspense>
        </div>
      )}

      <div ref={setComposerArea} className="absolute start-0 end-0 bottom-0 px-7 pt-10 pb-6 bg-gradient-to-b from-transparent via-shodh-ground via-[38%] to-shodh-ground pointer-events-none">
        <div className="mx-auto pointer-events-auto flex flex-col gap-2" style={{ maxWidth: TEXT_COLUMN_PX }} data-testid="ask-composer-dock">
          {/* A new chat shows the setup card whole, above; here it is the compact one. */}
          {!empty && <SetupCard compact waiting={queued.waiting} onCancelWaiting={queued.cancel} />}
          {/* A model known not to work is said here, before the send (rule 6). */}
          <ModelNotice />
          {composer(true)}
        </div>
      </div>
      {topBarContext}


      {preview && (
        // Text selected in the document is asked about in a side discussion on its answer.
        <div className="contents" data-ask-message-id={preview.messageId === AGENT_DOCUMENT_PREVIEW ? undefined : preview.messageId}>
          <Suspense fallback={null}>
            <SourcePreview
              key={preview.messageId}
              hit={preview.hit}
              siblings={previewSiblings}
              onSelectHit={hit => setPreview(p => (p ? { ...p, hit } : p))}
              onClose={closePreview}
              onOpenView={onNavigate}
              onFocus={focus ? focusPreview : undefined}
            />
          </Suspense>
        </div>
      )}

      {openArtifactId && allArtifacts.length > 0 && (
        <>
          <div
            className="ask-fade-in absolute inset-0 z-30 bg-black/35"
            onClick={() => setOpenArtifactId(null)}
            aria-hidden="true"
          />
          <div className="ask-slide-in absolute end-0 top-0 bottom-0 w-[55%] min-w-[360px] z-40 shadow-[-8px_0_30px_rgba(0,0,0,0.18)]">
            <Suspense fallback={<div className="h-full bg-shodh-surface" aria-busy="true" />}>
              <EnhancedArtifactPanel
                artifacts={allArtifacts}
                theme={theme}
                selectedArtifactId={openArtifactId}
                onSave={saveArtifact}
                onClose={() => setOpenArtifactId(null)}
              />
            </Suspense>
          </div>
        </>
      )}
    </section>
  );
}

export default AskView;
