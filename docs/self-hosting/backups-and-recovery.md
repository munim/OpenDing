# Backups & Disaster Recovery

OpenDing includes a built-in hot backup engine for SQLite deployments using atomic `VACUUM INTO` snapshots, gzip compression, optional AES-256-GCM encryption, `PRAGMA integrity_check` verification, local + S3-compatible upload sinks, and age-based retention with a hard safety floor.

---

## How SQLite Hot Backups Work

Every scheduled or manual backup run executes the following pipeline without blocking live writers:

1. **Consistent snapshot**: Runs SQLite `VACUUM INTO` to materialize a point-in-time, defragmented copy of the WAL database.
2. **Integrity check**: Opens the snapshot and verifies `PRAGMA integrity_check` returns `ok`.
3. **Compression & hashing**: Compresses the snapshot with gzip (`.sqlite.gz`) and records its SHA-256 digest.
4. **Optional encryption**: When `OPENDING_BACKUP_ENCRYPTION_KEY` is configured, encrypts the compressed payload with AES-256-GCM (`ODBK\x01` authenticated envelope).
5. **Upload to sinks**: Writes atomically to `OPENDING_BACKUP_LOCAL_DIR` and/or uploads via AWS SigV4 to your S3-compatible bucket.
6. **Retention pruning**: Deletes snapshots older than `OPENDING_BACKUP_RETENTION_DAYS` while **always preserving at least `min_keep = 3` verified backups**, regardless of age.

> **PostgreSQL deployments**: `opending-server backup` is specific to SQLite `VACUUM INTO`. On PostgreSQL stacks (`deploy/compose.postgres.yml`), schedule standard `pg_dump --format=custom` against the `postgres` container and back up `/data` (which holds auxiliary SQLite stores and keys).

---

## Configuration Reference

Automated background backups start automatically whenever at least one sink (`OPENDING_BACKUP_LOCAL_DIR` or `OPENDING_BACKUP_S3_BUCKET`) is configured.

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `OPENDING_BACKUP_CRON` | No | `0 3 * * *` | 5-field UTC cron schedule (default: daily at 03:00 UTC) |
| `OPENDING_BACKUP_LOCAL_DIR` | Sink A | — | Local directory path inside the container (e.g., `/data/backups`) |
| `OPENDING_BACKUP_S3_BUCKET` | Sink B | — | Target S3-compatible bucket name |
| `OPENDING_BACKUP_S3_ENDPOINT` | Custom S3 | AWS S3 | Custom endpoint URL (R2, B2, MinIO, Wasabi) |
| `OPENDING_BACKUP_S3_REGION` | No | `us-east-1` | SigV4 signing region (use `auto` for Cloudflare R2) |
| `OPENDING_BACKUP_S3_ACCESS_KEY` | With S3 | — | S3 access key ID |
| `OPENDING_BACKUP_S3_SECRET_KEY` | With S3 | — | S3 secret access key |
| `OPENDING_BACKUP_S3_PREFIX` | No | `""` | Optional object key prefix (e.g., `opending/prod`) |
| `OPENDING_BACKUP_RETENTION_DAYS` | No | `30` | Retention window in days (hard floor: `min_keep = 3` snapshots) |
| `OPENDING_BACKUP_ENCRYPTION_KEY` | Recommended | — | High-entropy secret/passphrase for AES-256-GCM backup encryption |

---

## Sink Configuration Examples

### Local Directory (Encrypted)

```dotenv
OPENDING_BACKUP_CRON="0 3 * * *"
OPENDING_BACKUP_LOCAL_DIR=/data/backups
OPENDING_BACKUP_RETENTION_DAYS=30
OPENDING_BACKUP_ENCRYPTION_KEY=<output-of-openssl-rand-hex-32>
```

### Cloudflare R2

```dotenv
OPENDING_BACKUP_CRON="0 3 * * *"
OPENDING_BACKUP_S3_BUCKET=my-opending-backups
OPENDING_BACKUP_S3_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com
OPENDING_BACKUP_S3_REGION=auto
OPENDING_BACKUP_S3_ACCESS_KEY=<r2-access-key-id>
OPENDING_BACKUP_S3_SECRET_KEY=<r2-secret-access-key>
OPENDING_BACKUP_S3_PREFIX=opending/sqlite
OPENDING_BACKUP_RETENTION_DAYS=30
OPENDING_BACKUP_ENCRYPTION_KEY=<output-of-openssl-rand-hex-32>
```

