//! The PostgreSQL schema: the online index of publication, upload sessions
//! and their receipts. Every byte string that names a vault object is
//! opaque here; the database holds no names, plaintext digests or keys.

use sqlx::postgres::{PgPool, PgPoolOptions};

/// The schema, applied in one transaction at start. Each statement is safe
/// to repeat.
const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS vaults (
    vault_id BYTEA PRIMARY KEY,
    account TEXT NOT NULL,
    create_operation BYTEA NOT NULL UNIQUE,
    bootstrap BYTEA NOT NULL,
    bootstrap_digest BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS revisions (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    number BIGINT NOT NULL,
    digest BYTEA NOT NULL,
    bytes BYTEA NOT NULL,
    operation_id BYTEA NOT NULL,
    reservation_id BYTEA NOT NULL,
    record_key TEXT NOT NULL,
    signer_device BYTEA NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('accepted', 'exported', 'visible')),
    accepted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    exported_at TIMESTAMPTZ,
    visible_at TIMESTAMPTZ,
    PRIMARY KEY (vault_id, number),
    UNIQUE (vault_id, operation_id),
    UNIQUE (vault_id, digest)
);

CREATE TABLE IF NOT EXISTS export_jobs (
    vault_id BYTEA NOT NULL,
    number BIGINT NOT NULL,
    lease_epoch BIGINT NOT NULL DEFAULT 0,
    lease_until TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    PRIMARY KEY (vault_id, number),
    FOREIGN KEY (vault_id, number) REFERENCES revisions(vault_id, number)
);

CREATE TABLE IF NOT EXISTS reservations (
    reservation_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    operation_id BYTEA NOT NULL,
    device_id BYTEA NOT NULL,
    predecessor_number BIGINT NOT NULL,
    predecessor_digest BYTEA NOT NULL,
    expected_versions JSONB NOT NULL,
    versions JSONB NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('active', 'consumed', 'released')),
    expires_at TIMESTAMPTZ NOT NULL,
    UNIQUE (vault_id, operation_id)
);
-- The partial index allows several finished reservations but one active
-- reservation per vault.
CREATE UNIQUE INDEX IF NOT EXISTS one_active_reservation
    ON reservations (vault_id) WHERE state = 'active';

CREATE TABLE IF NOT EXISTS upload_sessions (
    session_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    operation_id BYTEA NOT NULL,
    device_id BYTEA NOT NULL,
    bounds BIGINT[] NOT NULL,
    target_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('open', 'fenced', 'expired')),
    last_activity TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (vault_id, operation_id)
);

CREATE TABLE IF NOT EXISTS segment_attempts (
    session_id BYTEA NOT NULL REFERENCES upload_sessions(session_id),
    segment_index BIGINT NOT NULL,
    attempt_id BYTEA NOT NULL,
    object_id BYTEA NOT NULL,
    length BIGINT NOT NULL,
    digest BYTEA NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('writing', 'won', 'retired')),
    PRIMARY KEY (session_id, segment_index, attempt_id),
    UNIQUE (object_id)
);

CREATE TABLE IF NOT EXISTS receipts (
    session_id BYTEA NOT NULL REFERENCES upload_sessions(session_id),
    segment_index BIGINT NOT NULL,
    attempt_id BYTEA NOT NULL,
    object_id BYTEA NOT NULL,
    length BIGINT NOT NULL,
    digest BYTEA NOT NULL,
    target_id TEXT NOT NULL,
    verified_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (session_id, segment_index)
);

-- Manifests that the relay stored, with the receipts they match.
CREATE TABLE IF NOT EXISTS manifests (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    digest BYTEA NOT NULL,
    version_id BYTEA NOT NULL,
    session_id BYTEA NOT NULL REFERENCES upload_sessions(session_id),
    record_key TEXT NOT NULL,
    stored_bytes BIGINT NOT NULL,
    segments JSONB NOT NULL,
    visible BOOLEAN NOT NULL DEFAULT false,
    PRIMARY KEY (vault_id, digest)
);
CREATE INDEX IF NOT EXISTS manifests_by_version ON manifests (vault_id, version_id);
-- A copy of the signed bytes, so that a client that opens a vault costs no
-- request per file at the storage target. Read from there when absent.
ALTER TABLE manifests ADD COLUMN IF NOT EXISTS bytes BYTEA;

-- Nonces of device signatures, so that a request cannot be replayed.
CREATE TABLE IF NOT EXISTS device_nonces (
    device_id BYTEA NOT NULL,
    nonce BYTEA NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (device_id, nonce)
);

