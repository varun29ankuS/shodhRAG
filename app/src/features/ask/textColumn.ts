/**
 * The one column a conversation reads in: its text and everything an answer shows (a table,
 * code, a chart or diagram, a previewed page). What needs more room scrolls inside its own
 * frame, or is opened large.
 *
 * Pure, so the Node tests load it.
 */

/** The column's maximum width, padding included. */
export const TEXT_COLUMN_PX = 800;

/** The column's side padding (Tailwind `px-7`), kept clear at both edges of the conversation. */
export const COLUMN_GUTTER_PX = 28;
