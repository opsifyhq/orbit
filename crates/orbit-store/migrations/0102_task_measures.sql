-- #670: what the measures of a delegated task need beyond the records that exist.
-- See docs/architecture/task-measures.md.

-- A reviewer's verdict on a task, recorded on one of its queue items. Append-only:
-- the latest row counts, and an earlier one stays as history.
CREATE TABLE task_verdicts (
    id uuid PRIMARY KEY,
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    queue_item_id uuid NOT NULL REFERENCES team_queue_items(id) ON DELETE CASCADE,
    verdict text NOT NULL CHECK (verdict IN ('accepted', 'declined', 'abandoned')),
    actor_user_id uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX task_verdicts_item ON task_verdicts (queue_item_id, created_at);

-- What the code host said about an attempt's change request, each time it said
-- something else than before. The verification tables keep only the latest read;
-- this keeps the changes, so a reopened change request is seen.
CREATE TABLE task_remote_states (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    team_run_id uuid NOT NULL REFERENCES team_runs(id) ON DELETE CASCADE,
    -- The code host's own id of the change request, not its number.
    change_id bigint NOT NULL,
    change_number bigint NOT NULL,
    state text NOT NULL CHECK (state IN ('open', 'merged', 'closed')),
    observed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX task_remote_states_run ON task_remote_states (team_run_id, id);

-- The latest read of every run verified before this migration: the state of the change
-- request the verification matched, or else of the one the run's receipts name.
INSERT INTO task_remote_states (org_id, team_run_id, change_id, change_number, state, observed_at)
SELECT v.org_id, v.team_run_id, (r->>'id')::bigint, (r->>'number')::bigint, r->>'state', v.checked_at
FROM (
    SELECT org_id, team_run_id, observed, checked_at FROM github_delivery_verifications
    UNION ALL
    SELECT org_id, team_run_id, observed, checked_at FROM bound_delivery_verifications
) v
CROSS JOIN LATERAL jsonb_array_elements(
    CASE WHEN jsonb_typeof(v.observed->'remote'->'pulls') = 'array' THEN v.observed->'remote'->'pulls'
         WHEN jsonb_typeof(v.observed->'remote'->'requests') = 'array' THEN v.observed->'remote'->'requests'
         ELSE '[]'::jsonb END
) r
WHERE r->>'number' = COALESCE(v.observed->>'pull', (
                 SELECT COALESCE(x->'pull'->>'number', x->'changeRequest'->>'number')
                 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(v.observed->'receipts') = 'array'
                                                THEN v.observed->'receipts' ELSE '[]'::jsonb END) x
                 WHERE COALESCE(x->'pull'->>'number', x->'changeRequest'->>'number') IS NOT NULL
                 LIMIT 1))
  AND r->>'id' ~ '^[0-9]+$'
  AND r->>'state' IN ('open', 'merged', 'closed');

-- An operator's price list. A line is never changed: a new price is a new version or
-- a later `effective_from`. Amounts are millionths of the currency unit per million
-- tokens. A subscription line has no amounts: the model is paid for, not per token.
CREATE TABLE model_prices (
    id uuid PRIMARY KEY,
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    version text NOT NULL CHECK (length(btrim(version)) BETWEEN 1 AND 64),
    model text NOT NULL CHECK (length(btrim(model)) BETWEEN 1 AND 200),
    basis text NOT NULL CHECK (basis IN ('metered', 'estimated', 'subscription')),
    currency text NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    input_micros_per_million bigint NOT NULL DEFAULT 0 CHECK (input_micros_per_million >= 0),
    output_micros_per_million bigint NOT NULL DEFAULT 0 CHECK (output_micros_per_million >= 0),
    effective_from timestamptz NOT NULL,
    created_by uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (org_id, version, model)
);

-- The attempts of a queue item are found by the item id in the run's input.
CREATE INDEX team_runs_queue_item ON team_runs ((input->>'queueItemId'))
    WHERE input ? 'queueItemId';
