import React from 'react';
import { SlackLogo } from './SlackLogo';
import { TelegramLogo } from './TelegramLogo';
import { GitHubLogo } from './GitHubLogo';
import { DriveLogo } from './DriveLogo';
import { isSignedService, ServiceSign } from './ServiceMark';

/** A connector's logo, small, beside its name (decorative). */
export function ConnectorIcon({ connector, className }: { connector: string; className?: string }) {
  if (connector === 'telegram') return <TelegramLogo className={className} />;
  if (connector === 'slack') return <SlackLogo className={className} />;
  if (connector === 'github') return <GitHubLogo className={className} />;
  if (connector === 'drive') return <DriveLogo className={className} />;
  if (isSignedService(connector)) return <ServiceSign service={connector} className={className} />;
  return null;
}
