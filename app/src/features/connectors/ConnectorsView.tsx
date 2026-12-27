import React, { useCallback, useEffect, useRef, useState } from 'react';
import { cn } from '../../lib/utils';
import { CONNECTORS, connectorsHere, type ConnectorInfo } from './registry';
import {
  OPEN_CONNECTOR_PAGE,
  escapeGoesBack,
  lastConnectorPage,
  rememberConnectorPage,
  peekRequestedConnectorPage,
  takeRequestedConnectorPage,
  type ConnectorPage,
} from './navigation';
import { slackPill, stalePill, tileAction, type Pill, type SlackTabId } from './slackModel';
import { STALE_TITLE, freshness } from '../../lib/freshness';
import { SlackMark } from './SlackLogo';
import { SlackPage } from './SlackPage';
import { EMPTY_WIZARD, type WizardState } from './SlackSetup';
import { telegramPill, telegramTileAction, type TelegramTabId } from './telegramModel';
import { TelegramMark } from './TelegramLogo';
import { TelegramPage } from './TelegramPage';
import { EMPTY_TELEGRAM_WIZARD, type TelegramWizardState } from './TelegramSetup';
import { FOCUS_RING, Skeleton, StatusPill } from './ui';
import { useSlackStatus } from './useSlackStatus';
import { useTelegramStatus } from './useTelegramStatus';
import { githubPill, githubTileAction, type GitHubTabId } from './githubModel';
import { GitHubMark } from './GitHubLogo';
import { GitHubPage } from './GitHubPage';
import { EMPTY_GITHUB_WIZARD, type GitHubWizardState } from './GitHubSetup';
import { useGitHubStatus } from './useGitHubStatus';
import { emailPill, emailTileAction, EMPTY_EMAIL_WIZARD, type EmailTabId, type EmailWizardState } from './emailModel';
import { EmailPage } from './EmailPage';
import { useEmailSample, useEmailStatus } from './useEmailStatus';
import { CalendarPage } from './CalendarPage';
import { useCalendarStatus } from './calendarApi';
import { calendarPill, calendarTileAction } from './calendarModel';
import { ZoteroPage } from './ZoteroPage';
import { useZoteroStatus } from './zoteroApi';
import { zoteroPill, zoteroTileAction } from './zoteroModel';
import { DriveMark } from './DriveLogo';
import { DrivePage } from './DrivePage';
import { useDriveStatus } from './driveApi';
import { drivePill, driveTileAction } from './driveModel';
import { ServiceMark } from './ServiceMark';
import { tallyPill, tallyTileAction } from './tallyModel';
import { TallyPage } from './TallyPage';
import { useTallyStatus } from './useTallyStatus';
import { PageFrame } from '../../components/shell/PageFrame';

/** A connector in the gallery: its mark, name, one line, its state and one action. */
function ConnectorTile({
  info,
  mark,
  pill,
  action,
  loadError,
  onOpen,
}: {
  info: ConnectorInfo;
  mark: React.ReactNode;
  pill: Pill | null;
  action: 'Connect' | 'Manage' | 'Open';
  loadError: string | null;
  onOpen: () => void;
}) {
  // A status kept from an earlier read is not shown as current once a refresh failed.
  const fresh = freshness(pill !== null, loadError);
  const state =
    fresh === 'fresh'
      ? `${pill.label}${pill.reason ? `, ${pill.reason}` : ''}`
      : fresh === 'stale'
        ? `${STALE_TITLE.toLowerCase()}, last known ${pill.label}`
        : fresh === 'failed'
          ? 'could not be loaded'
          : 'loading';
  return (
    <li>
      <button
        type="button"
        data-connector={info.id}
        onClick={onOpen}
        aria-label={`${info.name}: ${state}. ${action}`}
        className={cn(
          'group w-full h-full flex flex-col gap-4 p-5 rounded-xl border border-shodh-border bg-shodh-surface text-start hover:border-shodh-border-strong hover:bg-shodh-raised transition-colors duration-micro',
          FOCUS_RING,
        )}
      >
        <span className="flex items-start gap-3.5">
          {mark}
          <span className="min-w-0 flex-1 flex flex-col gap-1">
            <span className="text-body-lg font-semibold text-shodh-text">{info.name}</span>
            <span className="text-small leading-[1.5] text-shodh-text-secondary">{info.summary}</span>
          </span>
        </span>
        {/* The status has a line of its own, so its reason is never cut; the action keeps
            the same place on every tile. */}
        <span className="mt-auto flex flex-col gap-2.5 min-w-0">
          <span className="flex min-w-0">
            {fresh === 'fresh' ? (
              <StatusPill pill={pill} wrap />
            ) : fresh === 'stale' ? (
              <StatusPill pill={stalePill(pill)} wrap />
            ) : loadError ? (
              <span className="text-caption text-shodh-error">Could not be loaded</span>
            ) : (
              <Skeleton className="h-6 w-28 rounded-full" />
            )}
          </span>
          <span className="flex items-center gap-3 min-w-0">
            <span className="min-w-0 flex-1 text-caption text-shodh-text-muted truncate">{pill?.team ?? ''}</span>
            <span
              aria-hidden="true"
              className={cn(
                'shrink-0 h-8 px-3 inline-flex items-center rounded-lg border text-small font-semibold transition-colors duration-micro',
                action === 'Connect'
                  ? 'border-transparent bg-shodh-accent text-shodh-on-accent group-hover:bg-shodh-accent-hover'
                  : 'border-shodh-border text-shodh-text-secondary group-hover:text-shodh-text',
              )}
            >
              {action}
            </span>
          </span>
        </span>
      </button>
    </li>
  );
}

