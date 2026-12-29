import React, { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { ViewTab } from '../../lib/viewTabs';
import { RETIRED_DOCK_STORAGE_KEYS, dockLayout } from '../../lib/dockMode';
import type { DockLayout } from '../../lib/dockMode';
import type { AgentComposerHandle } from '../../features/agent/AgentComposer';
import { SnippetDropZone } from '../../features/research/SnippetDropZone';
import { appendToDraft } from '../../features/research/snippetModel';
import { SetupCard } from '../../features/setup/SetupCard';
import { matchesShortcut } from '../../lib/shortcuts';
import { runtimeSetupState, useRuntimeSetup } from '../../features/setup/runtimeSetupHost';
import { useChatSession } from '../../features/ask/ChatSessionContext';
import { useDraft } from '../../features/ask/useDraft';
import { AttachmentChips, FileRefChip } from '../../features/ask/AttachmentChips';
import { useDraftSubmit } from '../../features/dock/useDraftSubmit';
import type { OptionSource } from '../../features/ask/sendOptions';
import type { ChatMessage } from '../../features/ask/types';
import { useTheme } from '../../contexts/ThemeContext';
import { snapshotOf } from '../../lib/dockProtocol';
import type { DockAction } from '../../lib/dockProtocol';
import type { LinkHost } from '../../features/inbox/openLink';
import type { AttachedContext } from '../../features/ask/imageAttachments';
import { whenIdle } from '../../lib/whenIdle';
import { conversationTalk, isConversing, offerConversation, toggleConversation, useConversationOffer, useConversing } from '../../features/listen/conversing';
import { CAN_LISTEN } from '../../features/listen/listen';
import { AskHome } from './askHome';
import { DockPanel, blockedReasonOf } from './DockPanel';
import { useConversationModes } from '../../features/ask/useConversationModes';
import { ModelChip } from '../../features/modelPicker/ModelChip';
import { useDockModel } from '../../features/modelPicker/useModelLabel';
import { useSendKey } from '../../hooks/useSendKey';
import { RUN_LOCKED_REASON } from '../../features/agent/composerRow';
import type { DockModel } from './DockPanel';
import { MailNotice } from '../../features/agent/MailNotice';
import { mailWords } from '../../features/agent/mailOutcome';
import { foremost } from '../../features/agent/outbox';
import { useMails } from '../../features/agent/useOutbox';
import { speech, useSpeech } from '../../features/voice/voice';

function removeRetiredRecords() {
  try {
    RETIRED_DOCK_STORAGE_KEYS.forEach(key => window.localStorage.removeItem(key));
  } catch {
    // Storage unavailable (private mode): nothing was stored either.
  }
}

/** Grows with every new message, step and text segment: the unread measure. */
function activitySize(messages: readonly ChatMessage[]): number {
  let size = messages.length;
  for (const m of messages) size += m.transcript?.blocks.length ?? 0;
  return size;
}

/** Shodh on its feet and its bubble, loaded once the first page is drawn and the window idle. */
const loadBeside = async () => {
  const [{ BesideHost }, { createWalker }] = await Promise.all([import('../../features/beside/BesideHost'), import('../../lib/walk/walker')]);
  return { BesideHost, createWalker };
};

const ListenOffer = lazy(() => import('../../features/listen/ListenOffer'));

interface ConversationDockProps {
  activeTab: ViewTab;
  /** The Library's sources: replies search the included ones, as in Ask. */
  sources: readonly OptionSource[];
  /** Return to the Ask view (full conversation). */
  onExpand: () => void;
  /** The tour or the first setup runs: Shodh is in its card. */
  guided: boolean;
  /** The Library is read, and has nothing in it. */
  emptyLibrary: boolean;
  onAddFolder: () => void;
  /** Where "Show me" goes. */
  host: LinkHost;
}

/**
 * The active conversation while another view is open.
 *
 * Minimised it is Shodh itself, with what it is doing and an unread count beside it,
 * in the corner where it covers least of the page (`lib/dockPlacement`). A press on it
 * or Ctrl+J has it come with its bubble (`features/beside`). Expanded ("Open chat" there,
 * or the assistant opening a view for the user to watch) the same
 * box opens over the page (`AskBody`), kept below the page's toolbar, at every
 * window size: it never takes a column. Working on the page leaves it open; Esc in
 * it or Minimise collapses it. Layout rules live in `lib/dockMode`; the markup,
 * shared with the floating chat over the embedded preview, in `DockPanel`.
 */
export function ConversationDock({ activeTab, sources, onExpand, guided, emptyLibrary, onAddFolder, host }: ConversationDockProps) {
  const session = useChatSession();
  const { messages, isStreaming, navigation, steer, cancel, approve, approveAll, setRuntimeInstalled, streamingConversationId, sideRun } = session;
  const { theme } = useTheme();
  const runtime = useRuntimeSetup();
  /** Expanded or collapsed on a view; only applies while that view stays open. */
  const [override, setOverride] = useState<{ tab: ViewTab; open: boolean } | null>(null);
  const [dismissed, setDismissed] = useState(false);
  useEffect(removeRetiredRecords, []);
  // The same draft as the Ask composer: "Open in Ask" keeps what was typed here.
  const [draft, setDraft] = useDraft(session.activeConversationId);
  // Sending, with Ask's rules (attachments, the file limit, setup), as the floating chat does.
  const { submit: submitDraft, attachments, fileScope, queued } = useDraftSubmit(sources);
  const aboutFile = fileScope.file;
  const [unreadBase, setUnreadBase] = useState<number | null>(null);
  const pillRef = useRef<HTMLButtonElement>(null);
  const composerRef = useRef<AgentComposerHandle>(null);
  const focusComposerRef = useRef(false);
  const focusPillRef = useRef(false);
  const offAsk = activeTab !== 'ask';
  const [home] = useState(() => new AskHome());
  const [beside, setBeside] = useState<Awaited<ReturnType<typeof loadBeside>> | 'failed' | null>(null);
  useEffect(() => {
    let cancelled = false;
    const cancel = whenIdle(() => {
      loadBeside().then(
        loaded => {
          if (!cancelled) setBeside(loaded);
        },
        error => {
          console.error('Shodh could not be loaded:', error);
          if (!cancelled) setBeside('failed');
        },
      );
    });
    return () => {
      cancelled = true;
      cancel();
    };
  }, []);
  /** The user's last call; one made before it is loaded is answered then. */
  const [call, setCall] = useState<{ seq: number; onShodh: boolean; toTalk: boolean } | null>(null);
  const [waiting, setWaiting] = useState(0);
  /** The answer is being read in the bubble. */
  const [reading, setReading] = useState(false);

  const expand = useCallback(() => {
    focusComposerRef.current = true;
    setDismissed(false);
    setOverride({ tab: activeTab, open: true });
  }, [activeTab]);
  const collapse = useCallback((returnFocus: boolean) => {
    focusPillRef.current = returnFocus;
    setOverride({ tab: activeTab, open: false });
  }, [activeTab]);

  const wake = useCallback(() => setDismissed(false), []);
  const callShodh = useCallback((onShodh: boolean) => {
    if (beside === 'failed') {
      expand();
      return;
    }
    setDismissed(false);
    setCall(last => ({ seq: (last?.seq ?? 0) + 1, onShodh, toTalk: false }));
  }, [beside, expand]);
  /** Space is held: it comes to listen, and is not sent back by it. */
  const talkToShodh = useCallback(() => {
    setDismissed(false);
    setCall(last => ({ seq: (last?.seq ?? 0) + 1, onShodh: false, toTalk: true }));
  }, []);

  // The agent opened another view, or an answer is running off Ask: bring the
  // dock back if it was closed, as a pill, so the page is not covered unasked.
  const lastNavSeq = useRef(navigation?.seq ?? 0);
  useEffect(() => {
    if (!navigation || navigation.seq === lastNavSeq.current) return;
    lastNavSeq.current = navigation.seq;
    setDismissed(false);
    // A Creator build the user just started opened Artifacts: the chat opens
    // alongside it (for this visit), so they can steer while they watch.
    if (navigation.openDock) setOverride({ tab: navigation.view, open: true });
  }, [navigation]);
  useEffect(() => {
    if (offAsk && isStreaming) setDismissed(false);
  }, [offAsk, isStreaming]);

  const visible = offAsk && !dismissed && !guided;
  // The composer's mode menu and model, as Ask shows them.
  const modes = useConversationModes();
  const { model: modelLabel } = useDockModel(visible && messages.length > 0);
  const { sendKey } = useSendKey();
  const voiced = useSpeech();
  const speaking = voiced.phase === 'speaking';
  const saying = voiced.key !== null;
  const conversation = useConversing();
  const offersConversation = useConversationOffer();
  // Each visit starts minimised; an expand or collapse made on another view
  // does not carry over.
  const open = override !== null && override.tab === activeTab && override.open;
  const layout: DockLayout | null = visible ? dockLayout(open) : null;

  // Ctrl+J calls Shodh and sends it back, or minimises the open chat (outside Ask, where the
  // conversation is already shown).
  useEffect(() => {
    if (!offAsk || guided) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!matchesShortcut(e, 'toggleDock')) return;
      e.preventDefault();
      if (e.repeat) return;
      if (layout === 'overlay') collapse(true);
      else callShodh(false);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [offAsk, guided, layout, callShodh, collapse]);

  // Unread count while minimised.
  const size = activitySize(messages);
  useEffect(() => {
    if (layout === 'pill' && !reading) setUnreadBase(base => (base === null ? size : base));
    else setUnreadBase(null);
  }, [layout, size, reading]);
  const unread = unreadBase === null ? 0 : Math.max(0, size - unreadBase);

  // Focus follows explicit actions only: the chat the assistant opens beside a
  // view it navigated to must not take focus from the page.
  useEffect(() => {
    if (layout === 'overlay') {
      if (focusComposerRef.current) composerRef.current?.focus();
      focusComposerRef.current = false;
    } else if (layout === 'pill') {
      if (focusPillRef.current) pillRef.current?.focus();
      focusPillRef.current = false;
    }
  }, [layout]);

  // A connector's conversation is read-only here too.
  const readOnlySource = session.activeConversation?.source ?? null;

  const submitSteer = (answering: readonly AttachedContext[] = []) => {
    const text = draft.trim();
    if (!text || !isStreaming || !steer(text, [...answering])) return false;
    setDraft('');
    return true;
  };
  /** From the bubble: with Ask's rules, as from the chat, and with what it answers. */
  const say = (answering: readonly AttachedContext[], taken: () => void) => {
    if (!isStreaming) submitDraft(draft, answering, taken);
    else if (submitSteer(answering)) taken();
  };

  // The in-page chat reads main's state whole (no relay, nothing left out).
  const snapshot = useMemo(() => snapshotOf({
    conversationId: session.activeConversationId,
    title: session.activeConversation?.title ?? '',
    messages,
    isStreaming,
    streamingConversationId,
    sideRun,
    readOnlyConnector: readOnlySource?.connector ?? null,
    draft,
    dictating: 'idle',
    // The in-page chat offers no microphone (Ask and the bubble do).
    voiceSupported: false,
    converses: CAN_LISTEN,
    conversation,
    speaking,
    saying,
    open,
    unread,
    theme,
    runtime: runtimeSetupState(runtime),
    work: modes.work,
    permission: modes.permission,
    codeAvailable: modes.codeAvailable,
    model: modelLabel,
    sendKey,
  }, false), [session.activeConversationId, session.activeConversation?.title, messages, isStreaming, streamingConversationId, sideRun, readOnlySource?.connector, draft, conversation, speaking, saying, open, unread, theme, runtime, modes.work, modes.permission, modes.codeAvailable, modelLabel, sendKey]);

  const onAction = (action: DockAction) => {
    switch (action.kind) {
      case 'send': submitDraft(draft); break;
      case 'steer': submitSteer(); break;
      case 'cancel': cancel(); break;
      case 'quiet': speech.quiet(); break;
      case 'approve': approve(action.id, action.allow, action.forConversation, action.reviewToken); break;
      case 'approveAll': approveAll(action.ids, action.allow); break;
      case 'draft': setDraft(action.text); break;
      case 'converse':
        if (action.on !== isConversing()) toggleConversation();
        break;
      case 'interrupt': conversationTalk()?.interrupt(); break;
      case 'open':
        if (action.open) expand();
        else collapse(true);
        break;
      case 'close': setDismissed(true); break;
      case 'openInAsk': onExpand(); break;
      case 'runtimeInstalled': setRuntimeInstalled(action.installed); break;
      case 'openSettings': window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' })); break;
      case 'setWork': modes.pickWork(action.work); break;
      case 'setPermission': modes.changeAgentMode(action.mode); break;
      // The in-page chat's runtime card, review button, web sources and commands act in
      // this window directly; only the floating chat sends these.
      default: break;
    }
  };

  const mail = foremost(useMails(session.activeConversationId));

  const model: DockModel = {
    snapshot,
    onAction,
    blockedReason: blockedReasonOf(snapshot, queued.waiting),
    setupCard: (
      <>
        <SetupCard compact waiting={queued.waiting} onCancelWaiting={queued.cancel} />
        {offersConversation && <Suspense fallback={null}><ListenOffer conversation onClose={() => offerConversation(false)} /></Suspense>}
      </>
    ),
    composerExtras: (
      <>
        {aboutFile && <FileRefChip conversationId={session.activeConversationId} file={aboutFile} compact onRemove={fileScope.remove} />}
        <AttachmentChips conversationId={session.activeConversationId} attachments={attachments} compact />
      </>
    ),
    // The model menu itself, as in Ask (this chat runs in the main window).
    modelControl: (
      <ModelChip
        answerRunning={isStreaming}
        takesPickerRequests={false}
        lockedReason={isStreaming ? RUN_LOCKED_REASON : null}
        onOpenSettings={() => window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }))}
      />
    ),
    waiting,
    mail: mail && { words: mailWords(mail), trouble: mail.phase === 'notSent' || mail.phase === 'unsure' },
    mailNotice: <MailNotice conversationId={session.activeConversationId} />,
    wrapComposer: composer => (
      <SnippetDropZone onInsert={text => setDraft(prev => appendToDraft(prev, text))}>{composer}</SnippetDropZone>
    ),
  };

  return (
    <>
      {layout !== null && (
        <DockPanel
          model={model}
          onExpandAsk={onExpand}
          fixed
          view={activeTab}
          shodh={{ home, onCall: () => callShodh(true) }}
          pillRef={pillRef}
          composerRef={composerRef}
        />
      )}
      {beside !== null && beside !== 'failed' && (
        <beside.BesideHost
          createWalker={beside.createWalker}
          view={activeTab}
          home={home}
          dock={model}
          chatOpen={layout === 'overlay'}
          emptyLibrary={emptyLibrary && !guided}
          call={call}
          host={host}
          onWake={offAsk && !guided ? wake : null}
          onWaiting={setWaiting}
          onReading={setReading}
          onSay={say}
          onOpenChat={expand}
          onChooseFolder={onAddFolder}
          onTalk={offAsk && !guided ? talkToShodh : null}
        />
      )}
    </>
  );
}

export default ConversationDock;
