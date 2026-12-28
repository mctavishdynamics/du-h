//! The PostgreSQL schema: the online index of publication, upload sessions
//! and their receipts. Every byte string that names a vault object is
//! opaque here; the database holds no names, plaintext digests or keys.

use sqlx::postgres::{PgPool, PgPoolOptions};

/// The first schema, applied in one transaction at start. Each statement is
/// safe to repeat. It does not change any more: a change is a step.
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
    kind TEXT NOT NULL CHECK (kind IN ('snapshot', 'checkpoint')),
    number BIGINT NOT NULL,
    record_key TEXT NOT NULL,
    bytes BYTEA NOT NULL,
    signer_device BYTEA NOT NULL,
    stored_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (vault_id, digest)
);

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

/// The changes since the first schema, in order. Each runs once, in the
/// transaction of the start, on a new database and on one of any earlier
/// service. A step that shipped never changes. All of them leave a database
/// that a service from before the step can still work with, so that an update
/// can go back; a step that cannot do that raises `SCHEMA_VERSION`.
const STEPS: &[&str] = &[
    // 1: what each request, and each question for the head, looks up.
    r#"
CREATE INDEX device_nonces_by_expiry ON device_nonces (expires_at);
"#,
    // 2: the end of an upload session after its commit, objects that are gone
    // but keep their receipt, and what each vault stores as one number. The
    // number follows the receipts by triggers, so that it is right whoever
    // writes them. `removed` is false while an object of a failed upload
    // still has to be deleted.
    r#"
ALTER TABLE upload_sessions DROP CONSTRAINT upload_sessions_state_check;
ALTER TABLE upload_sessions ADD CONSTRAINT upload_sessions_state_check
    CHECK (state IN ('open', 'fenced', 'expired', 'committed'));
CREATE INDEX upload_sessions_open ON upload_sessions (vault_id) WHERE state = 'open';
CREATE INDEX upload_sessions_ended ON upload_sessions (last_activity)
    WHERE state IN ('fenced', 'expired');
CREATE INDEX segment_attempts_lost ON segment_attempts (session_id) WHERE state <> 'won';
CREATE INDEX manifests_by_session ON manifests (session_id);
CREATE INDEX receipts_by_object ON receipts (object_id);
ALTER TABLE receipts ADD COLUMN deleted_at TIMESTAMPTZ;
ALTER TABLE staging_removed ADD COLUMN removed BOOLEAN NOT NULL DEFAULT true;
CREATE INDEX staging_to_remove ON staging_removed (at) WHERE NOT removed;
CREATE TABLE vault_usage (
    vault_id BYTEA PRIMARY KEY REFERENCES vaults(vault_id),
    stored_bytes BIGINT NOT NULL
);
CREATE FUNCTION count_receipts() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP <> 'INSERT' THEN
        INSERT INTO vault_usage (vault_id, stored_bytes)
            SELECT s.vault_id, -sum(r.length) FROM old_rows r
            JOIN upload_sessions s ON s.session_id = r.session_id
            WHERE r.deleted_at IS NULL GROUP BY s.vault_id
            ON CONFLICT (vault_id) DO UPDATE
                SET stored_bytes = vault_usage.stored_bytes + EXCLUDED.stored_bytes;
    END IF;
    IF TG_OP <> 'DELETE' THEN
        INSERT INTO vault_usage (vault_id, stored_bytes)
            SELECT s.vault_id, sum(r.length) FROM new_rows r
            JOIN upload_sessions s ON s.session_id = r.session_id
            WHERE r.deleted_at IS NULL GROUP BY s.vault_id
            ON CONFLICT (vault_id) DO UPDATE
                SET stored_bytes = vault_usage.stored_bytes + EXCLUDED.stored_bytes;
    END IF;
    RETURN NULL;
END $$;
INSERT INTO vault_usage (vault_id, stored_bytes)
    SELECT s.vault_id, sum(r.length) FROM receipts r
    JOIN upload_sessions s ON s.session_id = r.session_id GROUP BY s.vault_id;
CREATE TRIGGER count_new_receipts AFTER INSERT ON receipts
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION count_receipts();
CREATE TRIGGER count_changed_receipts AFTER UPDATE ON receipts
    REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION count_receipts();
CREATE TRIGGER count_gone_receipts AFTER DELETE ON receipts
    REFERENCING OLD TABLE AS old_rows
    FOR EACH STATEMENT EXECUTE FUNCTION count_receipts();
"#,
    // 3: what a check could not read, and since when a target is known.
    r#"
ALTER TABLE target_checks ADD COLUMN unreadable BIGINT NOT NULL DEFAULT 0;
ALTER TABLE target_health ADD COLUMN first_seen TIMESTAMPTZ NOT NULL DEFAULT now();
"#,
    // 4: lookups that read whole tables.
    r#"
CREATE INDEX revisions_unsettled ON revisions (vault_id, number) WHERE state <> 'visible';
CREATE INDEX sidecars_by_key ON sidecars (record_key);
CREATE INDEX sidecars_by_job ON sidecars (job_id) WHERE job_id IS NOT NULL;
CREATE INDEX staging_removed_by_key ON staging_removed (key);
"#,
    // 5: what was there before and had to be written again.
    r#"
ALTER TABLE target_checks ADD COLUMN vanished BIGINT NOT NULL DEFAULT 0;
"#,
    // 6: whether the database is backed up: 'good' with the time of a late
    // good round, or 'off'. The backup container writes it, and makes the
    // table too when it is the first; keep both the same.
    r#"
CREATE TABLE IF NOT EXISTS backup_state (
    one BOOLEAN PRIMARY KEY DEFAULT true CHECK (one),
    state TEXT NOT NULL,
    at TIMESTAMPTZ NOT NULL DEFAULT now()
);
"#,
    // 7: the keys of later access epochs for each grant, sealed by an owner
    // device for the device of the grant. They are stored before the revision
    // that needs them, so an epoch can have several; the device proves which
    // one is right. Key envelopes are extra records too, since recovery keys
    // can be replaced: their number is the head at which they arrived.
    r#"
CREATE TABLE device_envelopes (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    grant_id BYTEA NOT NULL,
    access_epoch BIGINT NOT NULL,
    digest BYTEA NOT NULL,
    envelope BYTEA NOT NULL,
    stored_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (vault_id, grant_id, digest)
);
ALTER TABLE extra_records DROP CONSTRAINT extra_records_kind_check;
ALTER TABLE extra_records ADD CONSTRAINT extra_records_kind_check
    CHECK (kind IN ('snapshot', 'checkpoint', 'envelope'));
"#,
    // 8: the disk of each target and of the backups; which objects a copy
    // lacks and no target can give; problems with the copies of previews and
    // snapshots; objects that were missing everywhere after a restore of the
    // database; vaults that take no change until a fork is resolved or storage
    // is whole, with the branches of a fork; the size of previews, which counts
    // in the quota; and a field that no client ever filled.
    r#"
ALTER TABLE target_health ADD COLUMN total_bytes BIGINT;
ALTER TABLE target_health ADD COLUMN free_bytes BIGINT;
ALTER TABLE backup_state ADD COLUMN IF NOT EXISTS total_bytes BIGINT;
ALTER TABLE backup_state ADD COLUMN IF NOT EXISTS free_bytes BIGINT;
ALTER TABLE replica_progress ADD COLUMN extra_error TEXT;
ALTER TABLE replica_progress ADD COLUMN extra_attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE replica_progress ADD COLUMN extra_after TIMESTAMPTZ;
CREATE TABLE missing_objects (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    target_id TEXT NOT NULL,
    key TEXT NOT NULL,
    PRIMARY KEY (target_id, key)
);
CREATE TABLE unexplained_objects (
    key TEXT PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    noted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE vault_holds (
    vault_id BYTEA PRIMARY KEY REFERENCES vaults(vault_id),
    kind TEXT NOT NULL CHECK (kind IN ('fork', 'incomplete')),
    reason TEXT NOT NULL,
    since TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE fork_revisions (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    digest BYTEA NOT NULL,
    number BIGINT NOT NULL,
    predecessor BYTEA NOT NULL,
    record_key TEXT NOT NULL,
    bytes BYTEA NOT NULL,
    PRIMARY KEY (vault_id, digest)
);
ALTER TABLE reservations ALTER COLUMN expected_versions SET DEFAULT '[]';
ALTER TABLE sidecars ADD COLUMN length BIGINT;
CREATE FUNCTION count_sidecars() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    vault BYTEA;
    change BIGINT := 0;
BEGIN
    IF TG_OP <> 'INSERT' THEN
        vault := OLD.vault_id;
        change := change - coalesce(OLD.length, 0);
    END IF;
    IF TG_OP <> 'DELETE' THEN
        vault := NEW.vault_id;
        change := change + coalesce(NEW.length, 0);
    END IF;
    IF change <> 0 THEN
        INSERT INTO vault_usage (vault_id, stored_bytes) VALUES (vault, change)
            ON CONFLICT (vault_id) DO UPDATE
                SET stored_bytes = vault_usage.stored_bytes + EXCLUDED.stored_bytes;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER count_sidecars AFTER INSERT OR UPDATE OR DELETE ON sidecars
    FOR EACH ROW EXECUTE FUNCTION count_sidecars();
"#,
    // 9: revisions that an owner gave up with a continuation. Their records
    // stay in storage, and devices still get them. `by_number` is the number
    // of the continuation. Manifests say for which access epoch they are; an
    // older one has none.
    r#"
CREATE TABLE abandoned_revisions (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    digest BYTEA NOT NULL,
    number BIGINT NOT NULL,
    by_number BIGINT NOT NULL,
    bytes BYTEA NOT NULL,
    record_key TEXT NOT NULL,
    signer_device BYTEA NOT NULL,
    abandoned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (vault_id, digest)
);
ALTER TABLE manifests ADD COLUMN access_epoch BIGINT;
"#,
    // 10: the version of the pairing fingerprint that a request names. Those
    // of before have the first one.
    r#"
ALTER TABLE pairings ADD COLUMN code_version INTEGER NOT NULL DEFAULT 1;
"#,
    // 11: what each target holds, as numbers that follow the list of copies
    // by triggers, and where the parts of an upload land that fits at no
    // target whole.
    r#"
CREATE INDEX replicas_by_key ON replicas (key);
CREATE TABLE target_usage (
    target_id TEXT PRIMARY KEY,
    bytes BIGINT NOT NULL,
    objects BIGINT NOT NULL
);
INSERT INTO target_usage SELECT target_id, sum(length), count(*) FROM replicas GROUP BY target_id;
CREATE FUNCTION count_replicas() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP <> 'INSERT' THEN
        INSERT INTO target_usage SELECT target_id, -sum(length), -count(*) FROM old_rows
            GROUP BY target_id ORDER BY target_id
            ON CONFLICT (target_id) DO UPDATE SET bytes = target_usage.bytes + EXCLUDED.bytes,
                objects = target_usage.objects + EXCLUDED.objects;
    END IF;
    IF TG_OP <> 'DELETE' THEN
        INSERT INTO target_usage SELECT target_id, sum(length), count(*) FROM new_rows
            GROUP BY target_id ORDER BY target_id
            ON CONFLICT (target_id) DO UPDATE SET bytes = target_usage.bytes + EXCLUDED.bytes,
                objects = target_usage.objects + EXCLUDED.objects;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER count_new_replicas AFTER INSERT ON replicas
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION count_replicas();
CREATE TRIGGER count_changed_replicas AFTER UPDATE ON replicas
    REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION count_replicas();
CREATE TRIGGER count_gone_replicas AFTER DELETE ON replicas
    REFERENCING OLD TABLE AS old_rows
    FOR EACH STATEMENT EXECUTE FUNCTION count_replicas();
-- The revision that made a version visible; none for those of before.
ALTER TABLE manifests ADD COLUMN number BIGINT;
CREATE TABLE upload_places (
    session_id BYTEA NOT NULL REFERENCES upload_sessions(session_id),
    first_segment BIGINT NOT NULL,
    end_segment BIGINT NOT NULL,
    target_id TEXT NOT NULL,
    PRIMARY KEY (session_id, first_segment)
);
"#,
    // 12: when the last check of a target began, since a target goes only
    // after the others were read.
    r#"
ALTER TABLE target_checks ADD COLUMN started_at TIMESTAMPTZ;
"#,
    // 13: the targets that the folder of an upload names, for the copies that
    // are made later too.
    r#"
ALTER TABLE upload_sessions ADD COLUMN wanted TEXT[] NOT NULL DEFAULT '{}';
"#,
    // 14: how much of a target are previews, which have a room of their own
    // on a disk of the server.
    r#"
ALTER TABLE target_usage ADD COLUMN cache_bytes BIGINT NOT NULL DEFAULT 0;
UPDATE target_usage u SET cache_bytes = coalesce((SELECT sum(length) FROM replicas r
    WHERE r.target_id = u.target_id AND r.key LIKE 'archive/derivatives/%'), 0);
CREATE INDEX upload_sessions_unfinished ON upload_sessions (session_id) WHERE state <> 'committed';
CREATE OR REPLACE FUNCTION count_replicas() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP <> 'INSERT' THEN
        INSERT INTO target_usage (target_id, bytes, objects, cache_bytes)
            SELECT target_id, -sum(length), -count(*),
                -coalesce(sum(length) FILTER (WHERE key LIKE 'archive/derivatives/%'), 0)
            FROM old_rows GROUP BY target_id ORDER BY target_id
            ON CONFLICT (target_id) DO UPDATE SET bytes = target_usage.bytes + EXCLUDED.bytes,
                objects = target_usage.objects + EXCLUDED.objects,
                cache_bytes = target_usage.cache_bytes + EXCLUDED.cache_bytes;
    END IF;
    IF TG_OP <> 'DELETE' THEN
        INSERT INTO target_usage (target_id, bytes, objects, cache_bytes)
            SELECT target_id, sum(length), count(*),
                coalesce(sum(length) FILTER (WHERE key LIKE 'archive/derivatives/%'), 0)
            FROM new_rows GROUP BY target_id ORDER BY target_id
            ON CONFLICT (target_id) DO UPDATE SET bytes = target_usage.bytes + EXCLUDED.bytes,
                objects = target_usage.objects + EXCLUDED.objects,
                cache_bytes = target_usage.cache_bytes + EXCLUDED.cache_bytes;
    END IF;
    RETURN NULL;
END $$;
"#,
    // 15: what the tests of a provider found, and at which place.
    r#"
CREATE TABLE target_reports (
    target_id TEXT PRIMARY KEY,
    place TEXT NOT NULL,
    report JSONB NOT NULL
);
"#,
    // 16: the latest order to each headless worker and its latest report,
    // both encrypted between the devices.
    r#"
CREATE TABLE worker_notes (
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    device_id BYTEA NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('order', 'report')),
    number BIGINT NOT NULL,
    note BYTEA NOT NULL,
    signature BYTEA NOT NULL,
    stored_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (vault_id, device_id, kind)
);
"#,
    // 17: the provisional preview of an open upload. It goes in the moment
    // in which the upload ends, whether it was committed, canceled, fenced by
    // a revocation or expired.
    r#"
CREATE TABLE pending_previews (
    session_id BYTEA PRIMARY KEY REFERENCES upload_sessions(session_id) ON DELETE CASCADE,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    record BYTEA NOT NULL,
    stored_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX pending_previews_by_vault ON pending_previews (vault_id, stored_at);
CREATE FUNCTION drop_pending_preview() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM pending_previews WHERE session_id = NEW.session_id;
    RETURN NULL;
END $$;
CREATE TRIGGER drop_pending_preview AFTER UPDATE OF state ON upload_sessions
    FOR EACH ROW WHEN (NEW.state <> 'open') EXECUTE FUNCTION drop_pending_preview();
"#,
    // 18: shared vaults and their people. Vaults from before are not shared,
    // and their pairings are of their owner.
    r#"
ALTER TABLE vaults ADD COLUMN shared BOOLEAN NOT NULL DEFAULT false;
CREATE TABLE vault_members (
    member_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    role TEXT NOT NULL,
    label BYTEA NOT NULL,
    secret_digest BYTEA NOT NULL,
    state TEXT NOT NULL,
    account TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX vault_members_account ON vault_members (vault_id, account)
    WHERE state = 'active';
CREATE INDEX vault_members_by_account ON vault_members (account);
ALTER TABLE pairings ADD COLUMN member_id BYTEA REFERENCES vault_members(member_id);
"#,
    // 19: accounts with storage of their own, their invitations, the role of
    // an administrator, what was changed, the storages of customers, and the
    // objects of closed accounts that are still to be deleted. Every account
    // that has a vault stays what it is; `CATCH_UP` lists them.
    r#"
CREATE TABLE accounts (
    account TEXT PRIMARY KEY,
    account_id BYTEA NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    quota_bytes BIGINT,
    suspended_at TIMESTAMPTZ,
    closing_since TIMESTAMPTZ,
    close_after TIMESTAMPTZ,
    closing_by TEXT CHECK (closing_by IN ('account', 'administrator')),
    closed_at TIMESTAMPTZ,
    CHECK ((closing_since IS NULL) = (close_after IS NULL)
        AND (closing_since IS NULL) = (closing_by IS NULL))
);
CREATE INDEX vaults_by_account ON vaults (account);
CREATE TABLE account_invitations (
    invitation_id BYTEA PRIMARY KEY,
    secret_digest BYTEA NOT NULL UNIQUE,
    quota_bytes BIGINT,
    state TEXT NOT NULL CHECK (state IN ('invited', 'used', 'withdrawn')),
    account_id BYTEA,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE TABLE administrators (
    account TEXT PRIMARY KEY,
    since TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE account_audit (
    entry BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at TIMESTAMPTZ NOT NULL DEFAULT now(),
    actor TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('account', 'administrator', 'command', 'service')),
    action TEXT NOT NULL,
    subject BYTEA,
    detail JSONB NOT NULL DEFAULT '{}'
);
CREATE INDEX account_audit_by_subject ON account_audit (subject);
CREATE FUNCTION keep_account_audit() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'an entry of the audit record never changes';
END $$;
CREATE TRIGGER keep_account_audit BEFORE UPDATE OR DELETE ON account_audit
    FOR EACH ROW EXECUTE FUNCTION keep_account_audit();
CREATE TABLE customer_targets (
    account TEXT PRIMARY KEY,
    target_id TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL CHECK (kind IN ('bucket', 'mirror')),
    place JSONB NOT NULL,
    credentials BYTEA NOT NULL,
    mark TEXT NOT NULL,
    whole BOOLEAN NOT NULL,
    set_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    answered_at TIMESTAMPTZ,
    failing_since TIMESTAMPTZ,
    error TEXT
);
CREATE TABLE closure_keys (
    key TEXT PRIMARY KEY,
    vault_id BYTEA NOT NULL,
    account_id BYTEA NOT NULL,
    gone_at TIMESTAMPTZ
);
"#,
    // 20: files that the server downloads from the web for a person. The
    // record is encrypted for the devices of the vault, the facts of a file
    // for its version key, and neither the link nor the order is here. Of the
    // ticket of the fetcher there is only the digest.
    r#"
CREATE TABLE fetches (
    fetch_id BYTEA PRIMARY KEY,
    vault_id BYTEA NOT NULL REFERENCES vaults(vault_id),
    device_id BYTEA NOT NULL,
    ticket_digest BYTEA NOT NULL UNIQUE,
    record BYTEA NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('waiting', 'fetching', 'fetched', 'failed')),
    reason TEXT,
    bytes BIGINT NOT NULL DEFAULT 0,
    lease BYTEA,
    lease_until TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_activity TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX fetches_by_vault ON fetches (vault_id, created_at);
CREATE TABLE fetch_files (
    fetch_id BYTEA NOT NULL REFERENCES fetches(fetch_id) ON DELETE CASCADE,
    file_index INTEGER NOT NULL,
    session_id BYTEA NOT NULL REFERENCES upload_sessions(session_id),
    facts BYTEA,
    PRIMARY KEY (fetch_id, file_index)
);
CREATE INDEX fetch_files_by_session ON fetch_files (session_id);
"#,
    // 21: a ZIP file of the vault that the fetcher unzips. The ticket of the
    // download reads this one version, with the manifest of this digest.
    r#"
ALTER TABLE fetches ADD COLUMN source_version BYTEA, ADD COLUMN source_manifest BYTEA;
"#,
];

/// Runs at every start: marks what a service without step 2 left unmarked,
/// before the step or because an update went back for a while, and lists the
/// accounts that a service without step 19 gave a vault.
const CATCH_UP: &str = r#"
UPDATE upload_sessions s SET state = 'committed' WHERE s.state <> 'committed'
    AND EXISTS (SELECT 1 FROM manifests m WHERE m.session_id = s.session_id AND m.visible);
UPDATE receipts c SET deleted_at = r.at FROM staging_removed r
    WHERE r.object_id = c.object_id AND c.deleted_at IS NULL;
UPDATE receipts c SET deleted_at = d.at FROM (
        SELECT decode(right(l.key, 32), 'hex') AS object_id, min(l.at) AS at FROM deletion_log l
        LEFT JOIN deletion_plans p ON p.plan_id = l.plan_id
        WHERE l.result IN ('deleted', 'absent')
            AND (p.state = 'done' OR l.plan_id = decode(repeat('00', 16), 'hex'))
        GROUP BY 1) d
    WHERE d.object_id = c.object_id AND c.deleted_at IS NULL;
INSERT INTO accounts (account, account_id)
    SELECT DISTINCT account, decode(replace(gen_random_uuid()::text, '-', ''), 'hex') FROM vaults v
    WHERE NOT EXISTS (SELECT 1 FROM accounts a WHERE a.account = v.account)
    ON CONFLICT DO NOTHING;
"#;

/// The version of this schema. A step that an older service cannot work with
/// raises it, and `OLDEST_SERVICE` with it; migrations only run forward.
/// Version 2 can keep the objects of a vault at several targets. The service of
/// version 1 works with it until the operator turns that on, which then raises
/// the oldest service in the database itself (see `placement::begin`).
pub const SCHEMA_VERSION: i32 = 2;

/// The oldest schema version whose service can work with this schema.
/// `cargo xtask deploy` asks for both numbers before an update.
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
    let done: Option<String> =
        sqlx::query_scalar("SELECT value FROM service_state WHERE name = 'schema_step'")
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| format!("schema step: {e}"))?;
    let done: usize = done
        .map_or(Ok(0), |d| d.parse())
        .map_err(|_| "the schema step is not a number")?;
    for (i, step) in STEPS.iter().enumerate().skip(done) {
        sqlx::raw_sql(*step)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("schema step {}: {e}", i + 1))?;
    }
    sqlx::raw_sql(CATCH_UP)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("cannot bring the records up to date: {e}"))?;
    if done < STEPS.len() {
        sqlx::query(
            "INSERT INTO service_state (name, value) VALUES ('schema_step', $1) \
             ON CONFLICT (name) DO UPDATE SET value = excluded.value",
        )
        .bind(STEPS.len().to_string())
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("schema step: {e}"))?;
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
