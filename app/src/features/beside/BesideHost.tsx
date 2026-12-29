import React, { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { AskHome } from '../../components/shell/askHome';
import type { DockModel } from '../../components/shell/DockPanel';
import { tr } from '../../i18n/tr';
import { agentItemKey } from '../../lib/agentItem';
import { announce } from '../../lib/announcer';
import { onAppSettingsChanged } from '../../lib/appSettings';
import { insideOtherDialog } from '../../lib/escapeScope';
import { notify } from '../../lib/notify';
import type { ViewTab } from '../../lib/viewTabs';
import type { Manner, createWalker } from '../../lib/walk/walker';
import { assistantState } from '../agent/assistantState';
import { approvalGuard } from '../agent/approvalGuard';
import type { AttachedContext } from '../ask/imageAttachments';
import { useAsBoxOnScreen } from '../ask/boxOnScreen';
import { useVoiceInput } from '../ask/useVoiceInput';
import { onApprovalAnswered } from '../inbox/approvalBus';
import { openLink } from '../inbox/openLink';
import type { LinkHost } from '../inbox/openLink';
import { takesYes } from '../inbox/model';
import type { InboxItem } from '../inbox/model';
import { useInbox } from '../inbox/useInbox';
import { bubbleAsks, isConversing } from '../listen/conversing';
import { CAN_LISTEN, listeningStatus, refreshListeningStatus } from '../listen/listen';
import { useHoldSpace } from '../listen/useHoldSpace';
import { waitsTogether } from '../agent/approvalList';
import { isLive, pendingApproval } from '../agent/reducer';
import type { TranscriptState, TranscriptStep } from '../agent/reducer';
import { noticesApi } from '../notices/api';
import type { NoticePrefs } from '../notices/model';
import { Bubble } from './Bubble';
import { AT_HOME, course, keepsTime, paced, saidOf } from './course';
import type { Course, Pace, Subject } from './course';
import { TYPING_MS, busyNow, onceFree, typedAt, watchTyping } from './occupied';
import { Stage } from './stage';
import type { Standing } from './stage';
import { nextChange, nextVisit, restsUntil, stillStands, toSay } from './visit';
import type { Moment } from './visit';
import { folderAsked, folderSought, notNow, nowMet, readVisitLog, remembered, saidHere, visitBegan, writeVisitLog } from './visitLog';
import type { VisitLog } from './visitLog';

const LOG_KEY = 'shodh.beside';
/** The timer's longest: a later moment is looked for again then. */
const LONGEST_MS = 12 * 3_600_000;
/** What was read of the battery holds this long. */
const BATTERY_MS = 60_000;

function storedLog(): VisitLog {
  try {
    return readVisitLog(window.localStorage.getItem(LOG_KEY));
  } catch {
    return readVisitLog(null);
  }
}

/** What words said to it answer: what it says, until they are talking. */
function answeringOf({ subject, talking }: Course): AttachedContext[] {
  const said = saidOf(subject, subject?.kind === 'visit' ? subject.visit.line : tr('shell.beside.whichFolder'));
  return said && !talking ? [{ origin: 'notice', text: said }] : [];
}

/** The step of `transcript`, an answer being written, that the approval `item` is about. */
function stepOf(item: InboxItem, transcript: TranscriptState | null): TranscriptStep | null {
  if (item.kind !== 'approval' || !transcript || !isLive(transcript) || item.data.sessionId !== transcript.sessionId) return null;
  return typeof item.data.stepId === 'string' ? transcript.steps[item.data.stepId] ?? null : null;
}

export interface BesideHostProps {
  createWalker: typeof createWalker;
  view: ViewTab;
  home: AskHome;
  dock: DockModel;
  /** The chat is open. */
  chatOpen: boolean;
  /** The Library is read, and has nothing in it. */
  emptyLibrary: boolean;
  /** Another for each time the user calls it, by a press on Shodh or the shortcut, or (`toTalk`) with Space. */
  call: { seq: number; onShodh: boolean; toTalk: boolean } | null;
  host: LinkHost;
  /** The user closed the chat, and Shodh with it; it has something to say again. */
  onWake: (() => void) | null;
  /** How much it has to say while it waits to be called. */
  onWaiting: (count: number) => void;
  /** The answer is read in the bubble. */
  onReading: (reads: boolean) => void;
  onSay: (answering: readonly AttachedContext[], taken: () => void) => void;
  onOpenChat: () => void;
  onChooseFolder: () => void;
  /** Space is held: it comes to listen. Null where it does not come. */
  onTalk: (() => void) | null;
}

/**
 * Shodh beside you: it comes to what it has to say, and to the user when called, with its
 * bubble. `course.ts` is what it is about, `visit.ts` what and when, `stage.ts` where.
 */
export function BesideHost(props: BesideHostProps) {
  const { view, home, dock, chatOpen, emptyLibrary, call, onWaiting, onReading } = props;
  const { snapshot } = dock;
  const inbox = useInbox();
  const { items, loaded } = inbox;
  const [prefs, setPrefs] = useState<NoticePrefs | null>(null);
  const [now, dispatch] = useReducer(course, AT_HOME);
  const [standing, setStanding] = useState<Standing>('item');
  /** What the bubble shows while it closes. */
  const [last, setLast] = useState<Course | null>(null);
  const logRef = useRef<VisitLog | null>(null);
  logRef.current ??= storedLog();
  const frameRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const bubbleRef = useRef<HTMLDivElement>(null);
  const boxRef = useRef<HTMLTextAreaElement>(null);
  const stageRef = useRef<Stage | null>(null);
  const cameFrom = useRef<HTMLElement | null>(null);
  const timerRef = useRef<number | null>(null);
  const stopWaitingRef = useRef<(() => void) | null>(null);
  const battery = useRef({ at: -Infinity, saves: false });
  const pace = useRef<Pace>({ at: -Infinity, gaps: [] });
  /** The answer that was there when words were sent; null: the one there is belongs to the talk. */
  const [before, setBefore] = useState<{ runId: string | null } | null>(null);
  /** The answer it came to by itself for an approval: it does not set out for another of its steps. */
  const cameFor = useRef<string | null>(null);
  /** The user talks to it. */
  const talks = useRef(false);
  const live = useRef({ props, items, loaded, prefs, now });
  live.current = { props, items, loaded, prefs, now };

  const remember = useCallback((log: VisitLog) => {
    logRef.current = log;
    try {
      window.localStorage.setItem(LOG_KEY, writeVisitLog(log));
    } catch {
      // Storage unavailable: remembered until the window closes.
    }
  }, []);

  const momentOf = useCallback((): Moment => {
    const { props: { view: at, chatOpen: open, dock: { snapshot: seen } }, prefs: chosen } = live.current;
    const time = Date.now();
    return {
      now: time,
      startedAt: performance.timeOrigin,
      view: at,
      typing: performance.now() - typedAt() < TYPING_MS,
      busy: open || seen.speaking || busyNow(),
      hidden: document.hidden,
      arrival: chosen?.arrival ?? 'wait',
      prepMinutes: chosen?.prepMinutes ?? 15,
      ...remembered(logRef.current!, time),
    };
  }, []);

  /** Whether it is about something the answer being written shows, with whatever else it asks. */
  const isOwn = useCallback((subject: Subject | null) => subject?.kind === 'visit'
    && waitsTogether(stepOf(subject.visit.item, live.current.props.dock.snapshot.transcript) ?? undefined), []);

  /** The Inbox without the approvals that are no visit of their own (yet). */
  const toVisit = useCallback((all: readonly InboxItem[]) => {
    const { transcript } = live.current.props.dock.snapshot;
    return all.filter(item => {
      const step = stepOf(item, transcript);
      if (!step) return true;
      // The Inbox has it a moment before the answer does: how it is asked is not known yet.
      if (!step.approval) return false;
      return step.approval.together !== true || cameFor.current !== transcript?.runId;
    });
  }, []);

  /** An empty Library is asked about once, and not on the start screen, which offers it too. */
  const asksFolder = useCallback(() => {
    const { props: { emptyLibrary: empty, view: at } } = live.current;
    return empty && at !== 'ask' && !logRef.current!.folderAsked;
  }, []);

  const setOut = useCallback((subject: Subject) => {
    const log = logRef.current!;
    const first = !log.met && live.current.prefs?.arrival === 'walk';
    remember(subject.kind === 'visit' ? visitBegan(log, subject.visit.item, Date.now()) : folderSought(log, Date.now()));
    dispatch({ type: 'setOut', subject, first });
  }, [remember]);

  /** Whether there is something to go and say now; if later, when to look again. */
  const look = useCallback(() => {
    if (timerRef.current !== null) window.clearTimeout(timerRef.current);
    timerRef.current = null;
    stopWaitingRef.current?.();
    stopWaitingRef.current = null;
    const { props: at, items: inInbox, loaded: read, prefs: chosen, now: about } = live.current;
    if (!read || !chosen) return;
    // Talking with it, the user is not turned to something else: it comes for what their answer asks.
    const { conversation, transcript: answer } = at.dock.snapshot;
    const every = toVisit(inInbox);
    const all = conversation === null ? every : every.filter(item => stepOf(item, answer) !== null);
    const moment = momentOf();
    at.onWaiting(moment.arrival === 'wait' ? toSay(every, moment).length + (asksFolder() ? 1 : 0) : 0);
    if (about.phase === 'open' && about.near) {
      const { transcript } = at.dock.snapshot;
      if (transcript && pendingApproval(transcript)) return;
      // Nothing is asked here now, and something elsewhere cannot wait.
      const others = all.filter(item => !stepOf(item, transcript));
      if (!nextVisit(others, { ...moment, typing: false, busy: false, hidden: false })?.urgent) return;
      if (moment.typing || moment.busy || moment.hidden) stopWaitingRef.current = onceFree(look);
      else {
        // It may come back to this answer after that.
        cameFor.current = null;
        dispatch({ type: 'ended', busy: talks.current || at.dock.snapshot.draft.trim() !== '' });
      }
      return;
    }
    if (about.phase !== 'home' || moment.arrival === 'wait' || moment.view === 'ask') return;
    const free = { ...moment, typing: false, busy: false, hidden: false };
    const visit = nextVisit(all, free);
    const folder = conversation === null && asksFolder();
    const rest = folder ? restsUntil(moment) : null;
    const subject: Subject | null = visit ? { kind: 'visit', visit } : folder && rest === null ? { kind: 'folder' } : null;
    const occupied = moment.typing || moment.busy || moment.hidden;
    let next = nextChange(all, moment);
    if (rest !== null) next = Math.min(next ?? Infinity, rest);
    if (subject && occupied) {
      stopWaitingRef.current = onceFree(look);
      if (moment.typing) next = Math.min(next ?? Infinity, moment.now + TYPING_MS);
    } else if (subject && !at.home.spot) {
      // Closed with the chat: it is back for this, and then goes from its corner.
      at.onWake?.();
    } else if (subject && performance.now() - battery.current.at > BATTERY_MS) {
      const answer = (saves: boolean) => {
        battery.current = { at: performance.now(), saves };
        look();
      };
      invoke<boolean>('computer_saves_battery').then(answer, () => answer(false));
    } else if (subject) {
      setOut(subject);
      return;
    }
    if (next !== null) timerRef.current = window.setTimeout(look, Math.min(LONGEST_MS, Math.max(250, next - moment.now)));
  }, [asksFolder, momentOf, setOut, toVisit]);

  // The stage: made once, with the elements it moves.
  useLayoutEffect(() => {
    const [frame, canvas, bubble] = [frameRef.current, canvasRef.current, bubbleRef.current];
    if (!frame || !canvas || !bubble) return undefined;
    const manner = (): Manner => (live.current.prefs?.arrival === 'appear' || battery.current.saves || !keepsTime(pace.current, performance.now()) ? 'appear' : 'walk');
    const stage = new Stage({
      frame,
      canvas,
      bubble,
      home,
      create: props.createWalker,
      manner,
      arrived: (turn, where) => {
        setStanding(where);
        const { now: about, items: all } = live.current;
        const { subject } = about;
        const stands = subject?.kind !== 'visit' || stillStands(subject.visit, all, Date.now());
        const moment = momentOf();
        const clear = stands && (about.seeks || !(moment.typing || moment.busy || moment.hidden));
        const near = isOwn(subject);
        if (clear && near) {
          cameFor.current = live.current.props.dock.snapshot.transcript?.runId ?? null;
          setBefore(null);
        }
        dispatch({ type: 'arrived', turn, clear, near });
      },
      lost: turn => dispatch({ type: 'lost', turn }),
      gone: () => dispatch({ type: 'closed' }),
      closed: () => setLast(null),
      walked: gaps => {
        pace.current = paced(pace.current, gaps, performance.now());
      },
    });
    stageRef.current = stage;
    const unhome = home.subscribe(why => {
      if (why === 'shown') look();
    });
    return () => {
      unhome();
      stageRef.current = null;
      stage.dispose();
    };
  }, [home, props.createWalker, look, momentOf, isOwn]);

  // What it is about, carried out.
  const done = useRef({ phase: now.phase, turn: now.turn });
  useLayoutEffect(() => {
    // Also what it became while open, as an answer: that is what closes.
    if (now.phase !== 'home') setLast(now);
    const stage = stageRef.current;
    const was = done.current;
    done.current = { phase: now.phase, turn: now.turn };
    if (!stage || (was.phase === now.phase && was.turn === now.turn)) return;
    if (now.phase === 'home') {
      const inside = bubbleRef.current?.contains(document.activeElement) ?? false;
      stage.home();
      if (inside && cameFrom.current?.isConnected) cameFrom.current.focus({ preventScroll: true });
      cameFrom.current = null;
      return;
    }
    if (now.phase === 'going') {
      const { subject } = now;
      const anchor = subject?.kind === 'visit' ? subject.visit.anchor : null;
      const keys = subject?.kind === 'folder' ? [agentItemKey('view', 'library')] : anchor?.kind === 'item' ? anchor.keys : [];
      stage.visit(now.turn, keys, now.seeks);
    } else if (was.phase === 'going' && was.turn === now.turn) stage.speak();
    else stage.call(now.turn, live.current.props.call?.onShodh ? null : stage.hand);
  }, [now]);

  // The user has it: the box is theirs.
  const focused = now.phase === 'open' && now.held;
  const calls = call?.seq ?? 0;
  useLayoutEffect(() => {
    if (!focused || bubbleRef.current?.contains(document.activeElement)) return;
    cameFrom.current ??= document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null;
    boxRef.current?.focus({ preventScroll: true });
  }, [focused, calls]);

  // Said once when it comes by itself, also if it then goes along to the item; called, the focus
  // moves to it and reads it.
  const announced = useRef(false);
  useEffect(() => {
    if (now.phase === 'home') announced.current = false;
    if (now.phase !== 'open') return;
    const { subject } = now;
    if (subject?.kind === 'visit') {
      approvalGuard.asked(subject.visit.item.id);
      remember(saidHere(logRef.current!, subject.visit.item.id));
    }
    if (subject?.kind === 'folder') remember(folderAsked(logRef.current!, Date.now()));
    if (now.first && !now.near) remember(nowMet(logRef.current!));
    if (!subject || now.held || announced.current) return;
    announced.current = true;
    announce(subject.kind === 'visit' ? subject.visit.line : tr('shell.beside.whichFolder'));
  }, [now.phase, now.turn, remember]);

  // Called.
  const answered = useRef(0);
  useEffect(() => {
    if (!call || answered.current === call.seq) return;
    answered.current = call.seq;
    const { now: about, items: all } = live.current;
    if (about.phase === 'open' && about.held) {
      if (!call.toTalk) dispatch({ type: 'closed' });
      return;
    }
    const moment = momentOf();
    const [first] = moment.arrival === 'wait' ? toSay(all, moment) : [];
    // An approval of the answer being written is shown with that answer.
    const waits = first && !isOwn({ kind: 'visit', visit: first }) ? first : undefined;
    // The user has something to say, and hears first what it had only on its way.
    const subject: Subject | null = about.phase !== 'home' || call.toTalk ? null : waits ? { kind: 'visit', visit: waits } : moment.arrival === 'wait' && asksFolder() ? { kind: 'folder' } : null;
    if (subject?.kind === 'visit') remember(visitBegan(logRef.current!, subject.visit.item, moment.now));
    setBefore(null);
    // On its way it is called off to the user: not at the item, whatever stood there last.
    if (about.phase !== 'open') setStanding('home');
    const { transcript, isStreaming } = live.current.props.dock.snapshot;
    dispatch({ type: 'called', subject, talking: isStreaming && transcript !== null, own: isOwn(about.subject) });
  }, [call, asksFolder, momentOf, remember, isOwn]);

  // The page under it is another one.
  const shown = useRef(view);
  useEffect(() => {
    if (shown.current === view) return;
    shown.current = view;
    dispatch({ type: 'pageChanged', at: { view, now: Date.now() } });
  }, [view]);

  // Answered, withdrawn, or over: here, in the Inbox or in the chat.
  const settle = useCallback(() => dispatch({ type: 'settled', busy: talks.current || live.current.props.dock.snapshot.draft.trim() !== '' }), []);
  useEffect(() => {
    const { subject } = live.current.now;
    if (subject?.kind === 'visit' && !stillStands(subject.visit, items, Date.now())) settle();
    if (subject?.kind === 'folder' && !emptyLibrary) settle();
  }, [items, emptyLibrary, settle]);
  useEffect(() => onApprovalAnswered(({ stepId }) => {
    const { subject } = live.current.now;
    if (subject?.kind === 'visit' && subject.visit.item.data.stepId === stepId) settle();
  }), [settle]);

  // The answer it stayed near is over.
  const running = snapshot.transcript && isLive(snapshot.transcript) ? snapshot.transcript.runId : null;
  useEffect(() => {
    if (now.near && running !== cameFor.current) dispatch({ type: 'ended', busy: talks.current || live.current.props.dock.snapshot.draft.trim() !== '' });
  }, [now.near, running]);

  /** What the answer being written asks, by its steps. */
  const asking = running === null ? '' : Object.values(snapshot.transcript?.steps ?? {}).filter(step => step.approval?.decision === 'pending').map(step => step.id).join(' ');
  const talking = snapshot.conversation !== null;
  // When something changed that decides whether it goes: looked at once more.
  useEffect(look, [look, items, loaded, prefs, view, chatOpen, emptyLibrary, snapshot.speaking, talking, now.phase, now.near, running, asking]);
  useEffect(() => {
    const untype = watchTyping();
    const onShown = () => {
      if (!document.hidden) look();
    };
    document.addEventListener('visibilitychange', onShown);
    return () => {
      untype();
      document.removeEventListener('visibilitychange', onShown);
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      stopWaitingRef.current?.();
    };
  }, [look]);

  useEffect(() => {
    let cancelled = false;
    const read = () => {
      noticesApi.settings().then(
        settings => {
          if (!cancelled) setPrefs(settings.prefs);
        },
        // Unread, it waits to be called: nothing walks that may have been switched off.
        error => console.error('Notice settings:', error),
      );
    };
    read();
    const unsubscribe = onAppSettingsChanged(read);
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  // Esc puts it away also when the focus is on the page.
  useEffect(() => {
    if (now.phase !== 'open') return undefined;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || insideOtherDialog<HTMLElement>(event.target instanceof HTMLElement ? event.target : null, bubbleRef.current)) return;
      // The key makes the voice quiet (`VoiceHost`), and nothing else.
      if (live.current.props.dock.snapshot.saying) return;
      dispatch({ type: 'closed' });
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [now.phase]);

  const say = (answering: AttachedContext[]) => {
    const { turn } = now;
    // A running answer is steered, and goes on; a question has an answer of its own.
    const earlier = snapshot.isStreaming ? null : { runId: snapshot.transcript?.runId ?? null };
    props.onSay(answering, () => {
      if (live.current.now.turn !== turn) return;
      setBefore(earlier);
      dispatch({ type: 'sent' });
    });
  };
  const about = now.phase === 'home' ? last && { ...last, phase: 'home' as const } : now;
  const answering = answeringOf(now);
  const blocked = dock.blockedReason !== null || (snapshot.isStreaming && snapshot.transcript?.status !== 'running');
  const item = now.subject?.kind === 'visit' ? now.subject.visit.item : null;
  const itemAsks = item !== null && !now.talking && takesYes(item);
  // Nor does a conversation answer it.
  const asksHere = itemAsks && now.phase === 'open';
  useEffect(() => {
    bubbleAsks(asksHere);
    return () => bubbleAsks(false);
  }, [asksHere]);
  const voice = useVoiceInput({
    text: snapshot.draft,
    setText: text => dock.onAction({ kind: 'draft', text }),
    chat: snapshot.conversationId,
    blocked,
    asks: (snapshot.transcript !== null && pendingApproval(snapshot.transcript) !== null) || itemAsks,
    send: () => say(answering),
    offer: 'here',
  });
  talks.current = voice.phase !== 'idle';
  // What is said in a conversation answers the bubble too, and is answered in it.
  useAsBoxOnScreen(now.phase === 'open' && snapshot.conversation !== null, dock.blockedReason !== null, () => say(answering));

  // It listens only with its bubble open.
  const { cancel } = voice;
  const wasOpen = useRef(false);
  useEffect(() => {
    if (wasOpen.current && now.phase !== 'open') cancel();
    wasOpen.current = now.phase === 'open';
  }, [now.phase, cancel]);
  // Space is asked at once whether it can be talked into.
  useEffect(() => {
    if (CAN_LISTEN) refreshListeningStatus().catch(error => console.error('What listens was not read:', error));
  }, []);
  useHoldSpace({
    ready: () => CAN_LISTEN && !isConversing() && props.onTalk !== null && !chatOpen && listeningStatus()?.installed === true && !busyNow(),
    begin: () => {
      if (now.phase === 'open') dispatch({ type: 'taken' });
      else props.onTalk?.();
      voice.begin();
    },
    end: voice.finish,
    drop: voice.cancel,
  });

  // One look for one state.
  const state = assistantState(snapshot.transcript, snapshot.speaking).kind;
  const mood = voice.phase === 'hearing' ? 'think' : voice.phase !== 'idle' ? 'idle' : state === 'thinking' ? 'think' : state === 'speaking' ? 'speak' : state === 'asks' || (now.phase === 'open' && now.subject !== null) ? 'asks' : 'idle';
  useEffect(() => stageRef.current?.mood(mood), [mood]);

  const reads = now.phase === 'open' && now.talking;
  useEffect(() => {
    // Come by itself, it goes when the answer ends, which is new to the user until opened.
    onReading(reads && !now.near);
  }, [reads, now.near, onReading]);
  useEffect(() => {
    if (reads) stageRef.current?.makeRoom();
  }, [reads]);

  const showMe = () => {
    if (now.subject?.kind !== 'visit' || !now.subject.visit.link) return;
    const { link, item } = now.subject.visit;
    dispatch({ type: 'showMe' });
    openLink(link, item.kind, props.host);
  };
  const keepStill = () => {
    if (!prefs) return;
    dispatch({ type: 'stilled' });
    noticesApi.save({ ...prefs, arrival: 'appear' }).then(
      saved => setPrefs(saved.prefs),
      error => notify.error(tr('settings.notices.couldNotSave'), { description: String(error) }),
    );
  };
  const onAsked = useCallback((stepId: string) => {
    const sessionId = live.current.props.dock.snapshot.transcript?.sessionId;
    approvalGuard.asked(stepId);
    if (sessionId) remember(saidHere(logRef.current!, `approval:${sessionId}:${stepId}`));
  }, [remember]);

  return (
    <>
      <div ref={frameRef} className="beside-walker z-40" data-mail-home="" data-testid="beside-walker" aria-hidden="true" style={{ visibility: 'hidden' }}>
        <canvas ref={canvasRef} />
      </div>
      <div ref={bubbleRef} className="beside-bubble z-40">
        {about && (
          <Bubble
            course={about}
            standing={standing}
            inbox={inbox}
            dock={dock}
            boxRef={boxRef}
            blocked={blocked}
            voice={voice}
            onSay={() => say(answering)}
            begun={before === null || (snapshot.transcript !== null && snapshot.transcript.runId !== before.runId)}
            onTaken={() => dispatch({ type: 'taken' })}
            onClose={() => dispatch({ type: 'closed' })}
            onNotNow={() => {
              if (now.subject?.kind === 'visit') remember(notNow(logRef.current!, now.subject.visit.item, Date.now()));
              dispatch({ type: 'closed' });
            }}
            onKeepStill={now.first ? keepStill : null}
            onShowMe={showMe}
            onChooseFolder={() => {
              dispatch({ type: 'closed' });
              props.onChooseFolder();
            }}
            onOpenChat={() => {
              dispatch({ type: 'closed' });
              props.onOpenChat();
            }}
            onAsked={onAsked}
          />
        )}
      </div>
    </>
  );
}
