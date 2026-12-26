//! Repository-level visibility predicates (ADR 0011).

use uuid::Uuid;

/// Caller identity used by list queries. Store methods accept `Option<&ResourceAccess>`;
/// `None` means platform/internal access (workers, bootstrap, tests).
#[derive(Debug, Clone)]
pub struct ResourceAccess {
    pub user_id: Uuid,
    /// Org owner/admin: sees every resource.
    pub privileged: bool,
    /// Access-team memberships. Leads are included.
    pub team_ids: Vec<Uuid>,
    /// Strict team isolation: a team-owned resource is visible only to members of its
    /// owning team, whatever its visibility (mirrors `AccessScope::can_view` in the API).
    pub team_isolation: bool,
}

impl ResourceAccess {
    pub fn new(user_id: Uuid, privileged: bool, team_ids: Vec<Uuid>) -> Self {
        Self {
            user_id,
            privileged,
            team_ids,
            team_isolation: false,
        }
    }

    pub fn with_team_isolation(mut self, enabled: bool) -> Self {
        self.team_isolation = enabled;
        self
    }
}

/// The SQL condition for the rows of `alias` the caller may see. `$first` and the three binds
/// after it are what [`binds`] returns: privileged, user id, team ids, team isolation.
///
/// The last arm is ADR 0011's rule that a lead of the owning team sees its private resources,
/// as `AccessScope::can_view` does; with isolation on, the lead is a member and the first
/// branch already holds.
pub(crate) fn visible(alias: &str, first: usize) -> String {
    let (user, teams, isolation) = (first + 1, first + 2, first + 3);
    format!(
        "(${first}::bool OR {alias}.owner_user_id = ${user} \
          OR CASE WHEN ${isolation}::bool AND {alias}.owner_team_id IS NOT NULL \
               THEN {alias}.owner_team_id = ANY(${teams}) \
               ELSE {alias}.visibility = 'org' \
                    OR ({alias}.visibility = 'team' AND {alias}.owner_team_id = ANY(${teams})) \
                    OR EXISTS (SELECT 1 FROM team_members lm WHERE lm.team_id = {alias}.owner_team_id \
                               AND lm.user_id = ${user} AND lm.role = 'lead') END)"
    )
}

/// Bind values for [`visible`], in its order.
pub(crate) fn binds(access: Option<&ResourceAccess>) -> (bool, Uuid, Vec<Uuid>, bool) {
    match access {
        Some(access) => (
            access.privileged,
            access.user_id,
            access.team_ids.clone(),
            access.team_isolation,
        ),
        None => (true, Uuid::nil(), Vec::new(), false),
    }
}
