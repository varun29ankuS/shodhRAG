import React, { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { DrawPace, drawAtPace } from './drawPace';
import { useConversations } from '../../hooks/useConversations';
import { ConversationsUnavailable } from './ConversationsUnavailable';
import type { ConversationMessage } from '../../hooks/useConversations';
import { notify } from '../../lib/notify';
import { normalizeViewTab, VIEW_TAB_LABELS } from '../../lib/viewTabs';
import type { ViewTab } from '../../lib/viewTabs';
import type { AgentEventEnvelope, NavigationTarget } from '../agent/events';
import { navigationFromEvent, publishTarget } from '../agent/navigation';
import { answerable } from '../agent/approvalList';
import { approvalGuard } from '../agent/approvalGuard';
import { outbox } from '../agent/outbox';
import { recordAnswerVisuals } from '../visuals/recording';
import {
  answerText,
  canContinue,
  initialTranscript,
  isLive,
  reduceAll,
} from '../agent/reducer';
import type { TranscriptAction, TranscriptState } from '../agent/reducer';
import { BUILT_IN_EVENT, isBuiltInWait, toAgentError, useTauriEvent } from '../agent/agentApi';
import { stopTarget } from '../agent/stopRun';
import { useAgentSession } from '../agent/useAgentSession';
import { useRuntimeSetup } from '../setup/runtimeSetupHost';
import type { BuiltInWait, ContinueFrom, HistoryTurn } from '../agent/agentApi';
import type { FocusThread } from '../focus/focusTypes';
import { metadataWithThreads, threadsFromMetadata } from '../focus/threadStore';
import { summaryPrompt } from '../focus/summary';
import { replayedContent, withContinuations } from './chatHistory';
import { isConnectorConversation, readSeed, seedGoesWithNextQuestion } from '../connectors/conversations';
import { shownSteer } from './imageAttachments';
import type { AttachedContext } from './imageAttachments';
import {
  fromStored,
  isPersistable,
  questionIndexBefore,
  questionMessage,
  retryOptions,
  scopeOf,
  startedAnswer,
  toStored,
} from './messageStore';
import type { SideSummaryRef } from '../focus/summary';
import { connectorFocus, requestConnectorPage } from '../connectors/navigation';
import {
  arrive,
  dropHeld,
  flush as flushMoves,
  followsBuildOpen,
  goThere,
  heldNavigationText,
  initialCoalescer,
  initialGate,
  offerNavigation,
  inConversation,
  typingActivity,
  viewOpened,
} from '../../lib/navigationGate';
import type { CoalescerState, Counted, GateState } from '../../lib/navigationGate';
import { announce } from '../../lib/announcer';
import { creationsApi, errorText } from '../artifacts/api';
import { hasEntryPage, showsBuiltPage, startsBuilding } from '../artifacts/model';
import { isConversing } from '../listen/conversing';
import type { ModelOverride } from '../modelPicker/modelTypes';
import type { ChatMessage, SendOptions } from './types';
import { creatorConfirmed, resolveAgentMode, suggestionIgnored } from '../agent/agentModes';
import { useDefaultAgentMode } from '../../hooks/useDefaultAgentMode';
import { onApprovalAnswered } from '../inbox/approvalBus';
import {
  appliesAtOnce,
  backendSavesTurn,
  changeMessages,
  changedSince,
  emptyView,
  loadConversation,
  publishMessage,
  saveStep,
  turnPresave,
  upsertById,
  withLiveRun,
} from './chatPersistence';
import type { PersistMode, PersistView } from './chatPersistence';
import { originOf, wireOrigin } from './messageOrigin';
import type { MessageOrigin } from './messageOrigin';

/**
 * The answer being produced. Events are queued and folded into the
 * transcript once per animation frame, so streaming never re-renders (and
 * re-parses markdown) per token.
 *
 * The window writes its question and the answer as it starts before the agent session
 * starts (`turnPresave`), so an app closed meanwhile shows the answer as interrupted, with
 * Retry. From the moment `agent_send` takes them with their turn the agent session saves
 * them (`savedByBackend`): the window only shows them, and reloads the conversation when
 * the backend says it changed. A request that ends otherwise (the session did not start,
 * the creation folder could not be made, the user stopped it first, the backend could
 * not save it) is saved by the window: the question and the failed answer.
 */
interface LiveRun {
  runId: string;
  conversationId: string;
  sessionId: string | null;
  message: ChatMessage;
  /** The question it answers (null for a retry of the latest answer, which asks the one before). */
  question: ChatMessage | null;
  /** The answer a retry replaces. */
  replaces: string | null;
  /** The agent session saves it (`backendSavesTurn`): `agent_send` took the turn and did not say it failed to save it. */
  savedByBackend: boolean;
  /** `agent_send` was called: the run is its session's, which a stop must reach. */
  sent: boolean;
  /** The user stopped it here. */
  stopped: boolean;
  queue: TranscriptAction[];
  frame: number | null;
  settled: boolean;
  /** A Creator answer's creation: the Artifacts tab opens on it when building starts. */
  creationId?: string | null;
  /** Its title, for the chip that offers its page to a user who is not watching. */
  creationTitle?: string;
  /** The Artifacts tab was opened (or offered) for this answer. */
  creationShown?: boolean;
  /** Its building steps (writes, edits, commands) so far: after each one the folder is checked for its page. */
  buildingSteps?: Set<string>;
}

/** The visible chat and what of it is still to be saved (see ./chatPersistence). */
type ViewState = PersistView<ChatMessage, ConversationMessage>;

/** Earlier turns replayed into a fresh agent session. */
const HISTORY_LIMIT = 10;

/**
 * Longest a question waits for its session to end an answer that was stopped (shown and
 * saved as stopped at once), so it is not refused because that answer is still ending.
 */
const STOP_WAIT_MS = 5_000;

/** An answer stopped here whose session may still be ending it. */
interface Stopping {
  sessionId: string;
  runId: string;
  /** Resolves when the run ended, the stop failed, or {@link STOP_WAIT_MS} passed. */
  ended: Promise<void>;
  end: () => void;
}

type ConversationsApi = ReturnType<typeof useConversations>;

/** One answer run with a fallback model: the override sent with `agent_start` and the model it replaces. */
export interface FallbackRun {
  override: ModelOverride;
  /** The failed model as runs name it (`provider/model`). */
  from: string;
  /** Display names of the failed model and of the fallback, for the line under the answer. */
  fromName?: string;
  toName?: string;
}

export interface SendExtra {
  /** A summary brought back from a side discussion. */
  sideSummary?: SideSummaryRef;
  /** Run this answer with a fallback model. */
  fallback?: FallbackRun | null;
  /**
   * Text the user attached (read from images): sent beside the typed words, which stay
   * what is learned from and checked (`agent_send`'s `attachedContext`).
   */
  attachedContext?: AttachedContext[];
  /**
   * The code review pane wrote the message, not the user (a check or a fix it sends):
   * it is shown and answered like any other, but never learned from or taken for the
   * user's own words, and every edit or write of its answer asks (`messageOrigin.ts`).
   */
  fromReview?: boolean;
}

/** What the rest of the app needs to know about the running answer. */
export interface LiveRunInfo {
  conversationId: string;
  messageId: string;
  transcript: TranscriptState;
}

/** A `navigated` event: the agent opened another view. */
export interface AgentNavigation {
  view: ViewTab;
  focus: string | null;
  /** What to show inside the view, if the event said. */
  target: NavigationTarget | null;
  /** Increases with every navigation, so repeats are distinguishable. */
  seq: number;
  /**
   * Open the conversation dock beside the view for this visit: a Creator build the
   * user just started opened the Artifacts tab, and they steer it from the chat.
   */
  openDock?: boolean;
}

/**
 * A move the assistant asked for, before it is followed (`lib/navigationGate`): a view
 * (null for the System status panel, which opens over the current view), what to show
 * in it, and the item's name for the chip.
 */
export interface HeldNavigation {
  view: ViewTab | null;
  focus: string | null;
  target: NavigationTarget | null;
  label: string | null;
  openDock?: boolean;
  /**
   * Followed only for a user watching `fromConversation` (`followsBuildOpen`): the page Creator
   * builds. Anyone else gets the chip, as when typing.
   */
  whenWatching?: boolean;
  fromConversation: string;
}

export interface ChatSessionValue {
  conversations: ConversationsApi['conversations'];
  /** The saved conversations were read: `conversations` is no longer loading. */
  conversationsLoaded: ConversationsApi['loaded'];
  activeConversationId: ConversationsApi['activeConversationId'];
  activeConversation: ConversationsApi['activeConversation'];
  createConversation: ConversationsApi['createConversation'];
  /** "Continue in Ask": a new chat carrying a connector conversation as context. */
  createSeededConversation: ConversationsApi['createSeededConversation'];
  switchConversation: ConversationsApi['switchConversation'];
  renameConversation: ConversationsApi['renameConversation'];
  deleteConversation: ConversationsApi['deleteConversation'];
  pinConversation: ConversationsApi['pinConversation'];
  updateConversationMeta: ConversationsApi['updateConversationMeta'];
  /** Move the chats of a deleted workspace to "No workspace" (in memory). */
  detachWorkspace: ConversationsApi['detachWorkspace'];

  /** Messages of the active conversation, including a live answer. */
  messages: ChatMessage[];
  /** True while an answer for the active conversation is running. */
  isStreaming: boolean;
  /** Conversation an answer is running for, if any (one at a time). */
  streamingConversationId: string | null;
  /** The running answer, for the activity tray and the dock. */
  liveRun: LiveRunInfo | null;
  /** Latest navigation requested by the agent. */
  navigation: AgentNavigation | null;
  /** A move held because the user was typing, with how many moves it stands for; the shell offers "Go there". */
  heldNavigation: Counted<HeldNavigation> | null;
  /** Follow the held navigation (the user clicked "Go there"). */
  goToHeldNavigation: () => void;
  /** Drop the held navigation (the user dismissed the chip). */
  dismissHeldNavigation: () => void;
  /** The user opened `view` themselves (a move held for it is spent). */
  noteViewOpened: (view: ViewTab) => void;
  /** Whether the agent runtime is installed (null until known). */
  runtimeInstalled: boolean | null;
  setRuntimeInstalled: (installed: boolean) => void;
  /**
   * Start the active conversation's agent session ahead of the question
   * (the user started typing one). Idempotent; never needed for correctness.
   */
  prewarm: () => void;

  /**
   * Post a message and run the agent on it. `extra.sideSummary` marks it as
   * a summary brought back from a side discussion. Returns whether the message
   * was accepted (false: empty, no conversation, or an answer is running);
   * decided at once, before the agent runs.
   */
  send: (text: string, options: SendOptions, extra?: SendExtra) => boolean;
  /**
   * Re-run the user prompt that produced `assistantMessageId`; with
   * `fallback`, that one answer runs with the fallback model.
   */
  retry: (assistantMessageId: string, options: SendOptions, fallback?: FallbackRun | null) => void;
  /**
   * Continue the latest answer, which Shodh closed during: a new answer below it goes on
   * from where it stopped (its finished steps, passages and text are kept).
   */
  continueAnswer: (assistantMessageId: string, options: SendOptions) => void;
  /**
   * Redirect the running answer; `attached` goes with the words, as with a question. False when
   * there is none to redirect yet: the words stay where they were typed.
   */
  steer: (text: string, attached?: AttachedContext[]) => boolean;
  /** Interrupt the running answer. */
  cancel: () => void;
  /** Answer a pending approval of the running answer (`forConversation`: allow what it offered for the session). */
  approve: (stepId: string, approved: boolean, forConversation?: boolean, reviewToken?: string) => void;
  /**
   * One answer to several pending approvals of the running answer, those named and no other:
   * each is sent by its own step id, and one that fails leaves the others as they are.
   */
  approveAll: (stepIds: readonly string[], approved: boolean) => void;
  /** Append a non-chat message (e.g. OCR or upload notices) to the active conversation. */
  appendMessage: (message: ChatMessage) => void;
  /**
   * Append a non-chat message to `conversationId`, visible or not (a notice of work
   * that started there before the person switched away).
   */
  appendMessageTo: (conversationId: string, message: ChatMessage) => void;
  updateMessage: (id: string, patch: Partial<ChatMessage>) => void;

  /** A side-thread question being answered; blocks main sends until it ends. */
  sideRun: SideRunInfo | null;
  /**
   * Reserve the single agent run for a side thread. False when an answer
   * (main or side) is already running.
   */
  claimSideRun: (info: SideRunInfo) => boolean;
  /** Give the run back; only the holder's `threadId` releases it. */
  releaseSideRun: (threadId: string) => void;
  /**
   * Change the side threads stored on a message, in the visible
   * conversation or in the background one it belongs to.
   */
  updateThreads: (conversationId: string, messageId: string, update: (threads: FocusThread[]) => FocusThread[]) => void;
  /** Change a conversation's side threads that have no parent message (stored on the conversation). */
  updateFocusThreads: ConversationsApi['updateFocusThreads'];
}

/** The side-thread answer that holds the run. */
export interface SideRunInfo {
  conversationId: string;
  threadId: string;
  /** What the question is about, e.g. "Revenue by quarter". */
  label: string;
}

/**
 * The chat session without what a running answer changes on every frame. What
 * does not show the answer itself reads this, so the window, its sidebar and
 * the view beside the chat are not drawn again for each piece of text.
 */
export type ChatShellValue = Omit<ChatSessionValue, 'messages' | 'liveRun'>;

const NO_MESSAGES: ChatMessage[] = [];

const ChatSessionContext = createContext<ChatSessionValue | null>(null);
const ChatShellContext = createContext<ChatShellValue | null>(null);

export function useChatShell(): ChatShellValue {
  const value = useContext(ChatShellContext);
  if (!value) {
    throw new Error('useChatShell must be used inside <ChatSessionProvider>');
  }
  return value;
}

/** The whole session, with the running answer: read it only to show that answer. */
export function useChatSession(): ChatSessionValue {
  const value = useContext(ChatSessionContext);
  if (!value) {
    throw new Error('useChatSession must be used inside <ChatSessionProvider>');
  }
  return value;
}

function newId(prefix: string): string {
  return `${prefix}-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
}

function historyOf(messages: readonly ChatMessage[]): HistoryTurn[] {
  // An answer Shodh closed during and the answer that continued it are one answer.
  return withContinuations(messages)
    .filter((m): m is ChatMessage & { role: 'user' | 'assistant' } => m.role === 'user' || m.role === 'assistant')
    // A failed answer's partial text is not an answer the model gave.
    .filter(m => m.content.trim().length > 0 && isPersistable(m) && m.transcript?.status !== 'error')
    .slice(-HISTORY_LIMIT)
    .map(m => ({ role: m.role, content: replayedContent(m) }));
}

export function ChatSessionProvider({ children }: { children: React.ReactNode }) {
  const conv = useConversations();
  const {
    activeConversationId,
    activeConversation,
    saveMessages,
    saveMessagesNow,
    savingPaused,
  } = conv;

  const [view, setView] = useState<ViewState>(() => emptyView<ChatMessage, ConversationMessage>());
  const [liveRun, setLiveRun] = useState<LiveRunInfo | null>(null);
  const [navigation, setNavigation] = useState<AgentNavigation | null>(null);
  // A navigation held while the user types ("The assistant opened X · Go there").
  const [heldNavigation, setHeldNavigation] = useState<Counted<HeldNavigation> | null>(null);
  const gateRef = useRef<GateState<HeldNavigation>>(initialGate());
  // The view on screen and the conversation shown, for the gate's build-open rule.
  const currentViewRef = useRef<ViewTab | null>(null);
  const activeConversationIdRef = useRef<string | null>(null);
  activeConversationIdRef.current = activeConversationId;
  const coalescerRef = useRef<CoalescerState<HeldNavigation>>(initialCoalescer());
  const flushTimerRef = useRef<number | null>(null);
  // Shared with first-run setup and the setup card (one status, one install).
  const { installed: runtimeInstalled, setInstalled: setRuntimeInstalled } = useRuntimeSetup();
  const [sideRun, setSideRun] = useState<SideRunInfo | null>(null);

  const liveRef = useRef<LiveRun | null>(null);
  const stoppingRef = useRef<Stopping | null>(null);
  // Read synchronously by send/retry/claim so two runs can never start in one tick.
  const sideRunRef = useRef<SideRunInfo | null>(null);
  const viewRef = useRef(view);
  viewRef.current = view;
  const activeConversationRef = useRef(activeConversation);
  activeConversationRef.current = activeConversation;
  // The latest `persist.seq` written; views at or below it need no save.
  const lastSavedSeqRef = useRef(0);
  // Messages changed while their answer was still running (a side thread opened on it):
  // written once it has settled.
  const deferredRef = useRef<Set<string>>(new Set());
  const loadedConvIdRef = useRef<string | null>(null);
  const navSeqRef = useRef(0);
  const switchConversationRef = useRef(conv.switchConversation);
  switchConversationRef.current = conv.switchConversation;

  /**
   * Save a view's unsaved changes to its conversation: only the messages this window
   * changed (a notice, an edit, a side thread), never its whole list, which would write
   * this window's copy over turns the agent session saved. The data and the "needs
   * saving" mark come from the same view, so a view from an older render writes only its
   * own changes and leaves newer ones due.
   */
  const saveView = useCallback((v: ViewState) => {
    const step = saveStep(v, lastSavedSeqRef.current, isPersistable, toStored);
    if (!step) return;
    const changed = changedSince(v.changed, lastSavedSeqRef.current);
    for (const id of deferredRef.current) changed.add(id);
    lastSavedSeqRef.current = step.seq;
    if (step.conversationId === null) return;
    const stored = step.messages.filter(m => changed.has(m.id));
    // A changed message still running is written once it has settled.
    const written = new Set(stored.map(m => m.id));
    deferredRef.current = new Set([...changed].filter(id => !written.has(id) && v.messages.some(m => m.id === id)));
    saveMessages(step.conversationId, stored, [], { immediate: step.immediate });
  }, [saveMessages]);

  // Each stored message restored once: a reload keeps the unchanged ones' objects
  // (`unchangedKept`), so only changed messages render (and parse markdown) again.
  const restoredRef = useRef(new WeakMap<ConversationMessage, ChatMessage>());
  const restore = useCallback((m: ConversationMessage): ChatMessage => {
    const cached = restoredRef.current.get(m);
    if (cached) return cached;
    const restored = fromStored(m);
    restoredRef.current.set(m, restored);
    return restored;
  }, []);

  /** What to show for `conversation` as stored: with the answer running in it, if any. */
  const shownMessages = useCallback((conversationId: string, stored: readonly ConversationMessage[]): ChatMessage[] => {
    const live = liveRef.current;
    const running = live && !live.settled && live.conversationId === conversationId ? live : null;
    return withLiveRun(stored.map(restore), running
      ? { message: running.message, question: running.question, replaces: running.replaces }
      : null);
  }, [restore]);

  // Load messages when the active conversation changes. A running answer for
  // that conversation is re-attached so it stays visible.
  // Layout effect: avoids painting one frame of the empty state on switch.
  useLayoutEffect(() => {
    if (!activeConversationId || activeConversationId === loadedConvIdRef.current) return;
    if (!activeConversation || activeConversation.id !== activeConversationId) return;
    // Changes not yet saved belong to the conversation being left.
    saveView(viewRef.current);
    loadedConvIdRef.current = activeConversationId;
    const loaded = shownMessages(activeConversationId, activeConversation.messages);
    setView(v => loadConversation(v, activeConversationId, loaded, {}));
  }, [activeConversationId, activeConversation, saveView, shownMessages]);

  // The visible conversation changed in the store (an answer the agent session saved, a
  // question from another device, an edit in another window): show it as stored, with
  // the answer still running in it and this window's changes not yet written.
  const reloaded = conv.reloaded;
  useEffect(() => {
    if (!reloaded || reloaded.id !== viewRef.current.conversationId) return;
    // Changes not yet saved are handed to the store first, so they stay shown.
    saveView(viewRef.current);
    const conversation = conv.getConversation(reloaded.id);
    if (!conversation) return;
    const loaded = shownMessages(reloaded.id, conversation.messages);
    setView(v => {
      if (v.conversationId !== reloaded.id) return v;
      // A change made since (a notice published in the same tick) stays, to be saved.
      const due = changedSince(v.changed, lastSavedSeqRef.current);
      const shown = v.messages.filter(m => due.has(m.id)).reduce((list, m) => upsertById(list, m), loaded);
      return loadConversation(v, reloaded.id, shown, {});
    });
  }, [reloaded, conv.getConversation, saveView, shownMessages]);

  // Persist after real mutations only (never on load), so switching
  // conversations does not bump `updatedAt` and reorder the sidebar.
  useEffect(() => {
    saveView(view);
  }, [view, saveView]);

  /**
   * Replace a message in the view if it belongs to the visible conversation.
   * `checkpoint`: the stored form to save while the message is still running.
   */
  const publish = useCallback((
    conversationId: string,
    message: ChatMessage,
    mode: PersistMode,
    checkpoint: ConversationMessage | null = null,
  ) => {
    if (viewRef.current.conversationId !== conversationId) return false;
    setView(v => publishMessage(v, conversationId, message, mode, checkpoint));
    return true;
  }, []);

  /**
   * The run ended. One the agent session took is saved by it (shown here; a side thread
   * opened on it while it ran is written now). One that ended before (it never started,
   * was stopped first, or the backend could not save it) is written by the window,
   * visible or not, without delay: its
   * question, the failed answer, and without the answer a retry replaced.
   */
  const settleRun = useCallback((live: LiveRun, message: ChatMessage) => {
    const { conversationId } = live;
    if (live.savedByBackend) {
      publish(conversationId, message, deferredRef.current.has(message.id) ? 'immediate' : 'none');
      return;
    }
    const shown = live.question ? [live.question, message] : [message];
    for (const m of shown) publish(conversationId, m, 'none');
    saveMessages(conversationId, shown.map(toStored), live.replaces ? [live.replaces] : [], { immediate: true });
  }, [publish, saveMessages]);

  /** Fold queued events into the live transcript; settle when the run ends. */
  const flush = useCallback((live: LiveRun) => {
    if (live.frame !== null) {
      cancelAnimationFrame(live.frame);
      live.frame = null;
    }
    if (live.settled || live.queue.length === 0) return;
    const actions = live.queue;
    live.queue = [];
    const prior = live.message.transcript ?? initialTranscript(live.runId, Date.now());
    const transcript = reduceAll(prior, actions);
    if (transcript === prior) return;
    outbox.follow(transcript.steps);
    const message: ChatMessage = { ...live.message, content: answerText(transcript), transcript };
    live.message = message;
    if (isLive(transcript)) {
      // Display only: the agent session saves the answer as it is checked (each check
      // round starts once the text it checks is complete) and when it ends.
      publish(live.conversationId, message, 'none');
      setLiveRun({ conversationId: live.conversationId, messageId: message.id, transcript });
      return;
    }
    // Diagrams, charts, equations and tables in agent answers render inline
    // (MessageContentRenderer) and open in the focus pop-out; they are not
    // extracted into side-panel artifacts.
    live.settled = true;
    if (liveRef.current === live) liveRef.current = null;
    setLiveRun(null);
    settleRun(live, message);
    // Its diagrams, charts, sketches, plots, simulations, equations and tables join the gallery.
    if (transcript.status === 'completed') {
      recordAnswerVisuals({ conversationId: live.conversationId, messageId: message.id, threadId: null, turnId: null }, message.content);
    }
  }, [publish, settleRun]);

  const paceRef = useRef(new DrawPace());
  const enqueue = useCallback((live: LiveRun, action: TranscriptAction, immediate = false) => {
    if (live.settled) return;
    live.queue.push(action);
    if (immediate) {
      flush(live);
    } else if (live.frame === null) {
      drawAtPace(live, paceRef.current, () => flush(live));
    }
  }, [flush]);

  // What the user types, for the navigation gate: an input event in a text field.
  useEffect(() => {
    const onInput = (event: Event) => typingActivity.note(event.target as HTMLElement | null, Date.now());
    document.addEventListener('input', onInput, true);
    return () => document.removeEventListener('input', onInput, true);
  }, []);

  /**
   * Go where the assistant asked: the view, the item inside it (scrolled to and
   * highlighted by the view that owns it), a connector's page, another
   * conversation, or the System status panel over the current view. Only ever
   * called through the gate (`deliver`, `goToHeldNavigation`).
   */
  const followNavigation = useCallback((nav: HeldNavigation) => {
    if (nav.view !== null) {
      navSeqRef.current += 1;
      setNavigation({ view: nav.view, focus: nav.focus, target: nav.target, seq: navSeqRef.current, openDock: nav.openDock });
    }
    if (nav.target?.kind === 'conversation') {
      // The run keeps streaming into its own conversation.
      switchConversationRef.current(nav.target.conversationId);
    } else if (nav.target) {
      publishTarget(nav.target);
    }
    // A connector named in the focus opens its page (a GitHub action highlights its repository).
    const page = nav.view === 'connectors' ? connectorFocus(nav.focus) : null;
    if (page) requestConnectorPage(page);
    if (nav.view !== null) window.dispatchEvent(new CustomEvent('switchTab', { detail: nav.view }));
    const where = nav.view === null ? null : VIEW_TAB_LABELS[nav.view];
    announce(
      where
        ? `Shodh opened ${where}${nav.label ? `: ${nav.label}` : ''}`
        : `Shodh opened ${nav.label ?? 'the system status'}`,
    );
  }, []);

  /**
   * The gate (lib/navigationGate): a move the coalescer let through is followed, or
   * held while the user types, so nothing moves under their hands. A held move
   * publishes nothing: no view, item or conversation changes until "Go there". The
   * chip is announced once, when it appears; later moves update it silently.
   */
  const deliver = useCallback((move: Counted<HeldNavigation>) => {
    const focused = typeof document === 'undefined' ? null : (document.activeElement as HTMLElement | null);
    const typing = typingActivity.isTyping(focused, Date.now());
    // The page Creator builds opens by itself only for a user watching it being made.
    const talk = inConversation({ held: isConversing() ? activeConversationIdRef.current : null, from: move.nav.fromConversation });
    const hold = typing || talk === 'wait' || (talk === 'asEver' && move.nav.whenWatching === true && !followsBuildOpen({
      view: currentViewRef.current,
      watchingConversation: move.nav.fromConversation === activeConversationIdRef.current,
      typing,
    }));
    const result = offerNavigation(gateRef.current, move, hold);
    gateRef.current = result.state;
    setHeldNavigation(result.state.held);
    if (result.appeared && result.state.held) {
      const { nav, count } = result.state.held;
      announce(`${heldNavigationText(nav.view === null ? null : VIEW_TAB_LABELS[nav.view], nav.label, count)}. Go there is in the title bar.`);
    }
    if (result.follow) followNavigation(result.follow);
  }, [followNavigation]);

  /**
   * Every move of the assistant comes here first: the coalescer folds a burst into
   * one move to its last target (lib/navigationGate), then hands it to the gate.
   */
  const offer = useCallback((nav: HeldNavigation) => {
    const now = Date.now();
    const result = arrive(coalescerRef.current, nav, nav.view, now);
    coalescerRef.current = result.state;
    if (result.emit) deliver(result.emit);
    const due = result.state.dueAt;
    if (due === null) return;
    if (flushTimerRef.current !== null) window.clearTimeout(flushTimerRef.current);
    flushTimerRef.current = window.setTimeout(() => {
      flushTimerRef.current = null;
      const flushed = flushMoves(coalescerRef.current, Date.now());
      coalescerRef.current = flushed.state;
      if (flushed.emit) deliver(flushed.emit);
    }, Math.max(0, due - now));
  }, [deliver]);

  useEffect(() => () => {
    if (flushTimerRef.current !== null) window.clearTimeout(flushTimerRef.current);
  }, []);

  const goToHeldNavigation = useCallback(() => {
    const result = goThere(gateRef.current);
    gateRef.current = result.state;
    setHeldNavigation(null);
    if (result.follow) followNavigation(result.follow);
  }, [followNavigation]);

  const dismissHeldNavigation = useCallback(() => {
    gateRef.current = dropHeld(gateRef.current);
    setHeldNavigation(null);
  }, []);

  /** The user opened `view` themselves: a move held for it is spent. */
  const noteViewOpened = useCallback((view: ViewTab) => {
    currentViewRef.current = view;
    const next = viewOpened(gateRef.current, view);
    if (next === gateRef.current) return;
    gateRef.current = next;
    setHeldNavigation(null);
  }, []);

  // A held move belongs to the conversation it came from: another one drops it.
  useEffect(() => {
    gateRef.current = dropHeld(gateRef.current);
    setHeldNavigation(null);
  }, [activeConversationId]);

  const onEnvelope = useCallback((envelope: AgentEventEnvelope) => {
    const { event } = envelope;
    // A stopped answer's run ended in its session: the next question goes ahead.
    const stopping = stoppingRef.current;
    if (stopping && event.type === 'run_finished' && event.runId === stopping.runId && envelope.sessionId === stopping.sessionId) {
      stopping.end();
    }
    const live = liveRef.current;
    if (!live || live.settled) return;
    if (event.runId !== live.runId) return;
    if (live.sessionId !== null && envelope.sessionId !== live.sessionId) return;
    if (event.type === 'navigated') {
      const nav = navigationFromEvent(event);
      const tab = normalizeViewTab(nav.view);
      if (nav.target?.kind === 'status') {
        // The System status panel opens over whatever view is shown.
        offer({ view: null, focus: null, target: nav.target, label: nav.label, fromConversation: live.conversationId });
      } else if (tab) {
        // The assistant showing a creation's page (open_artifact on the preview pane): the chat
        // floats over the page, open, so the user sees what it did and can steer.
        const openDock = nav.target?.kind === 'artifact' && nav.target.pane === 'preview';
        // The page this Creator answer builds (its design check, open_artifact on it): shown by
        // itself only to a user watching the build, as when it first opened.
        const ownPage = showsBuiltPage(nav.target, live.creationId ?? null);
        offer({ view: tab, focus: nav.focus, target: nav.target, label: nav.label, openDock, fromConversation: live.conversationId, ...(ownPage ? { whenWatching: true, fromConversation: live.conversationId } : {}) });
      }
    }
    // A Creator answer's page exists: Artifacts opens on its creation (the page live, files
    // filling in, progress), with the chat floating over it, for a user watching the build;
    // anyone else (another view, another conversation, typing) gets the chip, Go there. The
    // folder is checked after each finished building step, until its page is there.
    if (event.type === 'step_started' && live.creationId && !live.creationShown && startsBuilding(event.tool)) {
      (live.buildingSteps ??= new Set()).add(event.stepId);
    }
    if (event.type === 'step_finished' && event.ok && live.creationId && !live.creationShown && live.buildingSteps?.has(event.stepId)) {
      const creationId = live.creationId;
      creationsApi
        .files(creationId, null)
        .then(files => {
          if (live.creationShown || live.creationId !== creationId || !hasEntryPage(files)) return;
          const target: NavigationTarget = { kind: 'artifact', artifactId: live.creationId, version: null, pane: null };
          live.creationShown = true;
          offer({ view: 'artifacts', focus: null, target, label: live.creationTitle ?? null, openDock: true, whenWatching: true, fromConversation: live.conversationId });
        })
        .catch(error => console.error('The creation files could not be listed:', error));
    }
    // Lifecycle changes and the start of the answer's check are applied at
    // once; streamed content waits for the frame.
    if (event.type === 'approval_requested') approvalGuard.asked(event.stepId);
    if (event.type === 'run_started') outbox.moveOn(live.conversationId);
    enqueue(live, event, appliesAtOnce(event.type));
  }, [enqueue, offer]);

  const api = useAgentSession(onEnvelope);
  // The answer waits for a built-in model: it shows how far that is.
  const onBuiltIn = useCallback(({ conversationId, model }: BuiltInWait) => {
    const live = liveRef.current;
    if (live && !live.settled && live.conversationId === conversationId) enqueue(live, { type: 'local_model', model }, true);
  }, [enqueue]);
  useTauriEvent(BUILT_IN_EVENT, isBuiltInWait, onBuiltIn);

  // Release the frame callback on unmount.
  useEffect(() => () => {
    const live = liveRef.current;
    if (live && live.frame !== null) cancelAnimationFrame(live.frame);
    stoppingRef.current?.end();
  }, []);

  // The agent runtime is not started with the app or when a conversation
  // opens: it holds hundreds of megabytes. `prewarm` starts the active
  // conversation's session once the user begins typing a question, so it is
  // ready (or nearly) when they send; `send` starts it anyway.
  const instructions = activeConversation?.systemPrompt?.trim() || null;
  const activeMode = activeConversation?.mode ?? 'research';
  const activeWorkspaceId = activeConversation?.workspaceId ?? null;
  // The mode the conversation answers in: its own, else (a new conversation) the
  // default in Settings, else Ask. Null while the default is being read: nothing
  // starts on a guess.
  const defaultAgentMode = useDefaultAgentMode();
  const defaultAgentModeRef = useRef(defaultAgentMode);
  defaultAgentModeRef.current = defaultAgentMode;
  const activeHasMessages = (activeConversation?.messages.length ?? 0) > 0;
  const activeAgentMode = resolveAgentMode(
    activeConversation?.agentMode,
    activeHasMessages,
    defaultAgentMode,
    creatorConfirmed(activeConversationId),
  );
  const streaming = liveRun !== null;
  // A connector's conversation is read-only: no agent session for it.
  const activeReadOnly = isConnectorConversation(activeConversation);
  const prewarm = useCallback(() => {
    if (!activeConversationId || runtimeInstalled !== true || streaming || activeReadOnly || !activeAgentMode) return;
    // A Creator conversation's folder is made with its first request: nothing to start before it.
    if (activeAgentMode === 'creator' && !activeHasMessages) return;
    api.start(activeConversationId, instructions, null, null, { mode: activeMode, workspaceId: activeWorkspaceId, agentMode: activeAgentMode }).catch(error => {
      const failure = toAgentError(error);
      if (failure.code === 'runtime_missing') setRuntimeInstalled(false);
      // Other failures (no model configured, no code folder, …) surface when the user asks.
    });
  }, [api, activeConversationId, instructions, activeMode, activeWorkspaceId, activeAgentMode, activeHasMessages, runtimeInstalled, streaming, activeReadOnly]);

  // `origin`: who wrote `prompt` (`messageOrigin.ts`): only `typed` text is learned from;
  // `composed` for prompts the app builds; `review` for a fix or check from the code review.
  const runAgent = useCallback(async (
    conversationId: string,
    prompt: string,
    history: ChatMessage[],
    options: SendOptions | null,
    origin: MessageOrigin,
    fallback: FallbackRun | null = null,
    attachedContext: AttachedContext[] = [],
    priorRunIds: string[] = [],
    question: ChatMessage | null = null,
    replaces: string | null = null,
    continues: ContinueFrom | null = null,
  ) => {
    const runId = newId('run');
    // Saved from its start (`startedAnswer`) by the agent session when it takes the
    // question: an app closed before the answer ends shows it as interrupted, with Retry.
    const started = startedAnswer(
      newId('msg'),
      runId,
      Date.now(),
      fallback
        ? {
            from: fallback.from,
            kind: fallback.override.failure ?? 'other',
            automatic: fallback.override.automatic,
            fromName: fallback.fromName ?? null,
            toName: fallback.toName ?? null,
          }
        : null,
      priorRunIds,
      continues?.runId ?? null,
    );
    const { message } = started;
    const transcript = message.transcript as TranscriptState;
    const conversationNow = activeConversationRef.current?.id === conversationId ? activeConversationRef.current : null;
    // The mode this answer runs in, sent explicitly (Ask when nothing better is known)
    // and kept on the answer; a conversation without a mode of its own keeps this one
    // from now on, so a later change of the default never changes it.
    const agentMode = resolveAgentMode(conversationNow?.agentMode, history.length > 0, defaultAgentModeRef.current, creatorConfirmed(conversationId)) ?? 'ask';
    transcript.agentMode = agentMode;
    if (conversationNow && !conversationNow.agentMode) conv.updateConversationMeta(conversationId, { agentMode });
    // The answer as the agent session saves it when it takes the question (with its mode).
    const startedStored = toStored(message);
    const live: LiveRun = {
      runId,
      conversationId,
      sessionId: null,
      message,
      question,
      replaces,
      savedByBackend: false,
      sent: false,
      stopped: false,
      queue: [],
      frame: null,
      settled: false,
    };
    liveRef.current = live;
    publish(conversationId, message, 'none');
    setLiveRun({ conversationId, messageId: message.id, transcript });
    // Written now, while the session starts: an app closed before `agent_send` keeps the
    // question, and the answer comes back interrupted, with Retry. While saving is paused
    // nothing is written, and the question is sent without its turn: answered, not saved.
    const sendsTurn = !savingPaused();
    const presave = turnPresave(question ? toStored(question) : null, startedStored, replaces);
    const presaved = saveMessagesNow(conversationId, presave.messages, presave.removed);

    const conversation = activeConversationRef.current?.id === conversationId ? activeConversationRef.current : null;
    const conversationInstructions = conversation?.systemPrompt?.trim() || null;
    try {
      const mode = {
        mode: conversation?.mode ?? 'research',
        workspaceId: conversation?.workspaceId ?? null,
        agentMode,
      } as const;
      // Creator mode builds in the conversation's own folder, made fresh (and named)
      // from its first request; later requests keep it.
      if (agentMode === 'creator') {
        const creation = await creationsApi.prepare(conversationId, prompt).catch((error: unknown) => {
          throw new Error(errorText(error));
        });
        if (live.settled) return;
        live.creationId = creation.id;
        live.creationTitle = creation.title;
      }
      const sessionId = await api.start(conversationId, conversationInstructions, null, fallback?.override ?? null, mode);
      if (live.settled) return;
      live.sessionId = sessionId;
      setRuntimeInstalled(true);
      const workspaceId = conversation?.workspaceId ?? null;
      // A mode suggestion the user went on without is not made again in this conversation.
      const answers = history.flatMap(m => (m.transcript ? [{ agentMode: m.transcript.agentMode, steps: Object.values(m.transcript.steps) }] : []));
      // The question is in the store before the agent session writes the rest; an answer
      // stopped just before in this session has ended there, so this one is not refused.
      await presaved;
      const stopping = stoppingRef.current;
      if (stopping && stopping.sessionId === sessionId) await stopping.ended;
      if (live.settled) return;
      // From here the agent session saves the question and the answer: events arrive only
      // once it has saved the question, and one it cannot save is refused. A failure it did
      // not save says so (`turnSaved` absent), and this window saves it.
      live.savedByBackend = backendSavesTurn(sendsTurn, null);
      live.sent = true;
      try {
        await api.send(sessionId, prompt, runId, historyOf(history), {
          scope: scopeOf(options, workspaceId),
          ...wireOrigin(origin),
          attachedContext,
          priorRunIds,
          suggestionIgnored: suggestionIgnored(answers, agentMode),
          turn: sendsTurn
            ? {
                conversationId,
                question: question ? toStored(question) : null,
                answer: startedStored,
                replaces,
              }
            : null,
          continues,
        });
      } catch (error) {
        live.savedByBackend = backendSavesTurn(sendsTurn, toAgentError(error));
        // Stopped while it was being sent, and the backend did not save it: saved here, stopped.
        if (live.settled && !live.savedByBackend) settleRun(live, live.message);
        throw error;
      }
      // Stopped while the session was taking the question: the stop may have reached it
      // before the run started, so it is sent again now that the run is there (unless the
      // run has ended already).
      if (live.stopped && stoppingRef.current?.runId === runId) {
        api.abort(sessionId).catch(error => console.error('Interrupt failed:', toAgentError(error).message));
      }
    } catch (error) {
      const failure = toAgentError(error);
      if (failure.code === 'runtime_missing') setRuntimeInstalled(false);
      // A model that failed moments ago is not called again: its failure card shows at once.
      enqueue(live, {
        type: 'local_failed',
        error: failure.message,
        code: failure.code,
        atMs: Date.now(),
        model: failure.cooling?.model ?? null,
        providerError: failure.cooling?.providerError ?? null,
      }, true);
    }
  }, [api, enqueue, publish, settleRun, saveMessagesNow, savingPaused, setRuntimeInstalled, conv.updateConversationMeta]);

  const send = useCallback((text: string, options: SendOptions, extra?: SendExtra): boolean => {
    const content = text.trim();
    const conversationId = viewRef.current.conversationId;
    if (!content || !conversationId || liveRef.current || sideRunRef.current) return false;
    // The draft is sent: an empty composer no longer holds the assistant's moves, and a
    // move held for the last answer is spent.
    typingActivity.reset();
    gateRef.current = dropHeld(gateRef.current);
    setHeldNavigation(null);

    const history = viewRef.current.messages;
    const conversation = activeConversationRef.current?.id === conversationId ? activeConversationRef.current : null;
    // A connector's conversation is read-only: questions go to Slack or Telegram, or to a
    // chat continued from it.
    if (isConnectorConversation(conversation ?? { id: conversationId })) return false;
    const sideSummary = extra?.sideSummary;
    // A chat continued from a connector conversation carries it with its first question,
    // quoted (the user's typed words stay what is learned from and checked).
    const seed = readSeed(conversation?.seed);
    const carried = seed && seedGoesWithNextQuestion(seed, history)
      ? [{ origin: 'connector' as const, text: seed.text }]
      : [];
    const attachedContext = [...carried, ...(extra?.attachedContext ?? [])].filter(a => a.text.trim().length > 0);
    const userMessage = questionMessage(newId('msg'), content, new Date().toISOString(), options, {
      sideSummary,
      attachedContext,
      fromReview: extra?.fromReview === true,
    });
    const prompt = sideSummary ? summaryPrompt(sideSummary, content) : content;
    // Shown now; saved with its answer by the agent session when it takes it (or by this
    // window if the request fails before that).
    publish(conversationId, userMessage, 'none');
    conv.previewTitle(conversationId, content);

    // runAgent reports its own failures in the answer; acceptance is decided above.
    void runAgent(conversationId, prompt, history, options, originOf({ sideSummary, fromReview: extra?.fromReview }), extra?.fallback ?? null, attachedContext, [], userMessage);
    return true;
  }, [publish, runAgent, conv.previewTitle]);

  const retry = useCallback((assistantMessageId: string, options: SendOptions, fallback: FallbackRun | null = null) => {
    const { conversationId, messages } = viewRef.current;
    if (!conversationId || liveRef.current || sideRunRef.current) return;
    if (isConnectorConversation(activeConversationRef.current?.id === conversationId ? activeConversationRef.current : { id: conversationId })) return;
    const index = messages.findIndex(m => m.id === assistantMessageId);
    if (index < 0) return;
    const userIndex = questionIndexBefore(messages, index);
    if (userIndex < 0) return;
    const asked = messages[userIndex];
    const prompt = asked.sideSummary ? summaryPrompt(asked.sideSummary, asked.content) : asked.content;
    // A question about a file is asked about that file again, and only that file.
    const askedOptions = retryOptions(options, asked);

    if (index === messages.length - 1) {
      // Latest answer: replace it in place and re-run the same prompt. The replaced
      // tries' run ids stay with the answer, so what they saved (a request to remember,
      // which the retry finds kept) is still shown under the question.
      const replaced = messages[index].transcript;
      const priorRunIds = replaced ? [...(replaced.priorRunIds ?? []), replaced.runId] : [];
      // Hidden now; removed from the store when the new try is saved.
      setView(v => changeMessages(v, conversationId, ms => ms.filter(m => m.id !== assistantMessageId), 'none'));
      void runAgent(conversationId, prompt, messages.slice(0, userIndex), askedOptions, originOf(asked), fallback, asked.attachedContext ?? [], priorRunIds, null, assistantMessageId);
    } else {
      send(asked.content, askedOptions, {
        ...(asked.sideSummary ? { sideSummary: asked.sideSummary } : {}),
        ...(asked.attachedContext ? { attachedContext: asked.attachedContext } : {}),
        ...(asked.fromReview ? { fromReview: true } : {}),
        fallback,
      });
    }
  }, [runAgent, send]);

  const continueAnswer = useCallback((assistantMessageId: string, options: SendOptions) => {
    const { conversationId, messages } = viewRef.current;
    if (!conversationId || liveRef.current || sideRunRef.current) return;
    if (isConnectorConversation(activeConversationRef.current?.id === conversationId ? activeConversationRef.current : { id: conversationId })) return;
    // Only the latest answer, and only one Shodh closed during.
    const index = messages.length - 1;
    const stopped = messages[index];
    if (!stopped || stopped.id !== assistantMessageId || !stopped.transcript || !canContinue(stopped.transcript)) return;
    const userIndex = questionIndexBefore(messages, index);
    if (userIndex < 0) return;
    const asked = messages[userIndex];
    const prompt = asked.sideSummary ? summaryPrompt(asked.sideSummary, asked.content) : asked.content;
    // The app's words, never learned from; a question from the code review stays one.
    const origin = originOf(asked) === 'review' ? 'review' : 'composed';
    void runAgent(
      conversationId,
      prompt,
      messages.slice(0, userIndex),
      retryOptions(options, asked),
      origin,
      null,
      asked.attachedContext ?? [],
      [],
      null,
      null,
      { conversationId, runId: stopped.transcript.runId },
    );
  }, [runAgent]);

  const steer = useCallback((text: string, attached: AttachedContext[] = []): boolean => {
    const message = text.trim();
    const live = liveRef.current;
    if (!message || !live || live.settled || live.sessionId === null || live.message.transcript?.status !== 'running') return false;
    const sessionId = live.sessionId;
    const steerId = newId('steer');
    // The ids of the turn the steer becomes if the answer ended before it arrived; the
    // agent session saves that turn under them.
    const questionId = newId('msg');
    const answerId = newId('msg');
    enqueue(live, { type: 'local_steer', id: steerId, text: shownSteer(message, attached) }, true);
    api.steer(sessionId, message, steerId, { questionId, answerId }, attached)
      .then(runId => {
        if (runId === live.runId) return;
        // The answer finished before the steer arrived; the backend started
        // a new run for it. Show it as a new turn.
        const conversationId = live.conversationId;
        // What it answers stays apart from the user's own words, as with a question.
        const question: ChatMessage = { id: questionId, role: 'user', content: message, timestamp: new Date().toISOString(), ...(attached.length > 0 ? { attachedContext: attached } : {}) };
        const adopted: LiveRun = {
          runId,
          conversationId,
          sessionId,
          message: {
            id: answerId,
            role: 'assistant',
            content: '',
            timestamp: new Date().toISOString(),
            transcript: { ...initialTranscript(runId, Date.now()), status: 'running', sessionId },
          },
          question,
          replaces: null,
          savedByBackend: true,
          sent: true,
          stopped: false,
          queue: [],
          frame: null,
          settled: false,
        };
        if (liveRef.current && !liveRef.current.settled) return;
        liveRef.current = adopted;
        publish(conversationId, question, 'none');
        publish(conversationId, adopted.message, 'none');
      })
      .catch(error => notify.error('Could not steer the answer', { description: toAgentError(error).message }));
    return true;
  }, [api, enqueue, publish]);

  /**
   * Stop means stop: the answer settles as stopped at once, as the agent session saves it
   * when the stop reaches it (`agent_abort`), and nothing the run does after reaches it.
   * The session may take a moment to end the run: the next question waits for that
   * (`Stopping`, at most {@link STOP_WAIT_MS}), so it is not refused as busy.
   */
  const cancel = useCallback(() => {
    const live = liveRef.current;
    if (!live || live.settled) return;
    const { runId } = live;
    const target = stopTarget({ sessionId: live.sessionId, startKey: live.conversationId, sent: live.sent });
    live.stopped = true;
    enqueue(live, { type: 'local_interrupted', atMs: Date.now() }, true);
    // Not sent yet: there is no run to stop, and `runAgent` sends nothing now. A built-in
    // model that starts for it is not needed any more.
    if (target.kind === 'start') {
      api.stopStart(target.key).catch(error => console.error('Stopping the start failed:', toAgentError(error).message));
    }
    if (target.kind !== 'run') return;
    const { sessionId } = target;
    stoppingRef.current?.end();
    let timer: number | null = null;
    let end = () => {};
    const ended = new Promise<void>(resolve => {
      end = () => {
        if (timer !== null) window.clearTimeout(timer);
        timer = null;
        if (stoppingRef.current?.runId === runId) stoppingRef.current = null;
        resolve();
      };
    });
    const stopping: Stopping = { sessionId, runId, ended, end };
    stoppingRef.current = stopping;
    timer = window.setTimeout(end, STOP_WAIT_MS);
    api.abort(sessionId).catch(error => {
      console.error('Interrupt failed:', toAgentError(error).message);
      stopping.end();
    });
  }, [api, enqueue]);

  const approve = useCallback((stepId: string, approved: boolean, forConversation = false, reviewToken?: string) => {
    const live = liveRef.current;
    if (!live || live.settled || live.sessionId === null) return;
    if (!approvalGuard.answer(stepId, approved)) return;
    if (approved) outbox.left(stepId, live.conversationId, live.message.transcript?.steps[stepId]?.args);
    enqueue(live, { type: 'local_approval', stepId, approved }, true);
    api.approve(live.sessionId, stepId, approved, approved && forConversation, approved ? reviewToken : undefined)
      .catch(error => {
        outbox.unanswered(stepId);
        notify.error('The decision did not reach the agent', { description: toAgentError(error).message });
      });
  }, [api, enqueue]);

  const approveAll = useCallback((stepIds: readonly string[], approved: boolean) => {
    const live = liveRef.current;
    if (!live || live.settled || live.sessionId === null) return;
    const { sessionId } = live;
    const steps = live.message.transcript?.steps ?? {};
    const named = answerable(stepIds, approved, steps);
    if (named.length === 0 || !approvalGuard.answerAll(named, approved)) return;
    for (const stepId of named) enqueue(live, { type: 'local_approval', stepId, approved }, true);
    void Promise.allSettled(named.map(stepId => api.approve(sessionId, stepId, approved))).then(results => {
      const lost = results.flatMap((result, i) => (result.status === 'rejected' ? [{ step: steps[named[i]], reason: result.reason as unknown }] : []));
      if (lost.length === 0) return;
      notify.error('The decision did not reach the agent', {
        description: lost.map(({ step, reason }) => `${step.approval?.label ?? step.label}: ${toAgentError(reason).message}`).join('\n'),
      });
    });
  }, [api, enqueue]);

  // Answered in the Inbox: show the decision here too.
  useEffect(() => onApprovalAnswered(({ sessionId, stepId, approved }) => {
    const live = liveRef.current;
    if (!live || live.settled || live.sessionId !== sessionId) return;
    enqueue(live, { type: 'local_approval', stepId, approved }, true);
  }), [enqueue]);

  const appendMessage = useCallback((message: ChatMessage) => {
    const conversationId = viewRef.current.conversationId;
    if (!conversationId) return;
    publish(conversationId, message, 'debounced');
  }, [publish]);

  const appendMessageTo = useCallback((conversationId: string, message: ChatMessage) => {
    if (publish(conversationId, message, 'debounced')) return;
    saveMessages(conversationId, [toStored(message)], [], { immediate: true });
  }, [publish, saveMessages]);

  const updateMessage = useCallback((id: string, patch: Partial<ChatMessage>) => {
    setView(v => (v.conversationId === null
      ? v
      : changeMessages(v, v.conversationId, ms => ms.map(m => (m.id === id ? { ...m, ...patch } : m)), 'debounced')));
  }, []);

  const claimSideRun = useCallback((info: SideRunInfo) => {
    if (liveRef.current || sideRunRef.current) return false;
    sideRunRef.current = info;
    setSideRun(info);
    return true;
  }, []);

  const releaseSideRun = useCallback((threadId: string) => {
    if (sideRunRef.current?.threadId !== threadId) return;
    sideRunRef.current = null;
    setSideRun(null);
  }, []);

  const updateThreads = useCallback((conversationId: string, messageId: string, update: (threads: FocusThread[]) => FocusThread[]) => {
    const apply = (threads: FocusThread[] | undefined) => {
      const next = update(threads ?? []);
      return next.length > 0 ? next : undefined;
    };
    if (viewRef.current.conversationId === conversationId) {
      setView(v => changeMessages(
        v,
        conversationId,
        ms => ms.map(m => (m.id === messageId ? { ...m, threads: apply(m.threads) } : m)),
        'debounced',
      ));
      return;
    }
    // Background conversation: edit the stored message, keeping its other metadata.
    const stored = conv.getConversation(conversationId)?.messages.find(m => m.id === messageId);
    if (!stored) return;
    saveMessages(conversationId, [{
      ...stored,
      metadata: metadataWithThreads(stored.metadata, apply(threadsFromMetadata(stored.metadata)) ?? []),
    }]);
  }, [conv.getConversation, saveMessages]);

  const streamingConversationId = liveRun?.conversationId ?? null;

  const shell = useMemo<ChatShellValue>(() => ({
    conversations: conv.conversations,
    conversationsLoaded: conv.loaded,
    activeConversationId: conv.activeConversationId,
    activeConversation: conv.activeConversation,
    createConversation: conv.createConversation,
    createSeededConversation: conv.createSeededConversation,
    switchConversation: conv.switchConversation,
    renameConversation: conv.renameConversation,
    deleteConversation: conv.deleteConversation,
    pinConversation: conv.pinConversation,
    updateConversationMeta: conv.updateConversationMeta,
    detachWorkspace: conv.detachWorkspace,
    isStreaming: streamingConversationId !== null && streamingConversationId === conv.activeConversationId,
    streamingConversationId,
    navigation,
    heldNavigation,
    goToHeldNavigation,
    dismissHeldNavigation,
    noteViewOpened,
    runtimeInstalled,
    setRuntimeInstalled,
    prewarm,
    send,
    retry,
    continueAnswer,
    steer,
    cancel,
    approve,
    approveAll,
    appendMessage,
    appendMessageTo,
    updateMessage,
    sideRun,
    claimSideRun,
    releaseSideRun,
    updateThreads,
    updateFocusThreads: conv.updateFocusThreads,
  }), [conv, streamingConversationId, navigation, heldNavigation, goToHeldNavigation, dismissHeldNavigation, noteViewOpened, runtimeInstalled, prewarm, send, retry, continueAnswer, steer, cancel, approve, approveAll, appendMessage, appendMessageTo, updateMessage, sideRun, claimSideRun, releaseSideRun, updateThreads]);

  const messages = view.conversationId === conv.activeConversationId ? view.messages : NO_MESSAGES;
  const value = useMemo<ChatSessionValue>(() => ({ ...shell, messages, liveRun }), [shell, messages, liveRun]);

  return (
    <ChatShellContext.Provider value={shell}>
      <ChatSessionContext.Provider value={value}>
        {children}
        {conv.loadFailure && !conv.loadFailureSeen && (
          <ConversationsUnavailable notice={conv.loadFailure} onContinue={conv.acknowledgeLoadFailure} />
        )}
      </ChatSessionContext.Provider>
    </ChatShellContext.Provider>
  );
}
