/** What listens and what speaks, made up, for the tests of talking with Shodh. */

/**
 * In the page, after `besideBackend`: `window.ear` holds what the page did with the microphone
 * and with the engine, and the words it hears next.
 */
export function listenBackend({ platform = 'Win32', installed = true, voice = true, speakAnswers = false, slow = false, tone = false, sentenceSeconds = 1 } = {}) {
  const { shodh } = window;
  const { commands, emit } = shodh;
  Object.defineProperty(Navigator.prototype, 'platform', { get: () => platform });
  const status = (there, totalBytes) => ({ installed: there, installing: false, presentBytes: there ? totalBytes : 0, totalBytes });
  const ear = {
    calls: [], tracks: [], asked: 0,
    words: 'What is due this week?',
    /** What the engine says of the take. */
    state: 'talking',
    refuse: null,
    /** Bytes the engine got, whether in order, and the loudest sample. */
    heard: { samples: 0, inOrder: true, loudest: 0, largest: 0 },
    listening: status(installed, 646_000_000),
    voice: { ...status(voice, 65_000_000), speakAnswers, voice: 'priya' },
    said: [],
    /** What Shodh says is heard as a tone, not as silence; and how long a sentence takes. */
    tone, sentenceSeconds,
    emit,
  };
  window.ear = ear;

  // The real one, watched. `slow`: the system asks first, and the test answers.
  const devices = navigator.mediaDevices;
  if (devices) {
    const open = devices.getUserMedia.bind(devices);
    devices.getUserMedia = async constraints => {
      ear.asked += 1;
      const stream = await open(constraints);
      ear.tracks.push(...stream.getTracks());
      if (slow) await new Promise(done => { ear.allow = done; });
      return stream;
    };
  }

  let take = 0;
  let over = true;
  const note = (name, args) => ear.calls.push([name, args]);
  commands.listening_status = () => ({ ...ear.listening });
  commands.start_listening = ({ goesOn }) => {
    note('start_listening', { goesOn });
    if (!ear.listening.installed) throw 'listening_not_installed';
    if (ear.refuse) throw ear.refuse;
    take += 1;
    over = false;
    // As Rust's `voice_commands::hush`: Shodh stops talking, unless a conversation goes on.
    if (!goesOn) emit('voice-quiet', null);
    // A take begins silent, whatever the one before was.
    else if (ear.after) ear.state = ear.after;
    Object.assign(ear.heard, { samples: 0 });
    return { id: take, sampleRate: 16000, longestSeconds: 60, mostBytes: 128000 };
  };
  commands.feed_listening = (bytes, options) => {
    if (!(bytes instanceof Uint8Array)) throw new Error('not raw bytes');
    if (over || Number(options.headers['listening-take']) !== take) throw 'listening_take_over';
    if (ear.feedFails) throw ear.feedFails;
    const { heard } = ear;
    if (Number(options.headers['listening-at']) !== heard.samples) { heard.inOrder = false; throw 'listening_out_of_order'; }
    const samples = new Float32Array(bytes.slice().buffer);
    for (const sample of samples) heard.loudest = Math.max(heard.loudest, Math.abs(sample));
    heard.samples += samples.length;
    heard.largest = Math.max(heard.largest, bytes.byteLength);
    return { state: ear.state, samples: heard.samples };
  };
  commands.finish_listening = async ({ id }) => {
    note('finish_listening', { id });
    if (ear.wait) await new Promise(done => { ear.hearNow = done; });
    if (over) return { outcome: 'cancelled' };
    over = true;
    // Said and over: the next take of a conversation begins silent.
    if (ear.after) ear.state = ear.after;
    return ear.words ? { outcome: 'words', words: ear.words } : { outcome: 'nothing' };
  };
  commands.cancel_listening = ({ id }) => { note('cancel_listening', { id }); if (id === take) over = true; return null; };

  const model = (part, name, progress, changed) => {
    let end = null;
    commands[`install_${name}`] = async () => {
      note(`install_${name}`);
      if (ear.localOnly) throw 'Local-only mode is on, so Shodh downloads nothing. Turn it off first.';
      const now = ear[part];
      now.installing = true;
      emit(changed, null);
      const stopped = await new Promise(done => { end = done; });
      now.installing = false;
      if (!stopped) Object.assign(now, { installed: true, presentBytes: now.totalBytes });
      emit(changed, null);
      if (stopped) throw 'install_stopped';
      return { ...now };
    };
    commands[`stop_${name}_install`] = () => { note(`stop_${name}_install`); end?.(true); return null; };
    commands[`remove_${name}`] = () => { note(`remove_${name}`); Object.assign(ear[part], { installed: false, presentBytes: 0 }); return { ...ear[part] }; };
    /** So much of it has arrived; all of it: it is done. */
    return share => {
      const now = ear[part];
      now.presentBytes = Math.round(now.totalBytes * share);
      emit(progress, { artifact: name, phase: 'downloading', overallBytes: now.presentBytes, overallTotal: now.totalBytes });
      if (share === 1) end?.(false);
    };
  };
  ear.arrives = {
    listening: model('listening', 'listening', 'listening-progress', 'listening-changed'),
    voice: model('voice', 'voice', 'voice-progress', 'voice-changed'),
  };

  let sentence = 0;
  commands.voice_status = () => ({ ...ear.voice });
  commands.start_speech = ({ text }) => { ear.said.push(text); return { id: ++sentence, left: 2 }; };
  // Each sentence is a second of silence, or of a tone where it is to be seen.
  const given = new Set();
  commands.next_speech = ({ id }) => { if (given.has(id)) return new ArrayBuffer(0); given.add(id); return Float32Array.from({ length: 24000 * ear.sentenceSeconds }, (_, i) => (ear.tone ? 0.3 * Math.sin(i / 20) : 0)).buffer; };
  commands.stop_speech = ({ id }) => { note('stop_speech', { id }); return null; };
}
