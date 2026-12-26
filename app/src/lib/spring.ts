/**
 * A spring towards a goal that may change at any moment: it goes on from where it is, at
 * the speed it has. Pure (`app/tests/spring.test.ts`).
 */
export interface Sprung {
  value: number;
  velocity: number;
}

/** A quick, settled move: about 0.4 s, passing its goal by some 3%. */
const STIFFNESS = 270;
const DAMPING = 25;
/** A step this short stays stable. */
const MAX_STEP = 0.01;

/** `from` after `seconds`. */
export function springStep(from: Sprung, goal: number, seconds: number): Sprung {
  const steps = Math.max(1, Math.ceil(seconds / MAX_STEP));
  const dt = seconds / steps;
  let { value, velocity } = from;
  for (let i = 0; i < steps; i += 1) {
    velocity += (-STIFFNESS * (value - goal) - DAMPING * velocity) * dt;
    value += velocity * dt;
  }
  return { value, velocity };
}

/** Close enough, and slow enough, to put on the goal unseen (pixels). */
export function atRest(at: Sprung, goal: number): boolean {
  return Math.abs(at.value - goal) < 0.3 && Math.abs(at.velocity) < 8;
}
