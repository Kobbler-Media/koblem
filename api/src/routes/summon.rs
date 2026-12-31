//! `POST /api/v1/summon` — the same summon `/oneshot` performs, streamed as the
//! stages land instead of held back until the last one does.
//!
//! **Why.** `/oneshot` answers once, after 5–15 s of gate queue and render, so
//! the game has nothing to show but a placeholder for the whole wait. The work
//! itself is not one thing: the sheet is a ~1 s LLM call, the sound is an
//! independent engine, and the image takes as long as it takes.
//! Emitting each as it lands lets the caller stand a correctly-sized, correctly-
//! named thing in the world within a second and dress it as the rest arrives.
//!
//! **The sheet leads, and nothing waits on the image.** `height_m` is what turns
//! a generic blob into a placeholder of the right size, so it goes out on its own
//! event the moment the LLM answers.
//!
//! **Stages fail independently.** A failed stage emits an `error` event naming
//! itself and the run carries on: a thing with no sound is silent, a thing with
//! no sprite is broken, and neither is a reason to lose the other. Only auth, a
//! malformed body and an unconfigured image engine are non-2xx — after the
//! stream opens, every outcome is an event.
//!
//! **Nothing here re-implements `/oneshot`.** The image and sound halves are
//! `oneshot::render_image` and `oneshot::render_sound` verbatim, and the sheet is
//! `character_sheet::sheet_for`. This module is the ordering and the wire format.
//!
//! **Prompts arrive as templates.** The caller cannot fill in the subject until
//! the sheet exists — which is the round trip this route removes. So
//! `image.positive` may contain `{subject}` and `sound.prompt` `{sound_desc}`,
//! and the sheet's values are substituted in here. `{image_rules}` and
//! `{sound_rules}` stand for the wording in [`crate::summon_prompts`], which is
//! edited on the Prompts page rather than deployed.
//!
//! **A player may send a picture instead of, or along with, the line of text.** The sheet is then
//! made from the picture, and says whether the sprite is cut out of it or drawn anew from the
//! sheet's subject. `crate::summon_picture` checks it before the stream opens, so a bad one is a 400.

use std::convert::Infallible;
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::post,
};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::{info, warn};

use crate::AppState;
use crate::repositories::gpu_logs::CreateLog;
use crate::routes::character_sheet::{self, SheetReply};
use crate::routes::oneshot::{self, ImageSpec, SoundSpec};
use crate::routes::tier2_helpers::{extract_caller, log_async};
use crate::summon_picture::{self, Picture, PictureRoute, PictureSpec};
use crate::summon_prompts::{self, SummonPrompt};
use crate::urgency;

/// Prompt templates only, same as `/oneshot`. A picture has its own limit.
const SUMMON_BODY_LIMIT: usize = 256 * 1024;

const SERVICE: &str = "summon";
const ENDPOINT: &str = "summon";

/// The gate-queued render carries no request timeout by design, so a summon can
/// sit silent for minutes waiting for a card. Without traffic in that gap the
/// browser and any proxy in between are entitled to call the connection dead, so
/// axum's keep-alive comment goes out well inside the usual 60 s idle cut-offs.
const KEEPALIVE: Duration = Duration::from_secs(15);

/// Four events at most, and the receiver is the socket. Two is plenty; the
/// slack only matters if two legs land in the same instant.
const CHANNEL: usize = 8;

/// What the caller's prompt templates get filled with once the sheet lands. A
/// template that contains neither is sent verbatim — the escape hatch for a
/// caller that wants an exact prompt.
const SUBJECT: &str = "{subject}";
const SOUND_DESC: &str = "{sound_desc}";
const IMAGE_RULES: &str = "{image_rules}";
const SOUND_RULES: &str = "{sound_rules}";

/// flito's cut-out for flat art: it keeps the paper inside the outlines.
const DRAWING_MATTING: &str = "drawing";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/summon", post(summon))
        .layer(DefaultBodyLimit::max(summon_picture::BODY_LIMIT))
}

