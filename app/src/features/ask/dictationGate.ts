/**
 * Whether the microphone may be opened. The web view's speech recognition hands the sound to a
 * service on the internet, so in Local-only mode it stays closed; and also when that mode cannot
 * be read. Pure: `app/tests/dictationGate.test.ts`.
 */
import type { AppSettings } from '../../lib/appSettings.ts';

export type DictationAnswer = 'yes' | 'local-only' | 'unknown';

type Policed = Pick<AppSettings, 'policy'>;

export async function mayDictate(readSettings: () => Promise<Policed | null>): Promise<DictationAnswer> {
  try {
    const settings = await readSettings();
    if (!settings) return 'unknown';
    return settings.policy.localOnly ? 'local-only' : 'yes';
  } catch {
    return 'unknown';
  }
}
