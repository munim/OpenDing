export type BrowserTarget = 'chrome' | 'firefox' | 'safari';

export const BROWSER_TARGETS: readonly BrowserTarget[] = ['chrome', 'firefox', 'safari'] as const;

export const ALLOWED_PERMISSIONS = ['activeTab', 'storage'] as const;

export const OPTIONAL_HOST_PERMISSIONS = [
  'https://*/*',
  'http://localhost/*',
  'http://127.0.0.1/*',
] as const;

export const EXECUTE_ACTION_SHORTCUT = 'Alt+Shift+D';

export interface ManifestV3 {
  manifest_version: 3;
  name: string;
  short_name: string;
  version: string;
  description: string;
  permissions: string[];
  optional_host_permissions: string[];
  action: {
    default_title: string;
    default_popup: string;
    default_icon: Record<'16' | '32' | '48' | '128', string>;
  };
  icons: Record<'16' | '32' | '48' | '128', string>;
  options_ui: {
    page: string;
    open_in_tab: boolean;
  };
  commands: {
    _execute_action: {
      suggested_key: {
        default: string;
        mac: string;
      };
      description: string;
    };
  };
  content_security_policy: {
    extension_pages: string;
  };
  minimum_chrome_version?: string;
  browser_specific_settings?: {
    gecko?: {
      id: string;
      strict_min_version: string;
    };
  };
}

const ICONS: Record<'16' | '32' | '48' | '128', string> = {
  '16': 'icons/icon-16.png',
  '32': 'icons/icon-32.png',
  '48': 'icons/icon-48.png',
  '128': 'icons/icon-128.png',
};

export function buildManifest(target: BrowserTarget, version = '0.1.0'): ManifestV3 {
  const base: ManifestV3 = {
    manifest_version: 3,
    name: 'OpenDing Web Clipper',
    short_name: 'OpenDing',
    version,
    description: 'Minimal-permission web clipper for OpenDing Inbox via scoped PAT or Desktop HUD.',
    permissions: [...ALLOWED_PERMISSIONS],
    optional_host_permissions: [...OPTIONAL_HOST_PERMISSIONS],
    action: {
      default_title: `Clip to OpenDing (${EXECUTE_ACTION_SHORTCUT})`,
      default_popup: 'popup.html',
      default_icon: { ...ICONS },
    },
    icons: { ...ICONS },
    options_ui: {
      page: 'options.html',
      open_in_tab: true,
    },
    commands: {
      _execute_action: {
        suggested_key: {
          default: EXECUTE_ACTION_SHORTCUT,
          mac: EXECUTE_ACTION_SHORTCUT,
        },
        description: 'Open OpenDing Web Clipper popup',
      },
    },
    content_security_policy: {
      extension_pages: "script-src 'self'; object-src 'self'",
    },
  };

  if (target === 'chrome') {
    return {
      ...base,
      minimum_chrome_version: '116',
    };
  }

  if (target === 'firefox') {
    return {
      ...base,
      browser_specific_settings: {
        gecko: {
          id: 'clipper@opending.app',
          strict_min_version: '121.0',
        },
      },
    };
  }

  return base;
}

const FORBIDDEN_PERMISSIONS = new Set([
  '<all_urls>',
  'tabs',
  'history',
  'bookmarks',
  'cookies',
  'webRequest',
  'webNavigation',
  'scripting',
  'clipboardRead',
]);

export function validateManifest(raw: unknown, target: BrowserTarget): string[] {
  const errors: string[] = [];
  if (!raw || typeof raw !== 'object') {
    return ['Manifest must be a JSON object'];
  }

  const m = raw as Record<string, unknown>;

  if (m.manifest_version !== 3) {
    errors.push(`manifest_version must be 3 (got ${String(m.manifest_version)})`);
  }

  if (typeof m.name !== 'string' || m.name.trim().length === 0) {
    errors.push('name must be a non-empty string');
  }

  if (!Array.isArray(m.permissions)) {
    errors.push('permissions must be an array');
  } else {
    const perms = m.permissions.filter((p): p is string => typeof p === 'string');
    if (perms.length !== m.permissions.length) {
      errors.push('permissions must contain only strings');
    }
    for (const p of perms) {
      if (FORBIDDEN_PERMISSIONS.has(p)) {
        errors.push(`forbidden permission detected: ${p}`);
      }
      if (p.includes('://') || p.includes('*')) {
        errors.push(`host pattern must not be in permissions: ${p}`);
      }
    }
    const sorted = [...perms].sort();
    const expected = [...ALLOWED_PERMISSIONS].sort();
    if (sorted.length !== expected.length || sorted.some((v, idx) => v !== expected[idx])) {
      errors.push(
        `permissions must be strictly ${JSON.stringify(ALLOWED_PERMISSIONS)} (got ${JSON.stringify(perms)})`,
      );
    }
  }

  if ('host_permissions' in m && m.host_permissions !== undefined) {
    errors.push('host_permissions must not be set; use optional_host_permissions');
  }

  if (!Array.isArray(m.optional_host_permissions)) {
    errors.push('optional_host_permissions must be an array');
  } else {
    for (const requiredOrigin of OPTIONAL_HOST_PERMISSIONS) {
      if (!m.optional_host_permissions.includes(requiredOrigin)) {
        errors.push(`optional_host_permissions missing ${requiredOrigin}`);
      }
    }
    if (m.optional_host_permissions.includes('<all_urls>')) {
      errors.push('optional_host_permissions must not contain <all_urls>');
    }
  }

  const commands = m.commands as Record<string, unknown> | undefined;
  const execCmd = commands?._execute_action as
    | { suggested_key?: { default?: string; mac?: string } }
    | undefined;
  if (execCmd?.suggested_key?.default !== EXECUTE_ACTION_SHORTCUT) {
    errors.push(`commands._execute_action default shortcut must be ${EXECUTE_ACTION_SHORTCUT}`);
  }

  const action = m.action as { default_popup?: string } | undefined;
  if (action?.default_popup !== 'popup.html') {
    errors.push('action.default_popup must be popup.html');
  }

  const optionsUi = m.options_ui as { page?: string } | undefined;
  if (optionsUi?.page !== 'options.html') {
    errors.push('options_ui.page must be options.html');
  }

  if (target === 'firefox') {
    const bss = m.browser_specific_settings as
      | { gecko?: { id?: string; strict_min_version?: string } }
      | undefined;
    if (!bss?.gecko?.id) {
      errors.push('firefox manifest must include browser_specific_settings.gecko.id');
    }
    if (!bss?.gecko?.strict_min_version) {
      errors.push('firefox manifest must include browser_specific_settings.gecko.strict_min_version');
    }
  }

  return errors;
}
