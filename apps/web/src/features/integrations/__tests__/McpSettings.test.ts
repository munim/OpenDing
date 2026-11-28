import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AuthStore } from '../../auth/authStore.svelte';
import type { PersonalTokenSummary, UserProfileResponse } from '../../auth/types';
import McpSettings from '../McpSettings.svelte';
import mcpSettingsSource from '../McpSettings.svelte?raw';

function makeUser(): UserProfileResponse {
  return {
    id: 'user-1',
    email: 'ada@example.com',
    username: 'ada',
    display_name: 'Ada Lovelace',
    role: 'member',
    scopes: ['read', 'capture_inbox', 'write_tasks', 'sync'],
    actor_type: 'human',
    forbid_hard_delete: false,
    totp_enabled: false,
    passkey_count: 0,
  };
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

describe('McpSettings', () => {
  afterEach(() => {
    cleanup();
  });

  it('generates valid OpenCode and Claude Desktop JSON snippets with the user /mcp URL', () => {
    const store = new AuthStore();
    store.reset('https://tasks.example.com/');

    render(McpSettings, { props: { store } });

    expect(screen.getByTestId('mcp-endpoint-url')).toHaveTextContent(
      'https://tasks.example.com/mcp',
    );
    expect(screen.getByTestId('mcp-hard-delete-guardrail')).toHaveTextContent(
      'forbid_hard_delete: true',
    );
    expect(screen.getByTestId('mcp-hard-delete-guardrail')).toHaveTextContent('PurgeTrashed');

    const openCodeParsed = JSON.parse(screen.getByTestId('mcp-opencode-json').textContent ?? '');
    expect(openCodeParsed.mcp.opending.type).toBe('remote');
    expect(openCodeParsed.mcp.opending.url).toBe('https://tasks.example.com/mcp');
    expect(openCodeParsed.mcp.opending.headers.Authorization).toMatch(/^Bearer od_pat_/);

    const claudeParsed = JSON.parse(screen.getByTestId('mcp-claude-json').textContent ?? '');
    expect(claudeParsed.mcpServers.opending.command).toBe('npx');
    expect(claudeParsed.mcpServers.opending.args).toContain('https://tasks.example.com/mcp');
    expect(claudeParsed.mcpServers.opending.args.join(' ')).toContain('Authorization: Bearer ');

    // Unauthenticated disables 1-click minting and shows hint
    expect(screen.getByTestId('mcp-mint-pat-btn')).toBeDisabled();
    expect(screen.getByTestId('mcp-auth-hint')).toBeInTheDocument();
  });

  it('toggles scope presets and mints a scoped MCP PAT shown once via /api/v1/tokens', async () => {
    const createdRequests: Array<{ name: string; scopes: string[] }> = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.endsWith('/api/v1/tokens') && method === 'POST') {
        const parsed = JSON.parse(String(init?.body ?? '{}')) as {
          name: string;
          scopes: string[];
        };
        createdRequests.push(parsed);
        const summary: PersonalTokenSummary = {
          id: 'tok-mcp-1',
          name: parsed.name,
          token_prefix: 'od_pat_mcp42',
          scopes: parsed.scopes,
          expires_at: null,
          last_used_at: null,
          created_at: 1_700_000_000_000,
        };
        return jsonResponse(
          {
            token: 'od_pat_mcp42_ONCE_SECRET_VALUE',
            summary,
          },
          201,
        );
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    store.mode = 'authenticated';
    store.user = makeUser();

    render(McpSettings, { props: { store } });

    // Default preset is Read + Capture Only (no write_tasks tools)
    expect(screen.getByTestId('mcp-preset-read_capture')).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByTestId('mcp-exposed-tools')).toHaveTextContent('capture_to_inbox');
    expect(screen.getByTestId('mcp-exposed-tools')).not.toHaveTextContent('complete_task');

    // Toggle to Full Task Planning preset
    await fireEvent.click(screen.getByTestId('mcp-preset-full_planning'));
    expect(screen.getByTestId('mcp-preset-full_planning')).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByTestId('mcp-exposed-tools')).toHaveTextContent('schedule_task');
    expect(screen.getByTestId('mcp-exposed-tools')).toHaveTextContent('trash_task');

    // Mint 1-click PAT
    await fireEvent.click(screen.getByTestId('mcp-mint-pat-btn'));

    const secretBox = await screen.findByTestId('mcp-plaintext-value');
    expect(secretBox).toHaveTextContent('od_pat_mcp42_ONCE_SECRET_VALUE');
    expect(createdRequests).toHaveLength(1);
    expect(createdRequests[0]!.scopes).toEqual(['mcp', 'read', 'capture_inbox', 'write_tasks']);

    // While revealed, both JSON snippets embed the newly minted bearer token
    const openCodeWithToken = JSON.parse(
      screen.getByTestId('mcp-opencode-json').textContent ?? '',
    );
    expect(openCodeWithToken.mcp.opending.headers.Authorization).toBe(
      'Bearer od_pat_mcp42_ONCE_SECRET_VALUE',
    );
    const claudeWithToken = JSON.parse(screen.getByTestId('mcp-claude-json').textContent ?? '');
    expect(claudeWithToken.mcpServers.opending.args).toContain(
      'Authorization: Bearer od_pat_mcp42_ONCE_SECRET_VALUE',
    );

    // Plaintext is never persisted in localStorage or store.tokens
    expect(JSON.stringify(store.tokens)).not.toContain('ONCE_SECRET_VALUE');
    expect(JSON.stringify(window.localStorage)).not.toContain('ONCE_SECRET_VALUE');

    // Dismissing wipes the plaintext from UI and reverts snippets to placeholder
    await fireEvent.click(screen.getByTestId('mcp-dismiss-token-btn'));
    await waitFor(() => {
      expect(screen.queryByTestId('mcp-plaintext-box')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('mcp-opencode-json')).not.toHaveTextContent('ONCE_SECRET_VALUE');
    expect(screen.getByTestId('mcp-claude-json')).not.toHaveTextContent('ONCE_SECRET_VALUE');
  });

  it('contains zero {@html} directives in McpSettings.svelte', () => {
    expect(mcpSettingsSource).not.toContain('{@html');
  });
});
