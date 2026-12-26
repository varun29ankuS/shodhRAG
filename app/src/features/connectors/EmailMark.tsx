import React from 'react';
import { Mail } from 'lucide-react';
import { cn } from '../../lib/utils';

/**
 * The mark of both email tiles, on a white plate at the other connectors' sizes: an envelope
 * for Gmail too, whose own logo Google allows only with its approval.
 */
export function EmailMark({ size = 'md' }: { size?: 'md' | 'lg' }) {
  const plate = size === 'lg' ? 'w-12 h-12 rounded-xl' : 'w-10 h-10 rounded-[10px]';
  const mark = size === 'lg' ? 'w-7 h-7' : 'w-6 h-6';
  return (
    <span aria-hidden="true" className={cn('shrink-0 inline-flex items-center justify-center bg-white border border-black/10 dark:border-white/10 shadow-sm', plate)}>
      <Mail className={cn(mark, 'text-[#3b4252]')} />
    </span>
  );
}
