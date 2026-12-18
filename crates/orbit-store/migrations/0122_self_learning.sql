-- Self-learning optimization proposals (#820). Analysis is opt-in, idempotent per run,
-- and every applied change creates a normal immutable version through change proposals.
CREATE TABLE IF NOT EXISTS self_learning_analyses (
    execution_id uuid PRIMARY KEY REFERENCES executions(id) ON DELETE CASCADE,
    org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    status       text NOT NULL CHECK (status IN ('skipped', 'no_signals', 'proposed', 'applied', 'failed')),
    error        text,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS self_learning_proposals (
    id                        uuid PRIMARY KEY,
    org_id                    uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    resource_type             text NOT NULL CHECK (resource_type IN ('agent', 'skill')),
    resource_id               uuid NOT NULL,
    source_execution_id       uuid REFERENCES executions(id) ON DELETE SET NULL,
    base_version              integer NOT NULL,
    change_proposal_id        uuid REFERENCES change_proposals(id) ON DELETE SET NULL,
    before_text               text NOT NULL DEFAULT '',
    after_text                text NOT NULL DEFAULT '',
    evidence                  jsonb NOT NULL DEFAULT '{}'::jsonb,
    rationale                 text NOT NULL DEFAULT '',
    confidence                text NOT NULL DEFAULT 'medium' CHECK (confidence IN ('low', 'medium', 'high')),
    risk                      text NOT NULL DEFAULT 'low' CHECK (risk IN ('low', 'medium', 'high')),
    estimated_tool_calls_saved integer NOT NULL DEFAULT 0,
    estimated_tokens_saved    integer NOT NULL DEFAULT 0,
    status                    text NOT NULL DEFAULT 'proposed'
                              CHECK (status IN ('proposed', 'applied', 'rejected', 'expired', 'failed_validation')),
    analyzer_version          integer NOT NULL DEFAULT 1,
    provider_id               uuid,
    model                     text,
    result_version            integer,
    created_at                timestamptz NOT NULL DEFAULT now(),
    updated_at                timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS self_learning_proposals_resource_idx
    ON self_learning_proposals (org_id, resource_type, resource_id, created_at DESC);
CREATE INDEX IF NOT EXISTS self_learning_proposals_execution_idx
    ON self_learning_proposals (org_id, source_execution_id, created_at DESC);
