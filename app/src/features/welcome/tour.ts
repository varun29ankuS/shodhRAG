/**
 * The welcome's words and the tour's stops. The tour is the app itself: each stop opens its
 * view and points at it in the sidebar. No model is asked, so it works before one is set up.
 *
 * Pure (no React, no Tauri), so Node runs its tests (`app/tests/welcome.test.ts`).
 */
import { tr } from '../../i18n/tr.ts';
import type { ViewTab } from '../../lib/viewTabs.ts';

export interface TourStop {
  view: ViewTab;
  text: () => string;
}

/** Down the sidebar, and Ask last: the tour ends where the user goes on. */
export const TOUR_STOPS: readonly TourStop[] = [
  { view: 'library', text: () => tr('shell.welcomeTour.library') },
  { view: 'connectors', text: () => tr('shell.welcomeTour.connectors') },
  { view: 'tasks', text: () => tr('shell.welcomeTour.tasks') },
  { view: 'automations', text: () => tr('shell.welcomeTour.automations') },
  { view: 'ask', text: () => tr('shell.welcomeTour.ask') },
];

/** The stop for the view now open: another stop when the user went there, null to end the tour. */
export function stopAt(view: ViewTab): number | null {
  const at = TOUR_STOPS.findIndex(stop => stop.view === view);
  return at === -1 ? null : at;
}

/** The greeting for `hour` (0 to 23). Late at night is still the evening. */
export function greetingAt(hour: number): string {
  if (hour >= 5 && hour < 12) return tr('ask.welcomeCard.morning');
  if (hour >= 12 && hour < 17) return tr('ask.welcomeCard.afternoon');
  return tr('ask.welcomeCard.evening');
}

/** `greeting`, to `name` when it is known. */
export function greet(greeting: string, name: string): string {
  const known = name.trim();
  return known ? `${greeting}, ${known}` : greeting;
}

/** The room between the card and the window's edges. */
export const EDGE_PX = 12;

/** The room under the card, which leaves a view's footer to be seen. */
export const BELOW_PX = 88;
/** The room between the card and the box to write in. */
export const ABOVE_BOX_PX = 16;

/**
 * Where the card goes: low in the page and in its middle, so that the title and the top of
 * what it talks about are seen, and Next stays under the pointer from stop to stop. In Ask
 * (`boxTop` given) it stands just above the box to write in.
 */
export function cardPlace(
  page: { left: number; width: number },
  card: { width: number; height: number },
  windowHeight: number,
  boxTop: number | null,
): { x: number; y: number } {
  const bottom = boxTop === null ? windowHeight - BELOW_PX : boxTop - ABOVE_BOX_PX;
  return {
    x: Math.max(page.left + EDGE_PX, page.left + (page.width - card.width) / 2),
    y: Math.max(EDGE_PX, bottom - card.height),
  };
}
