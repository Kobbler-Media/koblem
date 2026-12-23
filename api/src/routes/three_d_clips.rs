//! `POST /api/v1/3d/animate` — clips for a model that `/api/v1/3d/generate` already made, named by
//! its generation id, so nobody sends a model back.
//!
//! The answer is a GLB with the model's nodes and the clips, without a mesh, for the caller to
//! keep; the `x-clips` header lists them. Nothing is stored here: the same request with the same
//! seed gives the same clips.

use std::collections::BTreeMap;
use std::time::Instant;

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use koblem_client::types::{AnimateModelRequest, ClipEnds, GenerationRow, Motion, RigPart};
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::warn;

use crate::AppState;
use crate::flito::{self, Animate, Clips};
use crate::repositories::{generations, gpu_logs::CreateLog};
use crate::routes::three_d::{SERVICE, auth_gate, err};
use crate::routes::tier2_helpers::{extract_caller, generations_root, log_async};
use crate::summon_prompts::{self, SummonPrompt};

const BODY_LIMIT: usize = 64 * 1024;

// flito's own limits, in bytes; a longer reply of the LLM's is cut to them.
const MAX_CLIPS: usize = 16;
const MAX_NAME: usize = 64;
const MAX_PROMPT: usize = 300;

const MAX_WORDS: usize = 500;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/3d/animate", post(animate))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

async fn animate(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    let mut req = match parse(&body) {
        Ok(req) => req,
        Err(msg) => return err(StatusCode::BAD_REQUEST, &msg),
    };
    let row = match generations::get(&state.db, &req.generation_id).await {
        Ok(Some(row)) if row.service == SERVICE => row,
        Ok(_) => return err(StatusCode::NOT_FOUND, "no such model"),
        Err(e) => {
            warn!(error = %e, "animate: generation lookup failed");
            return err(StatusCode::INTERNAL_SERVER_ERROR, "model lookup failed");
        }
    };
    let filename = match model_file(&row) {
        Ok(name) => name,
        Err(msg) => return err(StatusCode::CONFLICT, msg),
    };
    let Some(root) = generations_root(&state, SERVICE).await else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "gallery storage is not configured",
        );
    };
    let model = match tokio::fs::read(root.join(filename)).await {
        Ok(bytes) => Bytes::from(bytes),
        Err(e) => {
            warn!(error = %e, id = %row.id, "animate: model file missing");
            return err(StatusCode::NOT_FOUND, "the model's file is missing");
        }
    };

    if let Some(text) = req.text.take() {
        match motion_for(&state, req.subject.as_deref(), &text).await {
            Ok((name, motion)) => {
                let name = free_name(&req.animations, name);
                req.animations.insert(name, motion);
            }
            Err(msg) => return err(StatusCode::BAD_GATEWAY, &msg),
        }
    }

    let started = Instant::now();
    let parts: Vec<RigPart> =
        serde_json::from_value(row.request_meta["parts"].clone()).unwrap_or_default();
    let made = state
        .flito
        .animate(
            model,
            &Animate {
                animations: &req.animations,
                hold_poses: req.hold_poses,
                parts: &parts,
                seed: req.seed,
            },
        )
        .await;
    log_async(
        state.db.clone(),
        CreateLog {
            service: SERVICE.to_string(),
            endpoint: "animate".to_string(),
            request_meta: json!({
                "generation_id": row.id,
                "animations": req.animations,
                "hold_poses": req.hold_poses,
            }),
            response_meta: match &made {
                Ok(c) => json!({ "clips": c.clips }),
                Err(e) => json!({ "error": e.to_string() }),
            },
            sample_id: None,
            gate_wait_ms: 0,
            duration_ms: started.elapsed().as_millis() as i64,
            status: if made.is_ok() { 200 } else { 502 },
            caller: extract_caller(&headers),
        },
    );
    match made {
        Ok(clips) => answer(clips),
        Err(flito::Error::Upstream(400, msg)) => err(StatusCode::BAD_REQUEST, &msg),
        Err(e) => err(StatusCode::BAD_GATEWAY, &format!("animate failed: {e}")),
    }
}

