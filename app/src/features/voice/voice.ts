/**
 * The page's one voice: what is installed and chosen (`useVoiceStatus`), and what is being
 * said (`speech`, `useSpeech`). The backend is `voice_commands.rs`.
 */
import { useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { CLEAR_OF_BOX, notify } from '../../lib/notify';
import { OneShot } from '../../lib/oneShot';
import { tr } from '../../i18n/tr';
import { requestSettingsSection } from '../memory/navigation';
import type { ChatMessage } from '../ask/types';
import { conversationTalk, endConversation } from '../listen/conversing';
import { SoundPlayer } from './player';
import { NoSoundError, Speech, samplesOf } from './speech';
import type { SpeechState, VoiceId } from './speech';

/** Rust's `VOICE_PROGRESS_EVENT`, `VOICE_CHANGED_EVENT` and `VOICE_QUIET_EVENT`. */
export const VOICE_PROGRESS_EVENT = 'voice-progress';
export const VOICE_CHANGED_EVENT = 'voice-changed';
export const VOICE_QUIET_EVENT = 'voice-quiet';
/** Rust's `INSTALL_STOPPED` and `NOT_INSTALLED`. */
export const INSTALL_STOPPED = 'install_stopped';
const NOT_INSTALLED = 'voice_not_installed';
/** Rust's `IN_BACKGROUND`. */
const IN_BACKGROUND = 'voice_in_background';
/** Rust's `SAMPLE_RATE`. */
const SAMPLE_RATE = 24_000;

export interface VoiceStatus {
  installed: boolean;
  installing: boolean;
  presentBytes: number;
  totalBytes: number;
  speakAnswers: boolean;
  voice: VoiceId;
}

// ── What is installed and chosen ───────────────────────────────────

let status: VoiceStatus | null = null;
const statusListeners = new Set<() => void>();
/** Only the latest read counts. */
let reading = 0;

function setStatus(next: VoiceStatus): void {
  status = next;
  for (const listener of [...statusListeners]) listener();
}

export async function refreshVoiceStatus(): Promise<void> {
  const mine = ++reading;
  const next = await invoke<VoiceStatus>('voice_status');
  if (mine === reading) setStatus(next);
}

export const voiceStatus = (): VoiceStatus | null => status;

/** Null until it was read. */
export function useVoiceStatus(): VoiceStatus | null {
  return useSyncExternalStore(
    listener => {
      statusListeners.add(listener);
      return () => { statusListeners.delete(listener); };
    },
    voiceStatus,
  );
}

async function settle(change: Promise<VoiceStatus>): Promise<void> {
  const next = await change;
  reading += 1;
  setStatus(next);
}

export const installVoice = () => settle(invoke<VoiceStatus>('install_voice'));
export const stopVoiceInstall = () => invoke<void>('stop_voice_install');
export const removeVoice = () => settle(invoke<VoiceStatus>('remove_voice'));
export const setVoicePreferences = (speakAnswers: boolean, voice: VoiceId) =>
  settle(invoke<VoiceStatus>('set_voice_preferences', { speakAnswers, voice }));

// ── What is said ───────────────────────────────────────────────────

/** The start before: the backend may run two at once in either order, and the last one wins. */
let starting: Promise<unknown> = Promise.resolve();

const player = new SoundPlayer(SAMPLE_RATE, () => speech.quiet());

/** Fills `into` with the sound that is heard now. False when there is none. */
export const voiceSound = (into: Float32Array<ArrayBuffer>): boolean => player.heard(into);

export const speech: Speech = new Speech({
  say: async (text, voice) => {
    const started = starting.then(() => invoke<{ id: number }>('start_speech', { text, voice }));
    starting = started.catch(() => undefined);
    const { id } = await started;
    return {
      next: async () => {
        const samples = samplesOf(await invoke<unknown>('next_speech', { id }));
        return samples.length > 0 ? samples : null;
      },
      stop: () => {
        invoke<void>('stop_speech', { id }).catch(error => console.error('The voice could not be stopped:', error));
      },
    };
  },
  player,
  wait: ms => new Promise(done => window.setTimeout(done, ms)),
  failed: error => {
    // An answer that cannot be heard is no conversation.
    const position = conversationTalk() ? CLEAR_OF_BOX : undefined;
    endConversation();
    // Quiet is what is wanted there.
    if (String(error) === IN_BACKGROUND) return;
    console.error('Speaking failed:', error);
    if (String(error) === NOT_INSTALLED) {
      refreshVoiceStatus().catch(e => console.error('The voice was not read:', e));
      notify.error(tr('ask.voice.notInstalled'), { position });
    } else notify.error(error instanceof NoSoundError ? tr('ask.voice.noSound') : tr('ask.voice.couldNotSpeak'), { position });
  },
});

export function useSpeech(): SpeechState {
  return useSyncExternalStore(speech.subscribe, speech.get);
}

/** An answer's name while it is said: the same from its first word to its button. */
export function speechKey(message: Pick<ChatMessage, 'id' | 'transcript'>): string {
  return message.transcript?.runId ?? message.id;
}

/** The speaker button: say this answer, or go quiet when it is being said. */
export function toggleSpeech(key: string, text: string, voice?: VoiceId): void {
  if (speech.get().key === key) speech.quiet();
  else speech.begin({ key, text, finished: true, voice: voice ?? status?.voice ?? 'priya' });
}

/** The words the user spoke that were sent last: their answer is read aloud (`VoiceHost`). */
let spoken: string | null = null;

export function answerAloud(words: string): void {
  spoken = words;
}

export const spokenWords = (): string | null => spoken;

export function spokenAnswered(): void {
  spoken = null;
}

// ── Settings → General → Voice ─────────────────────────────────────

const shown = new OneShot<true>();

/** Open Settings where the voice is downloaded. */
export function openVoiceSettings(): void {
  shown.set(true);
  requestSettingsSection('general');
  window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
}

/** Whether Settings was opened for the voice, once. */
export function takeVoiceSettingsRequest(): boolean {
  return shown.take() !== null;
}
