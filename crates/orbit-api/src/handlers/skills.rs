use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::Deserialize;
use uuid::Uuid;

use orbit_domain::{is_valid_slug, ValidationIssue};
use orbit_security::{AuthContext, Permission};
use orbit_store::Skill;

use crate::audit;
use crate::error::ApiError;
use crate::paging::{Page, PageQuery};
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateSkillRequest {
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub description: String,
    pub content: String,
    #[serde(default)]
    pub files: serde_json::Value,
    /// Command-line tool slugs the skill needs on the worker (ADR 0018).
    #[serde(default)]
    pub required_tools: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSkillRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub files: Option<serde_json::Value>,
    #[serde(default)]
    pub required_tools: Option<Vec<String>>,
    /// The version the caller saw. When the skill has moved on, the save is refused
    /// with 409 instead of overwriting the newer content.
    #[serde(default)]
    pub expected_version: Option<i32>,
}

#[utoipa::path(get, path = "/api/v1/skills", tag = "skills", params(PageQuery), responses((status = 200, body = Page<Skill>)))]
pub async fn list_skills(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<Skill>>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let skills = state
        .store
        .list_skills(auth.org_id, Some(&access.store_access()))
        .await?;
    Ok(Json(Page::from_vec(skills, &query, 100)?))
}

#[utoipa::path(post, path = "/api/v1/skills", tag = "skills", params(crate::handlers::sharing::NewItemAccess), request_body = CreateSkillRequest, responses((status = 201, body = Skill)))]
pub async fn create_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    new_access: crate::handlers::sharing::NewItemAccess,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateSkillRequest>,
) -> Result<(StatusCode, Json<Skill>), ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let new_access = new_access.checked(&state, &auth).await?;
    validate_skill(
        &body.slug,
        &body.name,
        &body.content,
        &body.files,
        &body.required_tools,
    )?;
    let skill = new_access
        .store
        .create_skill_by(
            auth.org_id,
            Some(auth.user_id),
            body.slug.trim(),
            body.name.trim(),
            body.description.trim(),
            &body.content,
            &body.files,
            &body.required_tools,
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "skill.created",
        Some("skill"),
        Some(skill.id),
        new_access.audited(serde_json::json!({ "name": skill.name, "slug": skill.slug })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(skill)))
}

#[utoipa::path(get, path = "/api/v1/skills/{skill_id}", tag = "skills", responses((status = 200, body = crate::dto::SkillView)))]
pub async fn get_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(skill_id): Path<Uuid>,
) -> Result<Json<crate::dto::SkillView>, ApiError> {
    auth.require(Permission::AgentsRead)?;
    let skill = state.store.get_skill(auth.org_id, skill_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_view(
        "skill",
        skill.owner_user_id,
        skill.owner_team_id,
        &skill.visibility,
    )?;
    Ok(Json(crate::dto::SkillView {
        can_manage: access.can_manage(skill.owner_user_id, skill.owner_team_id),
        can_use: access.can_use(skill.owner_user_id, skill.owner_team_id, &skill.visibility),
        skill,
    }))
}

#[utoipa::path(patch, path = "/api/v1/skills/{skill_id}", tag = "skills", request_body = UpdateSkillRequest, responses((status = 200, body = Skill)))]
pub async fn update_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(skill_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateSkillRequest>,
) -> Result<Json<Skill>, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let existing = state.store.get_skill(auth.org_id, skill_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "skill",
        existing.owner_user_id,
        existing.owner_team_id,
        &existing.visibility,
    )?;
    // The name rule of create: one left blank or over the limit used to be stored.
    if let Some(issue) = body.name.as_deref().and_then(skill_name_issue) {
        return Err(ApiError::validation(vec![issue]));
    }
    if let Some(content) = &body.content {
        if content.trim().is_empty() {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "content",
                "SKILL.md content is required",
            )]));
        }
    }
    if let Some(files) = &body.files {
        validate_files(files).map_err(ApiError::validation)?;
    }
    if let Some(tools) = &body.required_tools {
        validate_required_tools(tools)?;
    }
    let current = crate::changes::SkillContent::from(&existing);
    let name = body.name.as_deref().map(str::trim);
    let changes_content = name.is_some_and(|name| name != current.name)
        || body
            .description
            .as_deref()
            .is_some_and(|text| text != current.description)
        || body
            .content
            .as_deref()
            .is_some_and(|text| text != current.content)
        || body
            .files
            .as_ref()
            .is_some_and(|files| *files != current.files)
        || body
            .required_tools
            .as_ref()
            .is_some_and(|tools| *tools != current.required_tools);
    if !changes_content {
        return Ok(Json(existing));
    }
    // A new skill version changes what agents using it do; under a review policy it is
    // proposed instead (#86).
    crate::changes::require_direct_change(&state, &auth, "skills").await?;
    let (skill, _) = state
        .store
        .update_skill_versioned(
            auth.org_id,
            skill_id,
            Some(auth.user_id),
            &orbit_store::SkillChange {
                name,
                description: body.description.as_deref(),
                content: body.content.as_deref(),
                files: body.files.as_ref(),
                required_tools: body.required_tools.as_deref(),
            },
            body.expected_version,
        )
        .await?;
    audit::record(
        &state,
        &auth,
        "skill.updated",
        Some("skill"),
        Some(skill.id),
        serde_json::json!({ "name": skill.name, "version": skill.version }),
    )
    .await;
    Ok(Json(skill))
}

