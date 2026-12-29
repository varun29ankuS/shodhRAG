import React, { useLayoutEffect, useMemo, useRef } from 'react';
import { History, Maximize2, Minus, X } from 'lucide-react';
import { cn } from '../../lib/utils';
import { AskBody, ASK_LOGO } from './AskBody';
import type { AskHome } from './askHome';
import { assistantState } from '../../features/agent/assistantState';
import { connectorName } from '../../features/connectors/conversations';
import { AgentComposer } from '../../features/agent/AgentComposer';
import type { AgentComposerHandle } from '../../features/agent/AgentComposer';
import { passageHits } from '../../features/agent/citations';
import { currentStep, isLive, pendingApproval } from '../../features/agent/reducer';
import { ConversationRow } from '../../features/listen/ConversationRow';
import { StatusLine } from '../../features/agent/StatusLine';
import { ModePicker } from '../../features/agent/ModePicker';
import { ApprovalPrompt } from '../../features/agent/ApprovalPrompt';
import { ApprovalGroup, FailedApprovals } from '../../features/agent/ApprovalGroup';
import { useAsked } from '../../features/agent/useAsked';
import { onlyInItsPrompt } from '../../features/agent/emailPreview';
import { RUN_LOCKED_REASON } from '../../features/agent/composerRow';
import { Transcript } from '../../features/agent/Transcript';
import { Kbd, IS_MAC } from '../ui/Kbd';
import { ariaKeyShortcuts, withShortcut } from '../../lib/shortcuts';
import type { DockAction, DockSnapshot } from '../../lib/dockProtocol';
import { tr } from '../../i18n/tr';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-shodh-surface';

/** The open panel's size in the page (the floating chat's webview is sized to the same). */
export const PANEL_WIDTH = 380;
export const PANEL_HEIGHT = 470;
export const PANEL_EDGE = 16;

/**
 * What the chat shows and does, from either host: the in-page chat builds it from main's own
 * session, the floating chat over the preview (`features/dock/DockView`) from main's snapshot,
 * sending every action back to main.
 */
export interface DockModel {
  snapshot: DockSnapshot;
  onAction: (action: DockAction) => void;
  /** Why sending is blocked now, if it is (`blockedReasonOf`). */
  blockedReason: string | null;
  /** Shown in the composer above the input (the in-page chat's attachment and file chips). */
  composerExtras?: React.ReactNode;
  /** Shown above the status line (the in-page chat's setup card). */
  setupCard?: React.ReactNode;
  /** Wraps the composer (the in-page chat's snippet drop zone). */
  wrapComposer?: (composer: React.ReactNode) => React.ReactNode;
  /**
   * The composer row's model control: the in-page chat's own model menu, or the floating
   * chat's, drawn from the rows main sent, whose pick main applies.
   */
  modelControl: React.ReactNode;
  /** The in-page chat's: how the email just sent went, for the button (`trouble`: not well). */
  mail?: { words: string; trouble: boolean } | null;
  /** The in-page chat's: what Shodh has to say and waits with, counted on the button with the unread. */
  waiting?: number;
  /** The same in the open chat, where the prompt was. */
  mailNotice?: React.ReactNode;
}

/** Why the chat cannot send now, as the in-page chat has always said it. */
export function blockedReasonOf(snapshot: DockSnapshot, queuedWaiting: boolean): string | null {
  if (snapshot.readOnlyConnector) {
    return `From ${connectorName(snapshot.readOnlyConnector)}: reply with Continue in Ask.`;
  }
  if (queuedWaiting) return 'Sends when Shodh is ready.';
  if (snapshot.sideRunLabel) return `Answering your side question about “${snapshot.sideRunLabel}”.`;
  if (snapshot.busyElsewhere) return 'Answering in another conversation.';
  return null;
}

interface DockPanelProps {
  model: DockModel;
  /** "Open in Ask", and a citation or the earlier work of a long answer. */
  onExpandAsk: () => void;
  /**
   * In the page, where it is one box that opens and closes over it (`AskBody`), or filling the
   * floating chat's own webview, which the backend sizes.
   */
  fixed: boolean;
  /** The view the in-page chat is over. */
  view?: string;
  /** The in-page chat's: where Shodh stands, and what a press on it does (it comes to the pointer). */
  shodh?: { home: AskHome; onCall: () => void };
  pillRef?: React.Ref<HTMLButtonElement>;
  panelRef?: React.Ref<HTMLDivElement>;
  composerRef?: React.Ref<AgentComposerHandle>;
}

