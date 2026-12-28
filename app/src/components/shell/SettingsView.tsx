import React, { useEffect, useState } from 'react';
import { OPEN_SETTINGS_SECTION, peekRequestedSection, takeRequestedSection } from '../../features/memory/navigation';
import { ModelSettingsSection } from '../../features/modelPicker/ModelSettingsSection';
import SearchSettings from '../SearchSettings';
import DataManagement from '../DataManagement';
import PrivacySettings from '../PrivacySettings';
import BackgroundSettings from '../BackgroundSettings';
import ReviewSettings from '../ReviewSettings';
import NoticeSettings from '../../features/notices/NoticeSettings';
import PersonalitySettings from '../../features/personality/PersonalitySettings';
import ScreenSettings from '../ScreenSettings';
import { screenReadable } from '../../features/screen/screenSettingsModel';
import { THIS_PLATFORM } from '../../lib/startupText';
import DesktopControlSettings from '../DesktopControlSettings';
import NotificationSettings from '../NotificationSettings';
import MemorySettings from '../MemorySettings';
import AnswerCheckSettings from '../AnswerCheckSettings';
import TableModelSettings from '../TableModelSettings';
import VoiceSettings from '../../features/voice/VoiceSettings';
import ListenSettings from '../../features/listen/ListenSettings';
import { CAN_LISTEN } from '../../features/listen/listen';
import EvidenceTableSettings from '../EvidenceTableSettings';
import ScanReaderSettings from '../ScanReaderSettings';
import ToolsSettings from '../ToolsSettings';
import CodeSkillsSettings from '../../features/codeIntel/CodeSkillsSettings';
import AppearanceSettings from '../AppearanceSettings';
import SendKeySettings from '../SendKeySettings';
import PhoneSettings from '../../features/phone/PhoneSettings';
import LibrarySharing from '../../features/libraryShare/LibrarySharing';
import { cn } from '../../lib/utils';
import { useWorkspaces } from '../../features/workspaces/WorkspaceContext';
import { useNavigationTarget } from '../../features/agent/useNavigationTarget';
import { agentItemKey, revealAgentItem } from '../../lib/agentHighlight';

import type { SettingsSection } from '../../features/memory/navigation';
import { PageFrame } from './PageFrame';
import { tr } from '../../i18n/tr';
export type { SettingsSection } from '../../features/memory/navigation';

const SECTIONS: { id: SettingsSection; label: string; description: string }[] = [
  {
    id: 'models',
    label: 'Models',
    description: 'Choose which model answers questions, and where your questions and retrieved passages are allowed to go.',
  },
  {
    id: 'search',
    label: 'Search',
    description: 'Choose how many passages each document search retrieves, and the local models that read scans and tables.',
  },
  {
    id: 'tools',
    label: 'Tools & connections',
    description: 'What the assistant can use: its built-in tools, MCP servers you connect (with which tools ask first), and skills.',
  },
  {
    id: 'code',
    label: 'Code',
    description: 'The building skills the assistant follows in Code mode, and how it reads command output.',
  },
  {
    id: 'tables',
    label: 'Tables',
    description: 'How many model calls evidence tables may make per day, and the diagnostics that keep a fill’s model calls for checking.',
  },
  {
    id: 'general',
    label: 'General',
    description: 'Which key sends, how Shodh runs when its window is closed, the daily review and the voice.',
  },
  {
    id: 'appearance',
    label: 'Appearance',
    description: 'How large text and controls are drawn, for large or high-resolution screens.',
  },
  {
    id: 'notifications',
    label: 'Notifications',
    description: 'Which desktop notifications Shodh shows while you are in another window: reminders, approvals, finished work and problems.',
  },
  {
    id: 'phone',
    label: 'Phone',
    description: 'Pair your phone to ask Shodh and read your library away from this computer, end to end encrypted. Remove a phone here to lock it out at once.',
  },
  {
    id: 'privacy',
    label: 'Privacy',
    description: 'Decide whether anything may leave this computer, and whether the assistant may use the web.',
  },
  {
    id: 'memory',
    label: 'Memory',
    description: 'What Shodh remembers about you: how strong each memory is, where it came from and how it changed. Edit, pin, forget or export them.',
  },
  {
    id: 'data',
    label: 'Data',
    description: 'Inspect the local index, remove sources, or reset stored data on this computer.',
  },
];

type SearchSettingsProps = React.ComponentProps<typeof SearchSettings>;
type DataManagementProps = React.ComponentProps<typeof DataManagement>;

interface SettingsViewProps {
  searchConfig: SearchSettingsProps['config'];
  onUpdateSearchConfig: SearchSettingsProps['onUpdate'];
  onResetSearchConfig: SearchSettingsProps['onReset'];
  sources: DataManagementProps['sources'];
  onRemoveSource: DataManagementProps['onRemoveSource'];
  onSourcesCleared: DataManagementProps['onSourcesCleared'];
  /** Saved conversations (titles for memory sources). */
  conversations: readonly { id: string; title: string }[];
  /** Open a conversation in Ask. */
  onOpenConversation: (id: string) => void;
}

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background';

