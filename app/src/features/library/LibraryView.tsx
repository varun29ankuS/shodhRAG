import React, { useCallback, useEffect, useId, useMemo, useState } from 'react';
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  Folder,
  FolderOpen,
  FolderPlus,
  FolderSearch,
  Network,
  RotateCcw,
  Trash2,
} from 'lucide-react';
import { cn } from '../../lib/utils';
import { relativeTime } from '../../utils/time';
import { SetupCard } from '../setup/SetupCard';
import { CpuSearchNotice } from '../status/CpuSearchNotice';
import { SnippetShelf } from '../research/SnippetShelf';
import { CompareResults } from '../research/CompareResults';
import { PaperGraphView } from '../research/PaperGraphView';
import { PaperPage } from '../research/PaperPage';
import { ConceptPage } from '../research/ConceptPage';
import type { GraphPage } from '../research/graphTypes';
import { useNavigationTarget } from '../agent/useNavigationTarget';
import { agentItemKey, revealAgentItem } from '../../lib/agentHighlight';
import { folderMark } from '../beside/marks';
import { baseName } from './fileTree';
import type { FileNode } from './fileTree';
import { FileBrowser } from './FileBrowser';
import { showInFolder } from './fileActions';
import { explainFailure, groupFailures } from './indexingAdvice';
import { FailureDetails } from './FailureDetails';
import { useSkippedFiles } from './useSkippedFiles';
import type { IndexingAction, IndexingAdvice } from './indexingAdvice';
import { useSearchModels } from '../setup/SearchModelsContext';
import { groupSourcesByKind, progressPercent, syncProgressLine } from './sources';
import type { LibrarySource } from './sources';
import { NOT_ADDED_REASON } from './reconcile';
import type { Reconciliation } from './reconcile';
import { countOf } from '../../lib/plural';
import { RecallSection } from '../recall/RecallSection';
import { RecallViewer } from '../recall/RecallViewer';
import { isReceipt } from '../recall/recallModel';
import { WhatsNewSection } from '../whatsNew/WhatsNewSection';
import { PageFrame } from '../../components/shell/PageFrame';
import { ServiceMark } from '../connectors/ServiceMark';
import { requestConnectorPage } from '../connectors/navigation';
import { DriveMark } from '../connectors/DriveLogo';
import { filesText } from '../connectors/driveModel';
import { papersText } from '../connectors/zoteroModel';
import { DRIVE_SOURCE, type DriveHoldings } from './driveSource';
import { ZOTERO_SOURCE, type ZoteroHoldings } from './zoteroSource';
import { tr } from '../../i18n/tr';
import { ViewState } from '../../components/shell/ViewState';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

const PRIMARY_BUTTON = cn(
  'h-9 px-3.5 inline-flex items-center gap-2 rounded-lg bg-shodh-accent text-shodh-on-accent text-small font-semibold hover:bg-shodh-accent-hover transition-colors duration-micro',
  FOCUS_RING,
);

const QUIET_BUTTON = cn(
  'h-8 px-2.5 inline-flex items-center gap-1.5 rounded-lg text-small text-shodh-text-secondary hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
  FOCUS_RING,
);

interface LibraryViewProps {
  sources: LibrarySource[];
  /** Documents in the index (from `get_statistics`). */
  totalDocs: number;
  /** The index is still opening; file lists wait for it. */
  indexReady: boolean;
  onAddFolder: () => void;
  onReindex: (id: string) => void;
  onToggleSource: (id: string) => void;
  onRemoveSource: (id: string, event: React.MouseEvent) => void;
  onAskAboutFile: (file: FileNode, source: LibrarySource) => void;
  /** The file browser counted a source's indexed files. */
  onFileCount: (id: string, count: number) => void;
  /** Source the agent pointed at (`show_source`): its card is scrolled to and highlighted. */
  focusedSourceId?: string | null;
  /** What the index holds from Zotero, and whether answers use it. */
  zotero: ZoteroHoldings | null;
  zoteroInAsk: boolean;
  onToggleZotero: () => void;
  /** The same for Google Drive. */
  drive: DriveHoldings | null;
  driveInAsk: boolean;
  onToggleDrive: () => void;
  /** Indexed files inside no listed folder, and their folders (see `reconcile`). */
  unlisted: Reconciliation;
  /** How many of the group folders "Add these folders" adds (see `addableFolders`). */
  addableFolders: number;
  onAddUnlisted: () => void;
  /** Adding the unlisted files' folders is under way. */
  unlistedBusy: boolean;
}