// ── wire types ───────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct SummonRequest {
    /// What the player typed, verbatim. The sheet is made from this, and from the picture if there
    /// is one, beside which it may be empty.
    pub text: String,
    #[serde(default)]
    pub picture: Option<PictureSpec>,
    /// Omitted → the sheet's `subject` is the whole prompt. Otherwise the same
    /// spec `/oneshot` takes, with `{subject}` substituted in `positive`.
    #[serde(default)]
    pub image: Option<ImageSpec>,
    /// Omitted → the sheet's `sound_desc` is the whole prompt. A sheet whose
    /// `sound_desc` is empty is a silent thing: no engine is touched and the
    /// `sound` event carries a null.
    #[serde(default)]
    pub sound: Option<SoundSpec>,
}

/// The event names, and the `stage` an `error` event names. One `name`, used for
/// both, so an error can never disagree with the event it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Sheet,
    Image,
    Sound,
    Ready,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Sheet => "sheet",
            Stage::Image => "image",
            Stage::Sound => "sound",
            Stage::Ready => "ready",
        }
    }
}

impl Serialize for Stage {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

/// Its own event rather than a nullable field on each stage: a client listening
/// for `image` should only ever be handed an image.
const ERROR_EVENT: &str = "error";

#[derive(Debug, Serialize)]
pub struct StageError {
    pub stage: Stage,
    pub error: String,
}

/// Base64 PNG **with an alpha channel**, background removed — `/oneshot`'s
/// `image_b64` under the same name. Borrowed: the payload is megabytes and the
/// event is built from the render's own buffer.
#[derive(Debug, Serialize)]
pub struct ImageStage<'a> {
    pub image_b64: &'a str,
    pub width: u32,
    pub height: u32,
    pub gate_wait_ms: u64,
    pub render_ms: u64,
}

/// A null `sound_b64` on a successful stage is a deliberately silent thing, not
/// a failure — a failure is an `error` event. Same distinction `/oneshot` draws
/// between a null `sound_b64` with and without a `sound_error`.
#[derive(Debug, Serialize)]
pub struct SoundStage<'a> {
    pub sound_b64: Option<&'a str>,
    pub gate_wait_ms: u64,
    pub render_ms: u64,
}

/// Terminal. Whatever the client missed, it can reconcile from here.
#[derive(Debug, Serialize)]
pub struct ReadyStage {
    pub sheet_ok: bool,
    pub image_ok: bool,
    /// True for a deliberately silent thing as well: nothing failed.
    pub sound_ok: bool,
    pub render_ms: u64,
    /// The longest single gate wait, not the sum — the legs are concurrent.
    pub gate_wait_ms: u64,
    /// What became of the picture that was sent. The `sheet` event says it first, but not when
    /// that stage failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture_route: Option<PictureRoute>,
}

// ── handler ──────────────────────────────────────────────────────────────────

/// Everything that can reject a request before an engine is touched, minus auth
/// (which needs the db). Split out so the non-2xx branches are testable without
/// an [`AppState`].
fn preflight(body: &[u8]) -> Result<SummonRequest, (StatusCode, String)> {
    let value = serde_json::from_slice(body).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid request JSON: {e}"),
        )
    })?;
    let req: SummonRequest = crate::strict_json::from_value_strict(value, "summon")
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    summon_picture::words_fit(body.len(), req.picture.as_ref(), SUMMON_BODY_LIMIT)?;
    if req.text.trim().is_empty() && req.picture.is_none() {
        return Err((StatusCode::BAD_REQUEST, "text is required".to_string()));
    }
    if let Some(i) = &req.image
        && i.positive.trim().is_empty()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "image.positive must not be empty — omit `image` to render the sheet's subject on its own, or send a template containing {SUBJECT}"
            ),
        ));
    }
    Ok(req)
}

