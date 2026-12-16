-- Intake (#743, ADR 0024): what sources outside ORBIT reported, admitted once.
--
-- New tables only. Nothing reads a source yet, and nothing starts work from an
-- opening: both come later. An older API replica does not know these tables.
--
-- What a source sent is kept as `json`, not `jsonb`: it is untrusted, it is handed
-- back as it came, and `jsonb` refuses text that is valid JSON (an escaped NUL).

-- One source: what it declares, who reads it, and where reading goes on.
CREATE TABLE intake_sources (
    id            uuid PRIMARY KEY,
    org_id        uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    kind          text NOT NULL,
    -- `orbit_contracts::intake::SourceDescriptor`, validated before it is stored.
    descriptor    jsonb NOT NULL,

    -- The lease. `generation` is the fence: it grows with every grant and with a
    -- release, and a batch that names an older one stores nothing.
    generation    bigint NOT NULL DEFAULT 0 CHECK (generation >= 0),
    holder        text,
    lease_until   timestamptz,

    -- The checkpoint: how many batches of readers were admitted, and the other
    -- side's own token, which is never compared. The digest is of the batch that
    -- made it, so the same batch handed over again is known.
    sequence      bigint NOT NULL DEFAULT 0 CHECK (sequence >= 0),
    position      json,
    last_batch    text,

    -- The picture of the present that is being drawn, when one is. The number is
    -- ORBIT's own and marks the records it named; a reader's id may come twice.
    snapshot_id   text,
    snapshot_seq  bigint NOT NULL DEFAULT 0,

    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    CHECK ((holder IS NULL) = (lease_until IS NULL))
);
CREATE INDEX intake_sources_org_idx ON intake_sources (org_id, created_at);

-- The fence and the count of batches only grow, whoever writes the row.
CREATE FUNCTION intake_sources_guard() RETURNS trigger AS $$
BEGIN
    IF NEW.generation < OLD.generation OR NEW.sequence < OLD.sequence THEN
        RAISE EXCEPTION 'the fence and the sequence of a source only grow (%)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER intake_sources_guard_trg
    BEFORE UPDATE ON intake_sources
    FOR EACH ROW EXECUTE FUNCTION intake_sources_guard();

-- One row per key: a state is replaced by a later one, an event never is.
CREATE TABLE intake_records (
    source_id     uuid NOT NULL REFERENCES intake_sources(id) ON DELETE CASCADE,
    key           text NOT NULL,
    -- Null for an event.
    revision      json,
    -- What an event is about, as a JSON string.
    subject       json,
    present       boolean NOT NULL,
    attention     boolean NOT NULL,
    payload       json NOT NULL,
    -- The last picture that named this key, or during which it was reported.
    snapshot_seq  bigint,
    first_admitted_at timestamptz NOT NULL DEFAULT now(),
    changed_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (source_id, key)
);

-- A key needed attention and nothing was open for it. `occurrence` counts per key, so
-- a thing that needs attention again is another occurrence, whatever its revision.
CREATE TABLE intake_openings (
    source_id     uuid NOT NULL,
    key           text NOT NULL,
    occurrence    bigint NOT NULL CHECK (occurrence >= 1),
    opened_at     timestamptz NOT NULL DEFAULT now(),
    closed_at     timestamptz,
    PRIMARY KEY (source_id, key, occurrence),
    FOREIGN KEY (source_id, key) REFERENCES intake_records(source_id, key) ON DELETE CASCADE
);
CREATE UNIQUE INDEX intake_openings_open_idx
    ON intake_openings (source_id, key) WHERE closed_at IS NULL;

-- A sender's delivery, by its own id. Stored with what it carried or not at all.
CREATE TABLE intake_deliveries (
    source_id     uuid NOT NULL REFERENCES intake_sources(id) ON DELETE CASCADE,
    delivery_id   text NOT NULL,
    admitted_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (source_id, delivery_id)
);

-- A reader could not resume: what came and went is not known.
CREATE TABLE intake_gaps (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id     uuid NOT NULL REFERENCES intake_sources(id) ON DELETE CASCADE,
    sequence      bigint NOT NULL,
    gap           json NOT NULL,
    recorded_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX intake_gaps_source_idx ON intake_gaps (source_id, id);

-- A record of an admitted batch that cannot be stored, and why.
CREATE TABLE intake_rejections (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id     uuid NOT NULL REFERENCES intake_sources(id) ON DELETE CASCADE,
    -- Where it came from: a reader's batch or a delivery, and the place in it.
    sequence      bigint,
    delivery_id   text,
    position_in_batch integer NOT NULL,
    refusal       text NOT NULL,
    -- Absent when the key itself is what cannot be stored.
    key           text,
    rejected_at   timestamptz NOT NULL DEFAULT now(),
    CHECK ((sequence IS NULL) <> (delivery_id IS NULL))
);
CREATE INDEX intake_rejections_source_idx ON intake_rejections (source_id, id);