/**
 * Library: every source Shodh can search. Today these are folders on this
 * computer, shown as cards with live indexing progress, counts, the last
 * indexing time and the files that could not be indexed. A card opens the
 * folder in the file browser.
 */
export function LibraryView({
  sources,
  totalDocs,
  indexReady,
  onAddFolder,
  onReindex,
  onToggleSource,
  onRemoveSource,
  onAskAboutFile,
  onFileCount,
  focusedSourceId = null,
  zotero,
  zoteroInAsk,
  onToggleZotero,
  drive,
  driveInAsk,
  onToggleDrive,
  unlisted,
  addableFolders,
  onAddUnlisted,
  unlistedBusy,
}: LibraryViewProps) {
  const [browsingId, setBrowsingId] = useState<string | null>(null);
  const browsing = sources.find(s => s.id === browsingId) ?? null;
  /** The graph area (graph, paper, method or dataset page) with its back stack. */
  const [graphPages, setGraphPages] = useState<GraphPage[]>([]);
  const graphPage = graphPages[graphPages.length - 1] ?? null;
  const pushPage = useCallback((page: GraphPage) => setGraphPages(stack => [...stack, page]), []);
  const popPage = useCallback(() => setGraphPages(stack => stack.slice(0, -1)), []);
  /** A coding session opened at a receipt (Recall's viewer). */
  const [recallReceipt, setRecallReceipt] = useState<string | null>(null);

  const reportCount = useCallback((count: number) => {
    if (browsingId) onFileCount(browsingId, count);
  }, [browsingId, onFileCount]);

  // The browsed source was removed.
  useEffect(() => {
    if (browsingId && !browsing) setBrowsingId(null);
  }, [browsingId, browsing]);

  // The assistant pointed at a source (show_source, add_folder, reindex_source): leave the
  // file browser and the graph so its card shows. The shell scrolls to and highlights the
  // card (lib/agentHighlight); the target stays the shell's to take.
  useNavigationTarget('source', () => {
    setBrowsingId(null);
    setGraphPages([]);
    setRecallReceipt(null);
  }, { consume: false });

  // The assistant opened a part of the Library: the paper graph, a paper's page, or the
  // snippet shelf with the snippet it saved or named highlighted.
  useNavigationTarget('library', target => {
    setBrowsingId(null);
    setRecallReceipt(null);
    if (target.section === 'paper' && target.item) {
      setGraphPages([{ kind: 'graph' }, { kind: 'paper', id: target.item }]);
    } else if (target.section === 'graph') {
      setGraphPages([{ kind: 'graph' }]);
    } else if (target.section === 'snippets') {
      setGraphPages([]);
      revealAgentItem(target.item ? agentItemKey('snippet', target.item) : agentItemKey('library-section', 'snippets'), {
        missed: 'Shodh pointed at a snippet that the shelf does not show now.',
      });
    } else if (target.section === 'recall') {
      setGraphPages([]);
      // A receipt opens the session at that turn; without one, the section is shown.
      if (isReceipt(target.item)) setRecallReceipt(target.item);
      else revealAgentItem(agentItemKey('library-section', 'recall'), { missed: 'Shodh pointed at the coding sessions, which the Library does not show now.' });
    } else if (target.section === 'whats_new') {
      setGraphPages([]);
      // A row (or a folder's switch) is highlighted; without one, the section is shown.
      revealAgentItem(target.item ? agentItemKey('whats-new', target.item) : agentItemKey('library-section', 'whats_new'), {
        missed: "Shodh pointed at What's new, which the Library does not show now.",
      });
    }
  });

  if (browsing && indexReady) {
    return (
      <div key={browsing.id} className="shell-view-enter h-full">
        <FileBrowser source={browsing} onExit={() => setBrowsingId(null)} onAskAboutFile={onAskAboutFile} onFileCount={reportCount} />
      </div>
    );
  }

  if (recallReceipt) {
    return (
      <PageFrame title="Library" heading={false}>
        <RecallViewer receipt={recallReceipt} onBack={() => setRecallReceipt(null)} />
      </PageFrame>
    );
  }

  if (graphPage) {
    const openPaper = (id: string) => pushPage({ kind: 'paper', id });
    const openConcept = (kind: 'method' | 'dataset', id: string) => pushPage({ kind, id });
    if (graphPage.kind === 'graph') {
      return (
        <PageFrame title="Paper graph" lede="How your papers cite each other" back={{ label: 'Library', onClick: popPage }}>
          <PaperGraphView onOpenPaper={openPaper} />
        </PageFrame>
      );
    }
    return (
      <PageFrame title="Library" heading={false}>
          {graphPage.kind === 'paper' ? (
            <PaperPage key={graphPage.id} paperId={graphPage.id} onBack={popPage} onOpenPaper={openPaper} onOpenConcept={openConcept} />
          ) : (
            <ConceptPage key={`${graphPage.kind}:${graphPage.id}`} kind={graphPage.kind} conceptId={graphPage.id} onBack={popPage} onOpenPaper={openPaper} />
          )}
      </PageFrame>
    );
  }

  const groups = groupSourcesByKind(sources);
  const indexing = sources.filter(s => s.status === 'indexing').length;
  const fileTotal = sources.reduce((sum, s) => sum + (s.fileCount || 0), 0);
  const unlistedCount = unlisted.unlisted.length;
  // Indexed files outside every folder still make a library: never show it as empty.
  const hasLibrary = sources.length > 0 || unlistedCount > 0 || zotero !== null || drive !== null;
  const unlistedCard = unlistedCount > 0 && (
    <UnlistedFilesCard
      unlisted={unlisted}
      addableFolders={addableFolders}
      busy={unlistedBusy}
      onAdd={onAddUnlisted}
    />
  );

  return (
    <PageFrame
      title="Library"
      lede={
        !hasLibrary
          ? 'Everything Shodh can search'
          : sources.length === 0 && unlistedCount === 0
            ? zotero && drive ? tr('library.connected.only') : drive ? tr('library.drive.only') : tr('library.zotero.only')
          : sources.length === 0
            ? `${countOf(unlistedCount, 'file')} in the index, in no folder listed here`
            : `${countOf(Math.max(totalDocs, fileTotal), 'file')} in ${countOf(sources.length, 'source')}${indexing > 0 ? ` · indexing ${indexing}` : ''}`
      }
      action={
        // The empty library's own card carries the one Add folder; the slot stays reserved.
        hasLibrary && (
          <button type="button" onClick={onAddFolder} className={PRIMARY_BUTTON}>
            <FolderPlus className="w-4 h-4" aria-hidden="true" />
            Add folder
          </button>
        )
      }
    >

        <SetupCard brief />

        <CpuSearchNotice />

        {unlistedCard}

        {hasLibrary && <WhatsNewSection />}

        {zotero && (
          <ConnectedCard
            source={ZOTERO_SOURCE}
            connector="zotero"
            name="Zotero"
            mark={<ServiceMark service="zotero" />}
            holds={tr('library.zotero.holds', { papers: papersText(zotero.papers), files: countOf(zotero.files, 'PDF') })}
            inAsk={zoteroInAsk}
            onToggle={onToggleZotero}
            focused={focusedSourceId === ZOTERO_SOURCE}
          />
        )}

        {drive && (
          <ConnectedCard
            source={DRIVE_SOURCE}
            connector="drive"
            name="Google Drive"
            mark={<DriveMark />}
            holds={filesText(drive.files)}
            inAsk={driveInAsk}
            onToggle={onToggleDrive}
            focused={focusedSourceId === DRIVE_SOURCE}
          />
        )}

        {!hasLibrary ? (
          <EmptyLibrary onAddFolder={onAddFolder} />
        ) : (
          groups.map(group => (
            <section key={group.id} aria-labelledby={`library-kind-${group.id}`} className="flex flex-col gap-3">
              <h2 id={`library-kind-${group.id}`} className="text-caption font-semibold uppercase tracking-[0.08em] text-shodh-text-faint">
                {group.label}
              </h2>
              <ul className="grid gap-3 grid-cols-[repeat(auto-fill,minmax(300px,1fr))]">
                {group.sources.map(source => (
                  <li key={source.id} data-agent-item={folderMark(source.path)} className="ask-rise rounded-xl">
                    <FolderCard
                      source={source}
                      focused={source.id === focusedSourceId}
                      browseDisabled={!indexReady}
                      onBrowse={() => setBrowsingId(source.id)}
                      onReindex={() => onReindex(source.id)}
                      onToggle={() => onToggleSource(source.id)}
                      onRemove={e => onRemoveSource(source.id, e)}
                    />
                  </li>
                ))}
              </ul>
            </section>
          ))
        )}

        <RecallSection onOpenReceipt={setRecallReceipt} />

        {hasLibrary && (
          <section aria-labelledby="library-snippets" className="flex flex-col gap-3">
            <div className="flex flex-col gap-0.5">
              <h2 id="library-snippets" data-agent-item={agentItemKey('library-section', 'snippets')} className="text-caption font-semibold uppercase tracking-[0.08em] text-shodh-text-faint">
                Snippets
              </h2>
              <p className="text-small text-shodh-text-muted">
                Regions saved from papers: figures, tables, equations and passages. Drag one onto the chat to ask about it.
              </p>
            </div>
            <SnippetShelf />
          </section>
        )}

        {hasLibrary && (
          <section aria-labelledby="library-graph" className="flex flex-col gap-3">
            <div className="flex items-end justify-between gap-3">
              <div className="flex flex-col gap-0.5">
                <h2 id="library-graph" className="text-caption font-semibold uppercase tracking-[0.08em] text-shodh-text-faint">
                  Graph
                </h2>
                <p className="text-small text-shodh-text-muted">
                  Which of your papers cite each other, what they build on, and a page for every paper, method and dataset.
                </p>
              </div>
              <button type="button" onClick={() => pushPage({ kind: 'graph' })} className={cn(QUIET_BUTTON, 'text-shodh-text font-medium border border-shodh-border')}>
                <Network className="w-3.5 h-3.5" aria-hidden="true" />
                Open graph
              </button>
            </div>
          </section>
        )}

        {hasLibrary && (
          <section aria-labelledby="library-compare" className="flex flex-col gap-3">
            <div className="flex flex-col gap-0.5">
              <h2 id="library-compare" className="text-caption font-semibold uppercase tracking-[0.08em] text-shodh-text-faint">
                Compare results
              </h2>
              <p className="text-small text-shodh-text-muted">
                Results extracted from papers’ tables, side by side. Every value opens the cell it came from.
              </p>
            </div>
            <CompareResults />
          </section>
        )}

    </PageFrame>
  );
}

