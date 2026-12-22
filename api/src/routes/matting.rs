//! Background-removal (matting) routes. Auth-gated `/remove`, ungated
//! `/health`. flito does the work, via `crate::flito::FlitoClient`.
//!
//! `/remove` accepts EITHER a single raw image body (Content-Type image/*) OR a
//! multipart body with one-or-more repeated `images` file parts (batch). All the
//! tuning knobs ride as query-string params.
//! The response is JSON `{ count, results:[{ url }], generation_id, backend,
//! elapsed_seconds }`: the cutouts are written to the gallery and served from
//! `/api/v1/generations/{id}/file/{n}`, never inlined as base64.
//!
//! That makes gallery storage a hard requirement here, not an option — an id
//! pointing at nothing is worse than a loud 503, so `/remove` refuses before it
//! touches the engine when `generations_dir` is unset.

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bytes::Bytes;
use koblem_client::types::{MattingRemoveResponse, MattingResultImage};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::AppState;
use crate::auth::require_auth;
use crate::flito::{self, MatteOptions};
use crate::routes::tier2_helpers::{
    OutputBytes, collect_multipart_images, generation_file_url, generations_root,
    persist_generation,
};

/// 64 MB body cap — covers a handful of large source images in one batch.
const MATTING_BODY_LIMIT: usize = 64 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/matting/remove", post(remove))
        .route("/api/v1/matting/health", get(health))
        .layer(DefaultBodyLimit::max(MATTING_BODY_LIMIT))
}

/// Query knobs for `/remove`, parsed from the URL. Every field is optional and
/// maps 1:1 onto `MatteOptions`.
#[derive(Debug, Default, Deserialize, Serialize)]
struct RemoveQuery {
    model: Option<String>,
    sensitivity: Option<f32>,
    mask_blur: Option<i32>,
    mask_offset: Option<i32>,
    refine: Option<bool>,
    invert: Option<bool>,
    bg_mode: Option<String>,
    bg_color: Option<String>,
    mask_only: Option<bool>,
}

impl From<RemoveQuery> for MatteOptions {
    fn from(q: RemoveQuery) -> Self {
        MatteOptions {
            model: q.model,
            sensitivity: q.sensitivity,
            mask_blur: q.mask_blur,
            mask_offset: q.mask_offset,
            refine: q.refine,
            invert: q.invert,
            bg_mode: q.bg_mode,
            bg_color: q.bg_color,
            mask_only: q.mask_only,
        }
    }
}

/// `POST /api/v1/matting/remove` — single raw image or multipart batch.
async fn remove(
    State(state): State<AppState>,
    Query(query): Query<RemoveQuery>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    if !state.flito.is_configured() {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "flito service not configured (set FLITO_SERVICE_URL)",
        );
    }
    // The cutouts are delivered as gallery URLs, so refuse now rather than
    // render something with nowhere to live and hand back a dangling id.
    if generations_root(&state, "matting").await.is_none() {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "gallery storage is not configured — set `generations_dir` in Settings; \
             background removal serves its cutouts from the gallery",
        );
    }

    // Snapshot the restorable knobs before `query` is consumed into MatteOptions.
    // The image itself rides in the body and can't be replayed into the form.
    let restore_meta = crate::routes::tier2_helpers::meta_from_request(
        &query,
        &[("had_image_inputs", json!(true))],
    );
    let opts: MatteOptions = query.into();

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let is_multipart = content_type.starts_with("multipart/");

    // Collect the input images: a multipart batch (repeated `images`/`image`
    // file parts) or a single raw body.
    let images: Vec<Bytes> = if is_multipart {
        let mp = match Multipart::from_request(request, &state).await {
            Ok(mp) => mp,
            Err(e) => return err(StatusCode::BAD_REQUEST, &format!("bad multipart: {e}")),
        };
        match collect_multipart_images(mp).await {
            Ok(imgs) if !imgs.is_empty() => imgs.into_iter().map(|(_, bytes)| bytes).collect(),
            Ok(_) => return err(StatusCode::BAD_REQUEST, "no image parts in multipart body"),
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        }
    } else {
        let bytes = match to_bytes(request.into_body(), MATTING_BODY_LIMIT).await {
            Ok(b) => b,
            Err(e) => return err(StatusCode::BAD_REQUEST, &format!("reading body: {e}")),
        };
        if bytes.is_empty() {
            return err(StatusCode::BAD_REQUEST, "empty image body");
        }
        vec![bytes]
    };

    match state.flito.matte(&images, &opts).await {
        Ok(cutouts) => {
            // One file per result, in order — `results[i]` is `outputs[i]`.
            let files: Vec<OutputBytes> = cutouts
                .pngs
                .into_iter()
                .map(|bytes| OutputBytes {
                    ext: "png".to_string(),
                    mime: "image/png".to_string(),
                    kind: "image".to_string(),
                    bytes,
                })
                .collect();
            let Some(generation_id) =
                persist_generation(&state, "matting", "remove", restore_meta, &files).await
            else {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "background removed but saving to the gallery failed — check the configured \
                     directory is writable",
                );
            };
            Json(MattingRemoveResponse {
                count: files.len() as u32,
                results: (0..files.len())
                    .map(|i| MattingResultImage {
                        url: generation_file_url(&generation_id, i),
                    })
                    .collect(),
                backend: cutouts.model,
                elapsed_seconds: Some(cutouts.elapsed_seconds),
                generation_id,
            })
            .into_response()
        }
        Err(e @ (flito::Error::NotConfigured | flito::Error::Disabled)) => {
            err(StatusCode::SERVICE_UNAVAILABLE, &e.to_string())
        }
        Err(flito::Error::Upstream(status, body)) => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            err(code, &format!("flito: {body}"))
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, &format!("flito: {e}")),
    }
}

/// `GET /api/v1/matting/health` — ungated liveness probe (UI bootstrap).
async fn health(State(state): State<AppState>) -> Response {
    let healthy = state.flito.health().await.is_ok_and(|h| h.status == "ok");
    Json(json!({
        "healthy": healthy,
        "configured": state.flito.is_configured(),
    }))
    .into_response()
}

async fn auth_gate(state: &AppState, headers: &HeaderMap) -> Option<Response> {
    if require_auth(&state.db, state.api_key.as_deref(), headers)
        .await
        .is_err()
    {
        return Some(err(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    None
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}
