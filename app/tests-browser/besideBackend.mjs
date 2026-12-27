/** Made-up tasks, folders, automations and notices for the tests of Shodh beside you. */

/** In the page, after `backend`: `window.beside` holds the Inbox and what was answered. */
export function besideBackend({ arrival = 'walk', tasks = 14, folders = true, seenBefore = true, saves = false } = {}) {
  const { shodh } = window;
  const { commands, emit } = shodh;
  const iso = (ms = 0) => new Date(Date.now() + ms).toISOString();
  const calls = [];
  const state = { items: [], calls, prefs: { brief: true, briefAt: '08:00', prep: true, prepMinutes: 15, clashes: true, mail: true, suggestions: true, unread: true, cloudModel: false, arrival } };
  window.beside = state;
  const said = (name, answer) => { commands[name] = args => { calls.push([name, structuredClone(args)]); return answer(args); }; };
  const changed = () => setTimeout(() => emit('inbox-changed', null));
  state.show = items => { state.items = items; changed(); };
  state.item = (id, over = {}) => ({ id, kind: 'notice', status: 'needs_you', title: id, detail: null, link: null, data: {}, createdAt: iso(), updatedAt: iso(), ...over });
  state.notice = (id, facts, evidence = [], over = {}) => state.item(`notice:${id}`, { data: { notice: { id, facts, evidence }, runsOn: 'laptop' }, ...over });
  state.clash = (id, taskId) => state.notice(id, { kind: 'clash', title: 'Thesis committee', startsAt: iso(3 * 3_600_000), with: 'meeting', other: 'Stand-up' }, [],
    { link: { view: 'tasks', target: { kind: 'issues', view: null, workspaceId: null, projectId: null, taskId } } });
  state.unread = () => state.notice('u1', { kind: 'unread_automation', automationId: 'a1', name: 'Evening digest', results: 5 }, [{ kind: 'run', id: 'r1', parent: 'a1', label: '', at: iso() }]);
  state.suggestion = () => state.notice('s1', {
    kind: 'suggested_automation', name: 'New papers on search', schedule: { kind: 'weekdays', at: '09:00' }, trigger: null, source: null, workspaceId: null, workspace: null, days: 3,
    instruction: ['What are the new papers on approximate nearest neighbour search?', ...Array.from({ length: 12 }, (_, i) => `Compare number ${i + 1} with HNSW: recall, memory, build time.`), 'Say which one I should read first.'].join('\n'),
  }, [{ kind: 'chat', id: 'm1', parent: 'chat-1', label: 'What are the new papers?', at: iso() }]);
  state.approval = (stepId = 'step-1', sessionId = 'session-9') => state.item(`approval:${sessionId}:${stepId}`, {
    kind: 'approval', title: 'Move “Book the hall” to Friday?', detail: 'Due: today → Friday',
    link: { view: 'ask', target: { kind: 'conversation', conversationId: 'chat-1' } }, data: { sessionId, stepId },
  });
  state.file = () => state.notice('f1', { kind: 'meeting_prep', title: 'Reading group', startsAt: iso(12 * 60_000), documents: 1, mail: 0 }, [{ kind: 'file', id: 'C:\\Papers\\HNSW\\Notes.pdf', parent: null, label: 'Notes.pdf', at: null }]);

  commands.inbox_list = () => structuredClone(state.items);
  commands.notice_settings_get = () => ({ prefs: state.prefs, refused: 0 });
  said('notice_settings_set', ({ prefs }) => { state.prefs = prefs; return { prefs, refused: 0 }; });
  commands.computer_saves_battery = () => saves;
  commands.take_notification_open = () => null;
  const gone = id => { state.items = state.items.filter(i => i.id !== id); changed(); };
  said('notice_accept', ({ id }) => { gone(`notice:${id}`); return 'made'; });
  said('notice_dismiss', ({ id }) => { gone(`notice:${id}`); return true; });
  const approve = commands.agent_approve;
  said('agent_approve', args => { gone(`approval:${args.sessionId}:${args.stepId}`); return approve(args); });
  const send = commands.agent_send;
  said('agent_send', send);
  said('agent_steer', () => shodh.runId);
  said('plugin:dialog|open', () => null);
  shodh.write = text => shodh.agent({ type: 'text_delta', messageId: 'answer', delta: text });
  shodh.finish = () => shodh.agent({ type: 'run_finished', status: 'completed', durationMs: 900, error: null, providerError: null });

  commands.load_tasks = () => Array.from({ length: tasks }, (_, i) => ({
    id: `t${i + 1}`, title: ['Book the hall', 'Read the HNSW paper', 'Send the slides', 'Renew the licence', 'Call the printer'][i % 5] + (i > 4 ? ` ${i + 1}` : ''), description: '', dueDate: null,
    priority: ['high', 'medium', 'low'][i % 3], status: ['pending', 'in_progress', 'backlog'][Math.floor((i * 3) / tasks)], tags: [], subtasks: [], source: 'user', createdAt: '2026-12-01T00:00:00Z', updatedAt: '2026-12-01T00:00:00Z', key: `TAS-${i + 1}`,
  }));
  commands.load_events = () => [];
  commands.workspaces_list = () => [];
  commands.get_app_settings = () => ({ automations: { model: null } });
  commands.whats_new_list = () => ({ items: [], folders: [], alerts: [], blockedReason: null });
  commands.automation_templates = () => [];
  commands.automation_runs = () => [];
  const automation = (id, name) => ({
    id, name, instruction: 'Read what is new and say what matters.', schedule: { kind: 'daily', at: '18:00' }, trigger: null, workspaceId: null, answerOnly: false, when: '', nextDueAt: iso(3_600_000),
    enabled: true, holdReason: null, state: 'scheduled', active: null, last: null, plannedCalls: 4, createdBy: 'user',
  });
  commands.automations_list = () => [automation('a0', 'Morning papers'), automation('a1', 'Evening digest'), automation('a2', 'Weekly review')];
  const listed = ['HNSW', 'Quantization', 'Graph walks'].map((name, i) => ({ id: `folder-${i}`, name, path: `C:\\Papers\\${name}`, type: 'documents', fileCount: 12 + i, indexedAt: '2026-12-01T00:00:00Z', status: 'ready', selected: true }));
  if (folders) {
    localStorage.setItem('indexedSources', JSON.stringify(listed));
    commands.ui_state_get = ({ key }) => (key === 'library_sources' ? structuredClone(listed) : null);
  }
  // Not the first visit ever, which has one button more.
  if (seenBefore) localStorage.setItem('shodh.beside', JSON.stringify({ lastVisitAt: Date.now() - 3_600_000, day: '', sentHome: [], folderAsked: false }));
}
