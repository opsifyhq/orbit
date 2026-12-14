-- Work (#739, ADR 0026): one record for a unit that has to be done, whatever
-- started it, with its owner, its attempts and every transition it went through.
--
-- New tables only. Queue items, schedule occurrences, executions and team runs are
-- not read, written or altered by this migration.

CREATE TABLE work_items (
    id              uuid PRIMARY KEY,
    org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,

    -- The key (`orbit_contracts::work::WorkKey`). Columns, not only a digest, so
    -- that the database enforces both rules below.
    source          text NOT NULL,
    resource        text NOT NULL,
    occurrence      text NOT NULL,
    one_open_per_resource boolean NOT NULL DEFAULT false,

    -- What was admitted, as it was admitted. Ids only: no credential, no address
    -- of a connection.
    source_ref      jsonb NOT NULL,
    subject         jsonb NOT NULL,
    title           text NOT NULL,
    -- Who answers for it: the owner of the responsibility, or who asked.
    owner_user_id   uuid,
    responsibility_id      uuid,
    responsibility_version integer,

    state           text NOT NULL
                    CHECK (state IN ('queued', 'blocked', 'active', 'waiting', 'settled', 'uncertain')),
    outcome         text CHECK (outcome IN ('completed', 'failed', 'cancelled', 'refused')),
    reason          text,
    attempts        integer NOT NULL DEFAULT 0,
    max_attempts    integer NOT NULL CHECK (max_attempts BETWEEN 1 AND 10),
    cancel_requested boolean NOT NULL DEFAULT false,

    -- The fence. It grows with every change of owner; a write that carries an
    -- older one is refused.
    generation      bigint NOT NULL DEFAULT 0,
    holder          text,
    lease_until     timestamptz,
    -- When waiting work goes on.
    next_at         timestamptz,

    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    settled_at      timestamptz,

    CHECK ((responsibility_id IS NULL) = (responsibility_version IS NULL)),
    CHECK (attempts BETWEEN 0 AND max_attempts),
    CONSTRAINT work_items_settled_has_outcome
        CHECK ((state = 'settled') = (outcome IS NOT NULL)
           AND (state = 'settled') = (settled_at IS NOT NULL)),
    -- Exactly the active work has a holder and a lease.
    CONSTRAINT work_items_active_is_held
        CHECK ((state = 'active') = (holder IS NOT NULL)
           AND (state = 'active') = (lease_until IS NOT NULL))
);

-- Admission is idempotent for all time: the same tenant, source, resource and
-- occurrence is the same work, also after it settled. A replayed trigger or a
-- redelivered event opens nothing.
CREATE UNIQUE INDEX work_items_key_idx
    ON work_items (org_id, source, resource, occurrence);
-- A source that reports on a resource has one open piece of work for it at a time
-- (ADR 0022): a later occurrence opens nothing while the first is not settled.
CREATE UNIQUE INDEX work_items_one_open_idx
    ON work_items (org_id, source, resource)
    WHERE one_open_per_resource AND state <> 'settled';
CREATE INDEX work_items_claim_idx ON work_items (created_at) WHERE state = 'queued';
CREATE INDEX work_items_lease_idx ON work_items (lease_until) WHERE state = 'active';
CREATE INDEX work_items_due_idx ON work_items (next_at) WHERE state = 'waiting';
CREATE INDEX work_items_org_idx ON work_items (org_id, created_at DESC, id DESC);
CREATE INDEX work_items_responsibility_idx
    ON work_items (responsibility_id, created_at DESC) WHERE responsibility_id IS NOT NULL;

-- One row per attempt. Work is not its attempts: it outlives them.
CREATE TABLE work_attempts (
    work_id       uuid NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    seq           integer NOT NULL CHECK (seq >= 1),
    org_id        uuid NOT NULL,
    -- The fence the attempt runs under; moves with a handoff.
    generation    bigint NOT NULL,
    holder        text NOT NULL,
    -- Set once the attempt has started something. A lease lost before this is set
    -- returns the work to the queue; lost after it, what was changed is not known.
    started_at    timestamptz,
    execution_id  uuid,
    team_run_id   uuid,
    result        text CHECK (result IN
                    ('succeeded', 'failed', 'stopped', 'effect_unknown', 'lease_lost', 'put_down')),
    error         text,
    created_at    timestamptz NOT NULL DEFAULT now(),
    ended_at      timestamptz,
    PRIMARY KEY (work_id, seq),
    CHECK ((result IS NULL) = (ended_at IS NULL))
);
-- At most one attempt of a piece of work is in flight.
CREATE UNIQUE INDEX work_attempts_open_idx ON work_attempts (work_id) WHERE result IS NULL;

-- Every transition, in order. History: never rewritten.
CREATE TABLE work_transitions (
    work_id     uuid NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    seq         integer NOT NULL CHECK (seq >= 1),
    org_id      uuid NOT NULL,
    from_state  text,
    to_state    text NOT NULL,
    event       text NOT NULL,
    reason      text,
    generation  bigint NOT NULL,
    actor       text,
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (work_id, seq)
);
CREATE FUNCTION work_transitions_immutable() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'a work transition is never changed (%, %)', OLD.work_id, OLD.seq
        USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER work_transitions_immutable_trg
    BEFORE UPDATE ON work_transitions
    FOR EACH ROW EXECUTE FUNCTION work_transitions_immutable();

-- The fence only grows, whoever writes the row.
CREATE FUNCTION work_items_guard() RETURNS trigger AS $$
BEGIN
    IF NEW.generation < OLD.generation THEN
        RAISE EXCEPTION 'the fence of work only grows (%)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER work_items_guard_trg
    BEFORE UPDATE ON work_items
    FOR EACH ROW EXECUTE FUNCTION work_items_guard();