/**
 * The conversation's last exchange, as a pill (minimised) or a floating panel (open). One
 * markup for the in-page chat and the floating chat over the embedded preview, so the two
 * never show it differently.
 */
export function DockPanel({ model, onExpandAsk, fixed, view = '', shodh, pillRef, panelRef, composerRef }: DockPanelProps) {
  const { snapshot, onAction } = model;
  const transcript = snapshot.transcript;
  const scrollerRef = useRef<HTMLDivElement>(null);
  const hits = useMemo(() => passageHits(transcript?.passages ?? []), [transcript?.passages]);
  const live = transcript !== null && isLive(transcript);
  const waiting = live && transcript ? pendingApproval(transcript) : null;
  const asked = useAsked(transcript);
  const listed = asked.items;
  const alone = listed.length > 0 ? null : waiting;
  const working = live && transcript ? currentStep(transcript) : null;

  useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [transcript, snapshot.lastUser, snapshot.open]);

  const state = assistantState(transcript, snapshot.speaking);
  const mail = state.kind === 'asks' ? null : model.mail ?? null;
  const unread = snapshot.unread + (model.waiting ?? 0);
  const count = unread > 0 && (
    <span className="shrink-0 min-w-[18px] h-[18px] px-1 rounded-full bg-shodh-accent text-shodh-on-accent text-caption font-bold leading-[18px] text-center tabular-nums" aria-hidden="true">
      {unread > 99 ? '99+' : unread}
    </span>
  );
  const about = `${mail ? `, ${mail.words}` : ''}${waiting ? ', needs your approval' : working ? `, working: ${working.label}` : live ? ', working' : ''}${unread > 0 ? `, ${unread} new` : ''}`;
  // The elephant's place: in the page `AskBody` draws the one both share.
  const logo = fixed
    ? <span className="w-7 h-7 shrink-0" aria-hidden="true" />
    : <img src={ASK_LOGO} alt="" aria-hidden="true" draggable={false} className="w-7 h-7 shrink-0" />;

  // In the page Shodh itself is the button. Its words are beside it only when there are any.
  const says = mail !== null || state.kind !== 'idle';
  const standing = shodh && (
    <button
      ref={pillRef}
      type="button"
      onClick={event => {
        // The second click of a double click would send it back.
        if (event.detail <= 1) shodh.onCall();
      }}
      aria-label={`${tr('shell.beside.call')}${about}`}
      aria-keyshortcuts={ariaKeyShortcuts('toggleDock', IS_MAC)}
      title={withShortcut(tr('shell.beside.call'), 'toggleDock', IS_MAC)}
      className="ask-stand focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
    >
      {(says || unread > 0) && (
        <span
          data-ask-chip=""
          className={cn(
            'ask-fade-in inline-flex items-center gap-1.5 h-7 max-w-[260px] rounded-full border bg-shodh-surface text-small text-shodh-text shadow-md',
            says ? 'ps-3 pe-2' : 'px-1',
            says && unread === 0 && 'pe-3',
            state.kind === 'asks' || mail?.trouble ? 'border-shodh-warning' : 'border-shodh-border-strong',
          )}
        >
          {says && <span data-ask-words="" className="min-w-0 truncate font-semibold" title={mail?.words}>{mail?.words ?? state.words}</span>}
          {count}
        </span>
      )}
      <span className="ask-standing" aria-hidden="true" />
    </button>
  );

  const pill = (
    <button
      ref={pillRef}
      type="button"
      onClick={() => onAction({ kind: 'open', open: true })}
      aria-label={`Open the conversation${about}`}
      aria-keyshortcuts={ariaKeyShortcuts('toggleDock', IS_MAC)}
      title={withShortcut('Open the conversation', 'toggleDock', IS_MAC)}
      data-dock-box=""
      className={cn(
        'inline-flex items-center gap-1.5 h-10 max-w-[320px] ps-1.5 pe-3.5 rounded-full whitespace-nowrap text-small text-shodh-text hover:bg-shodh-raised transition-colors duration-micro',
        'dock-pop border border-shodh-border-strong bg-shodh-surface',
        FOCUS_RING,
      )}
    >
      {logo}
      <span data-ask-words="" className="min-w-0 truncate font-semibold" title={mail?.words}>{mail?.words ?? state.words}</span>
      {count}
      <Kbd shortcut="toggleDock" className="ms-0.5" />
    </button>
  );

  const controls = [
    { label: 'Open in Ask', icon: Maximize2, onClick: onExpandAsk },
    { label: withShortcut('Minimise', 'toggleDock', IS_MAC), icon: Minus, onClick: () => onAction({ kind: 'open', open: false }) },
    { label: 'Close', icon: X, onClick: () => onAction({ kind: 'close' }) },
  ];

  // Keyboard inside the chat: Esc denies a pending approval or interrupts the answer; with
  // nothing running, Esc minimises it. While something is heard, Esc only makes it quiet. It does not hold focus: Tab moves in and out freely.
  const onPanelKeyDown = (e: React.KeyboardEvent<HTMLElement>) => {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    // The microphone first, and nothing else with the same key. A conversation's is taken before (`useConversationKeys`).
    if (snapshot.dictating !== 'idle') {
      onAction({ kind: 'undictate' });
      return;
    }
    onAction({ kind: 'quiet' });
    if (snapshot.speaking) return;
    if (live) {
      if (listed.length > 0) decideAll(listed.map(step => step.id), false);
      else if (waiting) onAction({ kind: 'approve', id: waiting.id, allow: false });
      else onAction({ kind: 'cancel' });
      return;
    }
    if (!snapshot.saying) onAction({ kind: 'open', open: false });
  };

  const decide = (stepId: string, approved: boolean, forConversation?: boolean, reviewToken?: string) => {
    onAction({
      kind: 'approve',
      id: stepId,
      allow: approved,
      ...(forConversation !== undefined ? { forConversation } : {}),
      ...(reviewToken !== undefined ? { reviewToken } : {}),
    });
  };

  const decideAll = (ids: string[], allow: boolean) => onAction({ kind: 'approveAll', ids, allow });

  const composer = (
    <AgentComposer
      id="dock-composer"
      ref={composerRef}
      value={snapshot.draft}
      onChange={text => onAction({ kind: 'draft', text })}
      onSubmit={() => onAction({ kind: 'send' })}
      onSteer={() => onAction({ kind: 'steer' })}
      onStop={() => onAction({ kind: 'cancel' })}
      onApprove={alone?.tier === 'write' && !onlyInItsPrompt(alone.approval?.preview) ? () => onAction({ kind: 'approve', id: alone.id, allow: true }) : undefined}
      running={snapshot.isStreaming}
      canSteer={transcript?.status === 'running'}
      approvalPending={waiting !== null}
      blockedReason={model.blockedReason}
      placeholder={tr('shell.dockPanel.reply')}
      attachments={model.composerExtras}
      voice={snapshot.voiceSupported
        ? { supported: true, phase: snapshot.dictating, toggle: () => onAction({ kind: 'dictate', on: snapshot.dictating === 'idle' }) }
        : undefined}
      conversation={{
        supported: snapshot.converses,
        on: snapshot.conversation !== null,
        toggle: () => onAction({ kind: 'converse', on: snapshot.conversation === null }),
        // Minimised, the chat is there and unseen: the title bar shows it then.
        view: snapshot.open && snapshot.conversation && (
          <ConversationRow
            doing={snapshot.conversation}
            compact
            // In a window of its own it neither hears nor speaks: main does.
            remote={fixed ? undefined : { interrupt: () => onAction({ kind: 'interrupt' }), end: () => onAction({ kind: 'converse', on: false }) }}
          />
        ),
      }}
      talking={{ on: snapshot.saying, stop: () => onAction({ kind: 'quiet' }), esc: snapshot.speaking || !live }}
      modeControl={(
        <ModePicker
          work={snapshot.work}
          permission={snapshot.permission}
          codeAvailable={snapshot.codeAvailable}
          onPickWork={work => onAction({ kind: 'setWork', work })}
          onPickPermission={mode => onAction({ kind: 'setPermission', mode })}
          answerRunning={snapshot.isStreaming}
          lockedReason={snapshot.isStreaming ? RUN_LOCKED_REASON : null}
        />
      )}
      sendKey={snapshot.sendKey}
      approvalDock={alone?.approval ? (
        <ApprovalPrompt
          key={alone.id}
          approval={alone.approval}
          onDecide={(approved, forConversation, reviewToken) => decide(alone.id, approved, forConversation, reviewToken)}
          compact
        />
      ) : listed.length > 0 ? (
        <ApprovalGroup items={listed} onRemove={id => decide(id, false)} onDecide={decideAll} compact />
      ) : asked.failed.length > 0 ? (
        <FailedApprovals steps={asked.failed} onDismiss={asked.dismissFailed} />
      ) : model.mailNotice}
      modelControl={model.modelControl}
      compact
    />
  );

  const panel = (
    <div
      ref={panelRef}
      role="dialog"
      aria-modal="false"
      aria-label={tr('shell.dockPanel.conversation')}
      onKeyDown={onPanelKeyDown}
      data-dock-box=""
      className={cn(
        'flex flex-col bg-shodh-ground',
        fixed ? 'w-full h-full' : 'dock-pop w-screen h-screen rounded-2xl border border-shodh-border-strong overflow-hidden',
      )}
    >
      <header className="shrink-0 flex items-center gap-1.5 h-11 ps-1.5 pe-1.5 border-b border-shodh-border bg-shodh-surface">
        {logo}
        <span className="text-small font-semibold text-shodh-text shrink-0">{state.words}</span>
        <span className="min-w-0 truncate text-caption text-shodh-text-muted" title={snapshot.title}>{snapshot.title}</span>
        <div className="ms-auto flex items-center">
          {controls.map(({ label, icon: Icon, onClick }) => (
            <button
              key={label}
              type="button"
              onClick={onClick}
              aria-label={label}
              title={label}
              className={cn(
                'w-8 h-8 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
                FOCUS_RING,
              )}
            >
              <Icon className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          ))}
        </div>
      </header>

      <div ref={scrollerRef} className="flex-1 min-h-0 overflow-y-auto scrollbar-thin px-3.5 py-3 flex flex-col gap-3" role="log" aria-label={tr('shell.dockPanel.latestExchange')}>
        {snapshot.trimmed && (
          <button
            type="button"
            onClick={onExpandAsk}
            title={tr('shell.dockPanel.thisAnswerIsTooLong')}
            className={cn(
              'self-stretch inline-flex items-center gap-2 px-3 py-2 rounded-lg border border-dashed border-shodh-border text-caption text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
              FOCUS_RING,
            )}
          >
            <History className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
            <span className="min-w-0 text-start">{tr('shell.dockPanel.earlierStepsShowInAsk')}</span>
          </button>
        )}
        {snapshot.lastUser && (
          <div className="self-end max-w-[85%] px-3 py-2 rounded-[14px] bg-shodh-raised-2 text-small leading-[1.5] text-shodh-text whitespace-pre-wrap break-words">
            {snapshot.lastUser.content}
          </div>
        )}
        {transcript && (
          <Transcript
            transcript={transcript}
            hits={hits}
            onOpenCitation={() => onExpandAsk()}
            onDecide={decide}
            onRuntimeInstalled={() => onAction({ kind: 'runtimeInstalled', installed: true })}
            onOpenSettings={() => onAction({ kind: 'openSettings' })}
            compact
            approvalsDocked
          />
        )}
        {transcript && (
          <div data-testid="answer-status">
            <StatusLine transcript={transcript} fallbackModel={null} compact sendKey={snapshot.sendKey} />
          </div>
        )}
      </div>

      <div className="shrink-0 border-t border-shodh-border bg-shodh-surface px-2.5 pt-2 pb-2.5 flex flex-col gap-1.5">
        {model.setupCard}
        {model.wrapComposer ? model.wrapComposer(composer) : composer}
      </div>
    </div>
  );

  if (!shodh) return snapshot.open ? panel : pill;
  return (
    <AskBody
      open={snapshot.open}
      view={view}
      home={shodh.home}
      width={PANEL_WIDTH}
      height={PANEL_HEIGHT}
      face={standing}
      panel={panel}
    />
  );
}
