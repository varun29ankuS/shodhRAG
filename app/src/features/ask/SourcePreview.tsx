import React, { useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ExternalLink, Loader2, Maximize2, MessageSquareText, Minimize2, X } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { escapeStaysLocal, insideOtherDialog, onOpenDialogTrigger } from '../../lib/escapeScope';
import { openExternal } from '../agent/WebSources';
import { FOCUS_OVERLAY_SELECTOR } from '../focus/focusDom';
import { appRecordKind, formatLocation, isWebUrl, jumpToSourceArgs, shownPath, sourceLabel } from './searchResults';
import type { ViewTab } from '../../lib/viewTabs';
import type { SearchHit } from './types';
import { useSourceDocument } from './useSourceDocument';
import { VIEWER_FOCUS_RING as FOCUS_RING } from './viewer/viewerTypes';
import { driveApi } from '../connectors/driveApi';
import { zoteroApi } from '../connectors/zoteroApi';
import { tr } from '../../i18n/tr';

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

function shortFolder(path: string): string | null {
  const idx = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  const folder = idx > 0 ? path.slice(0, idx) : path;
  const parts = folder.split(/[/\\]/).filter(Boolean);
  return parts.slice(-2).join(' › ') || null;
}

interface SourcePreviewProps {
  hit: SearchHit;
  /** Other passages from the same file in this answer, for quick switching. */
  siblings: readonly SearchHit[];
  onSelectHit: (hit: SearchHit) => void;
  onClose: () => void;
  /** Switch to an app view; used to open a cited task or event in Calendar. */
  onOpenView?: (tab: ViewTab) => void;
  /** Open this source in the focus pop-out to zoom and ask about it. */
  onFocus?: (trigger: HTMLElement) => void;
}

/**
 * Slide-over document viewer for a cited source: the actual document (PDF
 * pages, full text, spreadsheet grid or image) opened at the citation with
 * the cited passage highlighted. Every failure path degrades to the retrieved
 * passage with an explanation, never an empty panel.
 */