CREATE TABLE IF NOT EXISTS pairings (
    request_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    device_id BYTEA NOT NULL,
    signing_key BYTEA NOT NULL,
    unwrap_recipient TEXT NOT NULL,
    platform TEXT NOT NULL,
    capabilities BIGINT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'rejected')),
    expires_at TIMESTAMPTZ NOT NULL,
    decided_at TIMESTAMPTZ,
    grant_id BYTEA,
    access_epoch BIGINT,
    envelope BYTEA
);
CREATE INDEX IF NOT EXISTS pairings_by_vault ON pairings (vault_id, state);

-- The keys of later access epochs for each grant, sealed by an owner device
-- for the device of the grant. They are stored before the revision that needs
-- them, so an epoch can have several; the device proves which one is right.
CREATE TABLE IF NOT EXISTS device_envelopes (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    grant_id BYTEA NOT NULL,
    access_epoch BIGINT NOT NULL,
    digest BYTEA NOT NULL,
    envelope BYTEA NOT NULL,
    stored_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (vault_id, grant_id, digest)
);

-- The copy of each vault to each target other than the primary: revisions
-- 1..covered have their objects, manifests and records there. A
-- confirmation is what a client found through its own read path.
CREATE TABLE IF NOT EXISTS replica_progress (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    target_id TEXT NOT NULL,
    covered BIGINT NOT NULL DEFAULT 0,
    lease_epoch BIGINT NOT NULL DEFAULT 0,
    lease_until TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    confirmed_number BIGINT,
    confirmed_digest BYTEA,
    confirmed_at TIMESTAMPTZ,
    confirmed_device BYTEA,
    confirmed_sampled BIGINT,
    PRIMARY KEY (vault_id, target_id)
);

-- Every verified copy that the replicator wrote or found, by locator.
CREATE TABLE IF NOT EXISTS replicas (
    target_id TEXT NOT NULL,
    key TEXT NOT NULL,
    vault_id BYTEA NOT NULL,
    length BIGINT NOT NULL,
    digest BYTEA NOT NULL,
    verified_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (target_id, key)
);

-- The last complete check of each target.
CREATE TABLE IF NOT EXISTS target_checks (
    target_id TEXT PRIMARY KEY,
    finished_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    checked BIGINT NOT NULL,
    copied BIGINT NOT NULL,
    repaired BIGINT NOT NULL,
    lost BIGINT NOT NULL
);

ALTER TABLE target_checks ADD COLUMN IF NOT EXISTS told_at TIMESTAMPTZ;

-- The restore tests of the database backup. The backup container writes
-- them, and makes the table itself where it is older than this service.
CREATE TABLE IF NOT EXISTS backup_tests (
    mark TEXT PRIMARY KEY,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ,
    problem TEXT
);

-- Whether each target answers, as the service last saw it.
CREATE TABLE IF NOT EXISTS target_health (
    target_id TEXT PRIMARY KEY,
    answered_at TIMESTAMPTZ,
    failing_since TIMESTAMPTZ,
    error TEXT
);

-- Whether the database is backed up: 'good' with the time of a late good
-- round, or 'off'. The backup container writes it, and makes the table too
-- when it is the first; keep both the same.
CREATE TABLE IF NOT EXISTS backup_state (
    one BOOLEAN PRIMARY KEY DEFAULT true CHECK (one),
    state TEXT NOT NULL,
    at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- What is wrong now, and when the owner was last told.
CREATE TABLE IF NOT EXISTS alerts (
    key TEXT PRIMARY KEY,
    text TEXT NOT NULL,
    since TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at TIMESTAMPTZ
);

-- Signed records of owner devices other than revisions and manifests:
-- snapshots and head checkpoints, in every recovery root.
CREATE TABLE IF NOT EXISTS extra_records (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    digest BYTEA NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('snapshot', 'checkpoint', 'envelope')),
    number BIGINT NOT NULL,
    record_key TEXT NOT NULL,
    bytes BYTEA NOT NULL,
    signer_device BYTEA NOT NULL,
    stored_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (vault_id, digest)
);

-- Key envelopes too, since recovery keys can be replaced: their number is
-- the head at which they arrived.
ALTER TABLE extra_records DROP CONSTRAINT IF EXISTS extra_records_kind_check;
ALTER TABLE extra_records ADD CONSTRAINT extra_records_kind_check
    CHECK (kind IN ('snapshot', 'checkpoint', 'envelope'));

-- Deletion plans of owner devices, with their dry run or last result.
CREATE TABLE IF NOT EXISTS deletion_plans (
    plan_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    number BIGINT NOT NULL,
    signer_device BYTEA NOT NULL,
    reason TEXT NOT NULL,
    plan BYTEA NOT NULL,
    signature BYTEA NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'executing', 'done', 'stale', 'canceled')),
    execute_after TIMESTAMPTZ NOT NULL,
    not_before TIMESTAMPTZ,
    report JSONB NOT NULL,
    deleted BIGINT NOT NULL DEFAULT 0,
    lease_epoch BIGINT NOT NULL DEFAULT 0,
    lease_until TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
);

