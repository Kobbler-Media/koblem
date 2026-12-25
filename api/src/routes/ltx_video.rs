//! The video job routes every H3 render is polled through, and the two prompt-writing routes the
//! Director drafts with. Auth-gated.
//!
//! The `/api/v1/ltx-video` prefix is historical: LTX itself is gone, and nothing here renders. H3
//! submits through `routes::minimax_h3` and `routes::ltx_director`; its poll, media and cancel URLs
//! live here, over the shared `ltx_jobs` store.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::Engine as _;
use bytes::Bytes;
use koblem_client::types::{
    Job as QueueJob, JobKind, JobState, LtxPromptFromLlmRequest, LtxPromptFromLlmResponse,
    LtxPromptImage, LtxScriptFromLlmRequest, LtxScriptFromLlmResponse, VideoJobListResponse,
    VideoJobState, VideoJobStatus,
};
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::require_auth;
use crate::director_assets::AssetJson;
use crate::routes::engine_cancel;
use crate::routes::ltx_prompting;

/// 256 MB body cap — the drafting routes carry the shot frames and story references inline once
/// their `asset:<hash>` refs are resolved.
const LTX_BODY_LIMIT: usize = 256 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/ltx-video/script-from-llm", post(script_from_llm))
        .route("/api/v1/ltx-video/prompt-from-llm", post(prompt_from_llm))
        .route("/api/v1/ltx-video/cancel", post(cancel_current))
        // Async job model: submit returns 202 + {job_id}; the browser polls status and
        // re-fetches the finished clip, surviving disconnect/navigation/reconnect.
        .route("/api/v1/ltx-video/jobs", get(list_jobs))
        .route("/api/v1/ltx-video/jobs/{id}", get(job_status))
        .route("/api/v1/ltx-video/jobs/{id}/media", get(job_media))
        // Progressive per-segment delivery: each finished shot, served the instant the engine
        // emits it (before the stitched clip), so the Director can preview shots live.
        .route("/api/v1/ltx-video/jobs/{id}/segments/{n}", get(job_segment))
        .layer(DefaultBodyLimit::max(LTX_BODY_LIMIT))
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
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

/// `POST /api/v1/ltx-video/cancel` — stop the Director's live render NOW, or drop the next one
/// queued.
///
/// 🔴 Through the DISPATCHER, never straight at the engine. The dispatcher owns the run, so it is
/// the only thing that can stop it AND file the terminal state; reaching past it leaves a row
/// `running` with nothing running.
async fn cancel_current(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    let Some(row) = engine_cancel::current(&state, |j| matches!(j.kind, JobKind::H3)).await
    else {
        return err(StatusCode::NOT_FOUND, "no render is running or waiting");
    };
    engine_cancel::cancel_row(&state, &row).await
}

/// The H3 context a drafting request carries beside the shared koblibs body.
///
/// A `#[serde(flatten)]` envelope rather than new fields on the shared wire types, deliberately:
/// `LtxScriptFromLlmRequest` / `LtxPromptFromLlmRequest` live in koblibs and are shared with
/// every consumer, so widening them is a cross-repo change.
#[derive(Debug, serde::Deserialize)]
struct H3Envelope<T> {
    /// H3 only: the references for this GENERATION, in the order the runner will add them.
    ///
    /// Order matters more than it looks: the runner assigns `<Picture i>` / `<Video k>` /
    /// `<Audio j>` ordinals per kind in pipeline add-order (images, then videos with their enabled
    /// soundtrack numbered first, then standalone audio), and the prompt addresses a reference by
    /// the exact label the conditioner emitted. A reordered list addresses the wrong asset and
    /// still renders something plausible. Scope is the generation, not the shot — one WanGP
    /// `generate` call builds one reference presentation for all of its shots.
    #[serde(default)]
    h3_references: Vec<crate::routes::h3_prompting::H3RefBrief>,
    /// H3 only: does this shot pin a CLOSING frame as well as an opener (`fl2va`'s `end_image`)?
    #[serde(default)]
    h3_end_image: bool,
    /// H3 only: the duration of the whole GENERATION this shot belongs to, already snapped to the
    /// engine's frame grid.
    ///
    /// 🔴 Not a duplicate of the request's own `seconds`, and both numbers are correct for their own
    /// job. `seconds` is THIS SHOT's length — the editor's slider, what the shot occupies inside the
    /// pack, what the listing shows — and it stays exactly as it was. The prompt's arithmetic is the
    /// GENERATION's: every `MM:SS.mmm` cut time in a body is absolute from the start of the
    /// generation and the alignment line's `S.SS` is the generation's end (`GUIDE-base:86`), so a
    /// writer handed 5 seconds for a 15-second, 3-shot generation places all of its cuts inside the
    /// first third and the rest of the pack has nowhere to go.
    ///
    /// Absent ⇒ fall back to `seconds`. An older client sends nothing, and a caller that does no
    /// packing has a generation of exactly one shot, where the two numbers are the same number.
    #[serde(default)]
    h3_generation_seconds: Option<f64>,
    /// H3 only: how many `[Shot N]` bodies that generation holds.
    ///
    /// 🔴 The writer must be TOLD this rather than left to infer it. The reply's `shots[]` is mapped
    /// back onto the packed shots by POSITION, so a generation that returns two bodies for three
    /// shots does not lose the third quietly — it slides body 2 onto shot 2's neighbour and writes
    /// over the wrong one. Absent ⇒ the writer chooses its own cuts, which is right for a caller
    /// with no pack and wrong for one with a pack.
    #[serde(default)]
    h3_shot_count: Option<u32>,
    /// H3 only: 0-based index, within that generation, of the shot the user is editing.
    ///
    /// 0-based because it indexes the pack; the writer reads the 1-based `[Shot N]` tag, and
    /// `h3_prompting::cut_plan_facts` does the one conversion. Its whole purpose is to be stated
    /// ALONGSIDE the shot count: which shot the change is about, and that every other body still
    /// comes back in order.
    #[serde(default)]
    h3_shot_focus: Option<u32>,
    /// H3 only: the audio intent the planner heard for this shot, to be expanded into the prompt's
    /// audio block rather than re-invented.
    #[serde(default)]
    h3_audio: Option<String>,
    /// H3 only: the shot's aspect, as a phrase for the prompt's spec line ("16:9 landscape").
    #[serde(default)]
    aspect: Option<String>,
    /// H3 only: does anything appear on screen as text? Gates the one-line on-screen-text rule
    /// (visible copy in `"double quotes"`, verbatim, untranslated) — a shot with none must not be
    /// invited to add any.
    #[serde(default)]
    on_screen_text: bool,
    /// H3 only: where the song's voice falls, in each generation's OWN LOCAL seconds.
    ///
    /// 🔴 One entry per generation IN RENDER ORDER on the batch path (`script-from-llm`), and
    /// exactly one entry — describing this shot's own generation — on the single path
    /// (`prompt-from-llm`), where anything past the first is ignored. See
    /// `h3_prompting::H3VocalLane` for why an empty `spans` is a measurement and an absent lane is
    /// not, and for the local-clock rule the caller has to convert onto.
    ///
    /// Absent ⇒ the writer keeps the `speech_in_shot` boolean it has always had. One field for both
    /// routes because they share this envelope, and because giving the two shapes different names
    /// is how a client ends up sending the wrong one to the wrong route.
    #[serde(default)]
    h3_vocal_lanes: Vec<crate::routes::h3_prompting::H3VocalLane>,
    /// H3 only, OPT-IN: the project song's asset hash, so the writer can HEAR this generation's
    /// slice of it. See [`song_slice_for_writer`].
    ///
    /// 🔴 **The BARE 64-hex hash, deliberately not an `asset:<hash>` ref.** `AssetJson` walks the
    /// whole body and rewrites every `asset:` string into the base64 of its bytes, which for an 8 MB
    /// song means an 11 MB `String` allocated inside a request that only wants ~14 s out of the
    /// middle of it. Dropping the prefix keeps the field invisible to that walk — the same
    /// exemption `stage_refs` gives the delivery soundtrack, and for the same reason: this is not a
    /// reference the model receives, it is a file koblem reads.
    #[serde(default)]
    h3_song_asset: Option<String>,
    /// H3 only: where this generation's slice starts IN THE SONG, seconds.
    ///
    /// 🔴 `H3AudioSlice::song_offset_seconds`, never `delivered_at_seconds` — the two are one trim
    /// frame apart and koblem's own `offsets=[…]` log line prints the second one. The caller takes
    /// it from `h3_plan_soundtrack` / `planSoundtrack` rather than re-deriving it; two hand-rolled
    /// copies of that arithmetic have silently drifted before.
    #[serde(default)]
    h3_song_offset_seconds: Option<f64>,
    /// H3 only: how many seconds of song this generation is conditioned on.
    #[serde(default)]
    h3_song_slice_seconds: Option<f64>,
    /// The author's brief for the WHOLE video, verbatim — the auto-direct brief.
    ///
    /// 🔴 The per-render writer used to be handed the planner's one-liner and nothing of the brief,
    /// so whatever the planner dropped was gone for good. Named `project_brief`, not `brief`,
    /// because this envelope flattens over `LtxScriptFromLlmRequest`, which owns a `brief` of its
    /// own, and serde hands a flattened field to the OUTER struct first.
    #[serde(default)]
    project_brief: Option<String>,
    #[serde(flatten)]
    inner: T,
}