### Backblaze B2 (S3-Compatible API)

```dotenv
OPENDING_BACKUP_S3_BUCKET=my-opending-backups
OPENDING_BACKUP_S3_ENDPOINT=https://s3.us-west-004.backblazeb2.com
OPENDING_BACKUP_S3_REGION=us-west-004
OPENDING_BACKUP_S3_ACCESS_KEY=<b2-key-id>
OPENDING_BACKUP_S3_SECRET_KEY=<b2-application-key>
OPENDING_BACKUP_S3_PREFIX=opending
OPENDING_BACKUP_ENCRYPTION_KEY=<output-of-openssl-rand-hex-32>
```

### Self-Hosted MinIO

```dotenv
OPENDING_BACKUP_S3_BUCKET=opending-backups
OPENDING_BACKUP_S3_ENDPOINT=http://minio:9000
OPENDING_BACKUP_S3_REGION=us-east-1
OPENDING_BACKUP_S3_ACCESS_KEY=<minio-access-key>
OPENDING_BACKUP_S3_SECRET_KEY=<minio-secret-key>
OPENDING_BACKUP_S3_PREFIX=prod
OPENDING_BACKUP_ENCRYPTION_KEY=<output-of-openssl-rand-hex-32>
```

> **Encryption key custody**: Store `OPENDING_BACKUP_ENCRYPTION_KEY` in a password manager or offline vault **separate** from your backup bucket. Encrypted `ODBK\x01` artifacts cannot be decrypted without this key.

---

## Tested Restore Drill

Run this drill periodically (and before any major upgrade) to confirm your backups and decryption key work end to end.

### Step 1: Trigger an Immediate Hot Backup

```bash
docker exec opending opending-server backup now
```

Expected output:

```text
OK backup=opending-backup-20261128T030000Z-e0b6a1ef.sqlite.gz.enc size=... uncompressed=... encrypted=true sha256=... sinks=local:/data/backups pruned=0
```

### Step 2: Verify Integrity Without Touching Production

`backup verify` decrypts (using `OPENDING_BACKUP_ENCRYPTION_KEY` from the environment), decompresses into a temporary file, and runs SQLite `PRAGMA integrity_check`:

```bash
docker exec opending opending-server backup verify /data/backups/opending-backup-20261128T030000Z-e0b6a1ef.sqlite.gz.enc
```

Expected output:

```text
OK file=/data/backups/opending-backup-20261128T030000Z-e0b6a1ef.sqlite.gz.enc size=... uncompressed=... encrypted=true sha256=...
```

### Step 3: Dry-Run Restore to a Staging Path

Test restoring to a separate file inside `/data` while the live server keeps running:

```bash
docker exec opending opending-server backup restore \
  /data/backups/opending-backup-20261128T030000Z-e0b6a1ef.sqlite.gz.enc \
  --target /data/restored-drill.db
```

Clean up the staging file once verified:

```bash
docker exec opending rm -f /data/restored-drill.db
```

### Step 4: Full Production Recovery

To recover from database loss or corruption:

1. **Stop the running server** so no active writer holds the SQLite WAL files:
   ```bash
   docker compose -f deploy/compose.sqlite.yml stop opending
   ```
2. **Download the latest verified backup** from S3/R2/B2 (if restoring from off-site storage) into `/data/backups/`.
3. **Run an atomic restore** into `/data/opending.db` using a one-off container with the same volume and `OPENDING_BACKUP_ENCRYPTION_KEY`:
   ```bash
   docker compose -f deploy/compose.sqlite.yml --env-file deploy/.env run --rm \
     opending backup restore /data/backups/<backup-file> --target /data/opending.db
   ```
4. **Remove stale WAL/SHM sidecar files** if any remain from the failed database (`/data/opending.db-wal`, `/data/opending.db-shm`) before starting the server.
5. **Restart OpenDing and verify readiness**:
   ```bash
   docker compose -f deploy/compose.sqlite.yml --env-file deploy/.env up -d
   curl -fsS http://127.0.0.1:8080/readyz
   docker exec opending opending-server admin db status
   ```

Also keep a copy of `OPENDING_SECRET_KEY` (or the `.opending_*_secret.key` files in `/data`) alongside your disaster recovery secrets so stored webhook, IMAP, and CalDAV credentials remain decryptable after recovery.
