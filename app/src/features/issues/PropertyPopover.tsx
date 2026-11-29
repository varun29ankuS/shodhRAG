/**
 * The popover that sets one property of one or more issues: a field to type in, which
 * filters the choices, and the choices (arrows move, Enter picks, Esc closes). The same
 * popover opens from a key (`S`, `P`, `A`, `L`, `M`, `D`) and from the issue page's
 * properties column. A multiple choice (labels) stays open while choices are toggled.
 */
import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { Check, Plus } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';

export interface PropertyOption {
  value: string;
  label: string;
  /** A colour dot (labels). */
  color?: string;
  icon?: React.ReactNode;
}

interface PropertyPopoverProps {
  title: string;
  options: PropertyOption[];
  selected: readonly string[];
  multiple?: boolean;
  /** Typed text no choice matches can be added as a new choice (a label, a person). */
  create?: (text: string) => PropertyOption | null;
  onPick: (value: string) => void;
  onClose: () => void;
  className?: string;
}

export const PROPERTY_POPOVER = 'issue-property-popover';

export function PropertyPopover({ title, options, selected, multiple = false, create, onPick, onClose, className }: PropertyPopoverProps) {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const rootRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listId = useId();

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    const matched = q ? options.filter(o => o.label.toLowerCase().includes(q)) : options;
    const made = create && q && !options.some(o => o.label.toLowerCase() === q) ? create(query.trim()) : null;
    return made ? [...matched, { ...made, icon: <Plus className="w-3.5 h-3.5" aria-hidden="true" /> }] : matched;
  }, [options, query, create]);

  useEffect(() => { inputRef.current?.focus(); }, []);
  useEffect(() => { setActive(0); }, [query]);

  // A press outside closes it, as Esc does.
  useEffect(() => {
    const onDown = (e: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) onClose();
    };
    window.addEventListener('pointerdown', onDown, true);
    return () => window.removeEventListener('pointerdown', onDown, true);
  }, [onClose]);

  const pick = (option: PropertyOption | undefined) => {
    if (!option) return;
    onPick(option.value);
    if (multiple) setQuery('');
    else onClose();
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const step = e.key === 'ArrowDown' ? 1 : -1;
      setActive(a => (shown.length === 0 ? 0 : (a + step + shown.length) % shown.length));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      pick(shown[active]);
    }
  };

  return (
    <div
      ref={rootRef}
      role="dialog"
      aria-label={title}
      data-testid={PROPERTY_POPOVER}
      onKeyDown={onKeyDown}
      className={cn('z-40 w-64 max-w-[calc(100vw-2rem)] rounded-xl border border-shodh-border bg-shodh-surface shadow-[0_12px_36px_rgba(0,0,0,0.28)] overflow-hidden', className)}
    >
      <input
        ref={inputRef}
        value={query}
        onChange={e => setQuery(e.target.value)}
        placeholder={tr('tasks.propertyPopover.typeToFilter')}
        aria-label={title}
        aria-controls={listId}
        aria-activedescendant={shown[active] ? `${listId}-${active}` : undefined}
        className="w-full h-9 px-3 bg-transparent border-b border-shodh-border text-small text-shodh-text placeholder:text-shodh-text-faint focus:outline-none"
      />
      <ul id={listId} role="listbox" aria-multiselectable={multiple || undefined} className="max-h-64 overflow-y-auto py-1">
        {shown.length === 0 && (
          <li className="px-3 py-2 text-small text-shodh-text-muted">{tr('tasks.propertyPopover.noMatch')}</li>
        )}
        {shown.map((option, i) => {
          const isSelected = selected.includes(option.value);
          return (
            <li
              key={`${option.value}-${i}`}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={isSelected}
              onPointerEnter={() => setActive(i)}
              onClick={() => pick(option)}
              className={cn(
                'mx-1 px-2 h-8 rounded-md flex items-center gap-2 text-small cursor-pointer min-w-0',
                i === active ? 'bg-shodh-raised text-shodh-text' : 'text-shodh-text-muted',
              )}
            >
              {option.color && <span className="w-2.5 h-2.5 rounded-full shrink-0" style={{ backgroundColor: option.color }} aria-hidden="true" />}
              {option.icon && <span className="shrink-0 inline-flex">{option.icon}</span>}
              <span className="flex-1 min-w-0 truncate" title={option.label}>{option.label}</span>
              {isSelected && <Check className="w-3.5 h-3.5 shrink-0 text-shodh-accent" aria-hidden="true" />}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
