import React from 'react';
import { ArrowLeft } from 'lucide-react';
import { cn } from '../../lib/utils';
import { StaleNotice } from '../../components/ui/StaleNotice';
import { tr } from '../../i18n/tr';
import { requestSettingsSection } from '../memory/navigation';
import { DriveMark } from './DriveLogo';
import { ServiceMark, type SignedService } from './ServiceMark';
import { stalePill, type Pill } from './slackModel';
import { Callout, OUTLINE_BUTTON, QUIET_BUTTON, Skeleton, StatusPill } from './ui';

/** Local-only mode stops this connector: says so, with the way to its switch. */
export function LocalOnlyNotice({ text }: { text: string }) {
  const open = () => {
    requestSettingsSection('privacy');
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'settings' }));
  };
  return (
    <Callout tone="neutral" role="status">
      <p className="m-0">{text}</p>
      <button type="button" className={cn(OUTLINE_BUTTON, 'mt-2')} onClick={open}>
        {tr('connectors.page.openPrivacy')}
      </button>
    </Callout>
  );
}

/** A connector's page without tabs: back, name, state, then its content once loaded. */
export function ConnectorPageFrame({
  connector,
  name,
  line,
  pill,
  loadError,
  onRetry,
  onBack,
  actions,
  children,
}: {
  connector: SignedService | 'drive';
  name: string;
  line: string;
  /** `null` while the status loads. */
  pill: Pill | null;
  loadError: string | null;
  onRetry: () => void;
  onBack: () => void;
  actions?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <div className="flex flex-col gap-5" data-connector-page={connector}>
      <button type="button" onClick={onBack} className={cn(QUIET_BUTTON, 'self-start -ms-2.5')}>
        <ArrowLeft className="w-3.5 h-3.5 rtl:rotate-180" aria-hidden="true" /> {tr('connectors.page.title')}
      </button>
      {pill && loadError && <StaleNotice error={loadError} onRetry={onRetry} />}
      <header className="flex items-start gap-3.5">
        {connector === 'drive' ? <DriveMark size="lg" /> : <ServiceMark service={connector} size="lg" />}
        <div className="flex-1 min-w-0">
          <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
            <h2 className="m-0 text-title font-semibold text-shodh-text">{name}</h2>
            {pill && (
              <span role="status" aria-live="polite">
                <StatusPill pill={loadError ? stalePill(pill) : pill} />
              </span>
            )}
          </div>
          <p className="m-0 mt-0.5 text-small text-shodh-text-secondary">{line}</p>
        </div>
        {actions}
      </header>
      {pill ? (
        children
      ) : loadError ? (
        <Callout tone="error" role="alert">
          <p className="m-0">{tr('connectors.page.loadFailed', { error: loadError })}</p>
          <button type="button" className={cn(OUTLINE_BUTTON, 'mt-2')} onClick={onRetry}>
            {tr('connectors.page.tryAgain')}
          </button>
        </Callout>
      ) : (
        <div aria-busy="true" aria-label={tr('connectors.page.loading')}>
          <Skeleton className="h-48 w-full" />
        </div>
      )}
    </div>
  );
}
