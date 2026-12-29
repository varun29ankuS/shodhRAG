/**
 * What Shodh is about, step by step: at home, on its way to say something, or with its bubble
 * open. `BesideHost` feeds it what happens; `stage.ts` moves accordingly.
 *
 * Pure: `app/tests/besideCourse.test.ts`.
 */
import { seenFrom } from './visit.ts';
import type { Moment, Visit } from './visit.ts';

/** What it says: something of the Inbox, or, to an empty Library, which folder to watch. */
export type Subject = { kind: 'visit'; visit: Visit } | { kind: 'folder' };

export interface Course {
  /** `going`: on its way, with nothing said yet. `open`: its bubble shows. */
  phase: 'home' | 'going' | 'open';
  /** Null when the user called it and it has nothing to say. */
  subject: Subject | null;
  /** The user has it: they called it, or are in its box. It does not leave by itself then. */
  held: boolean;
  /** Words were sent from this bubble: it shows the answer. */
  talking: boolean;
  /**
   * It came by itself for an approval of the answer being written, and stays near while that
   * goes on: what else the answer asks is asked here, with no visit of its own.
   */
  near: boolean;
  /** "Show me" was pressed: it waits for the item to be drawn, on whatever page that is. */
  seeks: boolean;
  /** The very first visit, which offers to keep still. */
  first: boolean;
  /** Another for each way it sets out on: what is heard of an earlier one is not about this one. */
  turn: number;
}

export type CourseEvent =
  | { type: 'setOut'; subject: Subject; first: boolean }
  /** It stands there. `clear`: it may speak: what it is about still is, and nobody is busy. */
  | { type: 'arrived'; turn: number; clear: boolean; near?: boolean }
  /**
   * Called: with what it had been counting, if anything. `talking`: an answer is being written.
   * `own`: what it was on its way with is that answer's, which shows it.
   */
  | { type: 'called'; subject: Subject | null; talking: boolean; own?: boolean }
  | { type: 'taken' }
  /** Its item went from the page, or out of sight, or leaves it no place. */
  | { type: 'lost'; turn: number }
  /** What it is about was answered, or is over. `busy`: there are words in the box. */
  | { type: 'settled'; busy: boolean }
  /** The answer it stayed near is over, or something elsewhere needs the user. `busy` as above. */
  | { type: 'ended'; busy: boolean }
  | { type: 'pageChanged'; at: Pick<Moment, 'view' | 'now'> }
  | { type: 'showMe' }
  /** "Keep still" was chosen. */
  | { type: 'stilled' }
  | { type: 'sent' }
  | { type: 'closed' };

export const AT_HOME: Course = { phase: 'home', subject: null, held: false, talking: false, near: false, seeks: false, first: false, turn: 0 };

const home = (course: Course): Course => (course.phase === 'home' ? course : { ...AT_HOME, turn: course.turn + 1 });

export function course(now: Course, event: CourseEvent): Course {
  switch (event.type) {
    case 'setOut':
      // One thing at a time.
      if (now.phase !== 'home') return now;
      return { ...AT_HOME, phase: 'going', subject: event.subject, first: event.first, turn: now.turn + 1 };
    case 'arrived':
      if (now.phase !== 'going' || event.turn !== now.turn) return now;
      if (!event.clear) return home(now);
      return event.near
        ? { ...now, phase: 'open', seeks: false, subject: null, talking: true, near: true }
        : { ...now, phase: 'open', seeks: false };
    case 'called': {
      const subject = now.phase !== 'going' ? event.subject : event.own ? null : now.subject;
      if (now.phase === 'open') return now.held ? now : { ...now, held: true, talking: event.talking && now.subject === null };
      // Called on its way, it says at the user's hand what it was coming to say.
      return { ...AT_HOME, phase: 'open', held: true, talking: event.talking && subject === null, subject, first: now.first, turn: now.turn + 1 };
    }
    case 'taken':
      return now.phase !== 'open' || now.held ? now : { ...now, held: true };
    case 'lost':
      if (now.phase === 'home' || event.turn !== now.turn || (now.phase === 'open' && now.held)) return now;
      return home(now);
    case 'settled':
      if (now.phase === 'home' || now.subject === null) return now;
      // Nothing is taken from under the user's hands: an answer being read, words being typed.
      if (now.phase === 'open' && (now.talking || (now.held && event.busy))) return { ...now, subject: null };
      return home(now);
    case 'ended':
      if (!now.near) return now;
      return event.busy ? { ...now, near: false, held: true } : home(now);
    case 'showMe':
      if (now.phase !== 'open' || now.subject?.kind !== 'visit') return now;
      return { ...now, phase: 'going', seeks: true, held: false, talking: false, turn: now.turn + 1 };
    case 'pageChanged':
      // The conversation is all there on Ask.
      if (now.phase === 'home' || event.at.view === 'ask') return home(now);
      if (now.seeks && now.subject?.kind === 'visit') {
        return { ...now, subject: { kind: 'visit', visit: seenFrom(now.subject.visit, event.at) }, turn: now.turn + 1 };
      }
      return now.held || now.near ? now : home(now);
    case 'stilled':
      return now.first ? { ...now, first: false } : now;
    case 'sent':
      return now.phase === 'open' ? { ...now, held: true, talking: true, near: false } : now;
    case 'closed':
      return home(now);
  }
}

/** The words that answer a subject go with what was said, as the user saw it. */
export function saidOf(subject: Subject | null, line: string): string | null {
  if (subject === null) return null;
  return subject.kind === 'visit' && subject.visit.more ? `${line}\n${subject.visit.more}` : line;
}

/** Drawn once every 60th of a second; this much later, a frame was missed. */
const LATE_MS = 25;
/** So few frames say nothing. */
const ENOUGH = 100;
/** More late frames than this, one in a hundred, and it does not walk. */
const TOO_LATE = 0.01;
/** The computer may have been busy with something else: after this long it is tried again. */
const JUDGED_MS = 30 * 60_000;
/** So many of the last frames are judged. */
const FRAMES = 300;

/** The time between the last frames it walked, in ms, and when that was. */
export interface Pace {
  readonly at: number;
  readonly gaps: readonly number[];
}

const fresh = (pace: Pace, now: number) => now - pace.at < JUDGED_MS;

/** `pace` with the walk that just ended. */
export function paced(pace: Pace, gaps: readonly number[], now: number): Pace {
  return { at: now, gaps: [...(fresh(pace, now) ? pace.gaps : []), ...gaps].slice(-FRAMES) };
}

/** Whether this computer draws a walk well enough, by its last walks. */
export function keepsTime(pace: Pace, now: number): boolean {
  const { gaps } = pace;
  return !fresh(pace, now) || gaps.length < ENOUGH || gaps.filter(gap => gap > LATE_MS).length / gaps.length <= TOO_LATE;
}