/** Group folders listed by name; the rest are summed in the last line. */
const UNLISTED_LINES = 5;

/**
 * Indexed files that no folder here covers: answers can cite them, so the
 * Library says so and offers to add their folders.
 */
function UnlistedFilesCard({
  unlisted,
  addableFolders,
  busy,
  onAdd,
}: {
  unlisted: Reconciliation;
  addableFolders: number;
  busy: boolean;
  onAdd: () => void;
}) {
  const count = unlisted.unlisted.length;
  const { groups } = unlisted;
  const shown = groups.length > UNLISTED_LINES ? groups.slice(0, UNLISTED_LINES - 1) : groups;
  const rest = groups.slice(shown.length);
  const restFiles = rest.reduce((sum, g) => sum + g.files, 0);
  const skipped = groups.length - addableFolders;
  return (
    <section aria-labelledby="library-unlisted" className="rounded-xl border border-shodh-border bg-shodh-surface p-4 flex flex-col gap-3">
      <div className="flex flex-col gap-1">
        <h2 id="library-unlisted" className="m-0 text-body font-semibold text-shodh-text">
          {`${countOf(count, 'indexed file')} ${count === 1 ? "isn't" : "aren't"} in any folder here`}
        </h2>
        <p className="m-0 text-small text-shodh-text-muted">
          Answers in Ask can cite them. Add their folders to see them here and keep them in sync.
        </p>
      </div>
      <ul className="m-0 p-0 list-none flex flex-col gap-1" aria-label="Folders of these files">
        {shown.map(group => (
          <li key={group.folder} className="flex items-center gap-2 text-small text-shodh-text-secondary min-w-0">
            <Folder className="w-3.5 h-3.5 shrink-0 text-shodh-text-muted" aria-hidden="true" />
            <span className="truncate" title={group.folder}>{`${baseName(group.folder) || group.folder} (${group.files.toLocaleString()})`}</span>
          </li>
        ))}
        {rest.length > 0 && (
          <li className="text-small text-shodh-text-muted ps-6">
            {`and ${countOf(rest.length, 'more folder')} (${restFiles.toLocaleString()})`}
          </li>
        )}
      </ul>
      {skipped > 0 && (
        <p className="m-0 text-caption text-shodh-text-muted">
          {addableFolders === 0
            ? NOT_ADDED_REASON
            : `${countOf(skipped, 'folder')} ${skipped === 1 ? 'is' : 'are'} not added for you: a whole drive, your home folder or a folder holding it, or holding a folder already here.`}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        {addableFolders > 0 && (
          <button type="button" onClick={onAdd} disabled={busy} className={cn(PRIMARY_BUTTON, 'disabled:opacity-60')}>
            <FolderPlus className="w-4 h-4" aria-hidden="true" />
            Add these folders
          </button>
        )}
      </div>
    </section>
  );
}

function EmptyLibrary({ onAddFolder }: { onAddFolder: () => void }) {
  return (
    <ViewState
      kind="empty"
      icon={FolderPlus}
      title="No folders yet"
      detail="Add a folder to search it. Nothing is uploaded."
      action={
        <button type="button" onClick={onAddFolder} className={PRIMARY_BUTTON}>
          <FolderPlus className="w-4 h-4" aria-hidden="true" />
          Add folder
        </button>
      }
    />
  );
}

/** What was read through a connector: one source, managed on the connector's page. */
function ConnectedCard({
  source,
  connector,
  name,
  mark,
  holds,
  inAsk,
  onToggle,
  focused,
}: {
  source: string;
  connector: 'zotero' | 'drive';
  name: string;
  mark: React.ReactNode;
  holds: string;
  inAsk: boolean;
  onToggle: () => void;
  focused: boolean;
}) {
  const nameId = useId();
  const manage = () => {
    requestConnectorPage({ connector, tab: null });
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'connectors' }));
  };
  return (
    <article
      id={`library-source-${source}`}
      data-agent-item={agentItemKey('source', source)}
      aria-labelledby={nameId}
      aria-current={focused ? 'true' : undefined}
      className={cn('rounded-xl border bg-shodh-surface p-4 flex flex-wrap items-center gap-3', focused ? 'border-shodh-accent ring-1 ring-shodh-accent' : 'border-shodh-border')}
    >
      {mark}
      <div className="flex-1 min-w-0">
        <h2 id={nameId} className="m-0 text-body font-semibold text-shodh-text">{name}</h2>
        <p className="m-0 text-small text-shodh-text-secondary">{holds}</p>
      </div>
      <label className="flex items-center gap-1.5 text-caption text-shodh-text-muted cursor-pointer select-none">
        <input type="checkbox" checked={inAsk} onChange={onToggle} className={cn('w-3.5 h-3.5 accent-[var(--c-accent)] rounded', FOCUS_RING)} />
        {tr('library.connected.useInAsk')}
      </label>
      <button type="button" className={QUIET_BUTTON} onClick={manage}>
        {tr('library.connected.manage')}
      </button>
    </article>
  );
}