/// `POST /api/v1/ltx-video/script-from-llm` — expand a brief into N director prompts.
///
/// `AssetJson`: the opening frame and any story references arrive as `asset:<hash>` refs from a
/// saved Director document.
async fn script_from_llm(
    State(state): State<AppState>,
    headers: HeaderMap,
    AssetJson(mut body): AssetJson<H3Envelope<LtxScriptFromLlmRequest>>,
) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    let aspect = body.aspect.clone();
    let h3_references = body.h3_references.clone();
    let h3_vocal_lanes = std::mem::take(&mut body.h3_vocal_lanes);
    let req = body.inner;
    let n = req.n_segments.clamp(1, 24);
    let secs = req.seconds_per_segment.unwrap_or(4.0).max(1.0);
    // The length the unit will ACTUALLY render at. H3's grid is coarse (17 frames ≈ 0.71 s) and the
    // prompt carries its own `MM:SS.mmm` cut times, so a writer given the authored number places
    // cuts past the end of the generation.
    let secs = crate::routes::ltx_director::h3_snapped_seconds(secs);
    let image = req
        .image
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let brief = req.brief.trim();
    if brief.is_empty() && image.is_none() {
        return err(StatusCode::BAD_REQUEST, "brief or image is required");
    }

    let story = req.story.clone().unwrap_or_default();
    let mut system = crate::routes::h3_prompting::script_system_prompt(
        n,
        Some(secs),
        aspect.as_deref(),
        &h3_references,
        &req.cast,
        // 🔴 The one writer that decides the standing `<Audio N>` sentence for EVERY generation in
        // a single turn, and until 2026-08-14 the one writer never told whether anyone sings.
        &h3_vocal_lanes,
    );
    if !story.is_empty() {
        system = format!("{} {system}", ltx_prompting::story_context_block(&story));
        if ltx_prompting::story_has_images(&story) {
            system.push_str(
                " The attached reference images define the established characters/look — MATCH \
                 them; they are canon.",
            );
        }
    }

    let mut user = format!(
        "Write the {n} generations in order, one complete prompt block each. Each runs about \
         {secs:.0}s unless the brief below gives its own length."
    );
    if !brief.is_empty() {
        user.push_str(&format!("\nBrief: {brief}"));
    } else {
        user.push_str(
            "\nThere is no written brief — base the shots entirely on the attached opening frame.",
        );
    }

    // i2v: send the frame as an image_url content part, exactly as routes/images.rs feeds the
    // VL model. t2v with no canon images sends plain text. Story reference images (canon
    // characters/mood) ride along after the opening frame.
    let story_images = ltx_prompting::story_context_images(&story);
    let user_content = if image.is_none() && story_images.is_empty() {
        json!(user)
    } else {
        let mut parts: Vec<Value> = vec![json!({"type": "text", "text": user})];
        if let Some(b64) = image {
            parts.push(json!({"type": "image_url", "image_url": {"url": as_data_uri(b64)}}));
        }
        parts.extend(story_images);
        Value::Array(parts)
    };
    let mut body = json!({
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user_content},
        ],
        "max_tokens": (n * 320).max(1024),
        "temperature": 0.7,
    });
    crate::sampling::apply_sampling(&state.db, "sampling_ltx_video", &mut body).await;
    // 🔴 An H3 entry is a whole block, ~1,800 tokens at the cap. The old 320 a unit was a fifth of
    // one, so every block after the first came back cut off — and a cut-off block still parses,
    // stores and renders without whatever fell off its end. The Director no longer writes H3 here
    // (it drafts one render per call); this keeps the other callers whole.
    let per_unit = crate::routes::h3_prompting::H3_BLOCK_ANSWER_TOKENS;
    crate::director_think::enable(&mut body, &state.llama, (n * per_unit).max(1024));
    let text = match state
        .llama
        .chat_completion_json_logged(&body, &state.db, "ltx_prompt_from_llm")
        .await
    {
        Ok((_permit, resp)) => resp
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        Err(e) => return err(StatusCode::BAD_GATEWAY, &format!("llm: {e}")),
    };
    // H3's unit is a GENERATION and its reply unit is now the FINISHED SCHEMA BLOCK — the model
    // writes the artifact and `web/src/lib/director/h3-block.ts` reads it, instead of the model
    // filling in our editor's JSON shape. `parse_generations` splits the blocks on
    // `h3_prompting::GENERATION_SEPARATOR` and still accepts the retired JSON envelopes, so a
    // rollout has both live. A model that ignored the contract entirely and sent prose still comes
    // back through `parse_shots`, so the surface never returns nothing.
    let gens = crate::routes::h3_prompting::parse_generations(&text, n as usize);
    let segments = if gens.is_empty() {
        ltx_prompting::parse_shots(&text, n as usize)
    } else {
        gens
    };
    // ⚠️ The typed draft carrier, kept alive but **normally empty now**. A block does not parse as
    // an `H3PromptDraft`, so the all-or-nothing gate below leaves this vector empty and the client
    // reads `segments[i]` as a block instead (`h3-llm.ts::h3DraftFrom`, carrier 4). It stays
    // because a saved project, an older koblem and a model that still answers in the retired JSON
    // shape all put something here, and dropping it would turn a graceful degradation into lost
    // work.
    //
    // ALL-OR-NOTHING: populated only when every generation parsed, so a reader never has to work
    // out whether entry 3 is missing or merely index 3 of a shorter list.
    let parsed: Vec<koblem_client::types::H3PromptDraft> = segments
        .iter()
        .filter_map(|s| serde_json::from_str::<koblem_client::types::H3PromptDraft>(s).ok())
        .filter(|d| !d.is_empty())
        .collect();
    let h3_generations = if parsed.len() == segments.len() {
        parsed
    } else {
        Vec::new()
    };
    Json(LtxScriptFromLlmResponse {
        segments,
        h3_generations,
    })
    .into_response()
}

