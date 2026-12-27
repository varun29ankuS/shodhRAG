/**
 * A window for the walk to run in under Node: frames that come when a test says so, and a canvas that
 * keeps what was drawn, with the place of every piece on the page.
 */
export type Matrix = [number, number, number, number, number, number];
export interface Piece {
  outline: string;
  colour: string;
  at: Matrix;
  /** The outlines it was cut to. */
  clips: string[];
}

const times = (m: Matrix, n: Matrix): Matrix => [
  m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1],
  m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3],
  m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5],
];
export const through = (m: Matrix, x: number, y: number) => ({ x: m[0] * x + m[2] * y + m[4], y: m[1] * x + m[3] * y + m[5] });

export class Canvas2D {
  pieces: Piece[] = [];
  fillStyle = '';
  strokeStyle = '';
  globalAlpha = 1;
  lineWidth = 1;
  lineCap = '';
  private at: Matrix = [1, 0, 0, 1, 0, 0];
  private clips: string[] = [];
  private readonly kept: { at: Matrix; clips: string[] }[] = [];
  save() { this.kept.push({ at: this.at, clips: this.clips }); }
  restore() { Object.assign(this, this.kept.pop()); }
  translate(x: number, y: number) { this.at = times(this.at, [1, 0, 0, 1, x, y]); }
  scale(x: number, y: number) { this.at = times(this.at, [x, 0, 0, y, 0, 0]); }
  rotate(a: number) { this.at = times(this.at, [Math.cos(a), Math.sin(a), -Math.sin(a), Math.cos(a), 0, 0]); }
  transform(...m: Matrix) { this.at = times(this.at, m); }
  setTransform(...m: Matrix) { this.at = m; }
  getTransform() { const [a, b, c, d, e, f] = this.at; return { a, b, c, d, e, f }; }
  clearRect() { this.pieces = []; }
  clip(path: { outline: string }) { this.clips = [...this.clips, path.outline]; }
  fill(path?: { outline: string }) { if (path) this.pieces.push({ outline: path.outline, colour: this.fillStyle, at: this.at, clips: this.clips }); }
  beginPath() {}
  ellipse() {}
  arc() {}
  stroke() {}
}

type Listener = () => void;

export function stage({ width = 1280, height = 860, ratio = 1, dark = true, calm = false, rtl = false } = {}) {
  const listeners = new Map<string, Set<Listener>>();
  const target = (name: string) => ({
    addEventListener: (type: string, f: Listener) => { const key = name + type; listeners.set(key, (listeners.get(key) ?? new Set()).add(f)); },
    removeEventListener: (type: string, f: Listener) => { listeners.get(name + type)?.delete(f); },
  });
  const fire = (key: string) => { for (const f of [...listeners.get(key) ?? []]) f(); };
  const watchers = new Set<Listener>();
  const context = new Canvas2D();
  const canvas = { width: 0, height: 0, style: {} as Record<string, string>, getContext: () => context };
  const frame = { style: {} as Record<string, string> };
  let now = 1000;
  let asked: ((time: number) => void) | null = null;
  let requests = 0;
  const root = { classList: { contains: (c: string) => c === 'dark' && dark } };
  const query = { matches: calm, ...target('calm:') };
  const page = { documentElement: root, hidden: false, ...target('document:') };
  const view = { innerWidth: width, innerHeight: height, devicePixelRatio: ratio, matchMedia: (asked: string) => (asked.includes('reduced-motion') ? query : target('ratio:')), ...target('window:') };
  const globals: Record<string, unknown> = {
    window: view,
    document: page,
    getComputedStyle: () => ({ direction: rtl ? 'rtl' : 'ltr' }),
    Path2D: class { outline: string; constructor(outline: string) { this.outline = outline; } },
    MutationObserver: class {
      private readonly heard: Listener;
      constructor(heard: Listener) { this.heard = heard; }
      observe() { watchers.add(this.heard); }
      disconnect() { watchers.delete(this.heard); }
    },
    requestAnimationFrame: (f: (time: number) => void) => { requests += 1; asked = f; return requests; },
    cancelAnimationFrame: () => { asked = null; },
  };
  for (const [name, value] of Object.entries(globals)) Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  Object.defineProperty(performance, 'now', { value: () => now, configurable: true, writable: true });
  return {
    frame: frame as unknown as HTMLElement,
    canvas: canvas as unknown as HTMLCanvasElement,
    /** How many frames were ever asked for. */
    get requests() { return requests; },
    get waiting() { return asked !== null; },
    /** What is on the canvas, placed on the page. */
    get pieces(): Piece[] {
      const [x, y] = (frame.style.transform.match(/-?[\d.]+(?:e-?\d+)?/g) ?? []).map(Number);
      const place: Matrix = [1 / view.devicePixelRatio, 0, 0, 1 / view.devicePixelRatio, x + parseFloat(canvas.style.left), y + parseFloat(canvas.style.top)];
      return context.pieces.map(piece => ({ ...piece, at: times(place, piece.at) }));
    },
    /** The next frame, `ms` later. False: none was asked for. */
    tick(ms = 1000 / 60): boolean {
      now += ms;
      const f = asked;
      asked = null;
      f?.(now);
      return f !== null;
    },
    /** Frames until none is asked for. */
    run(most = 2000): number {
      let n = 0;
      while (n < most && this.tick()) n += 1;
      return n;
    },
    hide(hidden: boolean) { page.hidden = hidden; fire('document:visibilitychange'); },
    calm(matches: boolean) { query.matches = matches; fire('calm:change'); },
    theme(next: 'dark' | 'light') { dark = next === 'dark'; for (const f of [...watchers]) f(); },
    direction(next: 'rtl' | 'ltr') { rtl = next === 'rtl'; for (const f of [...watchers]) f(); },
    zoom(next: number) { view.devicePixelRatio = next; fire('ratio:change'); },
    resize(w: number, h: number) { view.innerWidth = w; view.innerHeight = h; },
    get listening() { return [...listeners.values()].reduce((n, set) => n + set.size, 0) + watchers.size; },
  };
}
