/**
 * The launch test's hand in the main window (`launch_probe.rs`, run only by the release
 * builds' launch jobs, on a separate profile and by name). Rust sends `launch-probe`, which no
 * webview can send (none may emit events), and this window acts on it through its real code:
 *
 * - `follow`: the assistant's moves of a Creator build, as its run sends them (`navigated`
 *   events): each is parsed like any other and followed the way the session follows one (its
 *   target handed to its view, then the view opened);
 * - `openDesign`: the user clicks the design check's badge, and its findings open;
 * - `show`: the views tour, after every check: one view opened as a click in the sidebar
 *   opens it, in one theme, with the findings pane closed, for the job's picture of it.
 *   A scene (`conversation`) is Ask with the sample conversation the tour wrote open and
 *   the sidebar folded, so the reading column and the question rail have the room a wide
 *   window gives them; the view after it gets back the chat and sidebar it had before;
 * - `measure`: the tour's check of the view now shown: every text on it that does not fit
 *   its box (`textFit.ts`), and how many chat rows the sidebar shows whole (`chatRoom.ts`),
 *   reported with `launch_probe_text_fit`.
 * - the issue scenes (`ISSUE_SCENES`): Tasks' issue views on the sample issues, moved there by
 *   the views' own requests (`features/issues/location.ts`), the status popover opened by its
 *   key on a focused row, and the palette by its shortcut. The daily review's (`review-strip`,
 *   `review-strip-model`, `review-empty`) open its strip as the Inbox's Review does; `issue-history-review` is an
 *   issue whose History has a change made in it.
 * - the "Your own API" scenes (`OWN_API_SCENES`): Settings → Model with one endpoint card's
 *   setup opened by a click on the card; in `own-api-refused` an address is typed and sent
 *   as a person sends it.
 * - the sign-in scenes (`SIGN_IN_SCENES`): Settings → Model's subscription sign-ins with
 *   Google Antigravity's row, and its warning, shown by a click on its "Sign in" (never
 *   continued: no sign-in opens).
 * - the email scenes (`EMAIL_SCENES`): the Gmail page at its setup, at a refused sign-in and
 *   connected, then the tiles, from the sample the probe sends; and Ask with the prompt that
 *   shows a whole message before it is sent. No mailbox is involved.
 * - `inbox-sign-in-removed`: the Inbox, opened as the palette opens it, on the notice the
 *   launch posted after moving the profile's model off a removed sign-in; `inbox-review`: the
 *   Inbox on the daily review's item.
 *
 * Rust then checks, from this window's own reports, that the page stayed shown.
 */
import { useEffect, useRef } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { clippedText } from './textFit';
import { chatRoom } from './chatRoom';
import { rebaseRun } from './runScene';
import { navigationFromEvent, publishTarget } from '../agent/navigation';
import type { NavigatedEvent } from '../agent/events';
import { normalizeViewTab } from '../../lib/viewTabs';
import { useCodeReview } from '../code/codeReviewHost';
import { designApi } from '../code/api';
import { useTheme } from '../../contexts/ThemeContext';
import { useSidebar } from '../../contexts/SidebarContext';
import { useChatSession } from '../ask/ChatSessionContext';
import { fromPersisted, reduceAll, toPersisted } from '../agent/reducer';
import type { TranscriptAction, TranscriptState } from '../agent/reducer';
import { RUN_PANEL_TOGGLE } from '../agent/RunPanel';
import { CODE_MAP_CHIP } from '../codeIntel/CodeMapChip';
import { BACKGROUND_SETTINGS } from '../../components/BackgroundSettings';
import { REVIEW_SETTINGS } from '../issues/reviewAnchor';
import { PERSONALITY_SETTINGS } from '../personality/model';
import { SCREEN_SETTINGS } from '../../components/ScreenSettings';
import { CONTROL_SETTINGS } from '../../components/DesktopControlSettings';
import { requestSettingsSection } from '../memory/navigation';
import { ENDPOINT_ADDRESS_FIELD, OWN_API_ROW } from '../modelPicker/endpointSetup';
import { SIGN_IN_WARNING } from '../modelPicker/ConnectPanel';
import { OPEN_INBOX_EVENT } from '../inbox/InboxButton';
import { CONNECT_BUTTON, LIBRARY_SHARING_CARD } from '../libraryShare/shareModel';
import { announceModelChange } from '../modelPicker/modelApi';
import { openInTasks } from '../tasks/openInTasks';
import { requestIssues } from '../issues/location';
import type { IssuesRequest } from '../issues/location';
import { ISSUE_KEY_FIELD } from '../issues/IssueKeyField';
import { PROPERTY_POPOVER } from '../issues/PropertyPopover';
import { listProjects } from '../tasks/historyApi';
import { useWorkspaces } from '../workspaces/WorkspaceContext';
import { IS_MAC_PLATFORM } from '../../lib/shortcuts';
import { BUILT_IN_CARD } from '../builtinModel/BuiltInModelCard';
import { showSampleStatus } from '../builtinModel/builtinApi';
import { rememberConnectorPage, requestConnectorPage } from '../connectors/navigation';
import type { ConnectorId } from '../connectors/registry';
import { showSampleStatuses } from '../connectors/useConnectorStatus';
import type { BuiltInStatus } from '../builtinModel/builtinCard';
import { showTodayAsNew } from '../ask/todayApi';
import { showSampleEmail, type EmailSample } from '../connectors/useEmailStatus';
import { showSampleApproval } from '../agent/sampleApproval';
import type { StepApproval } from '../agent/reducer';
import type { TallySample } from '../connectors/tallyModel';
import { showSampleTally } from '../connectors/useTallyStatus';