/// The USER turn of a single draft / rework / rewrite.
///
/// The unit is a GENERATION — one prompt block holding 1-N `[Shot N]` cuts. This asks for the
/// generation's block and states NO reply shape: `h3_prompting::block_contract` already stated it
/// exactly, and a second, vaguer statement of it in the user turn is how a writer ends up posting
/// prose where a block belongs.
///
/// `gist_only` is deliberately NOT here: summarising a shot in one plain sentence stays inline at
/// its call site.
fn draft_user_turn(instruction: Option<&str>, rewrite: Option<&str>, idea: &str) -> String {
    if let Some(instr) = instruction {
        // Rework: apply a directed change. With an existing prompt, revise in place; otherwise write
        // fresh toward the instruction. Either way, only touch what the change calls for.
        return match rewrite.or((!idea.is_empty()).then_some(idea)) {
            Some(base) => format!(
                "Revise this generation to apply the requested change. Keep everything the change \
                 does NOT touch — the subjects' identity and look, the setting, the shots and their \
                 cut times, and continuity with the neighbouring generations. Change only what the \
                 instruction asks.\n\nChange to apply: {instr}\n\nThe generation as it stands:\n\
                 {base}"
            ),
            None => format!(
                "Write the prompt block for this generation, following this direction: {instr}"
            ),
        };
    }
    if let Some(rw) = rewrite {
        return format!(
            "Rewrite this generation. Keep the same scene, subjects, action and intent, and the \
             same shots in the same order, but vary the wording, framing and detail for a fresh \
             take:\n{rw}"
        );
    }
    if idea.is_empty() {
        String::from("Write the prompt block for this generation.")
    } else {
        format!("Turn this idea into this generation's prompt block:\n{idea}")
    }
}

