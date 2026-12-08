-- Change lifecycle for agents and skills (#86): skill history, change proposals with
-- review, and a per-organization review policy.

-- 1. Skill versions. Every save of a skill appends an immutable row, so a skill can be
--    compared with and restored to an earlier version like an agent.
CREATE TABLE IF NOT EXISTS skill_versions (
    id          uuid PRIMARY KEY,
    org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    skill_id    uuid NOT NULL REFERENCES skills(id) ON DELETE CASCADE,
    version     integer NOT NULL,
    name        text NOT NULL,
    description text NOT NULL DEFAULT '',
    content     text NOT NULL,
    files       jsonb NOT NULL DEFAULT '{}'::jsonb,
    checksum    text NOT NULL,
    created_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (skill_id, version)
);
CREATE INDEX IF NOT EXISTS skill_versions_skill_idx ON skill_versions (skill_id, version DESC);

-- Existing skills keep their current number; earlier content was never stored.
INSERT INTO skill_versions (id, org_id, skill_id, version, name, description, content, files, checksum, created_at)
SELECT gen_random_uuid(), s.org_id, s.id, s.version, s.name, s.description, s.content,
       COALESCE(s.files, '{}'::jsonb),
       encode(sha256(convert_to(s.name || E'\n' || s.description || E'\n' || s.content || E'\n' || COALESCE(s.files, '{}'::jsonb)::text, 'UTF8')), 'hex'),
       s.updated_at
FROM skills s
ON CONFLICT (skill_id, version) DO NOTHING;

-- 2. Change proposals: a proposed new agent definition or skill content that becomes a
--    version only when approved.
CREATE TABLE IF NOT EXISTS change_proposals (
    id               uuid PRIMARY KEY,
    org_id           uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    resource_type    text NOT NULL CHECK (resource_type IN ('agent', 'skill')),
    resource_id      uuid NOT NULL,
    -- The version the proposal was written against. Approval is refused once the
    -- resource has moved past it, so a proposal never overwrites a newer version.
    base_version     integer NOT NULL,
    proposed         jsonb NOT NULL,
    reason           text NOT NULL DEFAULT '',
    -- `restore` proposals bring back an earlier version; `edit` ones carry new content.
    kind             text NOT NULL DEFAULT 'edit' CHECK (kind IN ('edit', 'restore')),
    restore_from     integer,
    status           text NOT NULL DEFAULT 'pending'
                     CHECK (status IN ('pending', 'approved', 'rejected', 'withdrawn', 'superseded')),
    author_type      text NOT NULL CHECK (author_type IN ('user', 'api_token')),
    author_user_id   uuid REFERENCES users(id) ON DELETE SET NULL,
    author_email     text,
    author_token_id  uuid,
    client           text,
    decided_by       uuid REFERENCES users(id) ON DELETE SET NULL,
    decided_by_email text,
    decided_at       timestamptz,
    decision_note    text,
    result_version   integer,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS change_proposals_org_status_idx
    ON change_proposals (org_id, status, created_at DESC);
CREATE INDEX IF NOT EXISTS change_proposals_resource_idx
    ON change_proposals (resource_type, resource_id, created_at DESC);

-- 3. Review policy, per organization. No row means review is off.
CREATE TABLE IF NOT EXISTS change_review_policies (
    org_id                     uuid PRIMARY KEY REFERENCES organizations(id) ON DELETE CASCADE,
    -- off: changes apply directly. api_tokens: changes made with an API token must be
    -- proposed and approved. all: every change must be proposed and approved.
    mode                       text NOT NULL DEFAULT 'off' CHECK (mode IN ('off', 'api_tokens', 'all')),
    require_different_reviewer boolean NOT NULL DEFAULT true,
    updated_by                 uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at                 timestamptz NOT NULL DEFAULT now()
);
