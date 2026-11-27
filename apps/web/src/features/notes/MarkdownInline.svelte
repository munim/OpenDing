<script lang="ts">
  import type { InlineToken } from './markdown';

  interface Props {
    tokens: readonly InlineToken[];
  }

  let { tokens }: Props = $props();
</script>

{#each tokens as token, idx (`${token.type}:${idx}`)}
  {#if token.type === 'bold'}
    <strong>{token.text}</strong>
  {:else if token.type === 'italic'}
    <em>{token.text}</em>
  {:else if token.type === 'code'}
    <code class="md-inline-code">{token.text}</code>
  {:else if token.type === 'link'}
    <a
      class="md-link"
      href={token.href}
      target="_blank"
      rel="noopener noreferrer"
      onclick={(event) => event.stopPropagation()}
    >
      {token.label}
    </a>
  {:else}
    {token.text}
  {/if}
{/each}

<style>
  .md-inline-code {
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 0.88em;
    padding: 1px 5px;
    border-radius: 5px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink);
  }

  .md-link {
    color: var(--accent);
    text-decoration: underline;
    text-underline-offset: 2px;
    word-break: break-word;
  }

  .md-link:hover {
    opacity: 0.85;
  }
</style>
