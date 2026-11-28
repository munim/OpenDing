import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AuthStore } from '../../auth/authStore.svelte';
import type { UserProfileResponse } from '../../auth/types';
import WebhooksSettings, {
  type WebhookDeliverySummary,
  type WebhookSummary,
} from '../WebhooksSettings.svelte';
import webhooksSettingsSource from '../WebhooksSettings.svelte?raw';

function makeUser(): UserProfileResponse {
  return {
    id: 'user-wh-1',
    email: 'ada@example.com',
    username: 'ada',
    display_name: 'Ada Lovelace',
    role: 'member',
    scopes: ['read', 'write_tasks', 'sync', 'webhooks'],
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

function makeAuthenticatedStore(): AuthStore {
  const store = new AuthStore();
  store.reset('https://tasks.example.com');
  store.mode = 'authenticated';
  store.user = makeUser();
  return store;
}

describe('WebhooksSettings', () => {
  afterEach(() => {
    cleanup();
  });

  it('contains zero {@html} usage to prevent XSS', () => {
    expect(webhooksSettingsSource).not.toContain('{@html');
  });

  it('renders all 8 canonical event checkboxes and creates a webhook showing 1-time secret', async () => {
    const createdBodies: Array<{ url: string; events: string[]; enabled: boolean }> = [];
    const createdHook: WebhookSummary = {
      id: 'wh-1',
      url: 'https://n8n.example.com/webhook/opending',
      secret_masked: 'whsec_••••••••',
      events: ['task.created', 'task.completed', 'share.member_added'],
      enabled: true,
      status: 'active',
      consecutive_failures: 0,
      paused_reason: null,
      created_at: 1_760_000_000_000,
      updated_at: 1_760_000_000_000,
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.endsWith('/api/v1/webhooks') && method === 'GET') {
        return jsonResponse({ webhooks: [] });
      }
      if (url.endsWith('/api/v1/webhooks') && method === 'POST') {
        createdBodies.push(JSON.parse(String(init?.body ?? '{}')));
        return jsonResponse(
          {
            webhook: createdHook,
            secret: 'whsec_ONCE_PLAINTEXT_SECRET_12345',
          },
          201,
        );
      }
      return jsonResponse({}, 404);
    });

    render(WebhooksSettings, {
      props: { store: makeAuthenticatedStore(), fetchImpl: fetchMock as typeof fetch },
    });

    const allEvents = [
      'task.created',
      'task.updated',
      'task.completed',
      'task.reopened',
      'task.trashed',
      'project.created',
      'project.completed',
      'share.member_added',
    ];
    for (const ev of allEvents) {
      expect(screen.getByTestId(`webhook-create-event-${ev}`)).toBeInTheDocument();
    }

    await fireEvent.input(screen.getByTestId('webhook-url-input'), {
      target: { value: 'https://n8n.example.com/webhook/opending' },
    });
    await fireEvent.click(screen.getByTestId('webhook-create-event-share.member_added'));
    await fireEvent.click(screen.getByTestId('webhook-create-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('webhook-secret-reveal')).toBeInTheDocument();
    });
    expect(screen.getByTestId('webhook-secret-value')).toHaveTextContent(
      'whsec_ONCE_PLAINTEXT_SECRET_12345',
    );
    expect(screen.getByTestId('webhook-masked-wh-1')).toHaveTextContent('whsec_••••••••');
    expect(createdBodies[0]?.events).toContain('share.member_added');

    // Dismissing 1-time secret box removes plaintext secret from DOM
    await fireEvent.click(screen.getByTestId('webhook-dismiss-secret-btn'));
    expect(screen.queryByTestId('webhook-secret-reveal')).not.toBeInTheDocument();
  });

  it('displays circuit-breaker paused banner with Resume, delivery inspector, test ping, and redeliver', async () => {
    const pausedHook: WebhookSummary = {
      id: 'wh-paused',
      url: 'https://ha.local:8123/api/webhook/opending',
      secret_masked: 'whsec_••••••••',
      events: ['task.created'],
      enabled: false,
      status: 'paused',
      consecutive_failures: 25,
      paused_reason: 'Auto-paused after 25 consecutive delivery failures',
      created_at: 1_760_000_000_000,
      updated_at: 1_760_000_000_000,
    };
    const resumedHook: WebhookSummary = {
      ...pausedHook,
      enabled: true,
      status: 'active',
      consecutive_failures: 0,
      paused_reason: null,
    };
    const failedDelivery: WebhookDeliverySummary = {
      id: 'deliv-fail-1',
      webhook_id: 'wh-paused',
      event_type: 'task.created',
      status: 'failed',
      attempt_count: 5,
      response_status: 500,
      response_body: 'internal error',
      latency_ms: 42,
      next_attempt_at: null,
      delivered_at: null,
      created_at: 1_760_000_010_000,
    };
    const queuedRedelivery: WebhookDeliverySummary = {
      id: 'deliv-retry-2',
      webhook_id: 'wh-paused',
      event_type: 'task.created',
      status: 'pending',
      attempt_count: 0,
      response_status: null,
      response_body: null,
      latency_ms: null,
      next_attempt_at: 1_760_000_020_000,
      delivered_at: null,
      created_at: 1_760_000_020_000,
    };

    const calls: string[] = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      calls.push(`${method} ${url}`);
      if (url.endsWith('/api/v1/webhooks') && method === 'GET') {
        return jsonResponse({ webhooks: [pausedHook] });
      }
      if (url.endsWith('/api/v1/webhooks/wh-paused') && method === 'PATCH') {
        return jsonResponse({ webhook: resumedHook });
      }
      if (url.endsWith('/api/v1/webhooks/wh-paused/test') && method === 'POST') {
        return jsonResponse({
          ok: true,
          delivery: {
            id: 'deliv-test-1',
            webhook_id: 'wh-paused',
            event_type: 'webhook.test',
            status: 'delivered',
            attempt_count: 1,
            response_status: 200,
            response_body: 'ok',
            latency_ms: 17,
            next_attempt_at: null,
            delivered_at: 1_760_000_015_000,
            created_at: 1_760_000_015_000,
          },
        });
      }
      if (url.endsWith('/api/v1/webhooks/wh-paused/deliveries') && method === 'GET') {
        return jsonResponse({ deliveries: [failedDelivery] });
      }
      if (url.endsWith('/api/v1/webhooks/wh-paused/redeliver/deliv-fail-1') && method === 'POST') {
        return jsonResponse({ delivery: queuedRedelivery }, 202);
      }
      return jsonResponse({}, 404);
    });

    render(WebhooksSettings, {
      props: { store: makeAuthenticatedStore(), fetchImpl: fetchMock as typeof fetch },
    });

    await waitFor(() => {
      expect(screen.getByTestId('webhook-paused-banner-wh-paused')).toBeInTheDocument();
    });
    expect(screen.getByTestId('webhook-paused-banner-wh-paused')).toHaveTextContent(
      'Auto-paused after 25 consecutive delivery failures',
    );

    // Resume clears paused banner and enables redelivery
    await fireEvent.click(screen.getByTestId('webhook-resume-btn-wh-paused'));
    await waitFor(() => {
      expect(screen.queryByTestId('webhook-paused-banner-wh-paused')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('webhook-status-wh-paused')).toHaveTextContent('active');

    // Send Test Ping shows status & latency
    await fireEvent.click(screen.getByTestId('webhook-test-btn-wh-paused'));
    await waitFor(() => {
      expect(screen.getByTestId('webhook-test-result-wh-paused')).toHaveTextContent(
        'Test ping delivered (HTTP 200, 17 ms)',
      );
    });

    // Open Deliveries inspector & click Redeliver
    await fireEvent.click(screen.getByTestId('webhook-deliveries-btn-wh-paused'));
    await waitFor(() => {
      expect(screen.getByTestId('webhook-delivery-row-deliv-fail-1')).toBeInTheDocument();
    });
    expect(screen.getByTestId('webhook-delivery-code-deliv-fail-1')).toHaveTextContent('HTTP 500');
    expect(screen.getByTestId('webhook-delivery-latency-deliv-fail-1')).toHaveTextContent('42 ms');

    await fireEvent.click(screen.getByTestId('webhook-redeliver-btn-deliv-fail-1'));
    await waitFor(() => {
      expect(screen.getByTestId('webhook-delivery-row-deliv-retry-2')).toBeInTheDocument();
    });
    expect(calls).toContain(
      'POST https://tasks.example.com/api/v1/webhooks/wh-paused/redeliver/deliv-fail-1',
    );
  });

  it('provides valid copyable n8n JSON and Home Assistant YAML presets', async () => {
    const store = new AuthStore();
    store.reset('https://tasks.example.com');

    render(WebhooksSettings, { props: { store } });

    expect(screen.getByTestId('webhooks-auth-hint')).toBeInTheDocument();

    // n8n preset is valid JSON containing HMAC-SHA256 verification node
    const n8nRaw = screen.getByTestId('webhook-n8n-code').textContent ?? '';
    const n8nParsed = JSON.parse(n8nRaw) as { nodes: Array<{ name: string }> };
    expect(n8nParsed.nodes.some((n) => n.name.includes('X-OpenDing-Signature-256'))).toBe(true);

    // Switch to Home Assistant YAML preset
    await fireEvent.click(screen.getByTestId('webhook-preset-tab-ha'));
    const haRaw = screen.getByTestId('webhook-ha-code').textContent ?? '';
    expect(haRaw).toContain('platform: webhook');
    expect(haRaw).toContain('OPENDING_ALLOW_PRIVATE_WEBHOOKS=true');
    expect(haRaw).toContain('trigger.json.event');
  });
});
