use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use tracing::warn;

use crate::AppState;
use crate::auth::require_auth;
use crate::repositories::prompt_templates as repo;
use crate::summon_prompts::{MEDIA_KIND, SummonPrompt};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/settings/summon-prompts", get(list))
        .route(
            "/api/v1/settings/summon-prompts/{slot}",
            put(save).delete(reset),
        )
}

#[derive(Serialize)]
struct SummonPromptEntry {
    slot: &'static str,
    label: &'static str,
    description: &'static str,
    body: String,
    default_body: &'static str,
    is_overridden: bool,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    updated_at: Option<OffsetDateTime>,
}

#[derive(Deserialize)]
struct SaveBody {
    body: String,
}

async fn list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if require_auth(&state.db, state.api_key.as_deref(), &headers)
        .await
        .is_err()
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut entries = Vec::new();
    for prompt in SummonPrompt::ALL {
        let row = match repo::get_template(&state.db, MEDIA_KIND, prompt.slot()).await {
            Ok(row) => row,
            Err(e) => return database_error(&e, prompt),
        };
        let updated_at = row.as_ref().map(|r| r.updated_at);
        entries.push(SummonPromptEntry {
            slot: prompt.slot(),
            label: prompt.label(),
            description: prompt.description(),
            is_overridden: row.is_some(),
            body: row.map_or_else(|| prompt.default_body().to_string(), |r| r.body),
            default_body: prompt.default_body(),
            updated_at,
        });
    }
    Json(entries).into_response()
}

async fn save(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slot): Path<String>,
    Json(payload): Json<SaveBody>,
) -> Response {
    if require_auth(&state.db, state.api_key.as_deref(), &headers)
        .await
        .is_err()
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let (prompt, body) = match checked(&slot, &payload.body) {
        Ok(ok) => ok,
        Err((status, msg)) => return err(status, msg),
    };
    match repo::upsert_template(&state.db, MEDIA_KIND, prompt.slot(), body).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => database_error(&e, prompt),
    }
}

async fn reset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slot): Path<String>,
) -> Response {
    if require_auth(&state.db, state.api_key.as_deref(), &headers)
        .await
        .is_err()
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(prompt) = SummonPrompt::from_slot(&slot) else {
        return err(StatusCode::NOT_FOUND, UNKNOWN);
    };
    match repo::delete_template(&state.db, MEDIA_KIND, prompt.slot()).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => database_error(&e, prompt),
    }
}

const UNKNOWN: &str = "unknown summon prompt";

fn checked<'a>(
    slot: &str,
    body: &'a str,
) -> Result<(SummonPrompt, &'a str), (StatusCode, &'static str)> {
    let prompt = SummonPrompt::from_slot(slot).ok_or((StatusCode::NOT_FOUND, UNKNOWN))?;
    let body = body.trim();
    if body.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "the text must not be empty; reset it to go back to the default",
        ));
    }
    Ok((prompt, body))
}

fn database_error(e: &sqlx::Error, prompt: SummonPrompt) -> Response {
    warn!(error = %e, slot = prompt.slot(), "summon prompt storage failed");
    err(StatusCode::INTERNAL_SERVER_ERROR, "database error")
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_prompt_with_words_in_it_is_saved() {
        assert_eq!(
            checked("image_rules", "  on white \n"),
            Ok((SummonPrompt::ImageRules, "on white"))
        );
        assert_eq!(
            checked("image_rules", " \n").unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            checked("system", "on white").unwrap_err().0,
            StatusCode::NOT_FOUND
        );
    }
}
