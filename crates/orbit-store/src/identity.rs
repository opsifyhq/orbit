use chrono::Utc;
use uuid::Uuid;

use orbit_domain::{new_id, OrganizationMode, UserRole};

use crate::models::{ApiTokenRecord, ApiTokenView, Organization, User};
use crate::{Store, StoreError, StoreResult};

/// Refusal messages for OIDC email linking (surfaced to the user as a 403).
pub const EMAIL_LINKED_ELSEWHERE: &str = "this email is already linked to another sign-in identity";
pub const EMAIL_NOT_VERIFIED: &str =
    "this email is not verified by the identity provider, so it cannot be linked to an existing user";

/// Why a change that would leave the organization without an active owner is refused.
const LAST_ACTIVE_OWNER: &str = "the organization needs at least one active owner";

/// Refuse to take `user_id` out of the active owners when no other active owner is left.
/// The active owners' rows are locked, in id order, until the change commits: two owners
/// removing each other at the same moment would otherwise each see the other still in
/// place, and both changes would go through.
pub(crate) async fn keep_an_active_owner(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    user_id: Uuid,
) -> StoreResult<()> {
    let owners: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM users WHERE org_id = $1 AND role = 'owner' AND status = 'active' \
         ORDER BY id FOR UPDATE",
    )
    .bind(org_id)
    .fetch_all(&mut **tx)
    .await?;
    if owners == [user_id] {
        return Err(StoreError::Conflict(LAST_ACTIVE_OWNER.into()));
    }
    Ok(())
}

/// What a sign-in changed in the users table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OidcWrite {
    /// The identity was known.
    None,
    /// It was bound to a person somebody had added before.
    Linked,
    Created,
}

impl Store {
    // ---------------------------------------------------------------- organizations

