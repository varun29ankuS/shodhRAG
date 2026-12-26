import React from 'react';
import { Mail } from 'lucide-react';
import { SlackLogo } from './SlackLogo';
import { TelegramLogo } from './TelegramLogo';
import { GitHubLogo } from './GitHubLogo';
import { PlainSign } from './PlainMark';
import { TallySign } from './TallyMark';

/** A connector's logo, small, beside its name (decorative). */
export function ConnectorIcon({ connector, className }: { connector: string; className?: string }) {
  if (connector === 'telegram') return <TelegramLogo className={className} />;
  if (connector === 'slack') return <SlackLogo className={className} />;
  if (connector === 'github') return <GitHubLogo className={className} />;
  if (connector === 'gmail') return <Mail className={className} aria-hidden="true" />;
  if (connector === 'calendar' || connector === 'zotero') return <PlainSign connector={connector} className={className} />;
  if (connector === 'tally') return <TallySign className={className} />;
  return null;
}
