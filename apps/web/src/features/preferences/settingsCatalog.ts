export type PreferenceCategory =
  | 'general'
  | 'account'
  | 'notifications'
  | 'integrations'
  | 'data'
  | 'desktop';

export type IntegrationKey = 'calendar' | 'mcp' | 'webhooks' | 'email';

export type PreferenceSectionId =
  | 'appearance'
  | 'logging'
  | 'overdue-style'
  | 'account'
  | 'pats'
  | 'push'
  | 'calendar'
  | 'mcp'
  | 'webhooks'
  | 'email'
  | 'backups'
  | 'import'
  | 'offline'
  | 'desktop-hotkeys'
  | 'desktop-updater';

export type SettingsIconName =
  | 'sliders'
  | 'user'
  | 'bell'
  | 'plug'
  | 'archive-box'
  | 'monitor'
  | 'calendar'
  | 'bolt'
  | 'webhook'
  | 'mail'
  | 'search'
  | 'close'
  | 'chevron-right'
  | 'arrow-left'
  | 'notes'
  | 'share'
  | 'check-circle';

export interface CategoryMeta {
  readonly id: PreferenceCategory;
  readonly label: string;
  readonly shortLabel: string;
  readonly description: string;
  readonly icon: SettingsIconName;
  readonly desktopOnly?: boolean;
}

export interface SettingSearchEntry {
  readonly id: PreferenceSectionId;
  readonly category: PreferenceCategory;
  readonly title: string;
  readonly description: string;
  readonly keywords: readonly string[];
  readonly integrationKey?: IntegrationKey;
  readonly icon?: SettingsIconName;
  readonly desktopOnly?: boolean;
}

export interface IntegrationMeta {
  readonly key: IntegrationKey;
  readonly sectionId: PreferenceSectionId;
  readonly title: string;
  readonly summary: string;
  readonly icon: SettingsIconName;
}

export interface SearchResultGroup {
  readonly category: CategoryMeta;
  readonly entries: readonly SettingSearchEntry[];
}

export const PREFERENCE_CATEGORIES: readonly CategoryMeta[] = [
  {
    id: 'general',
    label: 'General',
    shortLabel: 'General',
    description: 'Appearance, theme, and task logging behavior.',
    icon: 'sliders',
  },
  {
    id: 'account',
    label: 'Account & Security',
    shortLabel: 'Account',
    description: 'Profile, sync server, OIDC SSO, TOTP 2FA, passkeys, and API tokens.',
    icon: 'user',
  },
  {
    id: 'notifications',
    label: 'Notifications',
    shortLabel: 'Notifications',
    description: 'Browser push reminders and notification delivery settings.',
    icon: 'bell',
  },
  {
    id: 'integrations',
    label: 'Integrations',
    shortLabel: 'Integrations',
    description: 'Calendar feeds, MCP AI agents, webhooks, and email capture.',
    icon: 'plug',
  },
  {
    id: 'data',
    label: 'Data & Import',
    shortLabel: 'Data',
    description: 'Local JSON/Markdown backups, import wizard, and offline storage.',
    icon: 'archive-box',
  },
  {
    id: 'desktop',
    label: 'Desktop',
    shortLabel: 'Desktop',
    description: 'Global quick-entry hotkeys, signed auto-updates, and CLI install.',
    icon: 'monitor',
    desktopOnly: true,
  },
];

export const INTEGRATION_ITEMS: readonly IntegrationMeta[] = [
  {
    key: 'calendar',
    sectionId: 'calendar',
    title: 'Calendar',
    summary: 'ICS subscriptions, CalDAV feeds, and outbound calendar sync.',
    icon: 'calendar',
  },
  {
    key: 'mcp',
    sectionId: 'mcp',
    title: 'MCP (AI Agents)',
    summary: 'Model Context Protocol endpoint and scoped agent bearer tokens.',
    icon: 'bolt',
  },
  {
    key: 'webhooks',
    sectionId: 'webhooks',
    title: 'Webhooks',
    summary: 'Signed outbound HTTP event notifications and delivery logs.',
    icon: 'webhook',
  },
  {
    key: 'email',
    sectionId: 'email',
    title: 'Email to Inbox',
    summary: 'Forward emails to Inbox via private address or IMAP polling.',
    icon: 'mail',
  },
];