fn answer(made: Clips) -> Response {
    let list = ascii_json(&json!(made.clips));
    (
        [
            (header::CONTENT_TYPE.as_str(), "model/gltf-binary"),
            ("x-clips", list.as_str()),
        ],
        made.glb,
    )
        .into_response()
}

/// A header holds ASCII only, and players name things in every script.
fn ascii_json(value: &Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

fn parse(body: &[u8]) -> Result<AnimateModelRequest, String> {
    let mut req: AnimateModelRequest =
        serde_json::from_slice(body).map_err(|e| format!("invalid request: {e}"))?;
    req.text = req
        .text
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    if req.animations.is_empty() && req.text.is_none() && !req.hold_poses {
        return Err("ask for something: animations, text or hold_poses".into());
    }
    if req.animations.len() + usize::from(req.text.is_some()) > MAX_CLIPS {
        return Err(format!("at most {MAX_CLIPS} clips at once"));
    }
    for (name, motion) in &req.animations {
        if name.is_empty() || name.len() > MAX_NAME {
            return Err(format!("animations: names have 1 to {MAX_NAME} bytes"));
        }
        if motion.prompt.trim().is_empty() || motion.prompt.len() > MAX_PROMPT {
            return Err(format!("animations: prompts have 1 to {MAX_PROMPT} bytes"));
        }
    }
    for words in [&req.text, &req.subject].into_iter().flatten() {
        if words.len() > MAX_WORDS {
            return Err(format!("text and subject have at most {MAX_WORDS} bytes"));
        }
    }
    Ok(req)
}

fn model_file(row: &GenerationRow) -> Result<&str, &'static str> {
    if row.request_meta["held"] == json!(true) || row.request_meta["rig"] != json!(true) {
        return Err("the model was made without a skeleton");
    }
    let name = row
        .outputs
        .iter()
        .find(|o| o.kind == "model")
        .map(|o| o.filename.as_str())
        .ok_or("the generation has no model")?;
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        return Err("the generation has no usable model");
    }
    Ok(name)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    name: String,
    prompt: String,
    ends: ClipEnds,
}

async fn motion_for(
    state: &AppState,
    subject: Option<&str>,
    text: &str,
) -> Result<(String, Motion), String> {
    let system = summon_prompts::text(&state.db, SummonPrompt::Motion).await;
    let (_lease, reply) = state
        .llama
        .chat_completion_json(&llm_body(&system, subject, text))
        .await
        .map_err(|e| {
            warn!(error = %e, "emote: llm call failed");
            format!("llm: {e}")
        })?;
    let content = reply
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    read_line(content).inspect_err(|e| warn!(error = %e, "emote: unusable model reply"))
}

fn llm_body(system: &str, subject: Option<&str>, text: &str) -> Value {
    let figure = subject.map(str::trim).filter(|s| !s.is_empty());
    json!({
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": format!(
                "The figure: {}\nThe player: {text}",
                figure.unwrap_or("not known"),
            )},
        ],
        "max_tokens": 200,
        "temperature": 0.4,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "paperworld_emote",
                "strict": true,
                "schema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "name": {"type": "string"},
                        "prompt": {"type": "string"},
                        "ends": {"type": "string", "enum": ["rest", "loop"]},
                    },
                    "required": ["name", "prompt", "ends"],
                },
            },
        },
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

fn read_line(content: &str) -> Result<(String, Motion), String> {
    let value = crate::think::extract_json_payload(content, None)
        .ok_or_else(|| "model reply was not JSON".to_string())?;
    let line: Line =
        serde_json::from_value(value).map_err(|e| format!("model reply was off-schema: {e}"))?;
    let (name, prompt) = (cut(&line.name, MAX_NAME), cut(&line.prompt, MAX_PROMPT));
    if prompt.is_empty() {
        return Err("model reply had no movement in it".into());
    }
    let name = if name.is_empty() { "Emote" } else { name };
    Ok((
        name.to_string(),
        Motion {
            prompt: prompt.to_string(),
            ends: line.ends,
        },
    ))
}

fn cut(text: &str, bytes: usize) -> &str {
    let text = text.trim();
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim_end()
}

