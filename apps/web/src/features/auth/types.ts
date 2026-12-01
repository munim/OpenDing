/**
 * Typed DTOs for OpenDing Server authentication, MFA, WebAuthn passkeys,
 * OIDC SSO, and Personal Access Tokens (PATs).
 *
 * Matches `crates/opending-server/src/auth/routes.rs` byte-for-byte.
 */

export type SignupPolicy = 'open' | 'invite_only' | 'closed';

export type UserRole = 'admin' | 'member';

export type AuthActorType = 'human' | 'agent' | 'integration';

export type AuthMode = 'local-only' | 'authenticated' | 'auth-expired';

export const PAT_SCOPES = [
  'read',
  'capture_inbox',
  'write_tasks',
  'sync',
  'mcp',
  'webhooks',
  'admin',
] as const;

export type PatScope = (typeof PAT_SCOPES)[number];

export interface PatScopeMeta {
  id: PatScope;
  label: string;
  description: string;
}

export const PAT_SCOPE_META: readonly PatScopeMeta[] = [
  {
    id: 'read',
    label: 'read',
    description: 'Read tasks, projects, areas, tags, and search.',
  },
  {
    id: 'capture_inbox',
    label: 'capture_inbox',
    description: 'Quick-capture new items into Inbox only.',
  },
  {
    id: 'write_tasks',
    label: 'write_tasks',
    description: 'Create, edit, complete, and trash tasks, projects, and areas.',
  },
  {
    id: 'sync',
    label: 'sync',
    description: 'Push and pull encrypted op-log sync deltas.',
  },
  {
    id: 'mcp',
    label: 'mcp',
    description: 'AI / MCP agent access (enforces Trash-only hard-delete guard).',
  },
  {
    id: 'webhooks',
    label: 'webhooks',
    description: 'Manage or trigger webhook and calendar integrations.',
  },
  {
    id: 'admin',
    label: 'admin',
    description: 'Instance administration and user management.',
  },
];

export interface LocalProviderInfo {
  enabled: boolean;
}

export interface OidcProviderInfo {
  enabled: boolean;
  provider?: string;
  display_name?: string;
}

export interface PasskeyProviderInfo {
  enabled: boolean;
}

export interface AuthProvidersResponse {
  local: LocalProviderInfo;
  signup_policy: SignupPolicy;
  bootstrap_required: boolean;
  oidc: OidcProviderInfo;
  passkeys?: PasskeyProviderInfo;
}

export interface RegisterRequest {
  email: string;
  password: string;
  username?: string;
  display_name?: string;
  invite_token?: string;
}

export interface LoginRequest {
  email: string;
  password: string;
  totp_code?: string;
  recovery_code?: string;
}

export interface UserProfileResponse {
  id: string;
  email: string;
  username: string;
  display_name: string;
  role: UserRole;
  scopes: string[];
  actor_type: AuthActorType;
  forbid_hard_delete: boolean;
  totp_enabled: boolean;
  passkey_count: number;
}

export interface AuthSessionResponse {
  user: UserProfileResponse;
  expires_at_ms: number;
}

export interface TotpSetupResponse {
  secret: string;
  otpauth_uri: string;
  recovery_codes: string[];
}

export interface TotpVerifyRequest {
  code: string;
}

export interface TotpVerifyResponse {
  verified: boolean;
  enabled: boolean;
  remaining_recovery_codes: number;
  expires_at_ms?: number;
}

export interface PasskeyRpInfo {
  id: string;
  name: string;
}

export interface PasskeyUserInfo {
  id: string;
  name: string;
  display_name: string;
}

export interface PasskeyCredParam {
  type: string;
  alg: number;
}

export interface PasskeyRegisterStartResponse {
  challenge_id: string;
  challenge: string;
  rp: PasskeyRpInfo;
  user: PasskeyUserInfo;
  pub_key_cred_params: PasskeyCredParam[];
  exclude_credentials: string[];
}

export interface PasskeyRegisterFinishRequest {
  challenge_id: string;
  label?: string;
  client_data_json: string;
  attestation_object: string;
}

export interface PasskeyRegisterFinishResponse {
  credential_id: string;
  label: string;
  sign_count: number;
  created_at: number;
  expires_at_ms?: number;
}

export interface PasskeyLoginStartRequest {
  email?: string;
}

export interface PasskeyLoginStartResponse {
  challenge_id: string;
  challenge: string;
  rp_id: string;
  allow_credentials: string[];
}

export interface PasskeyLoginFinishRequest {
  challenge_id: string;
  credential_id: string;
  client_data_json: string;
  authenticator_data: string;
  signature: string;
}

export interface OidcLoginJsonResponse {
  authorization_url: string;
  state: string;
}

export interface PersonalTokenSummary {
  id: string;
  name: string;
  token_prefix: string;
  scopes: string[];
  expires_at: number | null;
  last_used_at: number | null;
  created_at: number;
}

export interface ListTokensResponse {
  items: PersonalTokenSummary[];
}

export interface CreateTokenRequest {
  name: string;
  scopes: string[];
  expires_at?: number | null;
}

export interface CreatedTokenResponse {
  token: string;
  summary: PersonalTokenSummary;
}

export interface ApiErrorBody {
  code: string;
  message: string;
  details?: unknown;
}

export class AuthApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly details?: unknown;

  constructor(status: number, code: string, message: string, details?: unknown) {
    super(message);
    this.name = 'AuthApiError';
    this.status = status;
    this.code = code;
    this.details = details;
  }
}
