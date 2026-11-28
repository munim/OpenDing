# OIDC Single Sign-On (SSO)

OpenDing supports OpenID Connect (OIDC) Discovery (`/.well-known/openid-configuration`) with Authorization Code Flow and mandatory **PKCE (`S256`)**, per-login CSRF `state`, and `nonce` verification.

## How OpenDing OIDC Works

- **Callback URL (Redirect URI)**:
  ```text
  https://tasks.example.com/api/v1/auth/oidc/callback
  ```
  Replace `https://tasks.example.com` with your exact `OPENDING_PUBLIC_URL`.
- **Login initiation endpoint**: `GET /api/v1/auth/oidc/login` (redirects to the IdP; pass `?format=json` to receive `{ "authorization_url", "state" }` as JSON).
- **Provider discovery endpoint**: `GET /api/v1/auth/providers` reports whether OIDC is enabled along with the configured slug and display name.

## Environment Variables

Set these variables on the OpenDing server container (OIDC is enabled automatically whenever `OPENDING_OIDC_ISSUER_URL` is non-empty):

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `OPENDING_OIDC_ISSUER_URL` | Yes | — | Issuer base URL hosting `/.well-known/openid-configuration` |
| `OPENDING_OIDC_CLIENT_ID` | Yes | — | OAuth2/OIDC client ID registered in your IdP |
| `OPENDING_OIDC_CLIENT_SECRET` | Confidential clients | — | Client secret (omit for public PKCE-only clients such as Pocket ID) |
| `OPENDING_OIDC_PROVIDER` | No | `oidc` | Short lowercase provider slug (e.g., `authentik`, `authelia`, `pocket-id`, `keycloak`) |
| `OPENDING_OIDC_DISPLAY_NAME` | No | `SSO` | Button label shown on the OpenDing sign-in page |
| `OPENDING_OIDC_REDIRECT_URI` | No | `${OPENDING_PUBLIC_URL}/api/v1/auth/oidc/callback` | Explicit callback URL override |
| `OPENDING_OIDC_SCOPES` | No | `openid email profile` | Space-separated OIDC scopes requested from the IdP |

> **Signup policy interaction**: If `OPENDING_SIGNUP_POLICY` (or `OPENDING_ALLOW_SIGNUP`) is `closed`, only existing OpenDing accounts matching the IdP identity or verified email can sign in via OIDC. Use `open` for automatic just-in-time provisioning behind your IdP's access policy.

---

## Authentik

### 1. Create Provider & Application in Authentik

1. Open **Applications -> Providers -> Create -> OAuth2/OpenID Provider**:
   - **Name**: `OpenDing`
   - **Client type**: `Confidential`
   - **Redirect URIs / Origins (Strict)**: `https://tasks.example.com/api/v1/auth/oidc/callback`
   - **Signing Key**: Select your RS256/ES256 keypair.
   - **Scopes**: `openid`, `email`, `profile`
2. Create an **Application** named `OpenDing` with slug `opending` linked to that provider.
3. Copy the **Client ID**, **Client Secret**, and **OpenID Configuration Issuer** URL.

### 2. OpenDing Environment

```dotenv
OPENDING_PUBLIC_URL=https://tasks.example.com
OPENDING_OIDC_ISSUER_URL=https://auth.example.com/application/o/opending/
OPENDING_OIDC_CLIENT_ID=<authentik-client-id>
OPENDING_OIDC_CLIENT_SECRET=<authentik-client-secret>
OPENDING_OIDC_PROVIDER=authentik
OPENDING_OIDC_DISPLAY_NAME=Authentik
OPENDING_OIDC_REDIRECT_URI=https://tasks.example.com/api/v1/auth/oidc/callback
OPENDING_OIDC_SCOPES=openid email profile
```

---

## Authelia

### 1. Register Client in Authelia `configuration.yml`

Generate a client secret digest with `authelia crypto hash generate pbkdf2 --variant sha512` and add the client under `identity_providers.oidc.clients`:

```yaml
identity_providers:
  oidc:
    clients:
      - client_id: "opending"
        client_name: "OpenDing"
        client_secret: "$pbkdf2-sha512$310000$<salt>$<hash>"
        public: false
        authorization_policy: "two_factor"
        require_pkce: true
        pkce_challenge_method: "S256"
        redirect_uris:
          - "https://tasks.example.com/api/v1/auth/oidc/callback"
        scopes:
          - "openid"
          - "email"
          - "profile"
        response_types:
          - "code"
        grant_types:
          - "authorization_code"
        token_endpoint_auth_method: "client_secret_basic"
```