/// `POST /api/v1/ltx-video/prompt-from-llm` — write ONE generation's prompt block (the "draft"
/// buttons in the Director), or summarise a shot in a sentence (`gist_only`). Image-aware: the
/// pinned frames and references ride as VL `image_url` parts with positional labels.
///
/// `AssetJson`: every image here comes off a shot in the editor, so it arrives as an
/// `asset:<hash>` ref. With a plain `Json` the ref was pasted into the `data:` URI verbatim and
/// llama-server answered `Failed to load image or audio file`.
async fn prompt_from_llm(
    State(state): State<AppState>,
    headers: HeaderMap,
    AssetJson(mut body): AssetJson<H3Envelope<LtxPromptFromLlmRequest>>,
) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    let h3_references = body.h3_references.clone();
    let h3_end_image = body.h3_end_image;
    let h3_audio = body.h3_audio.clone();
    let h3_generation_seconds = body.h3_generation_seconds;
    let h3_shot_count = body.h3_shot_count;
    let h3_shot_focus = body.h3_shot_focus;
    let aspect = body.aspect.clone();
    let on_screen_text = body.on_screen_text;
    // One generation, so one lane. Anything past the first is a caller sending the batch shape to
    // the single route; ignored rather than 400'd, because the only harm is unused information.
    let h3_vocal_lanes = std::mem::take(&mut body.h3_vocal_lanes);
    let h3_song_asset = body.h3_song_asset.clone();
    let h3_song_offset_seconds = body.h3_song_offset_seconds;
    let h3_song_slice_seconds = body.h3_song_slice_seconds;
    let project_brief = body
        .project_brief
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string);
    let mut req = body.inner;
    // The length the shot will ACTUALLY render at — H3's prompts carry their own timings, so the
    // writer must be given the snapped number and not the authored one.
    if let Some(s) = req.seconds.filter(|s| *s > 0.0) {
        req.seconds = Some(crate::routes::ltx_director::h3_snapped_seconds(s));
    }
    let has_images = req.images.iter().any(|im| !im.image_b64.trim().is_empty());
    let has_refs = req
        .references
        .iter()
        .any(|im| !im.image_b64.trim().is_empty());
    let idea = req.idea.trim();
    let prev = req
        .prev_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let next = req
        .next_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let story = req.story.clone().unwrap_or_default();
    let rewrite = req
        .rewrite
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let want_gist = req.want_gist || req.gist_only;
    let gist_only = req.gist_only;
    let instruction = req
        .instruction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Prior shots (earliest → latest) that set the story so far; trimmed + numbered for the prompt.
    let prior: Vec<&str> = req
        .prior_shots
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    if idea.is_empty()
        && rewrite.is_none()
        && instruction.is_none()
        && !has_images
        && !has_refs
        && prev.is_none()
        && next.is_none()
        && prior.is_empty()
        && story.is_empty()
    {
        return err(
            StatusCode::BAD_REQUEST,
            "provide an idea, an image, or neighbouring shots to draft from",
        );
    }

    // gist_only is a pure summarisation task — skip the heavy shot-writing craft rules.
    let mut system = if gist_only {
        String::from(
            "You summarise film shots for a director. Given a shot's prompt, reply with ONE short \
             plain-language sentence describing what happens in the scene — no camera moves, lens, \
             lighting or technical jargon, just the action and subject a viewer would notice.",
        )
    } else {
        use crate::routes::h3_prompting as h3p;
        // The checkpoint, the alignment-line variant and the `summary:` task-type prefix are all
        // DERIVED from the conditioning actually present, by the decision table in `h3_prompting`
        // — exactly as the runner derives the checkpoint. An explicit value would only be checked
        // against this and 400 on a mismatch.
        let inputs = h3p::H3Inputs::from_refs(&h3_references, has_images, h3_end_image);
        // 🔴 The GENERATION's duration, never `req.seconds` when the caller knows better — see
        // `H3Envelope::h3_generation_seconds`. Snapped again on the way through because the fallback
        // already was (line ~1205): one field, one grid, whichever branch supplied it.
        let generation_seconds = h3_generation_seconds
            .filter(|s| *s > 0.0)
            .map(crate::routes::ltx_director::h3_snapped_seconds)
            .or(req.seconds);
        h3p::shot_system_prompt(h3p::H3GenerationPrompt {
            seconds: generation_seconds,
            shot_count: h3_shot_count,
            shot_focus: h3_shot_focus,
            aspect: aspect.as_deref(),
            refs: &h3_references,
            cast: &req.cast,
            speech_in_shot: req.speech_in_shot,
            // Supersedes `speech_in_shot` when present — both are read off the same transcript and
            // the boolean's "somebody sings" is the standing permission the lane exists to bound.
            vocal_lane: h3_vocal_lanes.first(),
            on_screen_text,
            want_gist,
            ..h3p::H3GenerationPrompt::new(inputs)
        })
    };
    // Prepend the project canon so a lone t2v draft describes the established subject (e.g. "the
    // robot") to spec instead of inventing it.
    if !story.is_empty() {
        system = format!("{} {system}", ltx_prompting::story_context_block(&story));
    }
    let (picture_clause, picture_parts) = if !gist_only {
        crate::routes::h3_prompting::reference_picture_parts(&h3_references)
    } else {
        (String::new(), Vec::new())
    };
    system.push_str(&picture_clause);
    if gist_only {
        system.push_str(
            "\n\nReply as a JSON object only: {\"gist\": \"<one plain-language sentence>\"}.",
        );
    }

    let mut user = if gist_only {
        let src = rewrite.unwrap_or(idea);
        format!("Summarise this shot in one plain sentence:\n{src}")
    } else {
        draft_user_turn(instruction, rewrite, idea)
    };
    // The planner's audio intent. Passed as DIRECTION rather than folded into the idea, so the
    // writer expands the sound the plan actually heard instead of inventing a new one. It
    // lands in the generation's two audio sections (ambience/action → `overall_soundscape`,
    // audience-only score → `non_diegetic_music`) plus any diegetic event in a shot body — there
    // is exactly one of each per generation, covering every shot in it.
    if !gist_only
        && let Some(a) = h3_audio.as_deref().map(str::trim).filter(|a| !a.is_empty())
    {
        user.push_str(&format!(
            "\n\nThe audio intent planned here — expand it into `overall_soundscape` and \
             `non_diegetic_music`, do not replace it: {a}"
        ));
    }
    if !gist_only
        && let Some(b) = project_brief.as_deref()
    {
        user.push_str(&format!(
            "\n\nTHE AUTHOR'S BRIEF for the whole video — this generation is one part of it. \
             Everything the brief asks for that belongs in THIS generation goes in at full \
             strength: dialogue and on-screen text word for word, every gag, prop and reaction. \
             Leave the parts that belong to other generations to them.\n<<<\n{b}\n>>>"
        ));
    }
    if !prior.is_empty() && !gist_only {
        user.push_str("\n\nThe story so far — earlier shots in order:");
        for (i, s) in prior.iter().enumerate() {
            user.push_str(&format!("\n{}. {s}", i + 1));
        }
        user.push_str(
            "\nThis shot continues from them — keep characters, setting and continuity consistent.",
        );
    }
    if let Some(p) = prev {
        user.push_str(&format!(
            "\n\nThe previous shot (immediately before) was: {p}"
        ));
    }
    if let Some(nx) = next {
        user.push_str(&format!("\nThe next shot will be: {nx}"));
    }
    // gist_only is a text-summarisation task — the shot's frames/references don't inform it, so we
    // skip the image clauses AND the images themselves (cheaper, no jargon leakage into the gist).
    let refs: Vec<&LtxPromptImage> = if gist_only {
        Vec::new()
    } else {
        req.references
            .iter()
            .filter(|im| !im.image_b64.trim().is_empty())
            .collect()
    };
    if has_images && !gist_only {
        // Says WHAT each leading image is and stops: how to write from a pinned frame is in
        // `GUIDE-base` §3, which is in the system prompt verbatim and knows the variant. It cannot
        // simply be silent, because the clause below opens "The next N attached images…" and with
        // nothing naming the pinned frames the model reads frame 1 as reference 1.
        let labels: Vec<(&str, Option<f64>)> = req
            .images
            .iter()
            .filter(|im| !im.image_b64.trim().is_empty())
            .map(|im| (im.role.as_str(), im.seconds))
            .collect();
        user.push_str(&format!(
            "\n\nAttached first, before anything else: the frame(s) this generation PINS — {}. \
             These are conditioning the render actually receives, not references.",
            ltx_prompting::label_images(&labels)
        ));
        // These are writing-steer references the user likes, never rendered; a `<Picture N>` that IS
        // conditioning arrives through `h3_references` and is addressed by ordinal instead.
        user.push_str(&ltx_prompting::reference_clause(refs.len()));
        if ltx_prompting::story_has_images(&story) {
            user.push_str(
                "\n\nThe remaining attached images are character/mood references that define the \
                 established look — describe the subject to MATCH them exactly. They are canon, NOT \
                 frames of this shot.",
            );
        }
    } else if !gist_only {
        user.push_str(&ltx_prompting::reference_clause(refs.len()));
        if ltx_prompting::story_has_images(&story) {
            user.push_str(
                "\n\nThe attached images are character/mood references that define the established \
                 look — describe the subject to MATCH them exactly. They are canon, NOT frames of \
                 this shot.",
            );
        }
    }

    // 🔴 OPT-IN, OFF BY DEFAULT (`KOBLEM_H3_WRITER_SONG_AUDIO`). Resolved BEFORE the content array
    // is built because the clause announcing it has to be inside the text part, and `user` is moved
    // into that part on the next line.
    //
    // 🔴 AND the loaded model has to have an audio encoder. Verified soft-fail: the `Err` arm below
    // already drafts without the slice rather than failing the request, and this predicate joins it
    // rather than replacing it — Beefy mode's model is VISION-ONLY, so on that server the
    // slice would be attached, silently ignored, and the clause below would tell the writer to
    // "listen to it" and write energy off a sound it never received. That is worse than no audio.
    let want_song_audio = !gist_only && state.config.h3_writer_song_audio;
    let audio_ok = crate::routes::chat::audio_input_supported(&state);
    if want_song_audio && !audio_ok {
        tracing::warn!(
            "h3 writer: KOBLEM_H3_WRITER_SONG_AUDIO is on but the loaded LLM has no audio encoder \
             (Beefy LLM mode?) — drafting from the vocal lane and the images only"
        );
    }
    let song_audio: Option<String> = if want_song_audio && audio_ok {
        match song_slice_for_writer(
            &state,
            h3_song_asset.as_deref(),
            h3_song_offset_seconds,
            h3_song_slice_seconds,
        )
        .await
        {
            Ok(url) => url,
            // NOT a failed draft. The writer still has the vocal lane, the roster and the brief;
            // losing the audio costs it tone and nothing else, and failing a prompt request over an
            // optional attachment would make an opt-in flag a new way for drafting to break.
            Err(e) => {
                tracing::warn!(error = %e, "h3 writer song slice unavailable; drafting without it");
                None
            }
        }
    } else {
        None
    };
    if song_audio.is_some() {
        user.push_str(
            "\n\nATTACHED LAST, after the images, is the ACTUAL AUDIO this generation is \
             conditioned on — its own slice of the project song, starting at this generation's \
             frame 0. Listen to it and write the energy and where the cuts fall to what you hear. \
             Keep the BODY direction to one plain concrete sentence — moving naturally with the \
             track, never settling into a pose — and put the effort into keeping the CAMERA \
             moving instead: that is what carries the movement, and writing out full choreography \
             reads as overacting. ⚠️ Where the vocal lane above \
             states a span in seconds, THE LANE WINS: those spans were measured off the transcript, \
             and what a singer sounds like is not evidence of when their mouth is open.",
        );
    }

    // Image order must match the positional clauses above: shot frames, then per-shot references,
    // then story-canon images (which the story clause calls "the remaining attached images"), and
    // the song slice — when attached — strictly last.
    let mut content: Vec<Value> = vec![json!({"type": "text", "text": user})];
    if !gist_only {
        for im in req
            .images
            .iter()
            .filter(|im| !im.image_b64.trim().is_empty())
        {
            content.push(json!({
                "type": "image_url",
                "image_url": {"url": as_data_uri(im.image_b64.trim())},
            }));
        }
        for im in &refs {
            content.push(json!({
                "type": "image_url",
                "image_url": {"url": as_data_uri(im.image_b64.trim())},
            }));
        }
        content.extend(ltx_prompting::story_context_images(&story));
        // Labelled one by one, so the positional clauses above still count right: these are
        // character references too, and each carries its own ordinal beside it.
        content.extend(picture_parts);
        // LAST, after every image — `reference_clause` and the story clause above both make
        // POSITIONAL claims about "the next / remaining attached images", and an audio part slipped
        // in among them would break the count those clauses depend on.
        if let Some(url) = song_audio.as_deref() {
            content.push(crate::routes::chat::audio_content_part(url));
        }
    }

    let mut body = json!({
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": content},
        ],
        // Budget has to cover REASONING + the answer. Gemma 4 emits `reasoning_content` before it
        // writes anything, and koblem reads `content` — so a budget that only fits the prose comes
        // back EMPTY with finish_reason "length", not merely truncated. Measured 2026-07-28 on
        // gemma-4-12B-it-qat: a bare one-line idea spent 504 completion tokens (~228 words of
        // reasoning, then a 103-word prompt) — already over the old 512 before any story canon,
        // cast or beat clauses were added. Roomy on purpose; the model still stops on its own.
        "max_tokens": if want_gist { 1800 } else { 1500 },
        "temperature": if gist_only { 0.3 } else { 0.7 },
        "chat_template_kwargs": {"enable_thinking": false},
    });
    crate::sampling::apply_sampling(&state.db, "sampling_ltx_video", &mut body).await;
    // A gist is a one-line label; everything else here writes the render's document. An H3 block
    // runs to the 7,000-character serving cap (~1,800 tokens) plus its gist line.
    if !gist_only {
        crate::director_think::enable(
            &mut body,
            &state.llama,
            crate::routes::h3_prompting::H3_BLOCK_ANSWER_TOKENS,
        );
    }
    let text = match state
        .llama
        .chat_completion_json_logged(&body, &state.db, "h3_prompt_from_llm")
        .await
    {
        Ok((_permit, resp)) => resp
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        Err(e) => return err(StatusCode::BAD_GATEWAY, &format!("llm: {e}")),
    };

    // H3 replies with the FINISHED SCHEMA BLOCK, which rides verbatim in the `prompt` string field
    // for `web/src/lib/director/h3-block.ts` to read back into the panels.
    //
    // 🔴 Never run an H3 block through `clean_prompt`. That function drops a short leading line
    // ending in a colon (it is hunting *"Here is the prompt:"*), and the first line of a Ref2VA
    // block is `subject_definitions:` — 20 characters, ends in a colon. It would eat the header and
    // every reference definition under it, silently, leaving a prompt that still renders.
    // `h3_prompting::clean_block` strips a code fence and nothing else.
    //
    // ⚠️ The retired JSON draft is still recognised on the way IN: a model that answers in the old
    // contract shape keeps working, because `extract_json_object` is only reached when the reply
    // actually parses as one. `gist_only` is text summarisation and keeps the prose path.
    let h3_json = |t: &str| -> Option<koblem_client::types::H3PromptDraft> {
        serde_json::from_str::<koblem_client::types::H3PromptDraft>(
            ltx_prompting::extract_json_object(t),
        )
        .ok()
        .filter(|d| !d.is_empty())
    };
    let clean = |t: &str| -> String {
        if gist_only {
            return ltx_prompting::clean_prompt(t);
        }
        if h3_json(t).is_some() {
            return ltx_prompting::extract_json_object(t).to_string();
        }
        crate::routes::h3_prompting::split_gist(t).0
    };
    // …and the typed draft, so a reply that IS the old object crosses the wire as an object rather
    // than as JSON the client has to re-parse out of a string. `None` — the normal case now — on a
    // reply that is a block, where `prompt` carries the block itself.
    let h3_draft = |t: &str| -> Option<koblem_client::types::H3PromptDraft> {
        if gist_only {
            return None;
        }
        h3_json(t)
    };

    if want_gist {
        // JSON reply contract: {prompt?, gist?}. Fall back gracefully if the model returned prose.
        let parsed: Value =
            serde_json::from_str(ltx_prompting::extract_json_object(&text)).unwrap_or(Value::Null);
        let gist = parsed
            .get("gist")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        // 🔴 On H3 the gist rides AFTER the block behind `h3_prompting::GIST_SEPARATOR`, not inside
        // JSON, and this is now the normal path rather than the error path. Asking a local model to
        // escape a multi-line schema block into a JSON string is what the old contract did and what
        // it got wrong; a sentinel line cannot collide with a `name:` header or a `[Shot N]` tag.
        // The JSON reading above still wins when it found one, so a model answering in the retired
        // shape is unaffected.
        let gist = gist.or_else(|| {
            if !gist_only {
                crate::routes::h3_prompting::split_gist(&text).1
            } else {
                None
            }
        });
        if gist_only {
            // No prompt rewrite — echo an empty prompt (callers read only `gist`). If JSON failed,
            // treat the whole reply as the gist sentence.
            let gist = gist.or_else(|| {
                let t = ltx_prompting::clean_prompt(&text);
                (!t.trim().is_empty()).then_some(t)
            });
            return Json(LtxPromptFromLlmResponse {
                prompt: String::new(),
                h3_draft: None,
                gist,
                beats: Vec::new(),
            })
            .into_response();
        }
        let prompt = parsed
            .get("prompt")
            .and_then(|v| v.as_str())
            .map(ltx_prompting::clean_prompt)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| clean(&text));
        return Json(LtxPromptFromLlmResponse {
            prompt,
            h3_draft: h3_draft(&text),
            gist,
            beats: Vec::new(),
        })
        .into_response();
    }

    let prompt = clean(&text);
    Json(LtxPromptFromLlmResponse {
        h3_draft: h3_draft(&text),
        prompt,
        gist: None,
        beats: Vec::new(),
    })
    .into_response()
}