-- The audit trail of every deletion.
CREATE TABLE IF NOT EXISTS deletion_log (
    plan_id BYTEA NOT NULL,
    vault_id BYTEA NOT NULL,
    target_id TEXT NOT NULL,
    key TEXT NOT NULL,
    result TEXT NOT NULL,
    at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS deletion_log_by_key ON deletion_log (key);

-- Staging objects that the cleanup removed.
CREATE TABLE IF NOT EXISTS staging_removed (
    object_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL,
    key TEXT NOT NULL,
    at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Opaque processing jobs: the service sees keys, state and leases only.
CREATE TABLE IF NOT EXISTS jobs (
    job_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    job_key BYTEA NOT NULL,
    creator_device BYTEA NOT NULL,
    details BYTEA NOT NULL,
    signature BYTEA NOT NULL,
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'leased', 'done', 'failed')),
    lease_epoch BIGINT NOT NULL DEFAULT 0,
    lease_holder BYTEA,
    lease_until TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_reason BYTEA,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ,
    UNIQUE (vault_id, job_key)
);

-- Published media sidecars, in the derivative area of the primary.
CREATE TABLE IF NOT EXISTS sidecars (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    digest BYTEA NOT NULL,
    job_id BYTEA,
    source_version BYTEA NOT NULL,
    record_key TEXT NOT NULL,
    signer_device BYTEA NOT NULL,
    signer_key BYTEA NOT NULL,
    published_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (vault_id, digest)
);
CREATE INDEX IF NOT EXISTS sidecars_by_version ON sidecars (vault_id, source_version);
-- The public output role: the pieces of a proxy are fetched one by one.
ALTER TABLE sidecars ADD COLUMN IF NOT EXISTS role TEXT NOT NULL DEFAULT '';

-- Sign-ins of the browser client that wait for the identity provider.
CREATE TABLE IF NOT EXISTS sign_ins (
    state_digest BYTEA PRIMARY KEY,
    verifier TEXT NOT NULL,
    nonce TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);

-- Web sessions, by the digest of the secret in the cookie: a copy of the
-- database opens none.
CREATE TABLE IF NOT EXISTS web_sessions (
    digest BYTEA PRIMARY KEY,
    account TEXT NOT NULL,
    subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Facts about this database, such as the timeline of the last start.
CREATE TABLE IF NOT EXISTS service_state (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS devices_seen (
    vault_id BYTEA NOT NULL,
    device_id BYTEA NOT NULL,
    last_seen TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (vault_id, device_id)
);
"#;

/// The version of this schema. Every change of it raises the number;
/// migrations only run forward.
pub const SCHEMA_VERSION: i32 = 1;

/// The oldest schema version whose service can work with this schema. New
/// tables and columns that an older service may leave alone keep it; a change
/// that would make an older service fail or write wrongly sets it to the new
/// version. `cargo xtask deploy` asks for both before an update.
pub const OLDEST_SERVICE: i32 = 1;

pub async fn connect(url: &str) -> Result<PgPool, String> {
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect(url)
        .await
        .map_err(|e| format!("cannot connect to PostgreSQL: {e}"))?;
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("cannot start the schema transaction: {e}"))?;
    // One service at a time applies the schema.
    sqlx::query("SELECT pg_advisory_xact_lock(4242001)")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("schema lock: {e}"))?;
    // Databases of before the second number have none: each of their versions
    // needs a service that knows it.
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL); \
         ALTER TABLE schema_version ADD COLUMN IF NOT EXISTS oldest_service INTEGER",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("schema version: {e}"))?;
    let (found, oldest): (Option<i32>, Option<i32>) = sqlx::query_as(
        "SELECT max(version), max(coalesce(oldest_service, version)) FROM schema_version",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| format!("schema version: {e}"))?;
    if let (Some(v), Some(oldest)) = (found, oldest.filter(|o| *o > SCHEMA_VERSION)) {
        return Err(format!(
            "the database has schema version {v}, which needs a service of version {oldest}, and this one knows only version {SCHEMA_VERSION}; run a newer service"
        ));
    }
    // A newer schema is left as it is.
    if found.unwrap_or(0) <= SCHEMA_VERSION {
        sqlx::raw_sql(SCHEMA)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("cannot apply the schema: {e}"))?;
    }
    if found.unwrap_or(0) < SCHEMA_VERSION {
        sqlx::query("INSERT INTO schema_version (version, oldest_service) VALUES ($1, $2)")
            .bind(SCHEMA_VERSION)
            .bind(OLDEST_SERVICE)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("schema version: {e}"))?;
    }
    tx.commit()
        .await
        .map_err(|e| format!("cannot commit the schema: {e}"))?;
    Ok(pool)
}
