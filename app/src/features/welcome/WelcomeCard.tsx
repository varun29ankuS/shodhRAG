import React, { useEffect, useState } from 'react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { onPersonalityFound, personalityApi } from '../personality/api';
import { greet, greetingAt } from './tour';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

/** What Shodh calls the user, typed or found; empty until known, and with the personality off. */
function useUserName(): string {
  const [name, setName] = useState('');
  useEffect(() => {
    let gone = false;
    const read = () => {
      personalityApi.get()
        .then(({ prefs, foundName }) => {
          if (!gone) setName(prefs.level === 'off' ? '' : prefs.name || foundName);
        })
        .catch(error => console.error('The name to greet could not be read:', error));
    };
    read();
    const stop = onPersonalityFound(read);
    return () => {
      gone = true;
      stop();
    };
  }, []);
  return name;
}

/** The start screen of someone new: Shodh says hello and offers to show the app. */
export function WelcomeCard({ onShowAround, onDismiss }: { onShowAround: () => void; onDismiss: () => void }) {
  const name = useUserName();
  const [greeting] = useState(() => greetingAt(new Date().getHours()));
  return (
    <div className="flex flex-col items-center gap-5 text-center">
      <img src="/shodh_logo_nobackground.svg" alt="" aria-hidden="true" className="w-14 h-14" />
      <div className="flex flex-col gap-2">
        <h1 className="m-0 text-display font-semibold tracking-[-0.01em] text-shodh-text">{greet(greeting, name)}</h1>
        <p className="m-0 text-body text-shodh-text-muted">{tr('ask.welcomeCard.intro')}</p>
      </div>
      <div className="flex items-center gap-2">
        <button
          type="button"
          onClick={onShowAround}
          className={cn('h-9 px-4 rounded-[9px] bg-shodh-accent text-shodh-on-accent text-small font-semibold hover:bg-shodh-accent-hover transition-colors duration-micro', FOCUS_RING)}
        >
          {tr('ask.welcomeCard.showAround')}
        </button>
        <button
          type="button"
          onClick={onDismiss}
          className={cn('h-9 px-3 rounded-[9px] text-small text-shodh-text-secondary hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}
        >
          {tr('ask.welcomeCard.notNow')}
        </button>
      </div>
    </div>
  );
}