export const SETTINGS_CATALOG: readonly SettingSearchEntry[] = [
  {
    id: 'appearance',
    category: 'general',
    title: 'Appearance',
    description: 'Choose Calm Paper, Graphite Dark, or match your system preference.',
    keywords: [
      'theme',
      'appearance',
      'dark',
      'light',
      'calm paper',
      'graphite',
      'system',
      'color',
      'display',
    ],
  },
  {
    id: 'logging',
    category: 'general',
    title: 'Logging Policy',
    description:
      'Control whether completed tasks stay visible until swept or move to Logbook immediately.',
    keywords: [
      'logging',
      'logbook',
      'completed',
      'manual',
      'immediate',
      'auto-log',
      'sweep',
      'behavior',
    ],
  },
  {
    id: 'overdue-style',
    category: 'general',
    title: 'Overdue Style',
    description:
      'Choose how carried-over tasks appear in lists: amber checkbox with compact age, a quiet sub-line indicator, or a collapsible Carried Over section.',
    keywords: [
      'overdue',
      'checkbox',
      'age',
      'sub-line',
      'subline',
      'amber',
      'carried over',
      'carried-over',
      'carried over section',
      'section',
      'reschedule',
      'collapsible',
      'past due',
      'indicator',
      'display',
    ],
  },
  {
    id: 'account',
    category: 'account',
    title: 'Account, Sync & Security',
    description:
      'Profile, server URL, OIDC SSO status, TOTP 2FA, WebAuthn passkeys, and sign out.',
    keywords: [
      'account',
      'profile',
      'server',
      'url',
      'sync',
      'oidc',
      'sso',
      '2fa',
      'totp',
      'mfa',
      'authenticator',
      'passkey',
      'passkeys',
      'webauthn',
      'security',
      'sign in',
      'sign out',
      'password',
      'local',
    ],
  },
  {
    id: 'pats',
    category: 'account',
    title: 'Personal Access Tokens',
    description: 'Mint and revoke scoped personal access tokens for CLI and scripts.',
    keywords: [
      'pat',
      'pats',
      'token',
      'tokens',
      'personal access token',
      'api key',
      'cli',
      'scope',
      'revoke',
      'security',
    ],
  },
  {
    id: 'push',
    category: 'notifications',
    title: 'Push Notifications',
    description: 'Enable browser push notifications, reminders, and device alerts.',
    keywords: [
      'push',
      'notifications',
      'notification',
      'alerts',
      'reminders',
      'quiet hours',
      'browser',
      'device',
    ],
  },
  {
    id: 'calendar',
    category: 'integrations',
    title: 'Calendar',
    description: 'ICS subscriptions, CalDAV feeds, and outbound calendar feed.',
    keywords: [
      'calendar',
      'ics',
      'caldav',
      'feed',
      'events',
      'schedule',
      'google calendar',
      'apple calendar',
      'integrations',
    ],
    integrationKey: 'calendar',
    icon: 'calendar',
  },
  {
    id: 'mcp',
    category: 'integrations',
    title: 'MCP (AI Agents)',
    description: 'Model Context Protocol endpoint and scoped agent bearer tokens.',
    keywords: [
      'mcp',
      'ai',
      'agent',
      'agents',
      'claude',
      'opencode',
      'model context protocol',
      'bearer',
      'integrations',
    ],
    integrationKey: 'mcp',
    icon: 'bolt',
  },
  {
    id: 'webhooks',
    category: 'integrations',
    title: 'Webhooks',
    description: 'Outbound HTTP event webhooks with HMAC signing and delivery logs.',
    keywords: [
      'webhook',
      'webhooks',
      'http',
      'events',
      'hmac',
      'automation',
      'zapier',
      'n8n',
      'integrations',
    ],
    integrationKey: 'webhooks',
    icon: 'webhook',
  },
  {
    id: 'email',
    category: 'integrations',
    title: 'Email to Inbox',
    description: 'Inbound email forwarding address and IMAP TLS mailbox polling.',
    keywords: [
      'email',
      'mail',
      'imap',
      'inbox',
      'forward',
      'forwarding',
      'cloudflare',
      'capture',
      'integrations',
    ],
    integrationKey: 'email',
    icon: 'mail',
  },
  {
    id: 'backups',
    category: 'data',
    title: 'Local Data & Backups',
    description: 'Export lossless JSON or Markdown snapshots and restore local backups.',
    keywords: [
      'backup',
      'backups',
      'export',
      'json',
      'markdown',
      'restore',
      'indexeddb',
      'local data',
      'snapshot',
      'import',
    ],
  },
  {
    id: 'import',
    category: 'data',
    title: 'Import Wizard',
    description: 'Import tasks, projects, and tags from Todoist, Things 3, or CSV.',
    keywords: [
      'import',
      'wizard',
      'todoist',
      'things',
      'csv',
      'migrate',
      'migration',
      'data',
    ],
  },
  {
    id: 'offline',
    category: 'data',
    title: 'Offline & App Shell',
    description: 'Offline cold-boot readiness, local storage status, and app updates.',
    keywords: [
      'offline',
      'pwa',
      'app shell',
      'wasm',
      'cache',
      'storage',
      'update',
      'reload',
      'connection',
    ],
  },
  {
    id: 'desktop-hotkeys',
    category: 'desktop',
    title: 'Global Hotkeys',
    description: 'System-wide quick entry shortcuts and Wayland compositor bindings.',
    keywords: [
      'hotkey',
      'hotkeys',
      'shortcut',
      'shortcuts',
      'quick entry',
      'global',
      'wayland',
      'keyboard',
      'desktop',
    ],
    desktopOnly: true,
  },
  {
    id: 'desktop-updater',
    category: 'desktop',
    title: 'Desktop Updates & CLI',
    description: 'Signed Ed25519 auto-updates, release channels, and CLI installation.',
    keywords: [
      'updater',
      'update',
      'updates',
      'auto-update',
      'auto-updater',
      'desktop',
      'cli',
      'command',
      'ed25519',
      'channel',
    ],
    desktopOnly: true,
  },
];