/// The longest span of song the writer is ever handed. A generation cannot exceed
/// `H3_MAX_AUDIO_REF_SECONDS` anyway, so this only ever fires on a caller sending nonsense — but it
/// is the difference between a bad request costing one truncated attachment and it costing the whole
/// track through an audio encoder.
const WRITER_SONG_MAX_SECONDS: f64 = 20.0;

/// THIS generation's slice of the project song, as an `audio/wav` data URL for the prompt writer.
///
/// # Why the slicing is server-side
///
/// The browser holds the song as an `asset:<hash>` and nothing else — the bytes live in koblem's
/// content-addressed store, and the editor streams them for the waveform. Slicing in the browser
/// would mean decoding the whole track through WebAudio and re-encoding a wav in JS on every draft;
/// slicing by sending the WHOLE song up would put ~8 MB on the wire per prompt call. Neither is
/// worth it when `h3_soundtrack::cut_span` — the exact ffmpeg invocation the renderer already uses
/// to cut conditioning slices, seek discipline included — is already here.
///
/// # What it deliberately does NOT do
///
/// It does not re-derive the offset. `song_offset_seconds` comes from `h3_plan_soundtrack` on
/// whichever side computed it, and this function is handed the number. Two hand-rolled copies of
/// that arithmetic have drifted before (`h3-soundtrack.ts`'s header records the incident), and a
/// third one whose only symptom is "the writer heard the wrong 14 seconds" would be undetectable.
///
/// `Ok(None)` means "nothing to attach" — no hash, no offsets, or a caller that asked for zero
/// seconds. `Err` means it was asked for something real and could not produce it, which the caller
/// logs and drafts without.
async fn song_slice_for_writer(
    state: &AppState,
    song_asset: Option<&str>,
    offset_seconds: Option<f64>,
    slice_seconds: Option<f64>,
) -> Result<Option<String>, String> {
    let (Some(hash), Some(offset), Some(seconds)) = (song_asset, offset_seconds, slice_seconds)
    else {
        return Ok(None);
    };
    let hash = hash.trim();
    let seconds = seconds.min(WRITER_SONG_MAX_SECONDS);
    if hash.is_empty() || seconds <= 0.0 {
        return Ok(None);
    }
    // 🔴 The BARE hash, so `AssetJson`'s structural `asset:` walk never saw this field and never
    // inlined 8 MB of base64 into a request that wants 14 seconds of it. `path_for` is also the
    // confinement guard — 64 lowercase hex or nothing, so a crafted value cannot traverse the store.
    let Some(song_path) =
        crate::director_assets::path_for(state.director_assets_dir.as_ref(), hash)
    else {
        return Err(format!("{hash:.12} is not a well-formed asset hash"));
    };
    if !tokio::fs::try_exists(&song_path).await.unwrap_or(false) {
        return Err(format!("the song asset {hash:.12} is not in the store"));
    }

    // A scratch file, removed before returning: this is ffmpeg's output, not an asset. Writing it
    // into the content-addressed store would leave one unaddressable wav per draft in a directory
    // whose whole contract is that everything in it is addressable.
    let scratch =
        std::env::temp_dir().join(format!("koblem-writer-song-{}.wav", uuid::Uuid::now_v7()));
    let cut = crate::routes::h3_soundtrack::cut_span(
        &song_path,
        &scratch,
        offset,
        seconds,
        crate::routes::h3_soundtrack::LISTENING_SPAN_RATE,
        crate::routes::h3_soundtrack::LISTENING_SPAN_CHANNELS,
    )
    .await;
    let bytes = match cut {
        Ok(()) => tokio::fs::read(&scratch)
            .await
            .map_err(|e| format!("reading the writer's song slice: {e}")),
        Err(e) => Err(e),
    };
    let _ = tokio::fs::remove_file(&scratch).await;
    let bytes = bytes?;
    if bytes.is_empty() {
        return Err("the writer's song slice came out empty".to_string());
    }
    // A `data:` URL, NOT raw base64 — `chat::audio_content_part` is the one place that strips the
    // wrapper, because `input_audio` is parsed with `accept_base64_uri = false` and a surviving
    // prefix is decoded as garbage rather than rejected.
    Ok(Some(format!(
        "data:audio/wav;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    )))
}

/// Wrap a bare base64 image as a data URI for the VL model (passes a `data:` prefix through).
fn as_data_uri(b64: &str) -> String {
    if b64.starts_with("data:") {
        b64.to_string()
    } else {
        format!("data:image/png;base64,{b64}")
    }
}

/// `part name -> asset:<hash>` for every binary the chain names.
pub(crate) async fn capture_parts(
    state: &AppState,
    parts: &[(String, Bytes)],
) -> Result<serde_json::Map<String, Value>, String> {
    let mut out = serde_json::Map::new();
    for (name, bytes) in parts {
        let reference = crate::director_assets::ref_for_bytes(
            state.director_assets_dir.as_ref(),
            &state.db,
            bytes,
        )
        .await
        .map_err(|e| format!("part `{name}`: {e}"))?;
        out.insert(name.clone(), json!(reference));
    }
    Ok(out)
}

/// `GET /api/v1/ltx-video/jobs/{id}` — current status of a submitted render. The browser
/// polls this; a reconnecting tab re-attaches by id. `result_url` is set once complete.
async fn job_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    let Some(mut job) = state.ltx_jobs.get(&id) else {
        return err(StatusCode::NOT_FOUND, "no such job");
    };
    if let Some(row) = queue_row_for(&state, &job).await {
        overlay_queue_state(&mut job, &row);
    }
    Json(job_to_status(&id, &job)).into_response()
}

/// The `gpu_jobs` row backing a store record, when there is one.
pub(crate) async fn queue_row_for(
    state: &AppState,
    job: &crate::ltx_jobs::LtxJob,
) -> Option<QueueJob> {
    let id = job.queue_job_id.as_deref()?;
    crate::repositories::gpu_jobs::get(&state.db, id)
        .await
        .ok()?
}

/// Answer the poll from the QUEUE while the render has not reached the store yet.
///
/// 🔴 Both directions matter. A row still `queued` at 03:00 is a store record that has said
/// `Queued` since 22:00 and would otherwise be indistinguishable from one about to submit — and a
/// row the dispatcher FAILED at admission never reaches the adapter at all, so without this the
/// record sits `Queued` for the rest of its TTL and the editor waits on a render that will never
/// happen. Once the record is terminal it wins: the adapter files `Completed` inside its collect
/// pass, minutes before the runner marks the row `done`.
pub(crate) fn overlay_queue_state(job: &mut crate::ltx_jobs::LtxJob, row: &QueueJob) {
    if job.state.is_terminal() {
        return;
    }
    job.state = match row.state {
        JobState::Queued | JobState::Held => VideoJobState::Queued,
        JobState::Running | JobState::Collecting => VideoJobState::Rendering,
        JobState::Done => VideoJobState::Completed,
        JobState::Failed => VideoJobState::Failed,
        JobState::Cancelled => VideoJobState::Cancelled,
    };
    if job.error.is_none() {
        job.error.clone_from(&row.error);
    }
}

/// `?standalone=true` on the job list.
///
/// The Director shares this store (`LtxJobStore::create_director_on`), and [`VideoJobStatus`] carries
/// no project id, so an unfiltered list gives a plain client no way to tell a Director render from
/// its own. That client adopts the newest unfinished render as its own — which for a Director job
/// would show a render it cannot own and offer to cancel it.
#[derive(serde::Deserialize)]
struct ListJobsQuery {
    #[serde(default)]
    standalone: bool,
}

/// `GET /api/v1/ltx-video/jobs` — in-flight + recently-finished jobs, for reconnect.
async fn list_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ListJobsQuery>,
) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    let mut jobs = state.ltx_jobs.list();
    // One read for the whole listing rather than one per job: the rows a store full of renders
    // points at are the pending + live set almost by definition, and the tail is terminal anyway.
    let rows = crate::repositories::gpu_jobs::recent(&state.db, 200)
        .await
        .unwrap_or_default();
    for (_, job) in &mut jobs {
        if let Some(id) = job.queue_job_id.as_deref()
            && let Some(row) = rows.iter().find(|r| r.id == id)
        {
            overlay_queue_state(job, row);
        }
    }
    Json(VideoJobListResponse {
        jobs: job_list(&jobs, q.standalone),
    })
    .into_response()
}

