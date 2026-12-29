import { toast } from 'sonner';

/** A button on the toast (sonner's action), e.g. "Open in Tasks". */
export interface NotifyAction {
  label: string;
  onClick: () => void;
}

/** Where a toast goes that must not lie over the message box, whose button the user needs next. */
export const CLEAR_OF_BOX = 'top-center';

interface NotifyOptions {
  description?: string;
  /** Not in the usual corner. */
  position?: typeof CLEAR_OF_BOX;
}

/**
 * Toasts for the outcome of what the user just did. Lasting items (approvals,
 * suggestions, finished background work) are the Inbox's, from the backend.
 */
export const notify = {
  success(title: string, opts?: NotifyOptions & { action?: NotifyAction }) {
    toast.success(title, opts);
  },
  error(title: string, opts?: NotifyOptions & { action?: NotifyAction }) {
    toast.error(title, opts);
  },
  info(title: string, opts?: NotifyOptions) {
    toast.info(title, opts);
  },
  warning(title: string, opts?: NotifyOptions) {
    toast.warning(title, opts);
  },
};
