-- Each admission has one run ID (the incident) and a bounded number of
-- read-only attempts. A later lease cannot finish an earlier worker's read.
CREATE TABLE deployment_attempts (
    id uuid PRIMARY KEY,
    incident_id uuid NOT NULL REFERENCES deployment_investigations(incident_id) ON DELETE CASCADE,
    number integer NOT NULL CHECK(number BETWEEN 1 AND 3),
    generation bigint NOT NULL,
    worker_token_id uuid NOT NULL,
    worker_id text NOT NULL,
    build jsonb NOT NULL,
    observation jsonb NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(incident_id,number),
    UNIQUE(incident_id,id)
);
CREATE TABLE deployment_reports (
    incident_id uuid PRIMARY KEY,
    attempt_id uuid NOT NULL,
    evidence jsonb NOT NULL,
    report jsonb NOT NULL,
    FOREIGN KEY(incident_id,attempt_id) REFERENCES deployment_attempts(incident_id,id) ON DELETE CASCADE
);
-- The controlled internal receiver is an owner inbox. Its durable acceptance
-- says nothing about whether a human has read the message.
CREATE TABLE deployment_inbox (
    incident_id uuid PRIMARY KEY REFERENCES deployment_reports(incident_id) ON DELETE CASCADE,
    recipient_id uuid NOT NULL,
    receipt_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    digest text NOT NULL,
    accepted_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
