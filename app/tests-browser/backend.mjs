/**
 * The backend the page talks to in the browser tests: only what a conversation with
 * approvals needs. Every other command is refused, as the app is written to survive.
 *
 * Runs in the page before the app (`page.addInitScript`), so it uses nothing outside itself.
 */
export function backend() {
  const callbacks = new Map();
  const listeners = [];
  let nextId = 1;
  const emit = (event, payload) => {
    for (const l of [...listeners]) if (l.event === event) callbacks.get(l.handler)?.({ event, id: l.id, payload });
  };
  const session = 'session-1';
  /** What the test reads and drives. */
  const shodh = {
    answers: [],
    /** The prompts still to come: each is asked the moment the one before is answered. */
    prompts: [],
    runId: null,
    agent: event => emit('agent_event', { sessionId: session, event: { runId: shodh.runId, ...event } }),
    askNext() {
      const prompt = shodh.prompts.shift();
      if (!prompt) return;
      const { stepId, tool, label, tier, preview, args = {} } = prompt;
      shodh.agent({ type: 'step_started', stepId, parentStepId: null, tool, label, args, tier, atMs: Date.now() });
      shodh.agent({ type: 'approval_requested', stepId, tool, label, tier, preview });
    },
  };
  window.shodh = shodh;

  const conversation = { id: 'chat-1', title: 'Test chat', messages: [], createdAt: '2026-12-01T00:00:00Z', updatedAt: '2026-12-01T00:00:00Z', pinned: false, agentMode: 'ask' };
  const commands = {
    // No click on a system notification waits: otherwise a failure message covers the corner.
    take_notification_open: () => null,
    initialize_rag: () => null,
    ui_state_get: () => null,
    ui_state_set: () => null,
    list_indexed_sources: () => [],
    removed_library_sources: () => [],
    load_conversations: () => [conversation],
    load_conversation: () => conversation,
    save_conversation: () => null,
    save_conversation_messages: () => null,
    search_models_status: () => ({ ready: true, artifacts: [] }),
    agent_runtime_status: () => ({ installed: true, path: null, version: null, downloadBytes: null, source: 'test', pinned: true }),
    agent_start: () => session,
    agent_send: args => {
      shodh.runId = args.requestId;
      setTimeout(() => {
        shodh.agent({ type: 'run_started', sessionId: session, model: 'test', atMs: Date.now(), warning: null });
        shodh.askNext();
      });
      return args.requestId;
    },
    agent_approve: args => {
      shodh.answers.push({ stepId: args.stepId, approved: args.approved, reviewToken: args.reviewToken });
      setTimeout(() => {
        shodh.agent({ type: 'step_finished', stepId: args.stepId, ok: args.approved, summary: args.approved ? 'Done' : 'Declined', detail: null, durationMs: 1 });
        shodh.askNext();
      });
      return null;
    },
    'plugin:event|listen': ({ event, handler }) => {
      const id = nextId++;
      listeners.push({ event, handler, id });
      return id;
    },
    'plugin:event|unlisten': ({ eventId }) => {
      const at = listeners.findIndex(l => l.id === eventId);
      if (at >= 0) listeners.splice(at, 1);
      return null;
    },
  };
  /** For a test's own stand-ins: more commands, and the events they send. */
  shodh.commands = commands;
  shodh.emit = emit;
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { windowLabel: 'main', label: 'main' } },
    plugins: { path: { sep: '/', delimiter: ':' } },
    transformCallback: callback => {
      const id = nextId++;
      callbacks.set(id, callback);
      return id;
    },
    unregisterCallback: id => callbacks.delete(id),
    convertFileSrc: path => path,
    invoke: async (command, args, options) => {
      if (!Object.hasOwn(commands, command)) throw new Error(`not in this test: ${command}`);
      return commands[command](args ?? {}, options);
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  localStorage.setItem('shodh.firstRun.status', 'completed');
}
