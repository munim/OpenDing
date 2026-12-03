<script lang="ts">
  import { onDestroy } from 'svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from '../auth/authStore.svelte';
  import type { PatScope } from '../auth/types';

  export type McpScopePresetId = 'read_capture' | 'full_planning';

  interface McpPresetSpec {
    id: McpScopePresetId;
    label: string;
    hint: string;
    tokenName: string;
    scopes: readonly PatScope[];
    tools: readonly string[];
  }

  const MCP_PRESETS: readonly McpPresetSpec[] = [
    {
      id: 'read_capture',
      label: 'Read + Capture Only',
      hint: 'Safe inbox capture, views, search, and resources without editing existing tasks.',
      tokenName: 'MCP Agent (Read + Capture)',
      scopes: ['mcp', 'read', 'capture_inbox'],
      tools: [
        'list_view',
        'get_task',
        'list_projects_and_areas',
        'search_tasks',
        'capture_to_inbox',
      ],
    },
    {
      id: 'full_planning',
      label: 'Full Task Planning',
      hint: 'Read, capture, schedule Today, move, complete, checklists, projects, and soft Trash.',
      tokenName: 'MCP Agent (Full Planning)',
      scopes: ['mcp', 'read', 'capture_inbox', 'write_tasks'],
      tools: [
        'list_view',
        'get_task',
        'list_projects_and_areas',
        'search_tasks',
        'capture_to_inbox',
        'update_task',
        'schedule_task',
        'move_task',
        'complete_task',
        'trash_task',
        'manage_checklist',
        'create_project',
      ],
    },
  ];

  const PLACEHOLDER_TOKEN = 'od_pat_REPLACE_WITH_YOUR_MCP_TOKEN';

  interface Props {
    store?: AuthStore;
  }

  let { store = defaultAuthStore }: Props = $props();

  let selectedPresetId = $state<McpScopePresetId>('read_capture');
  let mintBusy = $state(false);
  let mintError = $state<string | null>(null);

  // Strictly ephemeral 1-time plaintext token — never persisted, cleared on dismiss/destroy.
  let revealedPlaintext = $state<string | null>(null);
  let revealedName = $state<string>('');
  let revealedScopes = $state<string[]>([]);

  const activePreset = $derived(
    MCP_PRESETS.find((preset) => preset.id === selectedPresetId) ?? MCP_PRESETS[0]!,
  );

  const mcpEndpointUrl = $derived.by(() => {
    const base = store.serverUrl.trim().replace(/\/+$/, '');
    return `${base || 'http://localhost:8080'}/mcp`;
  });

  const activeBearerToken = $derived(revealedPlaintext ?? PLACEHOLDER_TOKEN);

  const openCodeSnippet = $derived(
    JSON.stringify(
      {
        $schema: 'https://opencode.ai/config.json',
        mcp: {
          opending: {
            type: 'remote',
            url: mcpEndpointUrl,
            headers: {
              Authorization: `Bearer ${activeBearerToken}`,
            },
            enabled: true,
          },
        },
      },
      null,
      2,
    ),
  );

  const claudeDesktopSnippet = $derived(
    JSON.stringify(
      {
        mcpServers: {
          opending: {
            command: 'npx',
            args: [
              '-y',
              'mcp-remote',
              mcpEndpointUrl,
              '--header',
              `Authorization: Bearer ${activeBearerToken}`,
            ],
          },
        },
      },
      null,
      2,
    ),
  );

  onDestroy(() => {
    revealedPlaintext = null;
    revealedName = '';
    revealedScopes = [];
  });

  async function handleMintMcpPat(): Promise<void> {
    if (!store.isAuthenticated || mintBusy) return;
    mintError = null;
    mintBusy = true;
    try {
      const preset = activePreset;
      const created = await store.createToken({
        name: preset.tokenName,
        scopes: [...preset.scopes],
        expires_at: Date.now() + 90 * 24 * 60 * 60 * 1000,
      });
      revealedPlaintext = created.token;
      revealedName = created.summary.name;
      revealedScopes = [...created.summary.scopes];
      toast.show(`Minted MCP token "${created.summary.name}"`);
    } catch (err) {
      mintError = err instanceof Error ? err.message : 'Could not mint MCP token.';
    } finally {
      mintBusy = false;
    }
  }

  function dismissPlaintext(): void {
    revealedPlaintext = null;
    revealedName = '';
    revealedScopes = [];
  }

  async function copyText(text: string, label: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
      toast.show(`Copied ${label}`);
    } catch {
      toast.show(`Copy failed — select ${label} manually`);
    }
  }
