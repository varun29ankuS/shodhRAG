import { useId } from 'react';
import { useModelPicker } from './modelApi';
import { ConnectPanel } from './ConnectPanel';
import { MODEL_PICKS_PART } from './endpointSetup';
import { ModelPicks } from './ModelPicks';
import { AdvancedModelSettings } from './AdvancedModelSettings';
import { BackupModels } from './BackupModels';
import { CallsToday } from './CallsToday';
import { BuiltInModelCard } from '../builtinModel/BuiltInModelCard';
import { tr } from '../../i18n/tr';

/**
 * Settings → Model, in five parts: a built-in model (Shodh downloads and runs it), Connect (a subscription, an API key,
 * a model on this computer or your own API), Model (four picks from what is connected, and
 * today's model calls),
 * Backup models (what is tried when a model can't answer) and Advanced
 * (collapsed).
 */
export function ModelSettingsSection() {
  const picker = useModelPicker();
  const connectId = useId();
  const modelId = useId();
  return (
    <div className="flex flex-col gap-5">
      <BuiltInModelCard className="p-5 rounded-[14px] bg-shodh-surface border border-shodh-border" />
      <section className="p-5 rounded-[14px] bg-shodh-surface border border-shodh-border flex flex-col gap-4" aria-labelledby={connectId}>
        <h3 id={connectId} className="m-0 text-body-lg font-semibold text-shodh-text">
          {tr('settings.modelSettingsSection.connect')}
        </h3>
        <ConnectPanel picker={picker} />
      </section>
      <section data-testid={MODEL_PICKS_PART} className="p-5 rounded-[14px] bg-shodh-surface border border-shodh-border flex flex-col gap-3" aria-labelledby={modelId}>
        <h3 id={modelId} className="m-0 text-body-lg font-semibold text-shodh-text">
          {tr('settings.modelSettingsSection.model')}
        </h3>
        <ModelPicks picker={picker} />
        <CallsToday />
      </section>
      <BackupModels picker={picker} />
      <AdvancedModelSettings picker={picker} />
    </div>
  );
}