/** Rust → main only (`launch_probe::LAUNCH_PROBE_EVENT`). */
export const LAUNCH_PROBE_EVENT = 'launch-probe';

/** The tour's scenes (`launch_probe::TOUR_SCENES`): Ask with a sample conversation open. */
const SCENES = new Set(['conversation', 'run-plan', 'run-progress', 'run-stopped', 'run-summary', 'build-card', 'control-working', 'code-map', 'chat-suggestions', 'chat-suggestion-edit', 'email-send']);

/** The email scenes in Connectors (`launch_probe::EMAIL_SCENES`), from the sample the probe sends. */
const EMAIL_SCENES = new Set(['email-setup', 'email-refused', 'email-connected', 'email-tiles']);

/** The start screen's scenes (`launch_probe::TODAY_SCENES`): a new chat, the sidebar shown. */
const TODAY_SCENES = new Set(['today-block', 'today-empty']);

/** The start screen's Today block (`features/ask/TodayBlock.tsx`). */
const TODAY_BLOCK = '[data-testid="today-block"]';

/** The Tally scenes in Connectors (`launch_probe::TALLY_SCENES`), from the sample the probe sends. */
const TALLY_SCENES = new Set(['tally-setup', 'tally-refused', 'tally-connected', 'tally-tiles']);

/** The `task-sheet` scene's task (`launch_probe::SAMPLE_TASK_ID`). */
const SAMPLE_TASK = 'launch-probe-task';

/** The issue scenes (`launch_probe::ISSUE_SCENES`): Tasks' issue views, the sidebar shown. */
const ISSUE_SCENES = new Set(['issues-my', 'issues-board', 'issue-page', 'projects-list', 'project-page', 'issue-status-popover', 'issues-palette', 'workspace-issue-key', 'issues-shodh-empty', 'issue-provenance', 'review-strip', 'review-strip-model', 'review-empty', 'issue-history-review']);

/** The `issue-provenance` scene's task: the suggestion the tour saved (`launch_probe::SAMPLE_SUGGESTED_TASK_ID`). */
const SUGGESTED_TASK = 'prop-28b6958f37239847';

/** The `issue-history-review` scene's issue, changed by the daily review's Apply (`launch_probe.rs` seeds it). */
const REVIEWED_ISSUE = 'launch-probe-issue-reviewed';

/** The daily review's strip (`features/issues/ReviewStrip.tsx`) and an issue's History (`features/tasks/TaskHistory.tsx`). */
const REVIEW_STRIP = '[data-testid="review-strip"]';
const TASK_HISTORY = '[data-testid="issue-page"] [data-testid="task-history"]';

/** The cards of Shodh's suggestions under an answer (`features/ask/ProposalCards.tsx`). */
const PROPOSAL_CARDS = '[data-testid="proposal-cards"]';

/** The issue page scene's issue (`launch_probe::SAMPLE_ISSUE_ID`), its workspace and the project page's project. */
const SAMPLE_ISSUE = 'launch-probe-issue-01';
const ISSUE_WORKSPACE = 'ws-launch-probe-code';
const SAMPLE_PROJECT = 'Baselines';