### 2. OpenDing Environment

```dotenv
OPENDING_PUBLIC_URL=https://tasks.example.com
OPENDING_OIDC_ISSUER_URL=https://auth.example.com
OPENDING_OIDC_CLIENT_ID=opending
OPENDING_OIDC_CLIENT_SECRET=<authelia-plaintext-client-secret>
OPENDING_OIDC_PROVIDER=authelia
OPENDING_OIDC_DISPLAY_NAME=Authelia
OPENDING_OIDC_REDIRECT_URI=https://tasks.example.com/api/v1/auth/oidc/callback
OPENDING_OIDC_SCOPES=openid email profile
```

---

## Pocket ID

Pocket ID supports passkey-first OIDC with PKCE (`S256`). You can configure it as either a confidential client or a public PKCE-only client.

### 1. Create OIDC Client in Pocket ID

1. Navigate to **OIDC Clients -> Add OIDC Client**.
2. Set **Name** to `OpenDing`.
3. Add **Callback URL**: `https://tasks.example.com/api/v1/auth/oidc/callback`.
4. Enable **PKCE** (recommended). If you enable **Public Client**, omit `OPENDING_OIDC_CLIENT_SECRET`; otherwise copy the generated Client Secret.

### 2. OpenDing Environment

```dotenv
OPENDING_PUBLIC_URL=https://tasks.example.com
OPENDING_OIDC_ISSUER_URL=https://id.example.com
OPENDING_OIDC_CLIENT_ID=<pocket-id-client-id>
# Include OPENDING_OIDC_CLIENT_SECRET only when NOT using a Public Client:
OPENDING_OIDC_CLIENT_SECRET=<pocket-id-client-secret>
OPENDING_OIDC_PROVIDER=pocket-id
OPENDING_OIDC_DISPLAY_NAME=Pocket ID
OPENDING_OIDC_REDIRECT_URI=https://tasks.example.com/api/v1/auth/oidc/callback
OPENDING_OIDC_SCOPES=openid email profile
```

---

## Keycloak

### 1. Create Client in Keycloak Realm

1. Select your target realm (e.g., `homelab`) -> **Clients -> Create client**:
   - **Client type**: `OpenID Connect`
   - **Client ID**: `opending`
2. Under **Capability config**:
   - **Client authentication**: `On` (confidential)
   - **Standard flow**: `Checked`
   - **Direct access grants**: `Unchecked`
3. Under **Login settings**:
   - **Valid redirect URIs**: `https://tasks.example.com/api/v1/auth/oidc/callback`
   - **Web origins**: `https://tasks.example.com`
4. Under **Advanced -> Advanced settings**:
   - **Proof Key for Code Exchange Code Challenge Method**: `S256`
5. Copy the secret from the **Credentials** tab.

### 2. OpenDing Environment

```dotenv
OPENDING_PUBLIC_URL=https://tasks.example.com
OPENDING_OIDC_ISSUER_URL=https://keycloak.example.com/realms/homelab
OPENDING_OIDC_CLIENT_ID=opending
OPENDING_OIDC_CLIENT_SECRET=<keycloak-client-secret>
OPENDING_OIDC_PROVIDER=keycloak
OPENDING_OIDC_DISPLAY_NAME=Keycloak
OPENDING_OIDC_REDIRECT_URI=https://tasks.example.com/api/v1/auth/oidc/callback
OPENDING_OIDC_SCOPES=openid email profile
```

---

## Verification & Troubleshooting

1. Check provider discovery on OpenDing:
   ```bash
   curl -fsS https://tasks.example.com/api/v1/auth/providers
   ```
   Confirm `"oidc": { "enabled": true, ... }`.
2. Ensure `OPENDING_PUBLIC_URL` uses `https://` in production so session cookies receive the `Secure` attribute and callback URLs match the exact scheme registered in your IdP.
3. Verify the OpenDing container can reach `OPENDING_OIDC_ISSUER_URL/.well-known/openid-configuration` over HTTPS with valid TLS certificates.
4. For reverse proxy headers (`X-Forwarded-Proto`, `X-Forwarded-For`), see [Reverse Proxy Setup](./reverse-proxy.md).
