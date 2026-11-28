import { existsSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import {
  ALLOWED_PERMISSIONS,
  BROWSER_TARGETS,
  EXECUTE_ACTION_SHORTCUT,
  OPTIONAL_HOST_PERMISSIONS,
  buildManifest,
  validateManifest,
  type BrowserTarget,
} from '../manifest';

const __dirname = dirname(fileURLToPath(import.meta.url));
const CLIPPER_ROOT = resolve(__dirname, '../..');
const DIST_DIR = resolve(CLIPPER_ROOT, 'dist');

describe('MV3 manifest generator & security validator', () => {
  it('builds strictly minimal MV3 manifests for Chrome, Firefox, and Safari', () => {
    for (const target of BROWSER_TARGETS) {
      const manifest = buildManifest(target);
      expect(validateManifest(manifest, target)).toEqual([]);
      expect(manifest.manifest_version).toBe(3);
      expect(manifest.permissions).toEqual([...ALLOWED_PERMISSIONS]);
      expect(manifest.optional_host_permissions).toEqual([...OPTIONAL_HOST_PERMISSIONS]);
      expect(manifest.commands._execute_action.suggested_key.default).toBe(EXECUTE_ACTION_SHORTCUT);
    }
  });

  it('rejects manifests that sneak in <all_urls>, tabs, history, or host_permissions', () => {
    const badAllUrls = {
      ...buildManifest('chrome'),
      permissions: ['activeTab', 'storage', '<all_urls>'],
    };
    expect(validateManifest(badAllUrls, 'chrome').length).toBeGreaterThan(0);

    const badTabs = {
      ...buildManifest('chrome'),
      permissions: ['activeTab', 'storage', 'tabs'],
    };
    expect(validateManifest(badTabs, 'chrome').length).toBeGreaterThan(0);

    const badHistory = {
      ...buildManifest('firefox'),
      permissions: ['activeTab', 'storage', 'history'],
    };
    expect(validateManifest(badHistory, 'firefox').length).toBeGreaterThan(0);

    const badHostPerms = {
      ...buildManifest('safari'),
      host_permissions: ['https://*/*'],
    };
    expect(validateManifest(badHostPerms, 'safari').length).toBeGreaterThan(0);
  });
});

describe('Built MV3 dist artifacts (chrome, firefox, safari)', () => {
  beforeAll(async () => {
    const allBuilt = BROWSER_TARGETS.every((target) =>
      existsSync(resolve(DIST_DIR, target, 'manifest.json')),
    );
    if (!allBuilt) {
      const { buildAllTargets } = await import('../../scripts/build.mjs');
      await buildAllTargets();
    }
  });

  it.each<BrowserTarget>(['chrome', 'firefox', 'safari'])(
    'emits valid minimal-permission MV3 bundle in dist/%s/',
    (target) => {
      const targetDir = resolve(DIST_DIR, target);
      const manifestPath = resolve(targetDir, 'manifest.json');

      expect(existsSync(manifestPath)).toBe(true);
      const parsed = JSON.parse(readFileSync(manifestPath, 'utf8')) as Record<string, unknown>;

      expect(validateManifest(parsed, target)).toEqual([]);
      expect(parsed.manifest_version).toBe(3);
      expect(parsed.permissions).toEqual(['activeTab', 'storage']);
      expect(JSON.stringify(parsed)).not.toContain('<all_urls>');

      if (target === 'firefox') {
        const bss = parsed.browser_specific_settings as { gecko?: { id?: string } };
        expect(bss?.gecko?.id).toBe('clipper@opending.app');
      }

      // Referenced pages and icons must exist in the built bundle
      expect(existsSync(resolve(targetDir, 'popup.html'))).toBe(true);
      expect(existsSync(resolve(targetDir, 'options.html'))).toBe(true);
      expect(existsSync(resolve(targetDir, 'icons/icon-16.png'))).toBe(true);
      expect(existsSync(resolve(targetDir, 'icons/icon-32.png'))).toBe(true);
      expect(existsSync(resolve(targetDir, 'icons/icon-48.png'))).toBe(true);
      expect(existsSync(resolve(targetDir, 'icons/icon-128.png'))).toBe(true);
    },
  );
});