/** The command palette's search field (`components/CommandPalette.tsx`). */
const PALETTE_INPUT = '[role="dialog"][aria-label="Search and commands"] input';

/** Where each issue scene's views go: a place, a layout, a grouping, filters, an issue. */
function issueRequest(view: string): Omit<IssuesRequest, 'seq'> | null {
  const mine = { kind: 'view', view: 'my', workspaceId: null } as const;
  const workspace = { kind: 'view', view: 'all', workspaceId: ISSUE_WORKSPACE } as const;
  switch (view) {
    case 'issues-my': return { place: mine, layout: 'list', grouping: 'priority', filters: { status: ['pending', 'in_progress'] } };
    case 'issues-board': return { place: workspace, layout: 'board', grouping: 'status', filters: {} };
    case 'issue-page': return { place: workspace, layout: 'list', grouping: 'status', filters: {}, taskId: SAMPLE_ISSUE };
    case 'issue-provenance': return { place: workspace, layout: 'list', grouping: 'status', filters: {}, taskId: SUGGESTED_TASK };
    case 'review-strip-model': return { place: mine, layout: 'list', grouping: 'status', filters: {}, review: true };
    case 'review-strip':
    case 'review-empty': return { place: mine, layout: 'list', grouping: 'status', filters: {}, review: true };
    case 'issue-history-review': return { place: workspace, layout: 'list', grouping: 'status', filters: {}, taskId: REVIEWED_ISSUE };
    case 'projects-list': return { place: { kind: 'projects', workspaceId: null }, layout: 'list' };
    case 'issue-status-popover':
    case 'issues-palette': return { place: mine, layout: 'list', grouping: 'status', filters: {} };
    case 'issues-shodh-empty': return { place: { kind: 'view', view: 'shodh', workspaceId: null }, layout: 'list', filters: {} };
    default: return null;
  }
}

/**
 * Settings → Model's "Your own API" scenes (`launch_probe::TOUR_SCENES`) and the card each
 * opens: the own server connected (the probe saves it for that scene only), Sarvam's setup,
 * and the own server's setup refusing plain http to a host name.
 */
const OWN_API_SCENES = new Map<string, 'sarvam' | 'custom'>([
  ['own-api-connected', 'custom'],
  ['own-api-sarvam', 'sarvam'],
  ['own-api-refused', 'custom'],
]);

/**
 * Settings → Model's built-in model scenes (`launch_probe::BUILT_IN_SCENES`): the card at each
 * step, from the sample status the probe sends.
 */
const BUILT_IN_SCENES = new Set(['built-in-model', 'built-in-model-downloading', 'built-in-model-starting', 'built-in-model-preparing', 'built-in-model-ready', 'built-in-model-failed']);

/** The connector scenes (`launch_probe::CONNECTOR_SCENES`) and the page each opens, on the sample status the probe sends. */
const CONNECTOR_SCENES = new Map<string, ConnectorId>([
  ['connector-calendar-setup', 'calendar'],
  ['connector-calendar', 'calendar'],
  ['connector-calendar-error', 'calendar'],
  ['connector-zotero-setup', 'zotero'],
  ['connector-zotero', 'zotero'],
  ['connector-zotero-error', 'zotero'],
]);

/** Settings → Model's sign-in scenes (`launch_probe::TOUR_SCENES`): the row, then its warning. */
const SIGN_IN_SCENES = new Set(['sign-in-antigravity', 'sign-in-antigravity-warning']);

/** Settings' Library sharing scenes (`launch_probe::LIBRARY_SHARING_SCENES`): the card, then how to connect an app. */
const LIBRARY_SHARING_SCENES = new Set(['library-sharing', 'library-sharing-connect']);

/** The scene of the Inbox notice for the removed sign-ins (`launch_probe::TOUR_SCENES`). */
const INBOX_SCENE = 'inbox-sign-in-removed';

/** The scene of the Inbox's daily review item (`launch_probe::TOUR_SCENES`). */
const INBOX_REVIEW_SCENE = 'inbox-review';

/** The scene of the Inbox's morning brief (`launch_probe::TOUR_SCENES`). */
const INBOX_BRIEF_SCENE = 'inbox-brief';

/** The Inbox's bell while its panel is open (`features/inbox/InboxButton.tsx`). */
const OPEN_INBOX_BELL = 'button[title="Inbox"][aria-expanded="true"]';