    pub async fn create_organization(
        &self,
        slug: &str,
        name: &str,
        mode: OrganizationMode,
    ) -> StoreResult<Organization> {
        let id = new_id();
        let org = sqlx::query_as::<_, Organization>(
            r#"
            INSERT INTO organizations (id, slug, name, mode)
            VALUES ($1, $2, $3, $4)
            RETURNING *
            "#,
        )
        .bind(id)
        .bind(slug)
        .bind(name)
        .bind(mode.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(|e| {
            if is_unique(&e) {
                StoreError::Conflict(format!("organization slug '{slug}' already exists"))
            } else {
                e.into()
            }
        })?;
        self.ensure_default_access_team(org.id).await?;
        Ok(org)
    }

    pub async fn get_organization(&self, org_id: Uuid) -> StoreResult<Organization> {
        sqlx::query_as::<_, Organization>("SELECT * FROM organizations WHERE id = $1")
            .bind(org_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("organization".into()))
    }

    /// The first organization is the default tenant in single-tenant self-hosted setups.
    pub async fn first_organization(&self) -> StoreResult<Option<Organization>> {
        Ok(sqlx::query_as::<_, Organization>(
            "SELECT * FROM organizations ORDER BY created_at ASC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    // ---------------------------------------------------------------------- users

    pub async fn create_user(
        &self,
        org_id: Uuid,
        email: &str,
        display_name: &str,
        role: UserRole,
    ) -> StoreResult<User> {
        self.create_user_in_teams(org_id, email, display_name, role.as_str(), &[])
            .await
    }

    /// A person with a role (built-in or custom) and access teams (id and team role), or
    /// nobody when one of the teams cannot be joined.
    pub async fn create_user_in_teams(
        &self,
        org_id: Uuid,
        email: &str,
        display_name: &str,
        role: &str,
        teams: &[(Uuid, &str)],
    ) -> StoreResult<User> {
        let mut tx = self.begin().await?;
        let user = sqlx::query_as::<_, User>(
            r#"
            INSERT INTO users (id, org_id, email, display_name, role)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(email.trim().to_lowercase())
        .bind(display_name)
        .bind(role)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if is_unique(&e) {
                StoreError::Conflict(format!("user '{email}' already exists in organization"))
            } else {
                StoreError::from(e)
            }
        })?;
        for (team_id, team_role) in teams {
            Self::join_team(&mut *tx, *team_id, user.id, team_role).await?;
        }
        tx.commit().await?;
        Ok(user)
    }

    /// Idempotent bootstrap used in dev mode and for the initial owner account.
    pub async fn ensure_user(
        &self,
        org_id: Uuid,
        email: &str,
        display_name: &str,
        role: UserRole,
    ) -> StoreResult<User> {
        let email = email.trim().to_lowercase();
        if let Some(existing) = self.get_user_by_email(org_id, &email).await? {
            return Ok(existing);
        }
        match self.create_user(org_id, &email, display_name, role).await {
            Ok(user) => Ok(user),
            Err(StoreError::Conflict(_)) => self
                .get_user_by_email(org_id, &email)
                .await?
                .ok_or_else(|| StoreError::Internal("user upsert race".into())),
            Err(other) => Err(other),
        }
    }

    pub async fn get_user(&self, org_id: Uuid, user_id: Uuid) -> StoreResult<User> {
        sqlx::query_as::<_, User>("SELECT * FROM users WHERE org_id = $1 AND id = $2")
            .bind(org_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound("user".into()))
    }

    pub async fn get_user_by_email(&self, org_id: Uuid, email: &str) -> StoreResult<Option<User>> {
        Ok(sqlx::query_as::<_, User>(
            "SELECT * FROM users WHERE org_id = $1 AND lower(email) = lower($2)",
        )
        .bind(org_id)
        .bind(email)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn get_user_by_oidc(&self, issuer: &str, subject: &str) -> StoreResult<Option<User>> {
        Ok(sqlx::query_as::<_, User>(
            "SELECT * FROM users WHERE oidc_issuer = $1 AND oidc_subject = $2",
        )
        .bind(issuer)
        .bind(subject)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Provision or update an OIDC user in the default organization.
    ///
    /// An unknown `(issuer, subject)` is linked to an existing user with the same email only
    /// when that user has no OIDC identity yet (e.g. invited by an admin) and
    /// `link_by_email` is true. A user already bound to another identity, or a link that the
    /// caller disallowed (unverified email), yields [`StoreError::Conflict`]; nothing changes.
    /// Without `may_create` an email nobody has is [`StoreError::NotFound`].
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_oidc_user(
        &self,
        org_id: Uuid,
        issuer: &str,
        subject: &str,
        email: Option<&str>,
        name: Option<&str>,
        default_role: UserRole,
        link_by_email: bool,
        may_create: bool,
    ) -> StoreResult<(User, OidcWrite)> {
        if let Some(user) = self.get_user_by_oidc(issuer, subject).await? {
            return Self::active_oidc_user(user);
        }
        let email = email
            .filter(|e| !e.trim().is_empty())
            .unwrap_or(subject)
            .to_lowercase();
        let display_name = name.unwrap_or(&email).to_string();

        // If a matching email already exists (e.g. invited by an admin), link the identity.
        if let Some(existing) = self.get_user_by_email(org_id, &email).await? {
            // A concurrent first login of this same identity created the row between
            // the lookup by identity above and this one: it is this user, not a clash.
            if existing.oidc_issuer.as_deref() == Some(issuer)
                && existing.oidc_subject.as_deref() == Some(subject)
            {
                return Self::active_oidc_user(existing);
            }
            if existing.oidc_subject.is_some() {
                return Err(StoreError::Conflict(EMAIL_LINKED_ELSEWHERE.into()));
            }
            if !link_by_email {
                return Err(StoreError::Conflict(EMAIL_NOT_VERIFIED.into()));
            }
            let linked = sqlx::query_as::<_, User>(
                r#"
                UPDATE users SET oidc_issuer = $3, oidc_subject = $4, updated_at = now(),
                    -- Added without a name, they are listed by email until now.
                    display_name = CASE WHEN lower(display_name) = lower(email)
                        THEN coalesce($5, display_name) ELSE display_name END
                WHERE org_id = $1 AND id = $2 AND oidc_subject IS NULL
                RETURNING *
                "#,
            )
            .bind(org_id)
            .bind(existing.id)
            .bind(issuer)
            .bind(subject)
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
            // No row: another login bound this user between our read and the update.
            return match linked {
                Some(user) => Ok((user, OidcWrite::Linked)),
                None => match self.get_user_by_oidc(issuer, subject).await? {
                    Some(user) => Self::active_oidc_user(user),
                    None => Err(StoreError::Conflict(EMAIL_LINKED_ELSEWHERE.into())),
                },
            };
        }

        if !may_create {
            return Err(StoreError::NotFound("user".into()));
        }
        let inserted = sqlx::query_as::<_, User>(
            r#"
            INSERT INTO users (id, org_id, email, display_name, role, oidc_issuer, oidc_subject)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING *
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(&email)
        .bind(&display_name)
        .bind(default_role.as_str())
        .bind(issuer)
        .bind(subject)
        .fetch_one(&self.pool)
        .await
        .map_err(StoreError::from);
        match inserted {
            Ok(user) => Ok((user, OidcWrite::Created)),
            // A concurrent first login for the same identity won the race: use its row.
            // The unique violation is reported after the other insert commits, but a
            // separate pool connection can briefly take a snapshot before that row is
            // visible. Retry the lookup for a few milliseconds instead of turning the
            // losing side of a legitimate concurrent login into a Conflict.
            Err(err) if err.is_unique_violation() => {
                for attempt in 0..5 {
                    if let Some(user) = self.get_user_by_oidc(issuer, subject).await? {
                        return Self::active_oidc_user(user);
                    }
                    if attempt < 4 {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                }
                // The collision was on the email (another identity or invite created it).
                Err(StoreError::Conflict(EMAIL_LINKED_ELSEWHERE.into()))
            }
            Err(err) => Err(err),
        }
    }

    fn active_oidc_user(user: User) -> StoreResult<(User, OidcWrite)> {
        if user.status != "active" {
            return Err(StoreError::Invalid("user is disabled".into()));
        }
        Ok((user, OidcWrite::None))
    }

    pub async fn list_users(&self, org_id: Uuid) -> StoreResult<Vec<User>> {
        Ok(sqlx::query_as::<_, User>(
            "SELECT * FROM users WHERE org_id = $1 ORDER BY created_at ASC",
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// How many active owners the organization has besides `user_id`. Read without a
    /// lock: a caller that would only be refused by the owner guard can skip the change,
    /// and a change that goes ahead is still checked under the lock.
    pub async fn count_other_active_owners(&self, org_id: Uuid, user_id: Uuid) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM users \
             WHERE org_id = $1 AND role = 'owner' AND status = 'active' AND id <> $2",
        )
        .bind(org_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Give a user a built-in role. Taking the owner role from the last active owner is
    /// refused with a `Conflict`, as for a custom role (`set_user_role_name`).
    pub async fn set_user_role(
        &self,
        org_id: Uuid,
        user_id: Uuid,
        role: UserRole,
    ) -> StoreResult<User> {
        self.set_user_role_name(org_id, user_id, role.as_str())
            .await
    }

    /// Activate or deactivate a user (`active` / `disabled`). A disabled user is refused at
    /// sign-in, on every API request and when a background run would act as them.
    /// Deactivating the last active owner is refused with a `Conflict`.
    pub async fn set_user_status(
        &self,
        org_id: Uuid,
        user_id: Uuid,
        status: &str,
    ) -> StoreResult<User> {
        let mut tx = self.pool.begin().await?;
        if status != "active" {
            keep_an_active_owner(&mut tx, org_id, user_id).await?;
        }
        let user = sqlx::query_as::<_, User>(
            "UPDATE users SET status = $3, updated_at = now() WHERE org_id = $1 AND id = $2 RETURNING *",
        )
        .bind(org_id)
        .bind(user_id)
        .bind(status)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("user".into()))?;
        tx.commit().await?;
        Ok(user)
    }

    // ----------------------------------------------------------------- api tokens

    #[allow(clippy::too_many_arguments)]
    pub async fn create_api_token(
        &self,
        org_id: Uuid,
        user_id: Uuid,
        name: &str,
        token_prefix: &str,
        token_hash: &str,
        scopes: &[String],
        expires_at: Option<chrono::DateTime<Utc>>,
    ) -> StoreResult<ApiTokenView> {
        let record = sqlx::query_as::<_, ApiTokenRecord>(
            r#"
            INSERT INTO api_tokens (id, org_id, user_id, name, token_prefix, token_hash, scopes, expires_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING *, (SELECT email FROM users WHERE users.id = user_id) AS user_email
            "#,
        )
        .bind(new_id())
        .bind(org_id)
        .bind(user_id)
        .bind(name)
        .bind(token_prefix)
        .bind(token_hash)
        .bind(scopes)
        .bind(expires_at)
        .fetch_one(&self.pool)
        .await?;
        Ok(record.into())
    }

    pub async fn find_api_token_by_hash(
        &self,
        token_hash: &str,
    ) -> StoreResult<Option<crate::ApiTokenOwner>> {
        Ok(sqlx::query_as::<_, crate::ApiTokenOwner>(
            "SELECT t.*, u.email AS user_email, u.role AS user_role, u.status AS user_status, \
                    u.display_name AS user_display_name \
             FROM api_tokens t JOIN users u ON u.id = t.user_id AND u.org_id = t.org_id \
             WHERE t.token_hash = $1 AND t.revoked_at IS NULL",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Record that the token was used. Written at most once a minute, as a worker
    /// token's use is (#447): every API request authenticates its token, so an
    /// unconditional write put one row update on every request. Returns whether the
    /// row was written.
    pub async fn touch_api_token(&self, id: Uuid) -> StoreResult<bool> {
        let result = sqlx::query(
            "UPDATE api_tokens SET last_used_at = now() WHERE id = $1 \
             AND (last_used_at IS NULL OR last_used_at < now() - interval '60 seconds')",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// API tokens of the organisation; `only_user` restricts the list to one user's tokens.
    pub async fn list_api_tokens(
        &self,
        org_id: Uuid,
        only_user: Option<Uuid>,
    ) -> StoreResult<Vec<ApiTokenView>> {
        let records = sqlx::query_as::<_, ApiTokenRecord>(
            "SELECT t.*, u.email AS user_email FROM api_tokens t JOIN users u ON u.id = t.user_id \
             WHERE t.org_id = $1 AND ($2::uuid IS NULL OR t.user_id = $2) \
             ORDER BY t.created_at DESC",
        )
        .bind(org_id)
        .bind(only_user)
        .fetch_all(&self.pool)
        .await?;
        Ok(records.into_iter().map(Into::into).collect())
    }

    /// Revoke a token; `only_user` limits the revocation to that user's own tokens (a token
    /// of anyone else is reported as not found).
    pub async fn revoke_api_token(
        &self,
        org_id: Uuid,
        token_id: Uuid,
        only_user: Option<Uuid>,
    ) -> StoreResult<ApiTokenView> {
        sqlx::query_as::<_, ApiTokenRecord>(
            "UPDATE api_tokens SET revoked_at = now() WHERE org_id = $1 AND id = $2 \
             AND revoked_at IS NULL AND ($3::uuid IS NULL OR user_id = $3) \
             RETURNING *, (SELECT email FROM users WHERE users.id = user_id) AS user_email",
        )
        .bind(org_id)
        .bind(token_id)
        .bind(only_user)
        .fetch_optional(&self.pool)
        .await?
        .map(Into::into)
        .ok_or_else(|| StoreError::NotFound("api token".into()))
    }

    /// Whether what a request was let in with still holds: the user is active and the
    /// API token, if it was one, neither revoked nor expired. For a response that goes on
    /// after its request was checked (an event stream).
    pub async fn sign_in_holds(
        &self,
        org_id: Uuid,
        user_id: Uuid,
        token_id: Option<Uuid>,
    ) -> StoreResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM users WHERE org_id = $1 AND id = $2 AND status = 'active') \
             AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM api_tokens WHERE id = $3 \
                 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now())))",
        )
        .bind(org_id)
        .bind(user_id)
        .bind(token_id)
        .fetch_one(&self.pool)
        .await?)
    }
}

fn is_unique(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.is_unique_violation())
        .unwrap_or(false)
}

impl Store {
    /// Installation-wide seat count. Licenses are bought per installation, not per org.
    pub async fn count_active_users_installation(&self) -> StoreResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE status = 'active'")
                .fetch_one(&self.pool)
                .await?,
        )
    }
}