#[utoipa::path(delete, path = "/api/v1/skills/{skill_id}", tag = "skills", responses((status = 204)))]
pub async fn delete_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(skill_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::AgentsWrite)?;
    let existing = state.store.get_skill(auth.org_id, skill_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "skill",
        existing.owner_user_id,
        existing.owner_team_id,
        &existing.visibility,
    )?;
    state.store.delete_skill(auth.org_id, skill_id).await?;
    audit::record(
        &state,
        &auth,
        "skill.deleted",
        Some("skill"),
        Some(skill_id),
        serde_json::json!({ "name": existing.name, "slug": existing.slug }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Tool slugs a skill may require: ones a worker can report (ADR 0018).
pub(crate) fn validate_required_tools(tools: &[String]) -> Result<(), ApiError> {
    let issues: Vec<ValidationIssue> = orbit_domain::required_tools_issues(tools)
        .into_iter()
        .map(|message| ValidationIssue::new("requiredTools", message))
        .collect();
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(issues))
    }
}

/// A skill name is 1 to [`orbit_domain::MAX_NAME_CHARS`] characters, ignoring
/// surrounding whitespace.
fn skill_name_issue(name: &str) -> Option<ValidationIssue> {
    let name = name.trim();
    (name.is_empty() || name.chars().count() > orbit_domain::MAX_NAME_CHARS).then(|| {
        ValidationIssue::new(
            "name",
            format!(
                "name must be 1..={} characters",
                orbit_domain::MAX_NAME_CHARS
            ),
        )
    })
}

pub(crate) fn validate_skill(
    slug: &str,
    name: &str,
    content: &str,
    files: &serde_json::Value,
    required_tools: &[String],
) -> Result<(), ApiError> {
    let mut issues = Vec::new();
    issues.extend(
        orbit_domain::required_tools_issues(required_tools)
            .into_iter()
            .map(|message| ValidationIssue::new("requiredTools", message)),
    );
    if !is_valid_slug(slug) {
        issues.push(ValidationIssue::new(
            "slug",
            "lowercase letters, digits, - or _",
        ));
    }
    issues.extend(skill_name_issue(name));
    if content.trim().is_empty() {
        issues.push(ValidationIssue::new(
            "content",
            "SKILL.md content is required",
        ));
    }
    if let Err(report) = validate_files(files) {
        issues.extend(report);
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(issues))
    }
}

fn validate_files(files: &serde_json::Value) -> Result<(), Vec<ValidationIssue>> {
    let mut issues = Vec::new();
    if files.is_null() {
        return Ok(());
    }
    let Some(map) = files.as_object() else {
        return Err(vec![ValidationIssue::new(
            "files",
            "files must be an object of path → content",
        )]);
    };
    if map.len() > 50 {
        issues.push(ValidationIssue::new("files", "at most 50 files per skill"));
    }
    let allowed_script_exts = [".sh", ".bash", ".py", ".js", ".ts", ".rb", ".pl", ".go"];
    let mut script_bytes = 0usize;
    for (path, value) in map {
        let safe = !path.starts_with('/')
            && !path.contains("..")
            && !path.contains('\\')
            && path.len() <= 200
            && value.as_str().is_some();
        if !safe {
            issues.push(ValidationIssue::new(
                format!("files.{path}"),
                "use a relative file path with string content",
            ));
            continue;
        }
        // The instructions and the settings of the skill are stored and reviewed on their
        // own; a bundled file with their name would take their place in the workspace.
        let plain = path.trim_start_matches("./").replace("//", "/");
        if plain.eq_ignore_ascii_case("SKILL.md") || plain.eq_ignore_ascii_case("skill.yaml") {
            issues.push(ValidationIssue::new(
                format!("files.{path}"),
                "this name is reserved; edit the skill's own content instead",
            ));
            continue;
        }
        let is_script = path.starts_with("scripts/") || path.contains("/scripts/");
        if is_script {
            let has_allowed_ext = allowed_script_exts.iter().any(|ext| path.ends_with(ext));
            if !has_allowed_ext {
                issues.push(ValidationIssue::new(
                    format!("files.{path}"),
                    format!(
                        "scripts must have an allowed extension: {}",
                        allowed_script_exts.join(", ")
                    ),
                ));
            }
            if let Some(content) = value.as_str() {
                let bytes = content.len();
                if bytes > 100_000 {
                    issues.push(ValidationIssue::new(
                        format!("files.{path}"),
                        "script must be <= 100KB",
                    ));
                }
                script_bytes += bytes;
            }
        }
    }
    if script_bytes > 1_000_000 {
        issues.push(ValidationIssue::new(
            "files",
            "total script content must be <= 1MB",
        ));
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

/// Lowercase portal slug used by the guided composer for a new skill name.
pub fn slugify_skill(name: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "skill".into()
    } else {
        slug.chars().take(60).collect()
    }
}
