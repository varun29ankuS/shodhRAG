/**
 * Desktop control as the window shows it, without React: what the backend says of the
 * settings (`desktop_control/commands.rs::ControlStatus`) and of the task working now
 * (`desktop_control/session.rs::ControlState`). `DesktopControlSettings.tsx` and
 * `ControlBar.tsx` draw them; `app/tests/desktopControl.test.ts` checks them.
 */

/** Rust → window (`desktop_control::tools::STATE_EVENT`). */
export const CONTROL_STATE_EVENT = 'desktop_control_state';

export type ControlMode = 'ask' | 'auto';
export type ControlPhase = 'working' | 'waiting' | 'stopped' | 'ended';

export interface ControlState {
  conversationId: string;
  app: string;
  /** The step in words, never typed text; the prompt's question while it waits. */
  step: string;
  mode: ControlMode;
  /** "Always allow" was chosen for this app. */
  always: boolean;
  phase: ControlPhase;
}

export interface AllowedApp {
  key: string;
  name: string;
}

export interface ControlStatus {
  /** False where the system has no desktop control: nothing of it is shown. */
  supported: boolean;
  enabled: boolean;
  /** On, but not offered: a debugging flag opens this window to other programs. */
  debugged: boolean;
  mode: ControlMode;
  allowedApps: AllowedApp[];
}

const PHASES: readonly unknown[] = ['working', 'waiting', 'stopped', 'ended'];

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function isMode(value: unknown): value is ControlMode {
  return value === 'ask' || value === 'auto';
}

export function parseControlState(value: unknown): ControlState | null {
  const v = record(value);
  if (
    !v
    || typeof v.conversationId !== 'string'
    || typeof v.app !== 'string'
    || typeof v.step !== 'string'
    || !isMode(v.mode)
    || typeof v.always !== 'boolean'
    || !PHASES.includes(v.phase)
  ) {
    return null;
  }
  return { conversationId: v.conversationId, app: v.app, step: v.step, mode: v.mode, always: v.always, phase: v.phase as ControlPhase };
}

export function parseControlStatus(value: unknown): ControlStatus | null {
  const v = record(value);
  if (!v || typeof v.supported !== 'boolean' || typeof v.enabled !== 'boolean' || typeof v.debugged !== 'boolean' || !isMode(v.mode) || !Array.isArray(v.allowedApps)) return null;
  const allowedApps: AllowedApp[] = [];
  for (const raw of v.allowedApps) {
    const app = record(raw);
    if (!app || typeof app.key !== 'string' || typeof app.name !== 'string') return null;
    allowedApps.push({ key: app.key, name: app.name });
  }
  return { supported: v.supported, enabled: v.enabled, debugged: v.debugged, mode: v.mode, allowedApps };
}

/** What the bar shows after `value` arrives: nothing once the task ended. */
export function shownState(value: unknown): ControlState | null {
  const state = parseControlState(value);
  return state && state.phase !== 'ended' ? state : null;
}

/** The task the backend's status says is working now, as the bar shows it. */
export function activeState(status: unknown): ControlState | null {
  return shownState(record(status)?.active);
}

/** The mode that holds in the app now, by its key in the words' catalogue. */
export function modeInForce(state: Pick<ControlState, 'mode' | 'always'>): 'auto' | 'always' | 'ask' {
  return state.mode === 'auto' ? 'auto' : state.always ? 'always' : 'ask';
}
