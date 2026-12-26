/**
 * What the prompt for sending mail shows (`crates/shodh-rag/src/connectors/email/tools.rs`,
 * `shown_json`): the finished message itself, so what is read here is what is sent. A
 * preview that is not whole is not shown as one, and then there is no way to say yes.
 *
 * Pure, so `node --test` loads it (`app/tests/email.test.ts`).
 */
import { REVIEW_TOKEN_KEY } from './reviewList.ts';
import { isHiddenCodePoint, revealHidden } from './hiddenChars.ts';

/** Preview key of the message. */
export const EMAIL_KEY = 'email';

export interface EmailPerson {
  name: string;
  address: string;
  /** Not in the conversation the draft answers. */
  isNew: boolean;
  /** Its name is written like another address. */
  misleading: boolean;
}

export interface EmailPreview {
  action: 'send' | 'saveDraft';
  from: { name: string; address: string };
  to: EmailPerson[];
  cc: EmailPerson[];
  bcc: EmailPerson[];
  subject: string;
  text: string;
  files: { name: string; size: number }[];
  /** Whose message it answers. */
  answers: string | null;
  /** An earlier try broke off after the message was handed over. */
  maybeSent: boolean;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function people(value: unknown): EmailPerson[] | null {
  if (!Array.isArray(value)) return null;
  const out: EmailPerson[] = [];
  for (const p of value) {
    if (!isRecord(p) || typeof p.address !== 'string' || p.address === '') return null;
    out.push({
      name: typeof p.name === 'string' ? p.name : '',
      address: p.address,
      isNew: p.isNew !== false,
      misleading: p.misleading !== false,
    });
  }
  return out;
}

/** Whether the prompt is one for mail, whole or not. */
export function isEmailPreview(preview: unknown): boolean {
  return isRecord(preview) && EMAIL_KEY in preview;
}

/** The message a prompt shows, or `null` when any part of it is missing. */
export function emailPreview(preview: unknown): EmailPreview | null {
  if (!isRecord(preview) || !isRecord(preview[EMAIL_KEY])) return null;
  const mail = preview[EMAIL_KEY];
  const [to, cc, bcc] = [people(mail.to), people(mail.cc), people(mail.bcc)];
  if (mail.action !== 'send' && mail.action !== 'saveDraft') return null;
  if (!to || !cc || !bcc || !isRecord(mail.from) || typeof mail.from.address !== 'string') return null;
  if (typeof mail.subject !== 'string' || typeof mail.text !== 'string' || !Array.isArray(mail.files)) return null;
  const files: EmailPreview['files'] = [];
  for (const file of mail.files) {
    if (!isRecord(file) || typeof file.name !== 'string' || typeof file.size !== 'number') return null;
    files.push({ name: file.name, size: file.size });
  }
  return {
    action: mail.action,
    from: { name: typeof mail.from.name === 'string' ? mail.from.name : '', address: mail.from.address },
    to,
    cc,
    bcc,
    subject: mail.subject,
    text: mail.text,
    files,
    answers: typeof mail.answers === 'string' && mail.answers !== '' ? mail.answers : null,
    maybeSent: mail.maybeSent === true,
  };
}

/** Whether a step is answered only in its own prompt: no key and no other place says yes. */
export function onlyInItsPrompt(preview: unknown): boolean {
  return isEmailPreview(preview) && isRecord(preview) && typeof preview[REVIEW_TOKEN_KEY] === 'string';
}

/** The joiners Indian scripts and emoji are written with. */
const JOINERS = new Set([0x200c, 0x200d, 0xfe0f]);

/** Mail text with every hidden character shown, but for the joiners letters need. */
export function revealInMail(text: string): string {
  let out = '';
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    out += JOINERS.has(cp) || !isHiddenCodePoint(cp) ? ch : revealHidden(ch);
  }
  return out;
}