/**
 * Connectors: a gallery of tiles, one per connector, and each connector's page. The page
 * shown last is remembered for this session; an Inbox item opens a page at its tab.
 */
export default function ConnectorsView() {
  const slack = useSlackStatus();
  const telegram = useTelegramStatus();
  const github = useGitHubStatus();
  const email = useEmailStatus();
  const emailSample = useEmailSample();
  // Each tile keeps its own setup, so going back and forth loses nothing.
  const [emailWizards, setEmailWizards] = useState<Record<'gmail' | 'email', EmailWizardState>>({ gmail: EMPTY_EMAIL_WIZARD, email: EMPTY_EMAIL_WIZARD });
  const calendar = useCalendarStatus();
  const zotero = useZoteroStatus();
  const tally = useTallyStatus();
  const drive = useDriveStatus();
  const [githubWizard, setGithubWizard] = useState<GitHubWizardState>(EMPTY_GITHUB_WIZARD);
  const [telegramWizard, setTelegramWizard] = useState<TelegramWizardState>(EMPTY_TELEGRAM_WIZARD);
  // Read, not taken, during render: the first render may run again before it shows.
  const [asked, setPage] = useState<ConnectorPage | null>(() => peekRequestedConnectorPage() ?? lastConnectorPage());
  // A copy of Shodh without Google Drive has no page for it.
  const page = asked?.connector === 'drive' && drive.status?.available === false ? null : asked;
  const [wizard, setWizard] = useState<WizardState>(EMPTY_WIZARD);
  const rootRef = useRef<HTMLDivElement>(null);
  const tilesRef = useRef<HTMLUListElement>(null);

  const show = useCallback((next: ConnectorPage | null) => {
    setPage(next);
    rememberConnectorPage(next);
  }, []);

  useEffect(() => {
    const onOpen = () => {
      const requested = takeRequestedConnectorPage();
      if (requested) {
        show(requested);
        rootRef.current?.scrollTo({ top: 0 });
      }
    };
    // The page asked for before the view mounted (shown by the first render) is taken here.
    onOpen();
    window.addEventListener(OPEN_CONNECTOR_PAGE, onOpen);
    return () => window.removeEventListener(OPEN_CONNECTOR_PAGE, onOpen);
  }, [show]);

  const back = useCallback(() => {
    const from = page?.connector ?? null;
    show(null);
    // Focus goes back to the tile that was opened.
    window.requestAnimationFrame(() => {
      const tiles = tilesRef.current;
      const tile = from ? tiles?.querySelector<HTMLButtonElement>(`button[data-connector="${from}"]`) : null;
      (tile ?? tiles?.querySelector<HTMLButtonElement>('button'))?.focus();
    });
  }, [show, page]);

  // Escape on a page goes back to the gallery, unless a field, menu or confirm took it.
  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!page || e.key !== 'Escape' || e.defaultPrevented) return;
    if (!escapeGoesBack(e.target as HTMLElement)) return;
    e.preventDefault();
    back();
  };

  const slackTab = (page?.connector === 'slack' ? page.tab : null) as SlackTabId | null;
  const telegramTab = (page?.connector === 'telegram' ? page.tab : null) as TelegramTabId | null;
  const githubTab = (page?.connector === 'github' ? page.tab : null) as GitHubTabId | null;

  return (
    <PageFrame
      ref={rootRef}
      onKeyDown={onKeyDown}
      title="Connectors"
      lede="Nothing connects until you set it up"
      heading={!page}
    >
        {page?.connector === 'gmail' || page?.connector === 'email' ? (
          <EmailPage
            key={page.connector}
            tile={page.connector}
            name={CONNECTORS.find(c => c.id === page.connector)?.name ?? ''}
            email={email}
            wizard={emailSample?.wizard ?? emailWizards[page.connector]}
            onWizard={next => setEmailWizards(all => ({ ...all, [page.connector]: next }))}
            tab={(page.tab as EmailTabId | null) ?? 'overview'}
            onTab={next => show({ connector: page.connector, tab: next })}
            onBack={back}
          />
        ) : page?.connector === 'tally' ? (
          <TallyPage tally={tally} onBack={back} />
        ) : page?.connector === 'slack' ? (
          <SlackPage
            slack={slack}
            wizard={wizard}
            onWizard={setWizard}
            tab={slackTab ?? 'overview'}
            onTab={next => show({ connector: 'slack', tab: next })}
            onBack={back}
          />
        ) : page?.connector === 'github' ? (
          <GitHubPage
            github={github}
            wizard={githubWizard}
            onWizard={setGithubWizard}
            tab={githubTab ?? 'overview'}
            onTab={next => show({ connector: 'github', tab: next })}
            onBack={back}
            highlight={page.item ?? null}
          />
        ) : page?.connector === 'calendar' ? (
          <CalendarPage calendar={calendar} onBack={back} />
        ) : page?.connector === 'zotero' ? (
          <ZoteroPage zotero={zotero} onBack={back} />
        ) : page?.connector === 'drive' ? (
          <DrivePage drive={drive} onBack={back} />
        ) : page?.connector === 'telegram' ? (
          <TelegramPage
            telegram={telegram}
            wizard={telegramWizard}
            onWizard={setTelegramWizard}
            tab={telegramTab ?? 'overview'}
            onTab={next => show({ connector: 'telegram', tab: next })}
            onBack={back}
          />
        ) : (
          <>
            <ul ref={tilesRef} aria-label="Connectors" className="m-0 p-0 list-none grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3">
              {connectorsHere(drive.status?.available === true).map(info => {
                const open = () => show({ connector: info.id, tab: null });
                if (info.id === 'gmail' || info.id === 'email') {
                  const status = email.status;
                  return (
                    <ConnectorTile
                      key={info.id}
                      info={info}
                      mark={<ServiceMark service={info.id} />}
                      pill={status ? emailPill(status, info.id) : null}
                      action={status ? emailTileAction(status, info.id) : 'Open'}
                      loadError={email.loadError}
                      onOpen={open}
                    />
                  );
                }
                if (info.id === 'tally') {
                  const status = tally.status;
                  return (
                    <ConnectorTile
                      key={info.id}
                      info={info}
                      mark={<ServiceMark service="tally" />}
                      pill={status ? tallyPill(status) : null}
                      action={status ? tallyTileAction(status) : 'Open'}
                      loadError={tally.loadError}
                      onOpen={open}
                    />
                  );
                }
                if (info.id === 'github') {
                  const status = github.status;
                  return (
                    <ConnectorTile
                      key={info.id}
                      info={info}
                      mark={<GitHubMark size="md" />}
                      pill={status ? githubPill(status, github.now) : null}
                      action={status ? githubTileAction(status) : 'Open'}
                      loadError={github.loadError}
                      onOpen={open}
                    />
                  );
                }
                if (info.id === 'calendar') {
                  const status = calendar.status;
                  return (
                    <ConnectorTile
                      key={info.id}
                      info={info}
                      mark={<ServiceMark service="calendar" />}
                      pill={status ? calendarPill(status) : null}
                      action={status ? calendarTileAction(status) : 'Open'}
                      loadError={calendar.loadError}
                      onOpen={open}
                    />
                  );
                }
                if (info.id === 'zotero') {
                  const status = zotero.status;
                  return (
                    <ConnectorTile
                      key={info.id}
                      info={info}
                      mark={<ServiceMark service="zotero" />}
                      pill={status ? zoteroPill(status) : null}
                      action={status ? zoteroTileAction(status) : 'Open'}
                      loadError={zotero.loadError}
                      onOpen={open}
                    />
                  );
                }
                if (info.id === 'drive') {
                  const status = drive.status;
                  return (
                    <ConnectorTile
                      key={info.id}
                      info={info}
                      mark={<DriveMark />}
                      pill={status ? drivePill(status) : null}
                      action={status ? driveTileAction(status) : 'Open'}
                      loadError={drive.loadError}
                      onOpen={open}
                    />
                  );
                }
                if (info.id === 'telegram') {
                  const status = telegram.status;
                  return (
                    <ConnectorTile
                      key={info.id}
                      info={info}
                      mark={<TelegramMark size="md" />}
                      pill={status ? telegramPill(status) : null}
                      action={status ? telegramTileAction(status) : 'Open'}
                      loadError={telegram.loadError}
                      onOpen={open}
                    />
                  );
                }
                const status = slack.status;
                return (
                  <ConnectorTile
                    key={info.id}
                    info={info}
                    mark={<SlackMark size="md" />}
                    pill={status ? slackPill(status) : null}
                    action={status ? tileAction(status) : 'Open'}
                    loadError={slack.loadError}
                    onOpen={open}
                  />
                );
              })}
            </ul>
          </>
        )}
    </PageFrame>
  );
}
