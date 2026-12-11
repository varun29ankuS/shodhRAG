/** Saving Shodh's suggestions (`proposal_commands.rs`), by their literal command names. */
import { invoke } from '@tauri-apps/api/core';
import type { ProposalView } from './proposals';

/** Emitted with `{ conversationId }` when a suggestion was saved, dismissed or brought back. */
export const PROPOSALS_CHANGED_EVENT = 'proposals-changed';

/** Where a suggestion is: its conversation, its answer, its step and its place in the step. */
export interface ProposalRef {
  conversationId: string;
  messageId: string;
  stepId: string;
  idx: number;
}

/** A task suggestion as the user edited it; an empty project or due date means none. */
export interface ProposalEdits {
  title: string;
  project: string;
  due: string;
}

/** What the user did with a conversation's suggestions. */
export function proposalStates(conversationId: string): Promise<ProposalView[]> {
  return invoke<ProposalView[]>('proposal_states', { conversationId });
}

/** Saves a suggestion: a task in Tasks, or a decision or fact in memory. */
export function proposalSave(ref: ProposalRef, edits: ProposalEdits | null): Promise<ProposalView> {
  return invoke<ProposalView>('proposal_save', { ...ref, edits });
}

/** Sets a suggestion aside. */
export function proposalDismiss(ref: ProposalRef): Promise<ProposalView> {
  return invoke<ProposalView>('proposal_dismiss', { ...ref });
}

/** Brings a dismissed suggestion back. */
export function proposalUndismiss(ref: ProposalRef): Promise<boolean> {
  return invoke<boolean>('proposal_undismiss', { ...ref });
}
