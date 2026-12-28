/**
 * The computer's microphone, open for one take. Its sound stays in memory: it is handed on in
 * short blocks, at the rate the listening model wants. Loaded when the user first talks.
 */
import { Resampler, loudness } from './sound';
import { MicrophoneError } from './take';
import type { Microphone, MicrophoneEvents } from './take';

/** `app/public/listening-worklet.js`. */
const WORKLET = '/listening-worklet.js';
/** The last sound comes within some milliseconds, unless the system has taken the sound away. */
const LAST_MS = 300;

/** The browser's names for no permission and no device. */
const REFUSED: Readonly<Record<string, 'denied' | 'noMicrophone'>> = {
  NotAllowedError: 'denied',
  SecurityError: 'denied',
  NotFoundError: 'noMicrophone',
  OverconstrainedError: 'noMicrophone',
};

const nameOf = (error: unknown) => (error instanceof DOMException ? error.name : '');

export async function openMicrophone(sampleRate: number, events: MicrophoneEvents, over: AbortSignal): Promise<Microphone> {
  let stream: MediaStream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
  } catch (error) {
    throw new MicrophoneError(REFUSED[nameOf(error)] ?? 'failed', error);
  }
  let context: AudioContext | null = null;
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    over.removeEventListener('abort', close);
    for (const track of stream.getTracks()) track.stop();
    context?.close().catch(error => console.error('The microphone’s sound was not let go:', error));
  };
  over.addEventListener('abort', close);
  // The user may have left while the system asked them.
  if (over.aborted) close();
  try {
    over.throwIfAborted();
    for (const track of stream.getAudioTracks()) track.addEventListener('ended', events.lost);
    context = new AudioContext();
    await context.audioWorklet.addModule(WORKLET);
    over.throwIfAborted();
    if (context.state !== 'running') await context.resume();
    over.throwIfAborted();

    const resampler = new Resampler(context.sampleRate, sampleRate);
    const tap = new AudioWorkletNode(context, 'listening-tap');
    let last: () => void = () => undefined;
    tap.port.onmessage = ({ data }: MessageEvent<Float32Array | null>) => {
      if (closed) return;
      if (data) events.sound(resampler.push(data), loudness(data));
      else {
        events.sound(resampler.end(), 0);
        last();
      }
    };
    context.createMediaStreamSource(stream).connect(tap);
    // It gives no sound; some systems run only what leads to the output.
    tap.connect(context.destination);
    return {
      end: async () => {
        if (closed) return;
        const { port } = tap;
        await new Promise<void>(done => {
          const timer = window.setTimeout(done, LAST_MS);
          last = () => {
            window.clearTimeout(timer);
            done();
          };
          over.addEventListener('abort', () => last(), { once: true });
          port.postMessage('end');
        });
        close();
      },
    };
  } catch (error) {
    close();
    throw error instanceof MicrophoneError ? error : new MicrophoneError('failed', error);
  }
}
