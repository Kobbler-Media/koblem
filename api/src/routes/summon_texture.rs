//! `POST /api/v1/summon/texture` — what covers a wall, a roof or a floor of a building the game
//! puts up by itself. A picture with its background left in, unlike a summon's.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::AppState;
use crate::routes::oneshot::{image_engine_ready, key_or_auth_gate};
use crate::routes::three_d::err;
use crate::summon_prompts::{self, SummonPrompt};

const BODY_LIMIT: usize = 4 * 1024;
const MATERIAL: &str = "{material}";
const LONGEST: usize = 300;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/summon/texture", post(texture))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TextureRequest {
    material: String,
}

#[derive(Debug, Serialize)]
struct TextureResponse {
    /// Base64 PNG, opaque.
    image_b64: String,
}

fn parse(body: &[u8]) -> Result<TextureRequest, String> {
    let asked: TextureRequest =
        serde_json::from_slice(body).map_err(|e| format!("invalid request: {e}"))?;
    match asked.material.trim().len() {
        1..=LONGEST => Ok(asked),
        _ => Err(format!("material: from 1 to {LONGEST} bytes")),
    }
}

async fn texture(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(refused) = key_or_auth_gate(&state, &headers).await {
        return refused;
    }
    let asked = match parse(&body) {
        Ok(asked) => asked,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e),
    };
    if let Err((status, why)) = image_engine_ready(&state) {
        return err(status, &why);
    }
    let template = summon_prompts::text(&state.db, SummonPrompt::Texture).await;
    let prompt = template.replace(MATERIAL, asked.material.trim());
    match state
        .flito
        .draw(&prompt, u64::from(rand::random::<u32>()))
        .await
    {
        Ok(drawing) => Json(TextureResponse {
            image_b64: base64::engine::general_purpose::STANDARD.encode(&drawing.png),
        })
        .into_response(),
        Err(e) => {
            warn!(error = %e, "texture drawing failed");
            err(StatusCode::BAD_GATEWAY, &format!("drawing: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_material_is_something_short() {
        let long = format!(r#"{{"material": "{}"}}"#, "x".repeat(LONGEST + 1));
        for (body, fine) in [
            (r#"{"material": "mossy stone"}"#, true),
            (r#"{"material": " "}"#, false),
            (r#"{"material": "a", "seed": 1}"#, false),
            (long.as_str(), false),
        ] {
            assert_eq!(parse(body.as_bytes()).is_ok(), fine, "{body}");
        }
    }

    #[test]
    fn the_prompt_has_somewhere_to_put_the_material() {
        assert!(SummonPrompt::Texture.default_body().contains(MATERIAL));
    }
}