fn job_list(jobs: &[(String, crate::ltx_jobs::LtxJob)], standalone: bool) -> Vec<VideoJobStatus> {
    jobs.iter()
        .filter(|(_, j)| !standalone || j.director_project_id.is_none())
        .map(|(id, job)| job_to_status(id, job))
        .collect()
}

/// `GET /api/v1/ltx-video/jobs/{id}/media` — stream the finished clip held in the store.
async fn job_media(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    let Some(job) = state.ltx_jobs.get(&id) else {
        return err(StatusCode::NOT_FOUND, "no such job");
    };
    let Some(content_type) = job.content_type else {
        return err(StatusCode::NOT_FOUND, "job has no clip (not completed)");
    };
    let path = state.ltx_jobs.clip_path(&id);
    // serve_file honours Range requests so the <video> element can seek/scrub
    // without the whole clip being read into RAM per request.
    match crate::routes::byte_serve::serve_file(&headers, &path, &content_type).await {
        Ok(resp) => resp,
        Err(e) => err(StatusCode::NOT_FOUND, &format!("clip file missing: {e}")),
    }
}

/// `GET /api/v1/ltx-video/jobs/{id}/segments/{n}` — stream one progressively-delivered unit held
/// in the store (persisted before the stitched clip). Mirrors [`job_media`], but keyed by unit
/// index; 404 while it hasn't landed (or after it's swept). Best-effort — a missing partial just
/// isn't previewed.
///
/// The unit is a whole GENERATION. An old LTX record can still be webm, so both the path and the
/// served type come from the store rather than being hard-coded here.
async fn job_segment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, n)): Path<(String, u32)>,
) -> Response {
    if let Some(resp) = auth_gate(&state, &headers).await {
        return resp;
    }
    if state.ltx_jobs.get(&id).is_none() {
        return err(StatusCode::NOT_FOUND, "no such job");
    }
    let path = state.ltx_jobs.partial_path(&id, n);
    let content_type = state.ltx_jobs.partial_content_type(&id);
    match crate::routes::byte_serve::serve_file(&headers, &path, content_type).await {
        Ok(resp) => resp,
        Err(_) => err(StatusCode::NOT_FOUND, "segment not available"),
    }
}