async fn summon(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(resp) = oneshot::key_or_auth_gate(&state, &headers).await {
        return resp;
    }
    let mut req = match preflight(&body) {
        Ok(r) => r,
        Err((status, msg)) => return err(status, &msg),
    };
    if let Err((status, msg)) = oneshot::image_engine_ready(&state) {
        return err(status, &msg);
    }

    let picture = match req.picture.take() {
        Some(spec) => match summon_picture::read(spec).await {
            Ok(picture) => Some(picture),
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        },
        None => None,
    };

    let caller = extract_caller(&headers);
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(CHANNEL);
    let gone = tx.clone();
    tokio::spawn(urgency::carried(async move {
        // Dropping the run hangs up on the engines, which drop what has not begun.
        tokio::select! {
            biased;
            () = run(state, req, picture, caller, Emitter(tx)) => {}
            () = gone.closed() => info!("summon: the caller hung up"),
        }
    }));

    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::new().interval(KEEPALIVE))
        .into_response()
}

/// The stream, from the caller's side. Every `send` reports whether the client
/// is still attached, so a run whose listener has gone stops rather than
/// finishing a render nobody will read.
struct Emitter(mpsc::Sender<Result<Event, Infallible>>);

impl Emitter {
    async fn emit(&self, event: &str, data: &impl Serialize) -> bool {
        match Event::default().event(event).json_data(data) {
            Ok(e) => self.0.send(Ok(e)).await.is_ok(),
            Err(e) => {
                // Only reachable if one of this module's own payloads stopped
                // being serialisable, which is a build-time fact, not a runtime
                // one. Drop the event rather than the run.
                warn!(event, error = %e, "summon: unserialisable stage payload");
                true
            }
        }
    }

    async fn stage(&self, stage: Stage, data: &impl Serialize) -> bool {
        self.emit(stage.name(), data).await
    }

    async fn fail(&self, stage: Stage, error: String) -> bool {
        warn!(stage = stage.name(), %error, "summon stage failed");
        self.emit(ERROR_EVENT, &StageError { stage, error }).await
    }
}

async fn run(
    state: AppState,
    req: SummonRequest,
    picture: Option<Picture>,
    caller: Option<String>,
    emit: Emitter,
) {
    let started = Instant::now();
    let text = req.text.trim().to_string();

    let (sheet, image_rules, sound_rules, running_sound_rules) = tokio::join!(
        character_sheet::sheet_for(&state, &text, picture.as_ref(), caller.clone()),
        summon_prompts::text(&state.db, SummonPrompt::ImageRules),
        summon_prompts::text(&state.db, SummonPrompt::SoundRules),
        summon_prompts::text(&state.db, SummonPrompt::RunningSoundRules),
    );
    // A missing sheet costs the game its size and its name, and it must not also
    // cost it the summon: the player's own line stands in as the subject so the
    // render still happens. The caller has its own fallback sheet for the rest.
    let (subject, sound_desc) = match &sheet {
        Ok(s) => (s.sheet.subject.as_str(), s.sheet.sound_desc.as_str()),
        Err(_) => (text.as_str(), text.as_str()),
    };
    let image_spec = image_spec(req.image.as_ref(), subject, &image_rules);
    let picture_route = picture.as_ref().map(|p| route(p, &sheet));
    let source = source(picture.as_ref().zip(picture_route), &sheet);
    let sound_rules = match &sheet {
        Ok(s) if s.sheet.sound_loops => &running_sound_rules,
        _ => &sound_rules,
    };
    let sound_spec = match source {
        Source::Nothing(_) => None,
        _ => sound_spec(req.sound.as_ref(), sound_desc, sound_rules),
    };

    let alive = match &sheet {
        Ok(s) => emit.stage(Stage::Sheet, s).await,
        Err(e) => emit.fail(Stage::Sheet, e.clone()).await,
    };
    if !alive {
        return;
    }

    let (image, sound) = tokio::join!(
        image_leg(&state, &emit, &source, &image_spec),
        sound_leg(&state, &emit, sound_spec.as_ref()),
    );

    let render_ms = started.elapsed().as_millis() as u64;
    let gate_wait_ms = image.gate_wait_ms.max(sound.gate_wait_ms);

    emit.stage(
        Stage::Ready,
        &ReadyStage {
            sheet_ok: sheet.is_ok(),
            image_ok: image.b64.is_some(),
            sound_ok: sound.error.is_none(),
            render_ms,
            gate_wait_ms,
            picture_route,
        },
    )
    .await;

    log_async(
        state.db.clone(),
        CreateLog {
            service: SERVICE.into(),
            endpoint: ENDPOINT.into(),
            request_meta: json!({
                "text": text,
                "prompt": matches!(source, Source::Draw).then_some(&image_spec.positive),
                "picture": picture.as_ref().map(|p| p.mode),
                "picture_route": picture_route,
                "sound_prompt": sound_spec.as_ref().map(|s| &s.prompt),
                "width": image.width,
                "height": image.height,
            }),
            response_meta: json!({
                "sheet_ok": sheet.is_ok(),
                "sheet_error": sheet.err(),
                "image_ok": image.b64.is_some(),
                "image_error": image.error,
                "sound_ok": sound.b64.is_some(),
                "sound_error": sound.error,
                "matting_backend": image.matting_backend,
            }),
            sample_id: None,
            gate_wait_ms: gate_wait_ms as i64,
            duration_ms: render_ms as i64,
            // Same call as `/oneshot`: the image is what makes a summon worth
            // anything, and a lost sound is still a usable one.
            status: if image.b64.is_some() { 200 } else { 502 },
            caller,
        },
    );
}

