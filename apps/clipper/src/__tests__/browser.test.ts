import { afterEach, describe, expect, it, vi } from 'vitest';
import { ensureOriginPermission, getActiveTabContext } from '../lib/browser';

describe('WebExtension browser helpers (MV3 permissions & activeTab)', () => {
  afterEach(() => {
    delete window.browser;
    delete window.chrome;
  });

  it('calls permissions.request directly with port-stripped match pattern without awaiting permissions.contains', async () => {
    const containsSpy = vi.fn(async (_perms: { origins?: string[] }) => false);
    const requestSpy = vi.fn(async (_perms: { origins?: string[] }) => true);

    window.browser = {
      permissions: {
        contains: containsSpy,
        request: requestSpy,
      },
    };

    const granted = await ensureOriginPermission('http://localhost:8080/opending');

    expect(granted).toBe(true);
    expect(containsSpy).not.toHaveBeenCalled();
    expect(requestSpy).toHaveBeenCalledTimes(1);
    expect(requestSpy).toHaveBeenCalledWith(
      { origins: ['http://localhost/*'] },
      expect.any(Function),
    );
  });

  it('reads active tab selection via MV3 scripting.executeScript and degrades cleanly when unavailable', async () => {
    const executeScriptSpy = vi.fn(async () => [{ result: '  Highlighted text\r\n  ' }]);
    window.chrome = {
      tabs: {
        query: vi.fn(async () => [{ id: 7, title: 'Docs', url: 'https://example.com/docs' }]),
      },
      scripting: {
        executeScript: executeScriptSpy as NonNullable<
          NonNullable<Window['chrome']>['scripting']
        >['executeScript'],
      },
    };

    const ctx = await getActiveTabContext();
    expect(ctx).toEqual({
      title: 'Docs',
      url: 'https://example.com/docs',
      selection: 'Highlighted text',
    });
    expect(executeScriptSpy).toHaveBeenCalledTimes(1);

    window.chrome = {
      tabs: {
        query: vi.fn(async () => [{ id: 8, title: 'Docs', url: 'https://example.com/docs' }]),
      },
    };
    const fallbackCtx = await getActiveTabContext();
    expect(fallbackCtx).toEqual({
      title: 'Docs',
      url: 'https://example.com/docs',
      selection: '',
    });
  });
});
