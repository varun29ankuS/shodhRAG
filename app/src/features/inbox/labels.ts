import { tr } from '../../i18n/tr';
import type { PrimaryAction, SecondaryAction } from './model';

/** The names of the answers, the same in the Inbox and in Shodh's bubble. */
export const PRIMARY_LABEL: Record<PrimaryAction, () => string> = { approve: () => 'Approve', accept: () => 'Accept', install: () => 'Install', yes: () => tr('shell.notices.yes') };
export const SECONDARY_LABEL: Record<SecondaryAction, () => string> = { deny: () => 'Deny', dismiss: () => 'Dismiss', no: () => tr('shell.notices.no') };