/// Where the sprite comes from.
#[derive(Debug, PartialEq)]
enum Source<'a> {
    Draw,
    CutOut {
        picture: &'a Bytes,
        matting: Option<&'static str>,
    },
    /// A picture that was to be redrawn and that nobody has described.
    Nothing(&'a str),
}

/// Without a sheet nobody has looked at the picture, and it is taken for a photo.
fn route(picture: &Picture, sheet: &Result<SheetReply, String>) -> PictureRoute {
    sheet
        .as_ref()
        .ok()
        .and_then(|s| s.picture_route)
        .or(picture.mode.route())
        .unwrap_or(PictureRoute::Photo)
}

fn source<'a>(
    picture: Option<(&'a Picture, PictureRoute)>,
    sheet: &'a Result<SheetReply, String>,
) -> Source<'a> {
    let Some((picture, route)) = picture else {
        return Source::Draw;
    };
    let matting = match (route, sheet) {
        (PictureRoute::Photo, _) => None,
        (PictureRoute::Drawing, _) => Some(DRAWING_MATTING),
        (PictureRoute::Redraw, Ok(_)) => return Source::Draw,
        (PictureRoute::Redraw, Err(e)) => return Source::Nothing(e),
    };
    Source::CutOut {
        picture: &picture.png,
        matting,
    }
}

/// drawing → matting → the `image` event.
async fn image_leg(
    state: &AppState,
    emit: &Emitter,
    source: &Source<'_>,
    spec: &ImageSpec,
) -> oneshot::ImageOutcome {
    let started = Instant::now();
    let out = match *source {
        Source::Draw => oneshot::render_image(state, spec).await,
        Source::CutOut { picture, matting } => {
            oneshot::cut_out_picture(state, picture.clone(), matting).await
        }
        Source::Nothing(e) => oneshot::ImageOutcome {
            error: Some(e.to_string()),
            ..Default::default()
        },
    };
    let render_ms = started.elapsed().as_millis() as u64;

    match &out.b64 {
        Some(image_b64) => {
            emit.stage(
                Stage::Image,
                &ImageStage {
                    image_b64,
                    width: out.width,
                    height: out.height,
                    gate_wait_ms: out.gate_wait_ms,
                    render_ms,
                },
            )
            .await;
        }
        None => {
            let e = out
                .error
                .clone()
                .unwrap_or_else(|| "flito produced no image".to_string());
            emit.fail(Stage::Image, e).await;
        }
    }
    out
}