/** What `own-api-refused` types: plain http to a host name, which the address rule refuses. */
const REFUSED_ADDRESS = 'http://gpu-box:8000/v1';

/** How long the window waits for a scene's conversation to be open before setting its run. */
const SCENE_OPEN_TRIES = 30;
const SCENE_OPEN_INTERVAL_MS = 50;

/**
 * A `run-*` scene's run: the answer it is set on, its transcript's seed and actions, whether
 * its view opens, and whether Shodh closed there (shown as the app restores it).
 */
interface SceneRun {
  answerId: string;
  seed: unknown;
  actions: unknown[];
  open: boolean;
  closed: boolean;
}

function sceneRunOf(value: unknown): SceneRun | null {
  if (!isRecord(value) || typeof value.answerId !== 'string' || !isRecord(value.seed) || !Array.isArray(value.actions)) return null;
  return { answerId: value.answerId, seed: value.seed, actions: value.actions, open: value.open === true, closed: value.closed === true };
}

/** A live answer as the app shows it after Shodh closed during it: saved, then restored. */
function closedDuring(transcript: TranscriptState): TranscriptState {
  return fromPersisted(JSON.parse(JSON.stringify(toPersisted(transcript)))) ?? transcript;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** A `navigated` event's fields, as the run sends them, or null. */
function navigatedOf(value: unknown): NavigatedEvent | null {
  if (!isRecord(value) || typeof value.view !== 'string') return null;
  return {
    type: 'navigated',
    runId: 'launch-probe',
    view: value.view,
    focus: typeof value.focus === 'string' ? value.focus : null,
    target: (value.target ?? null) as NavigatedEvent['target'],
    label: typeof value.label === 'string' ? value.label : null,
  };
}

export function LaunchProbeHost(): null {
  const review = useCodeReview();
  const reviewRef = useRef(review);
  reviewRef.current = review;
  const theme = useTheme();
  const themeRef = useRef(theme);
  themeRef.current = theme;
  const sidebar = useSidebar();
  const sidebarRef = useRef(sidebar);
  sidebarRef.current = sidebar;
  const session = useChatSession();
  const sessionRef = useRef(session);
  sessionRef.current = session;
  const workspaces = useWorkspaces();
  const workspacesRef = useRef(workspaces);
  workspacesRef.current = workspaces;
  // What a scene changed, given back to the view after it: the chat open and the sidebar.
  const beforeSceneRef = useRef<{ conversationId: string | null; collapsed: boolean } | null>(null);

  /**
   * A `run-*` scene: once its conversation is open, its answer is set to the run as the
   * reducer builds it from the actions sent (the session's own update of a message), and
   * a finished run's view is opened by its button, as a click opens it.
   */
  const showRun = async (conversationId: string, run: SceneRun) => {
    for (let tries = 0; tries < SCENE_OPEN_TRIES; tries++) {
      const current = sessionRef.current;
      if (current.activeConversationId === conversationId && current.messages.some(m => m.id === run.answerId)) {
        // The recorded run, its clock moved to now, so a live timer reads seconds.
        const timed = rebaseRun(structuredClone(run.seed), run.actions, Date.now());
        const transcript = reduceAll(timed.seed as TranscriptState, timed.actions as TranscriptAction[]);
        if (run.closed) {
          sessionRef.current.updateMessage(run.answerId, { transcript: closedDuring(transcript) });
          return;
        }
        sessionRef.current.updateMessage(run.answerId, { transcript });
        if (run.open) {
          await new Promise(resolve => window.setTimeout(resolve, SCENE_OPEN_INTERVAL_MS * 4));
          document.querySelector<HTMLButtonElement>(`[data-testid="${RUN_PANEL_TOGGLE}"][aria-expanded="false"]`)?.click();
        }
        return;
      }
      await new Promise(resolve => window.setTimeout(resolve, SCENE_OPEN_INTERVAL_MS));
    }
    console.error(`Launch probe: the run's conversation ${conversationId} did not open`);
  };
  const showRunRef = useRef(showRun);
  showRunRef.current = showRun;

  /** Waits for the element `selector` finds (a view loading its data), then acts on it. */
  const whenShown = async (selector: string, act: (element: HTMLElement) => void) => {
    for (let tries = 0; tries < SCENE_OPEN_TRIES * 4; tries++) {
      const element = document.querySelector<HTMLElement>(selector);
      if (element) {
        act(element);
        return;
      }
      await new Promise(resolve => window.setTimeout(resolve, SCENE_OPEN_INTERVAL_MS));
    }
    console.error(`Launch probe: ${selector} did not show`);
  };
  const whenShownRef = useRef(whenShown);
  whenShownRef.current = whenShown;

  /**
   * An issue scene: the palette left open by the scene before is closed, then the issue views
   * are moved where the scene is (or the workspace's settings opened at its issue key), and
   * the status popover or the palette opened as their keys open them.
   */
  const showIssueScene = async (view: string) => {
    document.querySelector<HTMLInputElement>(PALETTE_INPUT)?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    document.querySelector<HTMLElement>(`[data-testid="${PROPERTY_POPOVER}"]`)?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    if (view === 'workspace-issue-key') {
      workspacesRef.current.openWorkspace(ISSUE_WORKSPACE, 'overview');
      void whenShown(`[data-testid="${ISSUE_KEY_FIELD}"]`, field => field.scrollIntoView({ block: 'center' }));
      return;
    }
    let request = issueRequest(view);
    if (view === 'project-page') {
      const project = (await listProjects(ISSUE_WORKSPACE)).find(p => p.name === SAMPLE_PROJECT);
      if (!project) {
        console.error('Launch probe: the sample project is missing');
        return;
      }
      request = { place: { kind: 'project', projectId: project.id }, layout: 'list', grouping: 'status', filters: {} };
    }
    if (!request) return;
    requestIssues(request);
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'tasks' }));
    if (view === 'issue-status-popover') {
      void whenShown('[data-issue-row]', row => {
        row.focus();
        row.dispatchEvent(new KeyboardEvent('keydown', { key: 's', code: 'KeyS', bubbles: true }));
      });
    } else if (view === 'issues-palette') {
      void whenShown('[data-issue-row]', row => {
        row.focus();
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', ctrlKey: !IS_MAC_PLATFORM, metaKey: IS_MAC_PLATFORM, bubbles: true }));
        void whenShown(PALETTE_INPUT, input => {
          // Typed as a person types it: the field's own setter, then its input event.
          const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
          setValue?.call(input, 'Set');
          input.dispatchEvent(new Event('input', { bubbles: true }));
        });
      });
    } else if (view === 'review-strip' || view === 'review-strip-model') {
      void whenShown(`${REVIEW_STRIP}[data-review-expanded="true"]`, strip => strip.scrollIntoView({ block: 'nearest' }));
    } else if (view === 'review-empty') {
      void whenShown(`${REVIEW_STRIP}[data-review-state="nothing"]`, strip => strip.scrollIntoView({ block: 'nearest' }));
    } else if (view === 'issue-history-review') {
      void whenShown(TASK_HISTORY, history => history.scrollIntoView({ block: 'end' }));
    }
  };
  const showIssueSceneRef = useRef(showIssueScene);
  showIssueSceneRef.current = showIssueScene;

  /**
   * A "Your own API" scene: Settings at its Model section, the picker read again (the probe
   * saved or removed the sample server, as a connect or a disconnect does), the scene's card
   * opened by a click, and the row brought into view. `own-api-refused` then types its
   * address into the field and sends the form.
   */
  const showOwnApiScene = async (view: string) => {
    const card = OWN_API_SCENES.get(view);
    if (!card) return;
    requestSettingsSection('models');
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
    announceModelChange();
    await whenShown(`[data-endpoint-card="${card}"]`, button => {
      if (button.getAttribute('aria-expanded') !== 'true') button.click();
    });
    await whenShown(`[data-testid="${OWN_API_ROW}"]`, row => row.scrollIntoView({ block: 'start' }));
    if (view !== 'own-api-refused') return;
    await whenShown(`[data-testid="${ENDPOINT_ADDRESS_FIELD}"]`, field => {
      // Typed as a person types it: the field's own setter, then its input event.
      const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setValue?.call(field, REFUSED_ADDRESS);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    // Sent once the typed address is drawn, as Enter in the field sends it.
    await new Promise(resolve => window.setTimeout(resolve, SCENE_OPEN_INTERVAL_MS * 4));
    document.querySelector<HTMLInputElement>(`[data-testid="${ENDPOINT_ADDRESS_FIELD}"]`)?.form?.requestSubmit();
  };
  const showOwnApiSceneRef = useRef(showOwnApiScene);
  showOwnApiSceneRef.current = showOwnApiScene;

  /**
   * A sign-in scene: Settings at its Model section, the picker read again, and Google
   * Antigravity's row brought into view; its warning closed (`sign-in-antigravity`) or shown by
   * a click on its "Sign in" (`sign-in-antigravity-warning`), as a person clicks it.
   */
  const showSignInScene = async (view: string) => {
    requestSettingsSection('models');
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
    announceModelChange();
    await whenShown('[data-connect-target="antigravity-sub"]', row => row.scrollIntoView({ block: 'center' }));
    const warning = document.querySelector<HTMLElement>(`[data-testid="${SIGN_IN_WARNING}"]`);
    if (view === 'sign-in-antigravity') {
      warning?.querySelector<HTMLButtonElement>('button:last-child')?.click();
      return;
    }
    if (!warning) {
      await whenShown('[data-sign-in-button="antigravity-sub"]:not([disabled])', button => button.click());
    }
    await whenShown(`[data-testid="${SIGN_IN_WARNING}"]`, block => block.scrollIntoView({ block: 'center' }));
  };
  /** A built-in model scene: Settings at its Model section, the card in view. */
  const showBuiltInScene = async () => {
    requestSettingsSection('models');
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
    await whenShown(`[data-testid="${BUILT_IN_CARD}"]`, card => card.scrollIntoView({ block: 'center' }));
  };
  const showBuiltInSceneRef = useRef(showBuiltInScene);
  showBuiltInSceneRef.current = showBuiltInScene;

  const showSignInSceneRef = useRef(showSignInScene);
  showSignInSceneRef.current = showSignInScene;

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    listen<unknown>(LAUNCH_PROBE_EVENT, event => {
      const payload = event.payload;
      if (!isRecord(payload)) return;
      // The Inbox scene's panel is closed again by the scene after it, as its bell closes it.
      if (payload.kind === 'show' && payload.view !== INBOX_SCENE) {
        document.querySelector<HTMLButtonElement>(OPEN_INBOX_BELL)?.click();
      }
      // The built-in model card shows its sample in its own scenes only.
      if (payload.kind === 'show') showSampleStatus(isRecord(payload.builtIn) ? (payload.builtIn as unknown as BuiltInStatus) : null);
      // The start screen is drawn as a new install's in its own scene only.
      if (payload.kind === 'show') showTodayAsNew(payload.view === 'today-empty');
      // The sample mailbox, and the sample prompt, in their own scenes only.
      if (payload.kind === 'show') {
        const email = isRecord(payload.email) ? payload.email : null;
        showSampleEmail(email && isRecord(email.status) ? (email as unknown as EmailSample) : null);
        showSampleApproval(email && isRecord(email.approval) ? (email.approval as unknown as StepApproval) : null);
      }
      // The same for a connector's page; the view after it opens at the gallery again.
      if (payload.kind === 'show') {
        showSampleStatuses(isRecord(payload.connectors) ? payload.connectors : {});
        rememberConnectorPage(null);
      }
      // The sample Tally, in its own scenes only.
      if (payload.kind === 'show') showSampleTally(isRecord(payload.tally) ? (payload.tally as unknown as TallySample) : null);
      if (payload.kind === 'follow' && Array.isArray(payload.navigations)) {
        for (const raw of payload.navigations) {
          const navigated = navigatedOf(raw);
          if (!navigated) continue;
          const nav = navigationFromEvent(navigated);
          if (nav.target) publishTarget(nav.target);
          const tab = normalizeViewTab(nav.view);
          if (tab) window.dispatchEvent(new CustomEvent('switchTab', { detail: tab }));
        }
      } else if (payload.kind === 'openDesign' && typeof payload.checkId === 'string') {
        designApi
          .get(payload.checkId)
          .then(found => reviewRef.current?.openDesign(found))
          .catch(error => console.error('Launch probe: the design check could not be opened:', error));
      } else if (payload.kind === 'show' && typeof payload.view === 'string' && SCENES.has(payload.view) && typeof payload.conversation === 'string') {
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        beforeSceneRef.current ??= {
          conversationId: sessionRef.current.activeConversationId,
          collapsed: sidebarRef.current.collapsed,
        };
        sidebarRef.current.setSidebarCollapsed(true);
        const conversationId = payload.conversation;
        sessionRef.current.switchConversation(conversationId);
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'ask' }));
        const run = sceneRunOf(payload.run);
        if (run) void showRunRef.current(conversationId, run);
        // The code map's details, opened by its chip as a click opens them.
        if (payload.view === 'code-map') {
          void whenShownRef.current(`[data-testid="${CODE_MAP_CHIP}"][aria-expanded="false"]`, chip => chip.click());
        }
        // The last answer's suggestion cards, brought into view as a scroll brings them.
        if (payload.view === 'chat-suggestions') {
          void whenShownRef.current(`${PROPOSAL_CARDS} [data-proposal-state="saved"]`, () => {
            const all = document.querySelectorAll<HTMLElement>(PROPOSAL_CARDS);
            all[all.length - 1]?.scrollIntoView({ block: 'center' });
          });
        }
        // The earlier answer's task card in its edit row, as a click on its Edit opens it.
        if (payload.view === 'chat-suggestion-edit') {
          void whenShownRef.current(`${PROPOSAL_CARDS} [data-proposal-edit]:not([disabled])`, edit => {
            edit.click();
            edit.closest<HTMLElement>(PROPOSAL_CARDS)?.scrollIntoView({ block: 'center' });
          });
        }
      } else if (payload.kind === 'show' && typeof payload.view === 'string' && TODAY_SCENES.has(payload.view)) {
        // The start screen: a new chat, as New chat opens one.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        // The view after it gets back the chat shown before.
        const before = beforeSceneRef.current ?? {
          conversationId: sessionRef.current.activeConversationId,
          collapsed: sidebarRef.current.collapsed,
        };
        beforeSceneRef.current = before;
        sidebarRef.current.setSidebarCollapsed(before.collapsed);
        if (sessionRef.current.activeConversation?.messages.length !== 0) sessionRef.current.createConversation();
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'ask' }));
        void whenShownRef.current(`${TODAY_BLOCK}[data-state="${payload.view === 'today-empty' ? 'offer' : 'rows'}"]`, block => block.scrollIntoView({ block: 'center' }));
      } else if (payload.kind === 'show' && payload.view === 'task-sheet') {
        // The sample task's sheet, as a click on its card opens it.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        openInTasks({ taskId: SAMPLE_TASK });
      } else if (payload.kind === 'show' && typeof payload.view === 'string' && ISSUE_SCENES.has(payload.view)) {
        // Tasks' issue views, as their keys, requests and palette move them.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        void showIssueSceneRef.current(payload.view);
      } else if (payload.kind === 'show' && payload.view === 'settings-background') {
        // Settings at its Background part, as the section's menu opens it.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        requestSettingsSection('general');
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
        void whenShownRef.current(`[data-testid="${BACKGROUND_SETTINGS}"]`, part => part.scrollIntoView({ block: 'start' }));
      } else if (payload.kind === 'show' && payload.view === 'settings-review') {
        // Settings at its Daily review part, as the section's menu opens it.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        requestSettingsSection('general');
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
        void whenShownRef.current(`[data-testid="${REVIEW_SETTINGS}"]`, part => part.scrollIntoView({ block: 'start' }));
      } else if (payload.kind === 'show' && payload.view === 'settings-personality') {
        // Settings at its Personality part, the same way.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        requestSettingsSection('general');
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
        void whenShownRef.current(`[data-testid="${PERSONALITY_SETTINGS}"]`, part => part.scrollIntoView({ block: 'start' }));
      } else if (payload.kind === 'show' && typeof payload.view === 'string' && LIBRARY_SHARING_SCENES.has(payload.view)) {
        // Settings → Tools & connections at Library sharing, with Claude Code's Connect clicked or not.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        requestSettingsSection('tools');
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
        const wanted = payload.view === 'library-sharing-connect' ? 'false' : 'true';
        void whenShownRef.current(`[data-testid="${LIBRARY_SHARING_CARD}"] [${CONNECT_BUTTON}="claude-code"]`, button => {
          // Opened for its own scene, closed again for the card's.
          if (button.getAttribute('aria-expanded') === wanted) button.click();
          button.closest(`[data-testid="${LIBRARY_SHARING_CARD}"]`)?.scrollIntoView({ block: 'start' });
        });
      } else if (payload.kind === 'show' && payload.view === 'settings-screen') {
        // Settings at its Screen part (the screen shortcut), as the section's menu opens it.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        requestSettingsSection('general');
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
        void whenShownRef.current(`[data-testid="${SCREEN_SETTINGS}"]`, part => part.scrollIntoView({ block: 'start' }));
      } else if (payload.kind === 'show' && payload.view === 'settings-control') {
        // Settings at its Desktop control part, as the section's menu opens it.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        requestSettingsSection('general');
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
        // Where the system has no desktop control, the part above it is what there is to see.
        void whenShownRef.current(`[data-testid="${SCREEN_SETTINGS}"]`, part => part.scrollIntoView({ block: 'start' }));
        void whenShownRef.current(`[data-testid="${CONTROL_SETTINGS}"]`, part => part.scrollIntoView({ block: 'start' }));
      } else if (payload.kind === 'show' && typeof payload.view === 'string' && OWN_API_SCENES.has(payload.view)) {
        // Settings → Model's "Your own API" cards, as a click on a card opens its setup.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        void showOwnApiSceneRef.current(payload.view);
      } else if (payload.kind === 'show' && typeof payload.view === 'string' && (SIGN_IN_SCENES.has(payload.view) || BUILT_IN_SCENES.has(payload.view) || CONNECTOR_SCENES.has(payload.view) || payload.view === INBOX_SCENE || payload.view === INBOX_BRIEF_SCENE || payload.view === INBOX_REVIEW_SCENE)) {
        // Settings → Model's sign-ins or built-in model, a connector's page, or the Inbox on the removed sign-ins' notice, the morning brief or the daily review.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        if (payload.view === INBOX_SCENE) {
          if (!document.querySelector(OPEN_INBOX_BELL)) window.dispatchEvent(new Event(OPEN_INBOX_EVENT));
        } else if (payload.view === INBOX_BRIEF_SCENE || payload.view === INBOX_REVIEW_SCENE) {
          // A panel left open was closed above, so it opens on Attention.
          window.dispatchEvent(new Event(OPEN_INBOX_EVENT));
        } else if (CONNECTOR_SCENES.has(payload.view)) {
          requestConnectorPage({ connector: CONNECTOR_SCENES.get(payload.view), tab: null });
          window.dispatchEvent(new CustomEvent('switchTab', { detail: 'connectors' }));
        } else if (BUILT_IN_SCENES.has(payload.view)) {
          void showBuiltInSceneRef.current();
        } else {
          void showSignInSceneRef.current(payload.view);
        }
      } else if (payload.kind === 'show' && typeof payload.view === 'string' && (EMAIL_SCENES.has(payload.view) || TALLY_SCENES.has(payload.view))) {
        // Connectors at Gmail's or Tally's page, or back at the tiles, as a click on Connectors goes back.
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        if (payload.view === 'email-tiles' || payload.view === 'tally-tiles') {
          document.querySelector<HTMLButtonElement>('[data-connectors-back]')?.click();
        } else {
          requestConnectorPage({ connector: TALLY_SCENES.has(payload.view) ? 'tally' : 'gmail', tab: null });
        }
        window.dispatchEvent(new CustomEvent('switchTab', { detail: 'connectors' }));
      } else if (payload.kind === 'show' && typeof payload.view === 'string') {
        const tab = normalizeViewTab(payload.view);
        if (!tab) return;
        reviewRef.current?.close();
        if ((payload.theme === 'light' || payload.theme === 'dark') && payload.theme !== themeRef.current.theme) {
          themeRef.current.toggleTheme();
        }
        const before = beforeSceneRef.current;
        if (before) {
          beforeSceneRef.current = null;
          sidebarRef.current.setSidebarCollapsed(before.collapsed);
          if (before.conversationId) sessionRef.current.switchConversation(before.conversationId);
        }
        window.dispatchEvent(new CustomEvent('switchTab', { detail: tab }));
      } else if (payload.kind === 'measure' && typeof payload.view === 'string' && typeof payload.theme === 'string') {
        const { count, lines } = clippedText(document);
        invoke('launch_probe_text_fit', {
          view: payload.view,
          theme: payload.theme,
          width: window.innerWidth,
          height: window.innerHeight,
          count,
          clipped: lines,
          chats: chatRoom(document),
        }).catch(error => console.error('Launch probe: the text measure was not delivered:', error));
      }
    })
      .then(fn => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(error => console.error('Launch probe: could not listen:', error));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  return null;
}
