import { useCallback, useEffect, useRef, useState } from 'react';
import { notify } from '../../lib/notify';
import { getAppSettings, onAppSettingsChanged } from '../../lib/appSettings';
import { tr } from '../../i18n/tr';
import { typingActivity } from '../../lib/navigationGate';
import { speech } from '../voice/voice';
import { mayDictate } from './dictationGate';

/** Minimal typing for the Web Speech API (not in TypeScript's DOM lib). */
interface SpeechRecognitionAlternativeLike {
  transcript: string;
}
interface SpeechRecognitionResultLike {
  isFinal: boolean;
  0: SpeechRecognitionAlternativeLike;
}
interface SpeechRecognitionEventLike {
  results: ArrayLike<SpeechRecognitionResultLike>;
}
interface SpeechRecognitionErrorEventLike {
  error: string;
}
interface SpeechRecognitionLike {
  continuous: boolean;
  interimResults: boolean;
  lang: string;
  onresult: ((event: SpeechRecognitionEventLike) => void) | null;
  onend: (() => void) | null;
  onerror: ((event: SpeechRecognitionErrorEventLike) => void) | null;
  start: () => void;
  stop: () => void;
}
type SpeechRecognitionCtor = new () => SpeechRecognitionLike;

function getRecognitionCtor(): SpeechRecognitionCtor | null {
  if (typeof window === 'undefined') return null;
  const w = window as unknown as {
    SpeechRecognition?: SpeechRecognitionCtor;
    webkitSpeechRecognition?: SpeechRecognitionCtor;
  };
  return w.SpeechRecognition ?? w.webkitSpeechRecognition ?? null;
}

/**
 * Dictation into the composer. Results replace the text typed before
 * dictation started plus the current transcript, so interim results never
 * accumulate. The sound goes to the web view's speech service, so not in Local-only mode
 * (`dictationGate`).
 */
export function useVoiceInput(getText: () => string, setText: (text: string) => void) {
  const [listening, setListening] = useState(false);
  const recognitionRef = useRef<SpeechRecognitionLike | null>(null);
  /** The settings are being read: a second press waits for the first. */
  const askingRef = useRef(false);
  const goneRef = useRef(false);
  const supported = getRecognitionCtor() !== null;

  useEffect(() => {
    goneRef.current = false;
    return () => {
      goneRef.current = true;
      recognitionRef.current?.stop();
    };
  }, []);

  // Turned on while it listens: it stops there.
  useEffect(() => onAppSettingsChanged(settings => {
    if (settings.policy.localOnly) recognitionRef.current?.stop();
  }), []);

  // Dictating into the composer is typing: the assistant's moves wait (lib/navigationGate).
  useEffect(() => {
    typingActivity.setDictating(listening);
    return () => typingActivity.setDictating(false);
  }, [listening]);

  const start = useCallback(async () => {
    const Ctor = getRecognitionCtor();
    if (!Ctor) {
      notify.warning('Voice input is not supported on this system');
      return;
    }
    const may = await mayDictate(getAppSettings);
    if (goneRef.current) return;
    if (may !== 'yes') {
      notify.warning(may === 'local-only' ? tr('ask.dictation.localOnly') : tr('ask.dictation.unknown'));
      return;
    }
    // The microphone would hear the voice, not the user.
    speech.quiet();
    const recognition = new Ctor();
    recognition.continuous = false;
    recognition.interimResults = true;
    recognition.lang = navigator.language || 'en-US';

    const before = getText();
    const base = before + (before && !before.endsWith(' ') ? ' ' : '');

    recognition.onresult = event => {
      let finalText = '';
      let interim = '';
      for (let i = 0; i < event.results.length; i++) {
        const result = event.results[i];
        if (result.isFinal) finalText += result[0].transcript;
        else interim += result[0].transcript;
      }
      setText(base + (finalText || interim));
    };
    recognition.onend = () => {
      recognitionRef.current = null;
      setListening(false);
    };
    recognition.onerror = event => {
      recognitionRef.current = null;
      setListening(false);
      if (event.error !== 'aborted' && event.error !== 'no-speech') {
        notify.error(`Voice input failed: ${event.error}`);
      }
    };

    recognitionRef.current = recognition;
    recognition.start();
    setListening(true);
  }, [getText, setText]);

  const toggle = useCallback(() => {
    if (recognitionRef.current) {
      recognitionRef.current.stop();
      return;
    }
    if (askingRef.current) return;
    askingRef.current = true;
    start()
      .catch(error => {
        console.error('Dictation did not start:', error);
        recognitionRef.current = null;
        setListening(false);
        notify.error(tr('ask.dictation.notStarted'));
      })
      .finally(() => {
        askingRef.current = false;
      });
  }, [start]);

  return { supported, listening, toggle };
}