</script>

<section
  class="mcp-card"
  data-testid="mcp-settings-section"
  aria-label="MCP Agent Server"
>
  <div class="mcp-head">
    <h2 class="mcp-title">MCP Agent Server</h2>
    <code class="mcp-endpoint" data-testid="mcp-endpoint-url">{mcpEndpointUrl}</code>
  </div>

  <p class="mcp-desc">
    Connect AI coding and planning agents (OpenCode, Claude Desktop) directly to your OpenDing
    workspace over Streamable HTTP MCP. Tools are dynamically filtered to your token's exact scopes.
  </p>

  <div class="mcp-guard-note" data-testid="mcp-hard-delete-guardrail">
    <strong>Absolute hard-delete &amp; admin guardrail:</strong> Every <code>mcp</code> token
    enforces <code>ActorType::Agent</code> attribution and Trash-only safety
    (<code>forbid_hard_delete: true</code>). <code>PurgeTrashed</code>, <code>EmptyTrash</code>,
    auth/PAT management, and sharing/ACL mutations are never exposed to AI agents — every agent
    edit remains undoable and Trash-recoverable.
  </div>

  <div class="mcp-preset-group" role="radiogroup" aria-label="MCP scope preset">
    {#each MCP_PRESETS as preset (preset.id)}
      <button
        type="button"
        role="radio"
        aria-checked={selectedPresetId === preset.id}
        class="preset-btn"
        class:active={selectedPresetId === preset.id}
        data-testid={`mcp-preset-${preset.id}`}
        onclick={() => {
          selectedPresetId = preset.id;
        }}
      >
        <span class="preset-label">{preset.label}</span>
        <span class="preset-hint">{preset.hint}</span>
        <span class="preset-scopes">
          {#each preset.scopes as scope (scope)}
            <code class="scope-pill">{scope}</code>
          {/each}
        </span>
      </button>
    {/each}
  </div>

  <div class="mcp-tools-summary" data-testid="mcp-exposed-tools">
    <span class="tools-label">Tools exposed by preset ({activePreset.tools.length}):</span>
    <span class="tools-list">{activePreset.tools.join(', ')}</span>
  </div>

  <div class="mcp-mint-row">
    <button
      type="button"
      class="mcp-primary-btn"
      data-testid="mcp-mint-pat-btn"
      disabled={!store.isAuthenticated || mintBusy}
      onclick={() => void handleMintMcpPat()}
    >
      {#if mintBusy}
        Minting Scoped MCP PAT…
      {:else}
        Mint {activePreset.label} PAT
      {/if}
    </button>
    {#if !store.isAuthenticated}
      <span class="mcp-auth-hint" data-testid="mcp-auth-hint">
        Sign in to your OpenDing server to mint a scoped PAT with 1 click.
      </span>
    {/if}
  </div>

  {#if mintError}
    <div class="mcp-error" role="alert" data-testid="mcp-mint-error">{mintError}</div>
  {/if}

  {#if revealedPlaintext}
    <div class="mcp-reveal" data-testid="mcp-plaintext-box" role="region" aria-label="Minted MCP token">
      <div class="mcp-reveal-warn" data-testid="mcp-once-warning">
        <strong>Copy "{revealedName}" now.</strong> This plaintext PAT ({revealedScopes.join(', ')})
        is shown once and injected into the snippets below until you dismiss this banner.
      </div>
      <div class="mcp-reveal-row">
        <code class="mcp-secret" data-testid="mcp-plaintext-value">{revealedPlaintext}</code>
        <button
          type="button"
          class="mcp-primary-btn"
          data-testid="mcp-copy-token-btn"
          onclick={() => void copyText(revealedPlaintext ?? '', 'MCP PAT')}
        >
          Copy Token
        </button>
        <button
          type="button"
          class="mcp-secondary-btn"
          data-testid="mcp-dismiss-token-btn"
          onclick={dismissPlaintext}
        >
          Done
        </button>
      </div>
    </div>
  {/if}

  <div class="snippets-grid">
    <div class="snippet-box" data-testid="mcp-snippet-opencode">
      <div class="snippet-head">
        <div>
          <h3 class="snippet-title">OpenCode</h3>
          <span class="snippet-sub">opencode.json</span>
        </div>
        <button
          type="button"
          class="mcp-secondary-btn"
          data-testid="mcp-copy-opencode-btn"
          onclick={() => void copyText(openCodeSnippet, 'OpenCode MCP config')}
        >
          Copy JSON
        </button>
      </div>
      <pre class="snippet-code"><code data-testid="mcp-opencode-json">{openCodeSnippet}</code></pre>
    </div>

    <div class="snippet-box" data-testid="mcp-snippet-claude-desktop">
      <div class="snippet-head">
        <div>
          <h3 class="snippet-title">Claude Desktop</h3>
          <span class="snippet-sub">claude_desktop_config.json</span>
        </div>
        <button
          type="button"
          class="mcp-secondary-btn"
          data-testid="mcp-copy-claude-btn"
          onclick={() => void copyText(claudeDesktopSnippet, 'Claude Desktop MCP config')}
        >
          Copy JSON
        </button>
      </div>
      <pre class="snippet-code"><code data-testid="mcp-claude-json">{claudeDesktopSnippet}</code></pre>
    </div>
  </div>
</section>

<style>
  .mcp-card {
    grid-column: 1 / -1;
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 16px;
    border-radius: 12px;
    background: var(--card);
    border: 1px solid var(--card-border);
    min-width: 0;
  }

  .mcp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .mcp-title {
    margin: 0;
    font-size: 14.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .mcp-endpoint {
    font-size: 11.8px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    overflow-wrap: anywhere;
  }

  .mcp-desc {
    margin: 0;
    font-size: 12.8px;
    color: var(--muted);
    line-height: 1.45;
  }

  .mcp-guard-note {
    padding: 10px 12px;
    border-radius: 9px;
    background: var(--mint-soft);
    border: 1px solid var(--line);
    color: var(--ink);
    font-size: 12.3px;
    line-height: 1.45;
  }

  .mcp-preset-group {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }

  .preset-btn {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 5px;
    padding: 10px 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
    text-align: left;
  }

  .preset-btn:hover {
    background: var(--row-hover);
    border-color: var(--card-border);
  }

  .preset-btn.active {
    background: var(--select);
    border-color: var(--select-border);
  }

  .preset-label {
    font-size: 13px;
    font-weight: 630;
    color: var(--ink);
  }

  .preset-hint {
    font-size: 11.8px;
    color: var(--muted);
    line-height: 1.35;
  }

  .preset-scopes {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 2px;
  }

  .scope-pill {
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line);
    color: var(--ink-soft);
  }

  .mcp-tools-summary {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    font-size: 12px;
    color: var(--muted);
    line-height: 1.4;
  }

  .tools-label {
    font-weight: 620;
    color: var(--ink-soft);
  }

  .tools-list {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11.5px;
    overflow-wrap: anywhere;
  }

  .mcp-mint-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }

  .mcp-auth-hint {
    font-size: 12.2px;
    color: var(--muted);
  }

  .mcp-error {
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12.4px;
  }

  .mcp-reveal {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px;
    border-radius: 10px;
    background: var(--accent-soft);
    border: 1px solid var(--select-border);
  }

  .mcp-reveal-warn {
    font-size: 12.3px;
    color: var(--ink);
    line-height: 1.4;
  }

  .mcp-reveal-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .mcp-secret {
    flex: 1;
    min-width: 0;
    padding: 7px 10px;
    border-radius: 8px;
    background: var(--card);
    border: 1px solid var(--line);
    color: var(--ink);
    font-size: 12.2px;
    overflow-wrap: anywhere;
  }

  .snippets-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
  }

  .snippet-box {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 11px 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--paper);
    min-width: 0;
  }

  .snippet-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .snippet-title {
    margin: 0;
    font-size: 13px;
    font-weight: 640;
    color: var(--ink);
  }

  .snippet-sub {
    font-size: 11.4px;
    color: var(--muted);
  }

  .snippet-code {
    margin: 0;
    padding: 10px;
    border-radius: 8px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--ink);
    font-size: 11.5px;
    line-height: 1.45;
    overflow-x: auto;
    white-space: pre;
  }

  .mcp-primary-btn,
  .mcp-secondary-btn {
    padding: 7px 12px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 560;
    flex: none;
  }

  .mcp-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .mcp-primary-btn:disabled {
    opacity: 0.55;
  }

  .mcp-secondary-btn {
    background: var(--card);
    color: var(--ink-soft);
    border: 1px solid var(--line);
  }

  @media (max-width: 720px) {
    .mcp-preset-group,
    .snippets-grid {
      grid-template-columns: 1fr;
    }
  }
</style>