/// sa3 → the `sound` event. A thing the sheet says makes no noise never reaches
/// an engine and is reported as a success carrying a null.
async fn sound_leg(
    state: &AppState,
    emit: &Emitter,
    spec: Option<&SoundSpec>,
) -> oneshot::SoundOutcome {
    let started = Instant::now();
    let out = oneshot::render_sound(state, spec).await;
    let render_ms = started.elapsed().as_millis() as u64;

    match &out.error {
        None => {
            emit.stage(
                Stage::Sound,
                &SoundStage {
                    sound_b64: out.b64.as_deref(),
                    gate_wait_ms: out.gate_wait_ms,
                    render_ms,
                },
            )
            .await;
        }
        Some(e) => {
            emit.fail(Stage::Sound, e.clone()).await;
        }
    }
    out
}

// ── prompt templates ─────────────────────────────────────────────────────────

/// The rules go in before the sheet's words, so a player who types a placeholder
/// gets it drawn rather than expanded.
fn image_spec(spec: Option<&ImageSpec>, subject: &str, rules: &str) -> ImageSpec {
    let template = spec.map_or(SUBJECT, |s| s.positive.as_str());
    ImageSpec {
        positive: template
            .replace(IMAGE_RULES, rules.trim())
            .replace(SUBJECT, subject.trim())
            .trim()
            .to_string(),
        seed: spec.and_then(|s| s.seed),
    }
}