export function SourcePreview({ hit, siblings, onSelectHit, onClose, onOpenView, onFocus }: SourcePreviewProps) {
  const titleId = useId();
  const panelRef = useRef<HTMLElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const [expanded, setExpanded] = useState(false);
  const [opening, setOpening] = useState(false);
  const isUrl = isWebUrl(hit.sourceFile);
  const record = appRecordKind(hit.sourceFile);
  const { panel, info, body } = useSourceDocument(hit);

  // Move focus into the panel when it opens or switches to another passage.
  useEffect(() => {
    closeRef.current?.focus();
  }, [hit.number, hit.sourceFile]);

  // Esc closes the viewer. Capture phase + preventDefault so the Ask view's
  // Esc-to-stop handler (which checks defaultPrevented) leaves a streaming
  // answer alone; propagation continues for other listeners.
  // Esc inside a focus pop-out opened from here belongs to the pop-out, and
  // Esc in the viewer's find field or snippet mode closes only that (the
  // viewer marks the key handled, so a streaming answer is left alone too).
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      const target = e.target instanceof Element ? e.target : null;
      if (target?.closest(FOCUS_OVERLAY_SELECTOR)) return;
      if (escapeStaysLocal<Element>(target, panelRef.current)) return;
      // A dialog over the preview (feedback, the Instructions popover) closes itself first.
      if (insideOtherDialog<Element>(target, panelRef.current)) return;
      // Also on the button of such a dialog (the Instructions trigger while its popover is open).
      if (onOpenDialogTrigger(target)) return;
      e.preventDefault();
      onClose();
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [onClose]);

  const openSource = async () => {
    if (record === 'zotero') {
      try {
        await zoteroApi.open(hit.sourceFile);
      } catch (error) {
        notify.error(tr('connectors.zotero.openFailed'), { description: String(error) });
      }
      return;
    }
    if (record === 'drive') {
      try {
        await driveApi.open(hit.sourceFile);
      } catch (error) {
        notify.error(tr('connectors.drive.openFailed'), { description: String(error) });
      }
      return;
    }
    if (record) {
      if (record !== 'note') {
        onOpenView?.('tasks');
        onClose();
      }
      return;
    }
    if (isUrl) {
      await openExternal(hit.sourceFile);
      return;
    }
    setOpening(true);
    try {
      await invoke('jump_to_source', jumpToSourceArgs(hit));
    } catch (error) {
      notify.error('Could not open file', { description: String(error) });
    } finally {
      setOpening(false);
    }
  };

  // Keep keyboard focus inside the panel while it is open. Focusable elements
  // are queried on every Tab because viewer content renders asynchronously.
  const trapFocus = (e: React.KeyboardEvent<HTMLElement>) => {
    if (e.key !== 'Tab' || !panelRef.current) return;
    const focusables = Array.from(panelRef.current.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
      el => el.getClientRects().length > 0,
    );
    if (focusables.length === 0) return;
    const firstEl = focusables[0];
    const lastEl = focusables[focusables.length - 1];
    const activeEl = document.activeElement;
    if (e.shiftKey && (activeEl === firstEl || !panelRef.current.contains(activeEl))) {
      e.preventDefault();
      lastEl.focus();
    } else if (!e.shiftKey && activeEl === lastEl) {
      e.preventDefault();
      firstEl.focus();
    }
  };

  const fileName = record ? sourceLabel(hit) : info?.fileName ?? hit.fileName;
  const location = formatLocation(hit);
  const folder = isUrl || record ? null : shortFolder(info?.path ?? shownPath(hit));
  const subtitle = [location, folder].filter(Boolean).join(' · ');
  const otherPassages = siblings.filter(s => s.number !== hit.number);
  const fileMissing = panel.status === 'unavailable' && panel.error.kind === 'notFound';

  return (
    <aside
      ref={panelRef}
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      onKeyDown={trapFocus}
      className={cn(
        'ask-slide-in absolute top-3 end-3 bottom-3 z-20 flex flex-col overflow-hidden rounded-[18px] border border-shodh-border-strong bg-shodh-surface shadow-[-20px_0_60px_rgba(0,0,0,0.35)]',
        expanded ? 'start-3' : 'w-[min(720px,max(55vw,420px),calc(100%-24px))]',
      )}
    >
      <header className="flex items-center gap-2.5 ps-4.5 pe-3.5 pt-3.5 pb-3 border-b border-shodh-border-subtle">
        <span
          className="w-[22px] h-[22px] shrink-0 rounded-md bg-shodh-accent text-shodh-on-accent inline-flex items-center justify-center text-caption font-bold tabular-nums"
          aria-label={`Source ${hit.number}`}
        >
          {hit.number}
        </span>
        <div className="flex flex-col min-w-0 flex-1">
          <h2 id={titleId} className="text-body font-semibold text-shodh-text truncate" title={record ? fileName : info?.path ?? shownPath(hit)}>
            {fileName}
          </h2>
          {subtitle && <span className="text-caption text-shodh-text-muted truncate">{subtitle}</span>}
        </div>
        <button
          type="button"
          onClick={openSource}
          disabled={opening || fileMissing || record === 'note' || (record !== null && record !== 'zotero' && record !== 'drive' && !onOpenView)}
          className={cn(
            'h-[30px] px-2.5 shrink-0 inline-flex items-center gap-1.5 rounded-lg border border-shodh-border-strong text-caption text-shodh-text hover:bg-shodh-raised disabled:opacity-50 disabled:cursor-not-allowed transition-colors duration-micro',
            FOCUS_RING,
          )}
        >
          {opening ? <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" /> : <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" />}
          {record === 'zotero' ? tr('connectors.zotero.open') : record === 'drive' ? tr('connectors.drive.open') : record ? 'Open in Calendar' : isUrl ? 'Open in browser' : 'Open in default app'}
        </button>
        {onFocus && (
          <button
            type="button"
            onClick={e => onFocus(e.currentTarget)}
            className={cn(
              'h-[30px] px-2.5 shrink-0 inline-flex items-center gap-1.5 rounded-lg border border-shodh-border-strong text-caption text-shodh-text hover:bg-shodh-raised transition-colors duration-micro',
              FOCUS_RING,
            )}
            title={tr('ask.sourcePreview.openInTheFocusView')}
          >
            <MessageSquareText className="w-3.5 h-3.5" aria-hidden="true" />
            {tr('ask.sourcePreview.askAboutThis')}
          </button>
        )}
        <button
          type="button"
          onClick={() => setExpanded(v => !v)}
          aria-label={expanded ? 'Collapse viewer' : 'Expand viewer to full width'}
          aria-pressed={expanded}
          className={cn(
            'w-[30px] h-[30px] shrink-0 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
            FOCUS_RING,
          )}
        >
          {expanded ? <Minimize2 className="w-4 h-4" aria-hidden="true" /> : <Maximize2 className="w-4 h-4" aria-hidden="true" />}
        </button>
        <button
          ref={closeRef}
          type="button"
          onClick={onClose}
          aria-label={tr('ask.sourcePreview.closeSourceViewer')}
          className={cn(
            'w-[30px] h-[30px] shrink-0 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro',
            FOCUS_RING,
          )}
        >
          <X className="w-4 h-4" strokeWidth={2.4} aria-hidden="true" />
        </button>
      </header>

      {otherPassages.length > 0 && (
        <nav aria-label={tr('ask.sourcePreview.otherPassagesFromThisFile')} className="flex items-center gap-1.5 px-4 py-2 border-b border-shodh-border-subtle overflow-x-auto scrollbar-thin">
          <span className="shrink-0 text-caption text-shodh-text-faint">{tr('ask.sourcePreview.alsoCited')}</span>
          {otherPassages.map(s => {
            const where = formatLocation(s);
            return (
              <button
                key={s.number}
                type="button"
                onClick={() => onSelectHit(s)}
                aria-label={`Show passage ${s.number}${where ? `, ${where}` : ''}`}
                className={cn(
                  'shrink-0 h-7 px-2 inline-flex items-center gap-1.5 rounded-lg border border-shodh-border bg-shodh-surface-2 text-caption text-shodh-text-secondary hover:bg-shodh-raised transition-colors duration-micro',
                  FOCUS_RING,
                )}
              >
                <span className="font-bold tabular-nums">{s.number}</span>
                {where && <span className="text-shodh-text-muted">{where}</span>}
              </button>
            );
          })}
        </nav>
      )}

      {body}
    </aside>
  );
}

export default SourcePreview;