/// Status body for the status/list endpoints (omits the clip bytes).
fn job_to_status(id: &str, job: &crate::ltx_jobs::LtxJob) -> VideoJobStatus {
    VideoJobStatus {
        job_id: id.to_string(),
        status: job.state,
        // What a client adopting a render started elsewhere counts elapsed time from.
        created_at: job.created_at(),
        server_job_id: job.server_job_id.clone(),
        // H3 has no resume: a failed render starts again.
        resume_job_id: None,
        resumable: false,
        segments: job.segments,
        scripts: job.scripts.clone(),
        gate_wait_ms: job.gate_wait_ms,
        render_ms: job.render_ms,
        error: job.error.clone(),
        result_url: job
            .content_type
            .as_ref()
            .map(|_| format!("/api/v1/ltx-video/jobs/{id}/media")),
        // Progressive per-unit deliveries banked so far (empty for a non-progressive render, or one
        // that hasn't finished its first). The UI previews each before `result_url` lands. A unit
        // is a whole GENERATION — see `VideoJobPartial`.
        partials: job.partials.clone(),
        // Whether `result_url` is the timeline or a fragment of it. ORed with the offset through
        // `delivers_fragment`, because a retake is a fragment by its shift and reports no flag.
        job_is_partial: job.delivers_fragment(),
        // Absence means "the engine has not reported progress", never zero.
        total_eta_seconds: job.total_eta_seconds,
        progress: job.progress,
        current_step: job.current_step,
        total_steps: job.total_steps,
        phase: job.phase.clone(),
        preview_seq: job.preview_seq,
        generation_index: job.generation_index,
        generations_done: job.generations_done,
    }
}