/// `None` = silence, which is a valid answer rather than a failure: either the
/// sheet named no noise, or filling the template left nothing to render.
fn sound_spec(spec: Option<&SoundSpec>, sound_desc: &str, rules: &str) -> Option<SoundSpec> {
    let template = spec.map_or(SOUND_DESC, |s| s.prompt.as_str());
    // A template that never mentions the sheet is an explicit prompt and stands
    // whatever the sheet said; one that does is silent when the sheet is.
    if template.contains(SOUND_DESC) && sound_desc.trim().is_empty() {
        return None;
    }
    let prompt = template
        .replace(SOUND_RULES, rules.trim())
        .replace(SOUND_DESC, sound_desc.trim());
    let prompt = prompt.trim();
    (!prompt.is_empty()).then(|| SoundSpec {
        prompt: prompt.to_string(),
        seconds: spec.and_then(|s| s.seconds),
        seed: spec.and_then(|s| s.seed),
    })
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::summon_picture::PictureMode;
    use serde_json::Value;

    fn parse(v: Value) -> Result<SummonRequest, (StatusCode, String)> {
        preflight(v.to_string().as_bytes())
    }

    /// The minimum body: one line of text. Everything else is the route's
    /// business.
    #[test]
    fn text_is_the_only_required_field() {
        let req = parse(json!({ "text": "a heron" })).unwrap();
        assert_eq!(req.text, "a heron");
        assert!(req.image.is_none());
        assert!(req.sound.is_none());

        let req = parse(json!({
            "text": "a heron",
            "image": { "positive": "{subject}, centred", "seed": 7 },
            "sound": { "prompt": "{sound_desc}, dry", "seconds": 2.0 },
        }))
        .unwrap();
        assert_eq!(req.image.as_ref().unwrap().seed, Some(7));
        assert_eq!(req.sound.as_ref().unwrap().seconds, Some(2.0));
    }

    #[test]
    fn a_picture_needs_no_words() {
        let req = parse(json!({ "text": "", "picture": { "image_b64": "AAAA" } })).unwrap();
        assert_eq!(req.picture.unwrap().mode, PictureMode::Auto);
        let large = "A".repeat(SUMMON_BODY_LIMIT + 1);
        assert!(parse(json!({ "text": "", "picture": { "image_b64": large } })).is_ok());
        assert_eq!(
            parse(json!({ "text": large })).unwrap_err().0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        for bad in [
            json!({ "mode": "photo" }),
            json!({ "image_b64": "AAAA", "mode": "sketch" }),
            json!({ "image_b64": "AAAA", "mime": "image/png" }),
        ] {
            let (status, _) = parse(json!({ "text": "", "picture": bad })).unwrap_err();
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }

    #[test]
    fn the_route_decides_where_the_sprite_comes_from() {
        let picture = |mode| Picture {
            png: Bytes::from_static(b"png"),
            mode,
        };
        let sheet = |picture_route| -> Result<SheetReply, String> {
            Ok(SheetReply {
                sheet: serde_json::from_value(json!({
                    "name": "Heron", "subject": "a grey heron", "facing": "right",
                    "sound_desc": "a squawk", "sound_loops": false, "height_m": 1.0,
                    "speed_mps": 11.0, "mass_kg": 1.5, "hp": 8, "strength": 3, "kind": "fighter", "locomotion": ["walk"],
                    "roaming": true, "skills": [], "fires": "", "parts": [], "death": "ragdoll",
                    "explosion_radius_m": 0.0, "mountable": false, "buoyant": true,
                    "front_back_symmetric": false, "emits": "none",
                }))
                .unwrap(),
                picture_route,
            })
        };
        let from = |mode, sheet: &Result<SheetReply, String>| {
            let picture = picture(mode);
            let route = route(&picture, sheet);
            match source(Some((&picture, route)), sheet) {
                Source::Draw => "drawn".to_string(),
                Source::CutOut { matting, .. } => {
                    format!("cut out by {}", matting.unwrap_or("default"))
                }
                Source::Nothing(e) => e.to_string(),
            }
        };
        let blind: Result<SheetReply, String> = Err("blind".to_string());

        assert_eq!(source(None, &blind), Source::Draw);
        for (route, wanted) in [
            (PictureRoute::Photo, "cut out by default"),
            (PictureRoute::Drawing, "cut out by drawing"),
            (PictureRoute::Redraw, "drawn"),
        ] {
            assert_eq!(from(PictureMode::Auto, &sheet(Some(route))), wanted);
        }
        for (mode, wanted) in [
            (PictureMode::Auto, "cut out by default"),
            (PictureMode::Photo, "cut out by default"),
            (PictureMode::Drawing, "cut out by drawing"),
            (PictureMode::Redraw, "blind"),
        ] {
            assert_eq!(from(mode, &blind), wanted, "{mode:?}");
        }
    }

    /// A typo in a template is a prompt the caller never sent and a summon that
    /// silently isn't the one it asked for, so unknown fields are a 400 at any
    /// depth rather than a dropped key.
    #[test]
    fn malformed_requests_are_rejected_before_any_engine_is_touched() {
        let cases = [
            ("not json", json!("{not json").to_string()),
            ("empty body", json!({}).to_string()),
            ("blank text", json!({ "text": "  " }).to_string()),
            (
                "blank positive",
                json!({ "text": "a heron", "image": { "positive": " " } }).to_string(),
            ),
            (
                "unknown top-level field",
                json!({ "text": "a heron", "prompt": "a goose" }).to_string(),
            ),
            (
                "unknown nested field",
                json!({ "text": "a heron", "image": { "positive": "x", "positve": "y" } })
                    .to_string(),
            ),
        ];
        for (label, body) in cases {
            let (status, msg) = preflight(body.as_bytes()).expect_err(label);
            assert_eq!(status, StatusCode::BAD_REQUEST, "{label}");
            assert!(!msg.is_empty(), "{label}");
        }
        assert!(preflight(b"{not json").is_err());
    }

    /// The event names are a contract with a separate repo, so they are stated
    /// once and the `stage` an error names is the same string as the event it is
    /// about.
    #[test]
    fn stage_names_are_the_event_names() {
        for (stage, name) in [
            (Stage::Sheet, "sheet"),
            (Stage::Image, "image"),
            (Stage::Sound, "sound"),
            (Stage::Ready, "ready"),
        ] {
            assert_eq!(stage.name(), name);
            assert_eq!(serde_json::to_value(stage).unwrap(), json!(name));
        }
    }

    /// The bytes paperworld's SSE reader actually sees: a named event per stage,
    /// one JSON object per event. A failed stage is a frame among the others and
    /// does not end the stream — everything after it still arrives.
    #[tokio::test]
    async fn each_stage_is_a_named_frame_and_a_failure_is_just_one_of_them() {
        let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(CHANNEL);
        let emit = Emitter(tx);
        emit.fail(Stage::Sound, "sa3: connection refused".to_string())
            .await;
        emit.stage(
            Stage::Ready,
            &ReadyStage {
                sheet_ok: true,
                image_ok: true,
                sound_ok: false,
                render_ms: 12_400,
                gate_wait_ms: 4200,
                picture_route: None,
            },
        )
        .await;
        drop(emit);

        let response = Sse::new(ReceiverStream::new(rx)).into_response();
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            "text/event-stream"
        );
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let wire = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            wire.contains(
                "event: error\ndata: {\"stage\":\"sound\",\"error\":\"sa3: connection refused\"}"
            ),
            "{wire}"
        );
        assert!(
            wire.contains("event: ready\ndata: {\"sheet_ok\":true"),
            "{wire}"
        );
    }

    /// The template is the caller's wrapping and the sheet is what goes inside
    /// it. A template with no placeholder is an explicit prompt and survives
    /// untouched.
    #[test]
    fn the_sheet_fills_the_callers_template() {
        let spec = |positive: &str| ImageSpec {
            positive: positive.to_string(),
            seed: Some(7),
        };
        let cases = [
            (
                "wrapped",
                Some(spec("{subject}, centred. No shadow.")),
                "a grey heron, centred. No shadow.",
            ),
            (
                "twice",
                Some(spec("{subject} beside {subject}")),
                "a grey heron beside a grey heron",
            ),
            (
                "rules",
                Some(spec("{subject}, {image_rules}")),
                "a grey heron, on white",
            ),
            ("verbatim", Some(spec("an exact prompt")), "an exact prompt"),
            ("no spec", None, "a grey heron"),
        ];
        for (label, spec, expected) in cases {
            let out = image_spec(spec.as_ref(), "  a grey heron  ", " on white ");
            assert_eq!(out.positive, expected, "{label}");
        }
        let out = image_spec(
            Some(&spec("{subject}, {image_rules}")),
            "a sign saying {image_rules}",
            "on white",
        );
        assert_eq!(out.positive, "a sign saying {image_rules}, on white");
        // The seed is the caller's and passes straight through.
        let out = image_spec(Some(&spec("{subject}")), "a heron", "on white");
        assert_eq!(out.seed, Some(7));
    }

    /// A sheet that names no noise is a silent thing, not a failed one — and an
    /// explicit prompt is rendered whatever the sheet said.
    #[test]
    fn a_soundless_sheet_renders_no_sound_but_an_explicit_prompt_still_does() {
        let spec = |prompt: &str| SoundSpec {
            prompt: prompt.to_string(),
            seconds: Some(2.0),
            seed: None,
        };
        let cases: [(&str, Option<SoundSpec>, &str, Option<&str>); 6] = [
            (
                "wrapped",
                Some(spec("{sound_desc}, dry, mono")),
                "a harsh squawk",
                Some("a harsh squawk, dry, mono"),
            ),
            (
                "rules",
                Some(spec("{sound_desc}, placid, {sound_rules}")),
                "a harsh squawk",
                Some("a harsh squawk, placid, no echo"),
            ),
            ("no spec", None, "a harsh squawk", Some("a harsh squawk")),
            (
                "silent sheet",
                Some(spec("{sound_desc}, dry, mono")),
                "  ",
                None,
            ),
            ("silent, no spec", None, "", None),
            (
                "explicit prompt",
                Some(spec("a door slam")),
                "",
                Some("a door slam"),
            ),
        ];
        for (label, spec, desc, expected) in cases {
            let out = sound_spec(spec.as_ref(), desc, "no echo");
            assert_eq!(out.as_ref().map(|s| s.prompt.as_str()), expected, "{label}");
        }
        // The knobs are the caller's; `/oneshot`'s own defaults apply to a null.
        let out = sound_spec(Some(&spec("{sound_desc}")), "a squawk", "no echo").unwrap();
        assert_eq!(out.seconds, Some(2.0));
        assert!(
            sound_spec(None, "a squawk", "no echo")
                .unwrap()
                .seconds
                .is_none()
        );
    }
}