export default function SettingsView({
  searchConfig,
  onUpdateSearchConfig,
  onResetSearchConfig,
  sources,
  onRemoveSource,
  onSourcesCleared,
  conversations,
  onOpenConversation,
}: SettingsViewProps) {
  const { byId: workspaceById } = useWorkspaces();
  // Read, not taken, during render: the first render may run again before it shows.
  const [section, setSection] = useState<SettingsSection>(() => peekRequestedSection() ?? 'models');
  // Another view (the suggested-memories badge) asks for a section; the one
  // asked for before Settings mounted is taken here.
  useEffect(() => {
    const open = () => {
      const requested = takeRequestedSection();
      if (requested) setSection(requested);
    };
    open();
    window.addEventListener(OPEN_SETTINGS_SECTION, open);
    return () => window.removeEventListener(OPEN_SETTINGS_SECTION, open);
  }, []);
  // The assistant opened a section (show_setting, update_setting): it opens, with the
  // setting or memory it named highlighted, else the section's heading.
  useNavigationTarget('setting', target => {
    const next = SECTIONS.find(s => s.id === target.section);
    if (!next) return;
    setSection(next.id);
    const key = target.item
      ? agentItemKey(next.id === 'memory' ? 'memory' : 'setting', target.item)
      : agentItemKey('settings-section', next.id);
    revealAgentItem(key, {
      missed: next.id === 'memory'
        ? 'Shodh pointed at a memory that Settings does not show now.'
        : `Shodh pointed at something in ${next.label} that is not shown.`,
    });
  });
  const active = SECTIONS.find(s => s.id === section) ?? SECTIONS[0];

  return (
    <PageFrame fill width="full" title={tr('shell.settingsView.settings')}>
      <div className="flex-1 min-h-0 flex border-t border-shodh-border-subtle">
      <nav
        aria-label={tr('shell.settingsView.settingsSections')}
        className="w-[220px] shrink-0 border-e border-shodh-border-subtle ps-5 pe-3 py-4 overflow-y-auto scrollbar-thin flex flex-col gap-0.5"
      >
        <ul className="flex flex-col gap-0.5">
          {SECTIONS.map(s => {
            const isActive = s.id === section;
            return (
              <li key={s.id}>
                <button
                  type="button"
                  onClick={() => setSection(s.id)}
                  aria-current={isActive ? 'page' : undefined}
                  className={cn(
                    'w-full h-9 px-3 rounded-lg text-start text-body transition-colors duration-micro',
                    isActive
                      ? 'bg-shodh-raised-2 text-shodh-text font-semibold'
                      : 'text-shodh-text-secondary hover:bg-shodh-raised hover:text-shodh-text',
                    FOCUS_RING
                  )}
                >
                  {s.label}
                </button>
              </li>
            );
          })}
        </ul>
      </nav>

      {section === 'models' ? (
        <section aria-labelledby="settings-section-heading" className="relative flex-1 min-w-0 overflow-y-auto scrollbar-thin">
          <div className="max-w-[820px] px-8 pt-5 pb-page-end flex flex-col gap-7">
            <header className="flex flex-col gap-1.5">
              <h2 id="settings-section-heading" data-agent-item={agentItemKey('settings-section', active.id)} className="m-0 text-subhead font-semibold">
                {active.label}
              </h2>
              <p className="text-body text-shodh-text-muted">{active.description}</p>
            </header>
            <ModelSettingsSection />
          </div>
        </section>
      ) : (
        <section aria-labelledby="settings-section-heading" className="relative flex-1 min-w-0 overflow-y-auto scrollbar-thin">
          <div className="max-w-[820px] px-8 pt-5 pb-page-end flex flex-col gap-7">
            <header className="flex flex-col gap-1.5">
              <h2 id="settings-section-heading" data-agent-item={agentItemKey('settings-section', active.id)} className="m-0 text-subhead font-semibold">
                {active.label}
              </h2>
              <p className="text-body text-shodh-text-muted">{active.description}</p>
            </header>

            <section className="p-5 rounded-[14px] bg-shodh-surface border border-shodh-border">
              {section === 'search' ? (
                <>
                  <SearchSettings
                    config={searchConfig}
                    onUpdate={onUpdateSearchConfig}
                    onReset={onResetSearchConfig}
                  />
                  <AnswerCheckSettings />
                  <ScanReaderSettings />
                  <TableModelSettings />
                </>
              ) : section === 'tools' ? (
                <div className="flex flex-col gap-7">
                  <LibrarySharing />
                  <ToolsSettings />
                </div>
              ) : section === 'code' ? (
                <CodeSkillsSettings />
              ) : section === 'tables' ? (
                <EvidenceTableSettings />
              ) : section === 'general' ? (
                <div className="flex flex-col gap-8">
                  <SendKeySettings />
                  <BackgroundSettings />
                  <ReviewSettings />
                  <VoiceSettings />
                  {CAN_LISTEN && <ListenSettings />}
                  <NoticeSettings />
                  <PersonalitySettings />
                  {screenReadable(THIS_PLATFORM) && <ScreenSettings />}
                  <DesktopControlSettings />
                </div>
              ) : section === 'appearance' ? (
                <AppearanceSettings />
              ) : section === 'notifications' ? (
                <NotificationSettings />
              ) : section === 'phone' ? (
                <PhoneSettings />
              ) : section === 'privacy' ? (
                <PrivacySettings />
              ) : section === 'memory' ? (
                <MemorySettings
                  conversationTitle={id => conversations.find(c => c.id === id)?.title}
                  onOpenConversation={onOpenConversation}
                  workspaceName={id => workspaceById(id)?.name}
                />
              ) : (
                <DataManagement
                  sources={sources}
                  onRemoveSource={onRemoveSource}
                  onSourcesCleared={onSourcesCleared}
                />
              )}
            </section>
          </div>
        </section>
      )}
      </div>
    </PageFrame>
  );
}
