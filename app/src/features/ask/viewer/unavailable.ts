/**
 * What the app says when a document cannot be shown in its own viewer, and whether it
 * offers to open the file in its default app instead. The viewer reads indexed files only
 * (`source_viewer_commands.rs`), a boundary of the main window's permissions: a file that
 * is not indexed is never read here, so the honest way to show it is the system's own app.
 * No React and type-only imports, so it is unit-tested with Node
 * (`app/tests/viewerUnavailable.test.ts`).
 */
import type { SourceErrorKind, SourceFileInfo } from './sourceAccess';

/** The parts of a `SourceAccessError` these messages need. */
export interface UnavailableError {
  kind: SourceErrorKind;
  message: string;
}

/** The Library's file viewer: why the file is not shown. */
export function fileUnavailableMessage(error: UnavailableError, info: SourceFileInfo | null): string {
  switch (error.kind) {
    case 'notIndexed':
      return 'This file is not in your index, so Shodh cannot show it here. Open it in its default app instead.';
    case 'notFound':
      return 'This file is no longer at its indexed location.';
    case 'tooLarge':
      return 'This file is too large to show here. Open it in its default app instead.';
    case 'unsupported':
      return info ? `Shodh cannot display .${info.extension} files here. Open it in its default app instead.` : error.message;
    default:
      return error.message;
  }
}

/** A PDF document in the artifact panel that cannot be shown. */
export interface PdfUnavailable {
  message: string;
  /** Offer "Open in default app": only for a PDF that is still there. */
  canOpen: boolean;
}

/** Whether `path` names a PDF (the only file the artifact panel offers to open). */
export function isPdfPath(path: string): boolean {
  return /\.pdf$/i.test(path.trim());
}

/**
 * Why a PDF artifact (from a conversation saved by an earlier version) is not shown, and
 * whether to offer its default app. The default app opens whatever the path names, so it
 * is offered only for a `.pdf` path that exists.
 */
export function pdfArtifactUnavailable(error: UnavailableError, path: string): PdfUnavailable {
  const openable = isPdfPath(path);
  switch (error.kind) {
    case 'notIndexed':
      return openable
        ? { message: 'This PDF is not in your index, so Shodh cannot show it here. Open it in its default app instead.', canOpen: true }
        : { message: 'This file is not in your index, so Shodh cannot show it here.', canOpen: false };
    case 'tooLarge':
      return { message: 'This PDF is too large to show here.', canOpen: openable };
    case 'notFound':
      return { message: 'This file is no longer on this computer at the place it was saved from.', canOpen: false };
    case 'notAFile':
      return { message: error.message, canOpen: false };
    default:
      return { message: error.message, canOpen: openable };
  }
}