interface FolderCardProps {
  source: LibrarySource;
  /** The agent pointed at this source. */
  focused: boolean;
  browseDisabled: boolean;
  onBrowse: () => void;
  onReindex: () => void;
  onToggle: () => void;
  onRemove: (e: React.MouseEvent) => void;
}

/** One line on what to do about an indexing failure, with the button that does it. */
function AdviceLine({ advice, onAction }: { advice: IndexingAdvice; onAction: (action: IndexingAction) => void }) {
  return (
    <p className="m-0 flex flex-wrap items-center gap-x-2 gap-y-1 text-caption text-shodh-text-secondary">
      <span className="min-w-0">{advice.hint}</span>
      {advice.actionLabel && (
        <button
          type="button"
          onClick={() => onAction(advice.action)}
          className={cn('h-6 px-2 rounded-md bg-shodh-raised-2 text-caption font-medium text-shodh-text hover:bg-shodh-pressed transition-colors duration-micro', FOCUS_RING)}
        >
          {advice.actionLabel}
        </button>
      )}
    </p>
  );
}

function FolderCard({ source, focused, browseDisabled, onBrowse, onReindex, onToggle, onRemove }: FolderCardProps) {
  const [showFailures, setShowFailures] = useState(false);
  const failuresId = useId();
  const nameId = useId();
  const tried = source.failures ?? [];
  // Files that failed and files the folder holds but never indexes, in one list:
  // nothing is left out without a reason.
  const skipped = useSkippedFiles(source.path, source.status === 'ready', source.indexedAt);
  const failures = useMemo(
    () => [...tried, ...skipped.files.map(f => ({ file: f.file, reason: f.reason }))],
    [tried, skipped],
  );
  // Every skipped entry counts, also beyond those listed.
  const notIndexed = tried.length + skipped.total;
  const percent = progressPercent(source);
  const { install } = useSearchModels();
  const act = (action: IndexingAction) => {
    if (action === 'reindex') onReindex();
    else if (action === 'show_in_folder') void showInFolder(source.path);
    else if (action === 'install_search_models') void install();
  };
  // Grouped by kind of reason: a folder of hundreds of files reads as a few reasons,
  // with the exact files (by their path in the folder) under each.
  const failureGroups = useMemo(() => groupFailures(failures, source.path), [failures, source.path]);
  const runError = explainFailure(source.lastError, source.path);

  let statusLine: React.ReactNode;
  if (source.status === 'indexing') {
    const total = source.fileCount || 0;
    const done = source.processedCount ?? 0;
    statusLine = (
      <div className="flex flex-col gap-1.5">
        <div className="flex items-center justify-between text-caption text-shodh-text-secondary">
          <span>{total > 0 ? `Indexing ${done.toLocaleString()} of ${countOf(total, 'file')}` : 'Preparing files…'}</span>
          <span className="font-mono text-caption">{percent}%</span>
        </div>
        <div
          role="progressbar"
          aria-labelledby={nameId}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          aria-valuetext={total > 0 ? `${done} of ${countOf(total, 'file')}, ${percent}%` : 'Preparing files'}
          className="h-1.5 rounded-full bg-shodh-raised-2 overflow-hidden"
        >
          <div
            className={cn('h-full w-full origin-left bg-shodh-warning transition-transform duration-panel ease-standard', total === 0 && 'ask-breathe')}
            style={{ transform: `scaleX(${total === 0 ? 0.12 : percent / 100})` }}
          />
        </div>
        {source.currentFile && (
          <p className="text-caption font-mono text-shodh-text-faint truncate" title={source.currentFile}>
            {baseName(source.currentFile)}
          </p>
        )}
        {source.currentStep && (
          <p className="m-0 text-caption text-shodh-text-secondary tabular-nums">{source.currentStep}</p>
        )}
      </div>
    );
  } else if (source.status === 'error') {
    statusLine = (
      <div className="flex flex-col gap-1">
        <p className="m-0 text-small text-shodh-error flex items-start gap-1.5">
          <AlertTriangle className="w-3.5 h-3.5 mt-px shrink-0" aria-hidden="true" />
          <span className="break-words">{source.lastError ? `Indexing failed: ${runError.reason}` : 'Indexing failed.'}</span>
        </p>
        <FailureDetails detail={runError.detail} />
        <AdviceLine advice={runError.advice} onAction={act} />
      </div>
    );
  } else if (source.status === 'interrupted') {
    statusLine = (
      <p className="text-small text-shodh-warning flex items-start gap-1.5">
        <AlertTriangle className="w-3.5 h-3.5 mt-px shrink-0" aria-hidden="true" />
        <span>Indexing stopped before it finished (the app was closed). Index it again to finish.</span>
      </p>
    );
  } else {
    statusLine = (
      <div className="flex flex-col gap-1">
        <p className="text-small text-shodh-text-secondary">
          {`${(source.fileCount || 0).toLocaleString()} file${source.fileCount === 1 ? '' : 's'}`}
          {source.indexedAt && <span className="text-shodh-text-faint">{` · indexed ${relativeTime(source.indexedAt)}`}</span>}
        </p>
        {source.syncProgress && (
          <p className="m-0 text-caption text-shodh-text-secondary tabular-nums" role="status">
            {syncProgressLine(source.syncProgress)}
          </p>
        )}
        {source.syncError && (
          <p className="m-0 text-caption text-shodh-warning flex items-start gap-1.5">
            <AlertTriangle className="w-3.5 h-3.5 mt-px shrink-0" aria-hidden="true" />
            <span className="break-words">{`Not kept in sync: ${source.syncError}`}</span>
          </p>
        )}
      </div>
    );
  }

  return (
    <article
      id={`library-source-${source.id}`}
      data-agent-item={agentItemKey('source', source.id)}
      aria-labelledby={nameId}
      aria-current={focused ? 'true' : undefined}
      className={cn(
        'h-full rounded-xl border bg-shodh-surface p-4 flex flex-col gap-3 transition-colors duration-micro',
        focused ? 'border-shodh-accent ring-1 ring-shodh-accent' : 'border-shodh-border hover:border-shodh-border-strong',
      )}
    >
      <div className="flex items-start gap-3 min-w-0">
        <span className="w-9 h-9 shrink-0 rounded-lg bg-shodh-raised inline-flex items-center justify-center" aria-hidden="true">
          {source.status === 'indexing' ? <FolderOpen className="w-[18px] h-[18px] text-shodh-warning" /> : <Folder className="w-[18px] h-[18px] text-shodh-text-muted" />}
        </span>
        <div className="flex-1 min-w-0">
          <h3 id={nameId} className="text-body font-semibold text-shodh-text truncate" title={source.name}>{source.name}</h3>
          <p className="text-caption text-shodh-text-faint truncate" title={source.path}>{source.path}</p>
        </div>
        <label
          className="shrink-0 flex items-center gap-1.5 text-caption text-shodh-text-muted cursor-pointer select-none"
          title="Include this folder when answering in Ask"
        >
          <input
            type="checkbox"
            checked={source.selected}
            onChange={onToggle}
            className={cn('w-3.5 h-3.5 accent-[var(--c-accent)] rounded', FOCUS_RING)}
          />
          Use in Ask
        </label>
      </div>

      {statusLine}

      {failures.length > 0 && source.status !== 'indexing' && (
        <div className="flex flex-col gap-1.5">
          <button
            type="button"
            onClick={() => setShowFailures(v => !v)}
            aria-expanded={showFailures}
            aria-controls={failuresId}
            className={cn(
              'self-start inline-flex items-center gap-1 text-caption hover:underline rounded',
              tried.length > 0 ? 'text-shodh-error' : 'text-shodh-text-secondary',
              FOCUS_RING,
            )}
          >
            {showFailures ? <ChevronDown className="w-3.5 h-3.5" aria-hidden="true" /> : <ChevronRight className="w-3.5 h-3.5" aria-hidden="true" />}
            {`${notIndexed.toLocaleString()} file${notIndexed === 1 ? '' : 's'} not indexed`}
          </button>
          {!showFailures && (
            <p className="m-0 text-caption text-shodh-text-secondary break-words">
              {failureGroups.map(g => `${g.reason} (${g.files.length.toLocaleString()})`).join(' · ')}
            </p>
          )}
          {!showFailures && failureGroups.length === 1 && <AdviceLine advice={failureGroups[0].advice} onAction={act} />}
          {showFailures && (
            <div id={failuresId} className="max-h-72 overflow-y-auto scrollbar-thin flex flex-col gap-3 rounded-lg bg-shodh-raised p-2">
              {notIndexed > failures.length && (
                <p className="m-0 text-caption text-shodh-text-secondary">
                  {`The first ${failures.length.toLocaleString()} are listed.`}
                </p>
              )}
              {failureGroups.map(group => (
                <section key={`${group.kind}-${group.reason}`} className="flex flex-col gap-1.5">
                  <h4 className="m-0 text-caption font-semibold text-shodh-text">
                    {`${group.reason} · ${group.files.length.toLocaleString()} file${group.files.length === 1 ? '' : 's'}`}
                  </h4>
                  <AdviceLine advice={group.advice} onAction={act} />
                  <ul className="flex flex-col gap-1" aria-label={group.reason}>
                    {group.files.map(f => (
                      <li key={f.file} className="text-caption leading-snug">
                        <span className="text-shodh-text-secondary break-all" title={f.file}>{f.relative}</span>
                        <FailureDetails detail={f.detail} />
                      </li>
                    ))}
                  </ul>
                </section>
              ))}
            </div>
          )}
        </div>
      )}

      <div className="mt-auto pt-1 flex items-center gap-1 -mx-1">
        <button
          type="button"
          onClick={onBrowse}
          disabled={browseDisabled}
          title={browseDisabled ? 'Available once the index has opened' : undefined}
          className={cn(QUIET_BUTTON, 'text-shodh-text font-medium disabled:opacity-50 disabled:cursor-not-allowed')}
        >
          <FolderOpen className="w-3.5 h-3.5" aria-hidden="true" />
          Browse files
        </button>
        {(source.status === 'error' || source.status === 'interrupted' || source.status === 'ready') && (
          <button type="button" onClick={onReindex} className={QUIET_BUTTON} aria-label={`Index ${source.name} again`}>
            <RotateCcw className="w-3.5 h-3.5" aria-hidden="true" />
            {source.status === 'ready' ? 'Re-index' : 'Index again'}
          </button>
        )}
        <button type="button" onClick={() => void showInFolder(source.path)} className={QUIET_BUTTON} aria-label={`Show ${source.name} in folder`} title="Show in folder">
          <FolderSearch className="w-3.5 h-3.5" aria-hidden="true" />
        </button>
        <button
          type="button"
          onClick={onRemove}
          aria-label={`Remove ${source.name} from the Library`}
          title="Remove from Library"
          className={cn(QUIET_BUTTON, 'ms-auto text-shodh-error hover:text-shodh-error')}
        >
          <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
        </button>
      </div>
    </article>
  );
}
