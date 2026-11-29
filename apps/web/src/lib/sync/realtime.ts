import { computeBackoffMs, type BackoffOptions } from './backoff';
import { normalizeBaseUrl } from './transport';
import type {
  EditingPresenceRecord,
  LiveDeltaEvent,
  PresenceEntityKind,
  RealtimeTransportState,
  RemoteSyncConfig,
} from './types';

export interface WebSocketLike {
  readonly readyState: number;
  onopen: ((event: Event) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  onerror: ((event: Event) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
  send?(data: string): void;
  close(code?: number, reason?: string): void;
}

export type WebSocketConstructorLike = new (url: string) => WebSocketLike;

export interface EventSourceLike {
  readonly readyState: number;
  onopen: ((event: Event) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  onerror: ((event: Event) => void) | null;
  addEventListener?(type: string, listener: (event: MessageEvent) => void): void;
  removeEventListener?(type: string, listener: (event: MessageEvent) => void): void;
  close(): void;
}

export type EventSourceConstructorLike = new (
  url: string,
  init?: EventSourceInit,
) => EventSourceLike;

export interface RealtimeClientOptions {
  WebSocket?: WebSocketConstructorLike | null;
  EventSource?: EventSourceConstructorLike | null;
  backoff?: BackoffOptions;
  onEvent: (event: LiveDeltaEvent) => void;
  onTransportChange?: (state: RealtimeTransportState) => void;
  onOpen?: (transport: 'websocket' | 'sse') => void;
}

function resolveHttpOrigin(baseUrl: string): string {
  const normalized = normalizeBaseUrl(baseUrl);
  if (normalized.length > 0) {
    return normalized;
  }
  if (typeof window !== 'undefined' && window.location?.origin) {
    return window.location.origin.replace(/\/+$/, '');
  }
  return 'http://127.0.0.1';
}

export function buildRealtimeUrls(config: RemoteSyncConfig): { wsUrl: string; sseUrl: string } {
  const httpBase = resolveHttpOrigin(config.baseUrl);
  const token = config.accessToken?.trim();
  const query = token ? `?token=${encodeURIComponent(token)}` : '';

  const wsBase = httpBase.replace(/^https:\/\//i, 'wss://').replace(/^http:\/\//i, 'ws://');
  return {
    wsUrl: `${wsBase}/api/v1/realtime/ws${query}`,
    sseUrl: `${httpBase}/api/v1/realtime/sse${query}`,
  };
}

function isPresenceEntityKind(value: unknown): value is PresenceEntityKind {
  return value === 'task' || value === 'project';
}

function parseEditingPresenceRecord(raw: unknown): EditingPresenceRecord | null {
  if (!raw || typeof raw !== 'object') return null;
  const rec = raw as Record<string, unknown>;
  if (
    !isPresenceEntityKind(rec.entity_kind) ||
    typeof rec.entity_id !== 'string' ||
    typeof rec.user_id !== 'string' ||
    typeof rec.display_name !== 'string' ||
    typeof rec.client_id !== 'string' ||
    typeof rec.expires_at_ms !== 'number' ||
    !Number.isFinite(rec.expires_at_ms)
  ) {
    return null;
  }

  const parsed: EditingPresenceRecord = {
    entity_kind: rec.entity_kind,
    entity_id: rec.entity_id,
    user_id: rec.user_id,
    display_name: rec.display_name,
    client_id: rec.client_id,
    expires_at_ms: rec.expires_at_ms,
  };
  if (typeof rec.field === 'string' && rec.field.length > 0) {
    parsed.field = rec.field;
  }
  return parsed;
}

export function parseLiveDeltaEvent(raw: unknown): LiveDeltaEvent | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;

  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return null;
  }

  if (!parsed || typeof parsed !== 'object') return null;
  const record = parsed as Record<string, unknown>;
  const type = record.type;

  if (type === 'ops_available') {
    if (typeof record.latest_seq !== 'number' || !Array.isArray(record.ops)) return null;
    return {
      type: 'ops_available',
      latest_seq: record.latest_seq,
      ops: record.ops as LiveDeltaEvent extends { type: 'ops_available'; ops: infer O } ? O : never,
    };
  }

  if (type === 'scope_revoked') {
    if (
      (record.resource_type !== 'area' && record.resource_type !== 'project') ||
      typeof record.resource_id !== 'string'
    ) {
      return null;
    }
    return {
      type: 'scope_revoked',
      resource_type: record.resource_type,
      resource_id: record.resource_id,
    };
  }

  if (type === 'heartbeat') {
    if (typeof record.server_time_ms !== 'number') return null;
    return {
      type: 'heartbeat',
      server_time_ms: record.server_time_ms,
    };
  }

  if (type === 'resync_required') {
    return {
      type: 'resync_required',
      reason: typeof record.reason === 'string' ? record.reason : 'resync_required',
    };
  }

  if (type === 'presence_update') {
    if (
      !isPresenceEntityKind(record.entity_kind) ||
      typeof record.entity_id !== 'string' ||
      !Array.isArray(record.editors) ||
      typeof record.revision !== 'number' ||
      !Number.isFinite(record.revision) ||
      typeof record.server_time_ms !== 'number'
    ) {
      return null;
    }
    const editors: EditingPresenceRecord[] = [];
    for (const item of record.editors) {
      const valid = parseEditingPresenceRecord(item);
      if (valid) editors.push(valid);
    }
    return {
      type: 'presence_update',
      entity_kind: record.entity_kind,
      entity_id: record.entity_id,
      editors,
      revision: record.revision,
      server_time_ms: record.server_time_ms,
    };
  }

  if (type === 'presence_snapshot') {
    if (
      !Array.isArray(record.entries) ||
      typeof record.revision !== 'number' ||
      !Number.isFinite(record.revision) ||
      typeof record.server_time_ms !== 'number'
    ) {
      return null;
    }
    const entries: EditingPresenceRecord[] = [];
    for (const item of record.entries) {
      const valid = parseEditingPresenceRecord(item);
      if (valid) entries.push(valid);
    }
    return {
      type: 'presence_snapshot',
      entries,
      revision: record.revision,
      server_time_ms: record.server_time_ms,
    };
  }

  return null;
}

const NAMED_SSE_EVENTS = [
  'ops_available',
  'scope_revoked',
  'heartbeat',
  'resync_required',
  'presence_update',
  'presence_snapshot',
] as const;

/**
 * Manages live delta streaming over `/api/v1/realtime/ws` with jittered exponential
 * backoff (`1s -> 30s`) and automatic fallback to `/api/v1/realtime/sse` if WebSocket
 * upgrade fails or closes before opening.
 */
export class RealtimeClient {
  private readonly wsCtor: WebSocketConstructorLike | null;
  private readonly sseCtor: EventSourceConstructorLike | null;
  private readonly backoffOptions: BackoffOptions;
  private readonly onEvent: (event: LiveDeltaEvent) => void;
  private readonly onTransportChange?: (state: RealtimeTransportState) => void;
  private readonly onOpen?: (transport: 'websocket' | 'sse') => void;

  private config: RemoteSyncConfig | null = null;
  private state: RealtimeTransportState = 'disconnected';
  private ws: WebSocketLike | null = null;
  private sse: EventSourceLike | null = null;
  private sseNamedListeners: Array<{ type: string; fn: (event: MessageEvent) => void }> = [];
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private attempt = 0;
  private stopped = true;
  private generation = 0;

  constructor(options: RealtimeClientOptions) {
    this.wsCtor =
      options.WebSocket !== undefined
        ? options.WebSocket
        : typeof WebSocket !== 'undefined'
          ? (WebSocket as unknown as WebSocketConstructorLike)
          : null;
    this.sseCtor =
      options.EventSource !== undefined
        ? options.EventSource
        : typeof EventSource !== 'undefined'
          ? (EventSource as unknown as EventSourceConstructorLike)
          : null;
    this.backoffOptions = options.backoff ?? {};
    this.onEvent = options.onEvent;
    this.onTransportChange = options.onTransportChange;
    this.onOpen = options.onOpen;
  }

  getState(): RealtimeTransportState {
    return this.state;
  }

  /**
   * Sends a JSON-encoded frame over the active open WebSocket connection.
   * Returns `true` if sent over an open WebSocket, or `false` if unavailable (e.g., SSE or disconnected).
   */
  sendJson(payload: unknown): boolean {
    if (
      !this.ws ||
      this.state !== 'websocket' ||
      this.ws.readyState !== 1 ||
      typeof this.ws.send !== 'function'
    ) {
      return false;
    }
    try {
      this.ws.send(JSON.stringify(payload));
      return true;
    } catch {
      return false;
    }
  }

  connect(config: RemoteSyncConfig): void {
    this.disconnect();
    this.config = config;
    this.stopped = false;
    this.attempt = 0;
    this.openPrimary();
  }

  reconnectNow(): void {
    if (this.stopped || !this.config) return;
    if (this.state === 'websocket' || this.state === 'sse') return;
    this.clearReconnectTimer();
    this.attempt = 0;
    this.openPrimary();
  }

  disconnect(): void {
    this.stopped = true;
    this.generation += 1;
    this.clearReconnectTimer();
    this.closeActiveConnections();
    this.setState('disconnected');
  }

  private setState(next: RealtimeTransportState): void {
    if (this.state === next) return;
    this.state = next;
    this.onTransportChange?.(next);
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private closeActiveConnections(): void {
    if (this.ws) {
      const socket = this.ws;
      this.ws = null;
      socket.onopen = null;
      socket.onmessage = null;
      socket.onerror = null;
      socket.onclose = null;
      try {
        socket.close();
      } catch {
        // Ignore close error on already-closed socket
      }
    }

    if (this.sse) {
      const source = this.sse;
      this.sse = null;
      source.onopen = null;
      source.onmessage = null;
      source.onerror = null;
      for (const { type, fn } of this.sseNamedListeners) {
        source.removeEventListener?.(type, fn);
      }
      this.sseNamedListeners = [];
      try {
        source.close();
      } catch {
        // Ignore close error
      }
    }
  }

  private openPrimary(): void {
    if (this.stopped || !this.config) return;
    this.clearReconnectTimer();
    this.closeActiveConnections();

    if (this.wsCtor) {
      this.openWebSocket();
    } else if (this.sseCtor) {
      this.openSse();
    } else {
      this.setState('disconnected');
    }
  }

  private openWebSocket(): void {
    if (this.stopped || !this.config || !this.wsCtor) return;
    const gen = ++this.generation;
    const { wsUrl } = buildRealtimeUrls(this.config);
    this.setState('connecting');

    let socket: WebSocketLike;
    try {
      socket = new this.wsCtor(wsUrl);
    } catch {
      this.handleWsFailureBeforeOpen(gen);
      return;
    }

    this.ws = socket;
    let opened = false;
    let handledTerminal = false;

    const handleTerminal = () => {
      if (handledTerminal || gen !== this.generation || this.stopped) return;
      handledTerminal = true;
      this.closeActiveConnections();
      if (!opened) {
        this.handleWsFailureBeforeOpen(gen);
      } else {
        this.setState('disconnected');
        this.scheduleReconnect();
      }
    };

    socket.onopen = () => {
      if (gen !== this.generation || this.stopped) return;
      opened = true;
      this.attempt = 0;
      this.setState('websocket');
      this.onOpen?.('websocket');
    };

    socket.onmessage = (event: MessageEvent) => {
      if (gen !== this.generation || this.stopped) return;
      const frame = parseLiveDeltaEvent(event.data);
      if (frame) {
        this.onEvent(frame);
      }
    };

    socket.onerror = () => {
      if (!opened) {
        handleTerminal();
      }
    };

    socket.onclose = () => {
      handleTerminal();
    };
  }

  private handleWsFailureBeforeOpen(gen: number): void {
    if (gen !== this.generation || this.stopped) return;
    if (this.sseCtor) {
      this.openSse();
    } else {
      this.setState('disconnected');
      this.scheduleReconnect();
    }
  }

  private openSse(): void {
    if (this.stopped || !this.config || !this.sseCtor) return;
    const gen = ++this.generation;
    const { sseUrl } = buildRealtimeUrls(this.config);
    this.setState('connecting');

    let source: EventSourceLike;
    try {
      const withCredentials = (this.config.credentials ?? 'include') === 'include';
      source = new this.sseCtor(sseUrl, { withCredentials });
    } catch {
      this.setState('disconnected');
      this.scheduleReconnect();
      return;
    }

    this.sse = source;
    let closed = false;

    const handlePayload = (event: MessageEvent) => {
      if (gen !== this.generation || this.stopped) return;
      const frame = parseLiveDeltaEvent(event.data);
      if (frame) {
        this.onEvent(frame);
      }
    };

    source.onopen = () => {
      if (gen !== this.generation || this.stopped) return;
      this.attempt = 0;
      this.setState('sse');
      this.onOpen?.('sse');
    };

    source.onmessage = handlePayload;

    if (typeof source.addEventListener === 'function') {
      for (const eventName of NAMED_SSE_EVENTS) {
        const listener = (event: MessageEvent) => handlePayload(event);
        source.addEventListener(eventName, listener);
        this.sseNamedListeners.push({ type: eventName, fn: listener });
      }
    }

    source.onerror = () => {
      if (closed || gen !== this.generation || this.stopped) return;
      closed = true;
      this.closeActiveConnections();
      this.setState('disconnected');
      this.scheduleReconnect();
    };
  }

  private scheduleReconnect(): void {
    if (this.stopped || !this.config) return;
    this.clearReconnectTimer();
    const delayMs = computeBackoffMs(this.attempt, this.backoffOptions);
    this.attempt += 1;
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (!this.stopped && this.config) {
        this.openPrimary();
      }
    }, delayMs);
  }
}
