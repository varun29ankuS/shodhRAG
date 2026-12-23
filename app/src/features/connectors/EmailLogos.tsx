import React from 'react';
import { Mail } from 'lucide-react';
import { cn } from '../../lib/utils';
import type { EmailTile } from './emailModel';

/*
 * The Gmail icon, used only to say "this connects to Gmail".
 *
 * Source: Wikimedia Commons "Gmail icon (2020).svg" (fetched 2026-12-23): its five paths
 * and colours are copied unaltered, drawn on a white plate in both themes, and always next
 * to the word "Gmail".
 *
 * Gmail and the Gmail logo are trademarks of Google LLC. Shodh is not affiliated with or
 * endorsed by Google.
 */
export function GmailLogo({ className }: { className?: string }) {
  return (
    <svg viewBox="52 42 88 66" xmlns="http://www.w3.org/2000/svg" aria-hidden="true" focusable="false" className={className}>
      <path fill="#4285f4" d="M58 108h14V74L52 59v43c0 3.32 2.69 6 6 6" />
      <path fill="#34a853" d="M120 108h14c3.32 0 6-2.69 6-6V59l-20 15" />
      <path fill="#fbbc04" d="M120 48v26l20-15v-8c0-7.42-8.47-11.65-14.4-7.2" />
      <path fill="#ea4335" d="M72 74V48l24 18 24-18v26L96 92" />
      <path fill="#c5221f" d="M52 51v8l20 15V48l-5.6-4.2c-5.94-4.45-14.4-.22-14.4 7.2" />
    </svg>
  );
}

/** The tile's mark on a white plate, at the other connectors' sizes. */
export function EmailMark({ tile, size = 'md' }: { tile: EmailTile; size?: 'md' | 'lg' }) {
  const plate = size === 'lg' ? 'w-12 h-12 rounded-xl' : 'w-10 h-10 rounded-[10px]';
  const mark = size === 'lg' ? 'w-7 h-7' : 'w-6 h-6';
  return (
    <span aria-hidden="true" className={cn('shrink-0 inline-flex items-center justify-center bg-white border border-black/10 dark:border-white/10 shadow-sm', plate)}>
      {tile === 'gmail' ? <GmailLogo className={mark} /> : <Mail className={cn(mark, 'text-[#3b4252]')} />}
    </span>
  );
}
