import { useCallback, useSyncExternalStore } from 'react';
import { firstUseStore } from './firstUse';
import type { FirstUseHint } from './firstUse';

/** Whether a one-time hint is still to be shown (shared by every place that shows it). */
export function useFirstUse(hint: FirstUseHint): [boolean, () => void] {
  const store = firstUseStore();
  const seen = useSyncExternalStore(store.subscribe, () => store.seen(hint), () => true);
  const dismiss = useCallback(() => store.dismiss(hint), [store, hint]);
  return [!seen, dismiss];
}