/// The caller's own clips keep their names, so the LLM's gives way.
fn free_name(taken: &BTreeMap<String, Motion>, name: String) -> String {
    if !taken.contains_key(&name) {
        return name;
    }
    let base = cut(&name, MAX_NAME - 3);
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|n| !taken.contains_key(n))
        .unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use koblem_client::types::{ClipInfo, GenerationOutput};

    fn motion(prompt: &str) -> Motion {
        Motion {
            prompt: prompt.into(),
            ends: ClipEnds::Rest,
        }
    }

    fn row(meta: Value, filename: &str) -> GenerationRow {
        GenerationRow {
            id: "gen-1".into(),
            service: SERVICE.into(),
            endpoint: "image_to_rig".into(),
            request_meta: meta,
            outputs: vec![GenerationOutput {
                filename: filename.into(),
                mime: "model/gltf-binary".into(),
                size_bytes: 1,
                kind: "model".into(),
            }],
            title: None,
            created_at: "2026-12-24T00:00:00Z".into(),
        }
    }

    #[test]
    fn a_request_has_to_ask_for_something_flito_would_take() {
        let ok = |body: Value| parse(body.to_string().as_bytes());
        assert!(ok(json!({"generation_id": "g"})).is_err());
        assert!(ok(json!({"generation_id": "g", "text": "  "})).is_err());
        assert!(ok(json!({"generation_id": "g", "hold_poses": true})).is_ok());
        assert!(ok(json!({"generation_id": "g", "text": "dance"})).is_ok());
        assert!(ok(json!({"generation_id": "g", "text": "x".repeat(501)})).is_err());
        assert!(ok(json!({"generation_id": "g", "animations": {"bow": {"prompt": " "}}})).is_err());
        let many: BTreeMap<String, Motion> =
            (0..16).map(|n| (n.to_string(), motion("m"))).collect();
        assert!(ok(json!({"generation_id": "g", "animations": many})).is_ok());
        assert!(ok(json!({"generation_id": "g", "animations": many, "text": "dance"})).is_err());
    }

    #[test]
    fn only_a_rigged_model_can_be_animated() {
        assert_eq!(model_file(&row(json!({"rig": true}), "a.glb")), Ok("a.glb"));
        assert!(model_file(&row(json!({"rig": false}), "a.glb")).is_err());
        assert!(model_file(&row(json!({"rig": true, "held": true}), "a.glb")).is_err());
        assert!(model_file(&row(json!({"rig": true}), "../a.glb")).is_err());
    }

    #[test]
    fn the_llms_line_is_cut_to_what_flito_takes() {
        let long = "é".repeat(200);
        let content = json!({"name": long, "prompt": long, "ends": "loop"}).to_string();
        let (name, motion) = read_line(&content).unwrap();
        assert_eq!(name.len(), MAX_NAME);
        assert_eq!(motion.prompt.len(), MAX_PROMPT);
        assert_eq!(motion.ends, ClipEnds::Loop);
        assert!(read_line(r#"{"name": "Bow", "prompt": "", "ends": "rest"}"#).is_err());
        assert!(read_line("I would rather not").is_err());
    }

    #[test]
    fn a_name_in_use_gets_a_number() {
        let taken = BTreeMap::from([
            ("Dance".to_string(), motion("a")),
            ("Dance 2".to_string(), motion("b")),
        ]);
        assert_eq!(free_name(&taken, "Bow".into()), "Bow");
        assert_eq!(free_name(&taken, "Dance".into()), "Dance 3");
    }

    #[test]
    fn the_clip_list_fits_a_header_whatever_the_names() {
        let resp = answer(Clips {
            glb: Bytes::from_static(b"glTF"),
            clips: vec![ClipInfo {
                name: "踊る 🕺".into(),
                seconds: 2.6,
                loops: false,
                still: false,
            }],
        });
        assert_eq!(resp.status(), StatusCode::OK);
        let header = resp.headers()["x-clips"].to_str().unwrap();
        let clips: Vec<ClipInfo> = serde_json::from_str(header).unwrap();
        assert_eq!(clips[0].name, "踊る 🕺");
    }
}