export function getVisibleCategories(includeDesktop: boolean): readonly CategoryMeta[] {
  return includeDesktop
    ? PREFERENCE_CATEGORIES
    : PREFERENCE_CATEGORIES.filter((cat) => !cat.desktopOnly);
}

export function getCategoryMeta(id: PreferenceCategory): CategoryMeta {
  return PREFERENCE_CATEGORIES.find((cat) => cat.id === id) ?? PREFERENCE_CATEGORIES[0]!;
}

export function resolveValidCategory(
  candidate: PreferenceCategory | undefined,
  includeDesktop: boolean,
): PreferenceCategory {
  if (!candidate) return 'general';
  const visible = getVisibleCategories(includeDesktop);
  return visible.some((cat) => cat.id === candidate) ? candidate : 'general';
}

export function normalizeSearchQuery(raw: string): string {
  return raw.trim().toLowerCase().replace(/\s+/g, ' ');
}

export function searchSettings(
  rawQuery: string,
  includeDesktop: boolean,
): readonly SettingSearchEntry[] {
  const normalized = normalizeSearchQuery(rawQuery);
  if (!normalized) return [];

  const tokens = normalized.split(' ');
  const categoryLabels = new Map<PreferenceCategory, string>(
    PREFERENCE_CATEGORIES.map((cat) => [cat.id, `${cat.label} ${cat.description}`.toLowerCase()]),
  );

  return SETTINGS_CATALOG.filter((entry) => {
    if (entry.desktopOnly && !includeDesktop) return false;
    const haystack = [
      entry.title,
      entry.description,
      ...entry.keywords,
      categoryLabels.get(entry.category) ?? '',
    ]
      .join(' ')
      .toLowerCase();

    return tokens.every((token) => haystack.includes(token));
  });
}

export function groupSearchResultsByCategory(
  rawQuery: string,
  includeDesktop: boolean,
): readonly SearchResultGroup[] {
  const matches = searchSettings(rawQuery, includeDesktop);
  if (matches.length === 0) return [];

  const visibleCategories = getVisibleCategories(includeDesktop);
  const groups: SearchResultGroup[] = [];

  for (const category of visibleCategories) {
    const entries = matches.filter((entry) => entry.category === category.id);
    if (entries.length > 0) {
      groups.push({ category, entries });
    }
  }

  return groups;
}