#[cfg(test)]
mod tests {
    use super::VideoJobState;
    use crate::routes::ltx_prompting::strip_list_marker;

    /// The `/jobs/{id}` body is a client contract (web poller, `kob` CLI, agent
    /// chat). Pin the exact JSON.
    fn stored_job() -> crate::ltx_jobs::LtxJob {
        crate::ltx_jobs::LtxJob {
            state: VideoJobState::Failed,
            server_job_id: Some("srv-9".to_string()),
            director_critique: false,
            queue_job_id: None,
            segments: 2,
            scripts: vec!["a".to_string()],
            gate_wait_ms: 7,
            render_ms: 8,
            error: Some("boom".to_string()),
            content_type: Some("video/webm".to_string()),
            cancel_requested: false,
            partials: vec![koblem_client::types::VideoJobPartial {
                segment_index: 0,
                url: "/seg0".to_string(),
            }],
            delivery_warnings: Vec::new(),
            director_project_id: None,
            director_tier: None,
            engine: None,
            director_shot_offset: None,
            job_is_partial: false,
            total_eta_seconds: None,
            progress: None,
            current_step: None,
            total_steps: None,
            phase: None,
            preview_seq: None,
            generation_index: None,
            generations_done: None,
            bank_keys: Vec::new(),
            seed: None,
            created: 1,
            updated: 2,
        }
    }

    #[test]
    fn job_status_body_json() {
        let json = serde_json::to_value(super::job_to_status("kob-1", &stored_job())).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "job_id": "kob-1",
                "status": "failed",
                "created_at": "1970-01-01T00:00:01Z",
                "server_job_id": "srv-9",
                "resumable": false,
                "segments": 2,
                "scripts": ["a"],
                "gate_wait_ms": 7,
                "render_ms": 8,
                "error": "boom",
                "result_url": "/api/v1/ltx-video/jobs/kob-1/media",
                "partials": [{ "segment_index": 0, "url": "/seg0" }],
            })
        );
    }

    /// A plain client adopts the newest unfinished render it is shown as the engine's own, so
    /// the Director renders sharing this store must be excludable — otherwise that client attaches
    /// to a render belonging to a project it knows nothing about.
    #[test]
    fn standalone_job_list_excludes_director_renders() {
        let mut director = stored_job();
        director.director_project_id = Some("p1".to_string());
        director.director_tier = Some("proxy".to_string());
        let jobs = vec![
            ("kob-dir".to_string(), director),
            ("kob-plain".to_string(), stored_job()),
        ];

        let ids = |standalone| {
            super::job_list(&jobs, standalone)
                .into_iter()
                .map(|j| j.job_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(true), vec!["kob-plain".to_string()]);
        // Unfiltered stays the full store — the CLI and agent listings are unchanged.
        assert_eq!(
            ids(false),
            vec!["kob-dir".to_string(), "kob-plain".to_string()]
        );
    }

    /// 🔴 An H3 draft must never be asked for "a full LTX shot prompt". The system prompt it rides
    /// with is pure H3 schema craft — fill in named fields, a composer assembles them — so a user
    /// turn naming the other engine's artefact describes something that does not exist, and the
    /// model resolves the contradiction by picking one half. The engine's name is the cheap
    /// tripwire for the whole class; the unit word is the substantive half.
    #[test]
    fn the_h3_user_turn_never_asks_for_an_ltx_shot_prompt() {
        for turn in [
            super::draft_user_turn(Some("make it rain"), Some("the draft"), "an idea"),
            super::draft_user_turn(Some("make it rain"), None, ""),
            super::draft_user_turn(None, Some("the draft"), ""),
            super::draft_user_turn(None, None, ""),
            super::draft_user_turn(None, None, "a cat on a wall"),
        ] {
            assert!(!turn.contains("LTX"), "{turn}");
            assert!(!turn.contains("shot prompt"), "{turn}");
            assert!(turn.contains("generation"), "{turn}");
        }
    }

    /// The rework's base comes from `rewrite` when there is one and the idea otherwise — that
    /// fallback is what makes "apply this change" work on a shot that has only ever had an idea.
    #[test]
    fn a_rework_falls_back_to_the_idea_as_its_base() {
        let h3 = super::draft_user_turn(Some("make it rain"), None, "a cat on a wall");
        assert!(
            h3.contains("The generation as it stands:\na cat on a wall"),
            "{h3}"
        );
    }

    #[test]
    fn strips_enumeration_markers() {
        assert_eq!(strip_list_marker("1. A dog runs"), "A dog runs");
        assert_eq!(strip_list_marker("12) A dog runs"), "A dog runs");
        assert_eq!(strip_list_marker("- A dog runs"), "A dog runs");
        assert_eq!(strip_list_marker("* A dog runs"), "A dog runs");
        assert_eq!(strip_list_marker("• A dog runs"), "A dog runs");
        assert_eq!(strip_list_marker("  2.  A dog runs"), "A dog runs");
    }

    #[test]
    fn keeps_natural_leading_numbers() {
        assert_eq!(strip_list_marker("3 dancers spin"), "3 dancers spin");
        assert_eq!(strip_list_marker("A dog runs"), "A dog runs");
    }
}
