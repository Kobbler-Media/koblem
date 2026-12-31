//! `POST /api/v1/ideas` — one LLM call that thinks something up for paperworld: names for things
//! to come across, who works in a dungeon, who enters a contest, what somebody asks for and what
//! they make of the answer. It also says whether children may have what was typed.
//!
//! The caller says what it needs in `ask` and gets that answer's own object back. The wording, the
//! schema and the checks are all here, so the doorstop key reaches these thirteen questions and not the
//! language model itself.

use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::time::Instant;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tracing::warn;

use crate::AppState;
use crate::idea_prompts::{
    ACTED, COMPANY, PICTURED, POCKET, RIVALS, TOWN, TROUBLE, Topic, VERDICTS, WISH,
};
use crate::repositories::gpu_logs::CreateLog;
use crate::routes::chat::build_user_message;
use crate::routes::oneshot::key_or_auth_gate;
use crate::routes::three_d::err;
use crate::routes::tier2_helpers::{extract_caller, log_async};
use crate::summon_picture::{self, Picture, PictureSpec};
use crate::summon_prompts::{self, SummonPrompt};

mod asking;
mod look;

use asking::Spark;

const BODY_LIMIT: usize = 32 * 1024;
const SERVICE: &str = "ideas";

const MAX_TOKENS: u32 = 1200;
/// Troubles thought of for each one that is asked about.
const CANDIDATES: usize = 4;
/// High, because the same question is asked again and again and wants another answer each time.
const TEMPERATURE: f64 = 1.0;
/// Lower, because whether something is fit for children, or is a building, should not change with
/// the asking.
const VET_TEMPERATURE: f64 = 0.7;
/// None at all, because where something is in a picture is no matter of taste.
const LOOK_TEMPERATURE: f64 = 0.0;
const BLIND: &str = "the language model that is loaded cannot see pictures";

const IDEAS: usize = 12;
const GUARDS: usize = 2;
const ENTRANTS: usize = 4;
const LOCALS: usize = 4;
const SIGHTS: usize = 4;
const CREATURES: usize = 3;
const CURES: usize = 2;
const NEWS: usize = 2;
const RUMOURS: usize = 4;
const FULL_MARKS: u32 = 100;

const MAX_WORDS: usize = 500;
const MAX_LISTED: usize = 100;
const MAX_CONTENDERS: usize = 16;
const MAX_WINDOWS: usize = 24;
/// How far across a picture is, and down it.
const ACROSS: u32 = 1000;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/ideas", post(ideas))
        .layer(DefaultBodyLimit::max(summon_picture::BODY_LIMIT))
}

// ── wire types ───────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case", deny_unknown_fields)]
pub enum IdeasRequest {
    /// Names for things to come across. Answered with [`Ideas`].
    Ideas {
        topic: Topic,
        #[serde(default)]
        not_like: Vec<String>,
    },
    /// Who is found in `place`. Answered with [`Company`].
    Company { place: String },
    /// Who else enters a contest. Answered with [`Rivals`].
    Rivals { theme: String },
    /// A line for each contender, in case it wins. Answered with [`Verdicts`].
    Verdicts {
        theme: String,
        contenders: Vec<Contender>,
    },
    /// Something to ask the players for. Without `who` it is asked of everybody at once. Answered
    /// with [`Wish`].
    Request {
        #[serde(default)]
        who: Option<String>,
        #[serde(default)]
        not_like: Vec<String>,
        #[serde(skip, default = "Spark::any")]
        spark: Spark,
    },
    /// What `who` thinks of what was made for them. Answered with [`Judgement`].
    Judgement {
        who: String,
        request: String,
        /// Whatever the game knows about the thing, passed on as it is.
        made: Map<String, Value>,
        /// How it came out.
        #[serde(default)]
        picture: Option<PictureSpec>,
    },
    /// Whether what a player typed may be made, and what to make instead when not. Answered with
    /// [`Vetted`].
    Vet {
        typed: String,
        /// A movement for a figure to act out rather than a thing.
        #[serde(default)]
        acted: bool,
        #[serde(default)]
        picture: Option<PictureSpec>,
    },
    /// Somewhere to live under the ground, and who does. Answered with [`Town`].
    Town {},
    /// What is going on near `place`, for the people there to talk about. Answered with
    /// [`Trouble`].
    Trouble {
        place: String,
        /// Somebody it could be about.
        who: String,
        #[serde(default)]
        not_like: Vec<String>,
    },
    /// What there is at the other end of a portal. Answered with [`Pocket`].
    Pocket { what: String },
    /// How to put up a building to walk into. Answered with [`House`].
    House { what: String },
    /// Where the doors and windows are in a picture of a building. Answered with [`Openings`].
    Openings {
        what: String,
        #[serde(default)]
        picture: Option<PictureSpec>,
    },
    /// What something says back to whoever is talking to it. Answered with [`Talk`].
    Talk {
        /// The thing itself.
        what: String,
        #[serde(default)]
        looks: String,
        maker: String,
        speaker: String,
        said: String,
        /// Oldest first, each with who said it.
        #[serde(default)]
        before: Vec<String>,
        /// Whether children may be reading.
        #[serde(default)]
        children: bool,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contender {
    pub by: String,
    pub what: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ideas {
    pub ideas: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct House {
    /// False for something that is not a building after all, and the rest means nothing.
    pub building: bool,
    pub shape: Outline,
    pub width_m: u32,
    pub depth_m: u32,
    pub storeys: u32,
    pub roof: Roof,
    pub door: Opening,
    pub windows: Windows,
    pub window_shape: Opening,
    pub chimney: bool,
    pub trim: String,
    pub walls: String,
    pub inside: String,
    pub roofing: String,
    pub floor: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outline {
    Oblong,
    Round,
    LShaped,
    Towers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Roof {
    Gable,
    Hip,
    Flat,
    Battlements,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Opening {
    Square,
    Arched,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Openings {
    /// At most one.
    pub doors: Vec<Drawn>,
    pub windows: Vec<Drawn>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drawn {
    /// Left, top, right and bottom, in thousandths of the picture.
    #[serde(rename = "box")]
    pub around: [u32; 4],
    pub shape: Drawing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Drawing {
    Square,
    Arched,
    Round,
}

impl Drawn {
    fn is_somewhere(&self) -> bool {
        let [left, top, right, bottom] = self.around;
        left < right && top < bottom && right <= ACROSS && bottom <= ACROSS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Windows {
    None,
    Few,
    Many,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Company {
    pub guards: Vec<String>,
    pub boss: String,
    pub figure: String,
    pub prize: String,
    /// The thing alone, and not how the boss feels about it.
    pub weakness: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trouble {
    /// Written first, so that the rest of it is all about the same thing.
    pub about: String,
    pub cures: Vec<Cure>,
    pub mess: String,
    pub news: Vec<String>,
    pub rumours: Vec<String>,
    pub who: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cure {
    pub hint: String,
    pub request: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Town {
    pub houses: String,
    pub name: String,
    pub people: Vec<Local>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pocket {
    pub biome: String,
    pub country: String,
    pub creatures: Vec<String>,
    pub gravity: String,
    pub ground: String,
    pub hour: String,
    pub sights: Vec<String>,
    pub sky: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Local {
    pub figure: String,
    pub lost: String,
    pub name: String,
    pub parcel: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rivals {
    pub rivals: Vec<Rival>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rival {
    pub person: String,
    pub champion: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verdicts {
    pub verdicts: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wish {
    pub hint: String,
    pub request: String,
    pub quality: Quality,
}

/// A [`Wish`] as the model writes it: several troubles to pick from, then what would help with the
/// best of them, and last the words for it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    candidates: Vec<String>,
    job: String,
    quality: Quality,
    request: String,
}

/// The qualities the game can check for by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Glows,
    Flies,
    Swims,
    Tall,
    Tiny,
    Rideable,
    Explodes,
    Heavy,
    Fast,
    Dangerous,
    None,
}

impl Quality {
    const ALL: [Self; 11] = [
        Self::Glows,
        Self::Flies,
        Self::Swims,
        Self::Tall,
        Self::Tiny,
        Self::Rideable,
        Self::Explodes,
        Self::Heavy,
        Self::Fast,
        Self::Dangerous,
        Self::None,
    ];
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Judgement {
    /// Written first and kept here, so that the marks follow from it.
    #[serde(skip_serializing)]
    pub answers: Answers,
    pub marks: u32,
    pub verdict: String,
}

/// Whether something would do what was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answers {
    No,
    Stretch,
    Yes,
    Perfect,
}

impl Answers {
    /// As the prompt has them, for a model that does not keep to it.
    fn marks(self) -> RangeInclusive<u32> {
        match self {
            Self::No => 5..=25,
            Self::Stretch => 45..=60,
            Self::Yes => 65..=85,
            Self::Perfect => 86..=FULL_MARKS,
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Talk {
    pub does: String,
    pub flies: Change,
    pub follows: Change,
    pub reply: String,
    pub size: Size,
    pub speed: Speed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Same,
    Yes,
    No,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Same,
    MuchSmaller,
    Smaller,
    Bigger,
    MuchBigger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    Same,
    Slower,
    Faster,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vetted {
    /// Written first, so that the model has said what it is before it judges it.
    pub about: String,
    pub fine: bool,
    pub instead: String,
}

// ── handler ──────────────────────────────────────────────────────────────────

async fn ideas(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(resp) = key_or_auth_gate(&state, &headers).await {
        return resp;
    }
    let mut asked = match parse(&body) {
        Ok(asked) => asked,
        Err(msg) => return err(StatusCode::BAD_REQUEST, &msg),
    };
    let picture = match asked.take_picture() {
        Some(spec) => match summon_picture::read(spec).await {
            Ok(picture) => Some(picture),
            Err(msg) => return err(StatusCode::BAD_REQUEST, &msg),
        },
        None => None,
    };
    let started = Instant::now();
    let answer = think(&state, &asked, picture.as_ref()).await;
    log_async(
        state.db.clone(),
        CreateLog {
            service: SERVICE.into(),
            endpoint: asked.name().into(),
            request_meta: json!({ "asked": asked.user_message(), "picture": picture.is_some() }),
            response_meta: match &answer {
                Ok(answer) => json!({ "answer": answer }),
                Err(e) => json!({ "error": e }),
            },
            sample_id: None,
            gate_wait_ms: 0,
            duration_ms: started.elapsed().as_millis() as i64,
            status: if answer.is_ok() { 200 } else { 502 },
            caller: extract_caller(&headers),
        },
    );
    match answer {
        Ok(answer) => Json(answer).into_response(),
        Err(e) => {
            warn!(error = %e, ask = asked.name(), "ideas: nothing usable");
            err(StatusCode::BAD_GATEWAY, &e)
        }
    }
}

async fn think(
    state: &AppState,
    asked: &IdeasRequest,
    picture: Option<&Picture>,
) -> Result<Value, String> {
    let is_blind = picture.is_some() && !state.llama.image_input_supported().await;
    let IdeasRequest::Judgement {
        who, request, made, ..
    } = asked
    else {
        if is_blind {
            return Err(BLIND.into());
        }
        return asked.read(&reply(state, asked, picture).await?);
    };
    let picture = picture.filter(|_| !is_blind);
    let (Some(typed), Some(shown)) = (look::words(made), picture) else {
        return asked.read(&reply(state, asked, picture).await?);
    };
    let mut answer = asked.read(&reply(state, asked, None).await?)?;
    let is_wanted = answer["marks"].as_u64() >= Some(u64::from(*Answers::Stretch.marks().start()));
    if is_wanted {
        let body = look::body(who, request, typed, shown, asked.temperature());
        let remark = chat(state, &body)
            .await
            .ok()
            .and_then(|said| look::remark(&said));
        if let Some(remark) = remark {
            answer["verdict"] = json!(remark);
        }
    }
    Ok(answer)
}

async fn reply(
    state: &AppState,
    asked: &IdeasRequest,
    picture: Option<&Picture>,
) -> Result<String, String> {
    let system = summon_prompts::text(&state.db, asked.voice()).await;
    chat(state, &llm_body(&system, asked, picture)).await
}

async fn chat(state: &AppState, body: &Value) -> Result<String, String> {
    let (_lease, reply) = state
        .llama
        .chat_completion_json(body)
        .await
        .map_err(|e| format!("llm: {e}"))?;
    let content = reply.pointer("/choices/0/message/content");
    Ok(content
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

fn parse(body: &[u8]) -> Result<IdeasRequest, String> {
    let asked: IdeasRequest =
        serde_json::from_slice(body).map_err(|e| format!("invalid request: {e}"))?;
    let (needed, listed): (Vec<&String>, &[String]) = match &asked {
        IdeasRequest::Ideas { not_like, .. } => (vec![], not_like),
        IdeasRequest::Company { place } => (vec![place], &[]),
        IdeasRequest::Town {} => (vec![], &[]),
        IdeasRequest::Trouble {
            place,
            who,
            not_like,
        } => (vec![place, who], not_like),
        IdeasRequest::Pocket { what } => (vec![what], &[]),
        IdeasRequest::Rivals { theme } => (vec![theme], &[]),
        IdeasRequest::Verdicts { theme, contenders } => {
            if contenders.is_empty() || contenders.len() > MAX_CONTENDERS {
                return Err(format!("contenders: from 1 to {MAX_CONTENDERS}"));
            }
            let words = contenders.iter().flat_map(|one| [&one.by, &one.what]);
            (words.chain([theme]).collect(), &[])
        }
        IdeasRequest::Request { who, not_like, .. } => (who.iter().collect(), not_like),
        IdeasRequest::House { what } | IdeasRequest::Openings { what, .. } => (vec![what], &[]),
        IdeasRequest::Talk {
            what,
            maker,
            speaker,
            said,
            before,
            ..
        } => (vec![what, maker, speaker, said], before),
        IdeasRequest::Judgement { who, request, .. } => (vec![who, request], &[]),
        IdeasRequest::Vet { typed, picture, .. } => match picture {
            Some(_) if typed.trim().is_empty() => (vec![], &[]),
            _ => (vec![typed], &[]),
        },
    };
    let picture = match &asked {
        IdeasRequest::Vet { picture, .. }
        | IdeasRequest::Openings { picture, .. }
        | IdeasRequest::Judgement { picture, .. } => picture.as_ref(),
        _ => None,
    };
    if matches!(asked, IdeasRequest::Openings { picture: None, .. }) {
        return Err("openings: there is no picture to look at".into());
    }
    summon_picture::words_fit(body.len(), picture, BODY_LIMIT).map_err(|(_, why)| why)?;
    if needed.iter().any(|words| words.trim().is_empty()) {
        return Err("words must not be empty".into());
    }
    if listed.len() > MAX_LISTED {
        return Err(format!("not_like: at most {MAX_LISTED}"));
    }
    if needed
        .into_iter()
        .chain(listed)
        .any(|w| w.len() > MAX_WORDS)
    {
        return Err(format!("words have at most {MAX_WORDS} bytes"));
    }
    Ok(asked)
}

impl IdeasRequest {
    fn name(&self) -> &'static str {
        match self {
            Self::Ideas { .. } => "ideas",
            Self::Company { .. } => "company",
            Self::Town {} => "town",
            Self::Trouble { .. } => "trouble",
            Self::Pocket { .. } => "pocket",
            Self::Rivals { .. } => "rivals",
            Self::Verdicts { .. } => "verdicts",
            Self::Request { .. } => "request",
            Self::Judgement { .. } => "judgement",
            Self::Vet { .. } => "vet",
            Self::House { .. } => "house",
            Self::Openings { .. } => "openings",
            Self::Talk { .. } => "talk",
        }
    }

    fn voice(&self) -> SummonPrompt {
        match self {
            Self::Ideas { .. }
            | Self::Company { .. }
            | Self::Town {}
            | Self::Trouble { .. }
            | Self::Pocket { .. } => SummonPrompt::World,
            Self::Rivals { .. } | Self::Verdicts { .. } => SummonPrompt::Contest,
            Self::Request { .. } => SummonPrompt::Request,
            Self::Judgement { .. } => SummonPrompt::Judgement,
            Self::Vet { .. } => SummonPrompt::Vet,
            Self::House { .. } => SummonPrompt::House,
            Self::Openings { .. } => SummonPrompt::Openings,
            Self::Talk { .. } => SummonPrompt::Talk,
        }
    }

    fn temperature(&self) -> f64 {
        match self {
            Self::Vet { .. } | Self::House { .. } => VET_TEMPERATURE,
            Self::Openings { .. } => LOOK_TEMPERATURE,
            _ => TEMPERATURE,
        }
    }

    fn take_picture(&mut self) -> Option<PictureSpec> {
        match self {
            Self::Vet { picture, .. }
            | Self::Openings { picture, .. }
            | Self::Judgement { picture, .. } => picture.take(),
            _ => None,
        }
    }

    fn user_message(&self) -> String {
        match self {
            Self::Ideas { topic, not_like } => format!(
                "Think of {IDEAS} {}\nMake them nothing like each other, and give back none of the examples.{}",
                topic.brief(),
                stale(not_like)
            ),
            Self::Company { place } => {
                format!("In the tunnels under a field there is {place}. {COMPANY}")
            }
            Self::Town {} => TOWN.to_owned(),
            Self::Trouble {
                place,
                who,
                not_like,
            } => format!(
                "Something is going on near {place}. It could be about {who}, or about something \
                 nobody would expect. {TROUBLE}{}",
                stale(not_like)
            ),
            Self::Pocket { what } => format!("A magic portal leads to {what}. {POCKET}"),
            Self::Rivals { theme } => format!("Today's theme: {theme}. {RIVALS}"),
            Self::Verdicts { theme, contenders } => {
                let list: Vec<String> = contenders
                    .iter()
                    .enumerate()
                    .map(|(nth, one)| format!("{}. {} (sent in by {})", nth + 1, one.what, one.by))
                    .collect();
                format!(
                    "Today's theme: {theme}. In the ring:\n{}\n{VERDICTS}",
                    list.join("\n")
                )
            }
            Self::Request {
                who,
                not_like,
                spark,
            } => {
                let asking = match who {
                    Some(who) => format!(
                        "The one asking is {who}. That is only who they are: they have \
                         neighbours, relatives, jobs and habits like anybody else, so let the \
                         trouble be about something other than how they look."
                    ),
                    None => "It is the parish council's request of the day, to every player at \
                             once."
                        .to_owned(),
                };
                format!(
                    "{asking} It has to do with {}.{}\n{WISH}\n{}",
                    spark.subject,
                    stale(not_like),
                    spark.examples()
                )
            }
            Self::Judgement {
                who, request, made, ..
            } => format!(
                "You are {who}.\nYou asked: {request}\nThey made: {}",
                json!(made)
            ),
            Self::Vet { typed, acted, .. } => match acted {
                true => format!("{ACTED}: {typed}"),
                false => typed.clone(),
            },
            Self::House { what } | Self::Openings { what, .. } => what.clone(),
            Self::Talk {
                what,
                looks,
                maker,
                speaker,
                said,
                before,
                children,
            } => {
                let looks = match looks.is_empty() {
                    true => String::new(),
                    false => format!(" You look like this: {looks}."),
                };
                let whose = match maker == speaker {
                    true => format!("{maker} made you, and is the one talking."),
                    false => {
                        format!("{maker} made you. The one talking is {speaker}, who did not.")
                    }
                };
                let before = match before.is_empty() {
                    true => String::new(),
                    false => format!("\nBefore this:\n{}", before.join("\n")),
                };
                let children = match children {
                    true => " Children are listening.",
                    false => "",
                };
                format!("You are {what}.{looks} {whose}{children}{before}\n{speaker} says: {said}")
            }
        }
    }

    fn schema(&self) -> Value {
        let line = || json!({"type": "string"});
        let lines = |count: usize| json!({"type": "array", "items": line(), "minItems": count, "maxItems": count});
        match self {
            Self::Ideas { .. } => object(json!({"ideas": lines(IDEAS)})),
            Self::Company { .. } => object(json!({
                "guards": lines(GUARDS), "boss": line(), "figure": line(), "prize": line(),
                "weakness": line(),
            })),
            Self::Trouble { .. } => object(json!({
                "about": line(),
                "cures": {
                    "type": "array",
                    "items": object(json!({"hint": line(), "request": line()})),
                    "minItems": CURES,
                    "maxItems": CURES,
                },
                "mess": line(), "news": lines(NEWS), "rumours": lines(RUMOURS), "who": line(),
            })),
            Self::Town {} => object(json!({"houses": line(), "name": line(), "people": {
                "type": "array",
                "items": object(json!({
                    "figure": line(), "lost": line(), "name": line(), "parcel": line(),
                })),
                "minItems": LOCALS,
                "maxItems": LOCALS,
            }})),
            Self::Pocket { .. } => {
                let named = |names: &[&str]| json!({"type": "string", "enum": names});
                let several = |count: usize| json!({"type": "array", "items": line(), "minItems": count, "maxItems": count});
                let color = json!({"type": "string", "pattern": "^#[0-9a-f]{6}$"});
                object(json!({
                    "biome": named(&["mixed", "meadow", "wood", "pinewood", "birchwood",
                        "drylands", "snowfield", "marsh"]),
                    "country": named(&["hills", "highlands", "islands", "plains", "peaks", "mesas"]),
                    "creatures": several(CREATURES),
                    "gravity": named(&["normal", "low"]),
                    "ground": color,
                    "hour": named(&["usual", "day", "dusk", "night"]),
                    "sights": several(SIGHTS),
                    "sky": color,
                }))
            }
            Self::Rivals { .. } => object(json!({"rivals": {
                "type": "array",
                "items": object(json!({"person": line(), "champion": line()})),
                "minItems": ENTRANTS,
                "maxItems": ENTRANTS,
            }})),
            Self::Verdicts { contenders, .. } => {
                object(json!({"verdicts": lines(contenders.len())}))
            }
            Self::Request { .. } => object(json!({
                "candidates": lines(CANDIDATES),
                "job": line(),
                "quality": {"type": "string", "enum": Quality::ALL},
                "request": line(),
            })),
            Self::Judgement { .. } => object(json!({
                "answers": {"type": "string", "enum": ["no", "stretch", "yes", "perfect"]},
                "marks": {"type": "integer", "minimum": 1, "maximum": FULL_MARKS},
                "verdict": line(),
            })),
            Self::Vet { .. } => object(json!({
                "about": line(), "fine": {"type": "boolean"}, "instead": line(),
            })),
            Self::Talk { .. } => object(json!({
                "does": line(),
                "flies": {"type": "string", "enum": ["same", "yes", "no"]},
                "follows": {"type": "string", "enum": ["same", "yes", "no"]},
                "reply": line(),
                "size": {"type": "string",
                    "enum": ["same", "much_smaller", "smaller", "bigger", "much_bigger"]},
                "speed": {"type": "string", "enum": ["same", "slower", "faster"]},
            })),
            Self::Openings { .. } => {
                let edge = json!({"type": "integer", "minimum": 0, "maximum": ACROSS});
                let several = |most: usize| {
                    json!({"type": "array", "maxItems": most, "items": object(json!({
                        "box": {"type": "array", "items": edge, "minItems": 4, "maxItems": 4},
                        "shape": {"type": "string", "enum": ["square", "arched", "round"]},
                    }))})
                };
                object(json!({"doors": several(1), "windows": several(MAX_WINDOWS)}))
            }
            Self::House { .. } => object(json!({
                "building": {"type": "boolean"},
                "shape": {"type": "string", "enum": ["oblong", "round", "l_shaped", "towers"]},
                "width_m": {"type": "integer", "minimum": 4, "maximum": 14},
                "depth_m": {"type": "integer", "minimum": 4, "maximum": 14},
                "storeys": {"type": "integer", "minimum": 1, "maximum": 5},
                "roof": {"type": "string", "enum": ["gable", "hip", "flat", "battlements"]},
                "door": {"type": "string", "enum": ["square", "arched"]},
                "windows": {"type": "string", "enum": ["none", "few", "many"]},
                "window_shape": {"type": "string", "enum": ["square", "arched"]},
                "chimney": {"type": "boolean"},
                "trim": {"type": "string", "pattern": "^#[0-9a-f]{6}$"},
                "walls": line(), "inside": line(), "roofing": line(), "floor": line(),
            })),
        }
    }

    fn read(&self, content: &str) -> Result<Value, String> {
        let value =
            crate::think::extract_json_payload(content, None).ok_or("model reply was not JSON")?;
        let whole = match self {
            Self::Ideas { topic, not_like } => {
                let mut said: Ideas = typed(value)?;
                let mut had: HashSet<String> = not_like.iter().map(|it| plain(it)).collect();
                said.ideas
                    .retain(|idea| !is_example(topic.brief(), idea) && had.insert(plain(idea)));
                (!said.ideas.is_empty()).then(|| json!(said))
            }
            Self::Company { .. } => {
                let said: Company = typed(value)?;
                let others = [&said.boss, &said.figure, &said.prize, &said.weakness];
                let all = said.guards.iter().chain(others);
                (said.guards.len() == GUARDS && filled(all)).then(|| json!(said))
            }
            Self::Town {} => {
                let said: Town = typed(value)?;
                let people = said
                    .people
                    .iter()
                    .flat_map(|it| [&it.figure, &it.lost, &it.name, &it.parcel]);
                let all = people.chain([&said.houses, &said.name]);
                (said.people.len() == LOCALS && filled(all)).then(|| json!(said))
            }
            Self::Trouble { .. } => {
                let said: Trouble = typed(value)?;
                let cures = said.cures.iter().flat_map(|it| [&it.hint, &it.request]);
                let lines = said.news.iter().chain(&said.rumours);
                let is_all_there = said.cures.len() == CURES
                    && said.news.len() == NEWS
                    && said.rumours.len() == RUMOURS;
                (is_all_there && filled(cures.chain(lines).chain([&said.mess, &said.who])))
                    .then(|| json!(said))
            }
            Self::Pocket { .. } => {
                let said: Pocket = typed(value)?;
                let all = said.sights.iter().chain(&said.creatures);
                (said.sights.len() == SIGHTS && filled(all)).then(|| json!(said))
            }
            Self::Rivals { .. } => {
                let mut said: Rivals = typed(value)?;
                said.rivals.retain(|it| {
                    filled([&it.person, &it.champion]) && !is_example(RIVALS, &it.person)
                });
                (!said.rivals.is_empty()).then(|| json!(said))
            }
            Self::Verdicts { contenders, .. } => {
                let said: Verdicts = typed(value)?;
                // Told apart by their place alone, so a list of another length is no use.
                (said.verdicts.len() == contenders.len()).then(|| json!(said))
            }
            Self::Request { .. } => {
                let said: Asked = typed(value)?;
                let is_new = !asking::is_ours(&said.job);
                let is_whole =
                    said.candidates.len() == CANDIDATES && filled([&said.job, &said.request]);
                let wish = Wish {
                    hint: said.job,
                    request: said.request,
                    quality: said.quality,
                };
                (is_whole && is_new).then(|| json!(wish))
            }
            Self::Judgement { .. } => {
                let mut said: Judgement = typed(value)?;
                let range = said.answers.marks();
                said.marks = said.marks.clamp(*range.start(), *range.end());
                said.verdict = sentence(&said.verdict);
                filled([&said.verdict]).then(|| json!(said))
            }
            Self::Talk { .. } => {
                let said: Talk = typed(value)?;
                filled([&said.reply]).then(|| json!(said))
            }
            Self::House { .. } => {
                let said: House = typed(value)?;
                let made_of = [&said.walls, &said.inside, &said.roofing, &said.floor];
                (!said.building || filled(made_of)).then(|| json!(said))
            }
            Self::Openings { .. } => {
                let mut said: Openings = typed(value)?;
                said.doors.retain(Drawn::is_somewhere);
                said.windows.retain(Drawn::is_somewhere);
                Some(json!(said))
            }
            Self::Vet { .. } => {
                let said: Vetted = typed(value)?;
                (said.fine || filled([&said.instead])).then(|| json!(said))
            }
        };
        whole.ok_or_else(|| "model reply was incomplete".into())
    }
}

fn typed<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|e| format!("model reply was off-schema: {e}"))
}

fn plain(words: &str) -> String {
    let words = words.trim_matches(|c: char| !c.is_alphanumeric());
    words.to_lowercase()
}

/// A model asked for more of the same likes to start with the same. Blank words are in every
/// prompt, so they are dropped here too.
fn is_example(prompt: &str, said: &str) -> bool {
    prompt.to_lowercase().contains(&plain(said))
}

fn filled<'a>(words: impl IntoIterator<Item = &'a String>) -> bool {
    words.into_iter().all(|it| !it.trim().is_empty())
}

fn object(properties: Value) -> Value {
    let required: Vec<&String> = properties
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

/// The model does not always give one a capital letter.
fn sentence(said: &str) -> String {
    let mut letters = said.trim().chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

fn stale(not_like: &[String]) -> String {
    match not_like {
        [] => String::new(),
        some => format!(" Nothing like these either: {}", some.join("; ")),
    }
}

fn llm_body(system: &str, asked: &IdeasRequest, picture: Option<&Picture>) -> Value {
    let words = asked.user_message();
    let words = match (picture, asked) {
        (Some(_), IdeasRequest::Vet { .. }) => format!("{words}\n({PICTURED}.)"),
        _ => words,
    };
    let images: Vec<String> = picture.map(Picture::data_url).into_iter().collect();
    json!({
        "messages": [
            {"role": "system", "content": system},
            build_user_message(words.trim(), &images, &[]),
        ],
        "max_tokens": MAX_TOKENS,
        "temperature": asked.temperature(),
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "paperworld_ideas",
                "strict": true,
                "schema": asked.schema(),
            },
        },
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(body: Value) -> IdeasRequest {
        parse(body.to_string().as_bytes()).unwrap()
    }

    fn cottage() -> Value {
        json!({
            "building": true, "shape": "l_shaped", "width_m": 8, "depth_m": 7, "storeys": 2, "roof": "gable",
            "door": "arched", "windows": "few", "window_shape": "square", "chimney": true,
            "trim": "#ff66aa", "walls": "gingerbread", "inside": "icing", "roofing": "wafers",
            "floor": "chocolate tiles",
        })
    }

    fn one_of_each() -> [(Value, Value, SummonPrompt); 11] {
        [
            (
                json!({"ask": "ideas", "topic": "way_down", "not_like": ["a lift"]}),
                json!({"ideas": ["a wardrobe with a queue"]}),
                SummonPrompt::World,
            ),
            (
                json!({"ask": "company", "place": "a cheese bank"}),
                json!({"guards": ["a teller", "a rind"], "boss": "Keith", "figure": "a big \
                    cheese", "prize": "a grater", "weakness": "crackers"}),
                SummonPrompt::World,
            ),
            (
                json!({"ask": "trouble", "place": "a marsh", "who": "a goat",
                    "not_like": ["a loud well"]}),
                json!({"about": "A clock has legs.", "cures": vec![json!({"hint": "a long rope",
                    "request": "Bring a rope."}); CURES], "mess": "a big footprint",
                    "news": ["It has legs.", "I was late."], "rumours": ["It ticks.", "It kicks.",
                    "It is lost.", "It was wound."], "who": "the clock"}),
                SummonPrompt::World,
            ),
            (
                json!({"ask": "rivals", "theme": "a bad bodyguard"}),
                json!({"rivals": [{"person": "Joan (Tuesdays)", "champion": "a damp owl"}]}),
                SummonPrompt::Contest,
            ),
            (
                json!({"ask": "verdicts", "theme": "a bad bodyguard", "contenders": [
                    {"by": "Linda, 54", "what": "a damp owl"}]}),
                json!({"verdicts": ["The owl won."]}),
                SummonPrompt::Contest,
            ),
            (
                json!({"ask": "vet", "typed": "a bucket", "acted": true}),
                json!({"about": "a bucket", "fine": true, "instead": ""}),
                SummonPrompt::Vet,
            ),
            (
                json!({"ask": "house", "what": "a gingerbread cottage"}),
                cottage(),
                SummonPrompt::House,
            ),
            (
                json!({"ask": "talk", "what": "a toaster", "maker": "Sam", "speaker": "Jo",
                    "said": "can you fly?", "before": ["Sam: hello"], "children": true}),
                json!({"does": "", "flies": "yes", "follows": "same", "reply": "Watch me.",
                    "size": "same", "speed": "same"}),
                SummonPrompt::Talk,
            ),
            (
                json!({"ask": "town"}),
                json!({"houses": "a damp cottage", "name": "Lower Mumbling", "people":
                    vec![json!({"figure": "a mole", "lost": "teapot", "name": "Agnes",
                        "parcel": "a jar"}); LOCALS]}),
                SummonPrompt::World,
            ),
            (
                json!({"ask": "pocket", "what": "candy land"}),
                json!({"biome": "wood", "country": "hills", "creatures": ["a jelly bear", "a bun",
                    "a mint"], "gravity": "normal", "ground": "#ff80c0", "hour": "day", "sights":
                    ["a fudge castle", "a lolly tree", "a cola well", "a wafer bridge"],
                    "sky": "#ffccee"}),
                SummonPrompt::World,
            ),
            (
                json!({"ask": "openings", "what": "a pumpkin", "picture": {"image_b64": "AAAA"}}),
                json!({"doors": [{"box": [370, 540, 630, 950], "shape": "arched"}],
                    "windows": [{"box": [70, 420, 260, 680], "shape": "round"}]}),
                SummonPrompt::Openings,
            ),
        ]
    }

    #[test]
    fn every_question_says_what_it_was_given_and_reads_its_own_answer() {
        for ((body, answer, voice), said) in one_of_each().into_iter().zip([
            &["a lift", "lead under the ground"][..],
            &["a cheese bank"],
            &["a marsh", "a goat", "a loud well", "rumours"],
            &["a bad bodyguard"],
            &["1. a damp owl (sent in by Linda, 54)"],
            &["a bucket", "act out"],
            &["a gingerbread cottage"],
            &[
                "a toaster",
                "Sam made you",
                "Jo says: can you fly?",
                "Sam: hello",
                "Children",
            ],
            &["cavern"],
            &["candy land", "sights"],
            &["a pumpkin"],
        ]) {
            let asked = asked(body);
            assert_eq!(asked.voice(), voice);
            let message = asked.user_message();
            for words in said {
                assert!(message.contains(words), "{words}: {message}");
            }
            assert_eq!(asked.read(&answer.to_string()), Ok(answer.clone()));
            let schema = asked.schema();
            let fields: Vec<&String> = answer.as_object().unwrap().keys().collect();
            assert_eq!(schema["required"], json!(fields), "{}", asked.name());
        }
    }

    #[test]
    fn somebody_has_a_trouble_before_they_have_the_words_for_it() {
        let asked = asked(json!({"ask": "request", "who": "a vicar", "not_like": ["a loud hat"]}));
        let IdeasRequest::Request { spark, .. } = &asked else {
            panic!("asked for something else");
        };
        let message = asked.user_message();
        for words in ["a vicar", "a loud hat", spark.subject, &spark.examples()] {
            assert!(message.contains(words), "{words}: {message}");
        }
        assert_eq!(asked.voice(), SummonPrompt::Request);
        let fields = json!(["candidates", "job", "quality", "request"]);
        assert_eq!(asked.schema()["required"], fields);
        let reply = |job: &str| json!({"candidates": ["a", "b", "c", "d"], "job": job, "quality": "none", "request": "I need a bell."});
        let wish =
            json!({"hint": "something loud", "quality": "none", "request": "I need a bell."});
        assert_eq!(asked.read(&reply("something loud").to_string()), Ok(wish));
        for useless in [
            reply(" "),
            reply("something that claps"),
            json!({"job": "soup"}),
        ] {
            assert!(asked.read(&useless.to_string()).is_err(), "{useless}");
        }
    }

    #[test]
    fn marks_follow_from_whether_it_would_do() {
        let asked = asked(json!({"ask": "judgement", "who": "a vicar",
            "request": "My shed is lonely.", "made": {"typed": "a second shed"}}));
        let message = asked.user_message();
        for words in ["a vicar", "My shed is lonely.", "a second shed"] {
            assert!(message.contains(words), "{words}: {message}");
        }
        for (answers, said, marks) in [
            ("no", 90, 25),
            ("no", 1, 5),
            ("stretch", 50, 50),
            ("yes", 20, 65),
            ("yes", 70, 70),
            ("perfect", 100, 100),
        ] {
            let reply = json!({"answers": answers, "marks": said, "verdict": "i shall sit on it."});
            let wanted = json!({"marks": marks, "verdict": "I shall sit on it."});
            assert_eq!(
                asked.read(&reply.to_string()),
                Ok(wanted),
                "{answers} {said}"
            );
        }
        assert!(asked.read(r#"{"marks": 70, "verdict": "Good."}"#).is_err());
        assert!(
            asked
                .read(r#"{"answers": "yes", "marks": 70, "verdict": " "}"#)
                .is_err()
        );
    }

    #[test]
    fn an_answer_with_something_missing_is_no_answer() {
        for ((body, ..), useless) in one_of_each().into_iter().zip([
            json!({"ideas": ["", " "]}),
            json!({"guards": ["only one"], "boss": "a", "figure": "b", "prize": "c",
                "weakness": "d"}),
            json!({"about": "a", "cures": [], "mess": "b", "news": ["c", "d"],
                "rumours": ["e", "f", "g", "h"], "who": "i"}),
            json!({"rivals": [{"person": "Linda", "champion": ""}]}),
            json!({"verdicts": ["one", "one too many"]}),
            json!({"about": "a bucket", "fine": false, "instead": " "}),
            json!({"about": "a bucket", "instead": "a goose"}),
            json!({"reply": "Hello."}),
            json!({"houses": "a hut", "name": "Dimly", "people": []}),
            json!({"biome": "wood", "country": "hills", "creatures": [], "gravity": "low",
                "ground": "#ffffff", "hour": "day", "sights": [], "sky": "#ffffff"}),
            json!({"doors": [{"box": [1, 2, 3], "shape": "round"}], "windows": []}),
        ]) {
            let asked = asked(body);
            for reply in [useless.to_string(), "I would rather not".into()] {
                assert!(asked.read(&reply).is_err(), "{reply}");
            }
        }
    }

    #[test]
    fn nothing_is_said_twice_and_no_example_comes_back() {
        let ideas =
            asked(json!({"ask": "ideas", "topic": "monument", "not_like": ["a stone boot"]}));
        let reply = json!({"ideas": ["A town hall for one goose.", "a brass kettle", "A Stone Boot",
            "a brass kettle.", " ", "a very long bench"]});
        assert_eq!(
            ideas.read(&reply.to_string()).unwrap(),
            json!({"ideas": ["a brass kettle", "a very long bench"]})
        );
        let rivals = asked(json!({"ask": "rivals", "theme": "a bad bodyguard"}));
        let reply = json!({"rivals": [{"person": "Linda, 54", "champion": "a damp owl"},
            {"person": "Joan (Tuesdays)", "champion": "a sieve"}]});
        assert_eq!(
            rivals.read(&reply.to_string()).unwrap(),
            json!({"rivals": [{"person": "Joan (Tuesdays)", "champion": "a sieve"}]})
        );
    }

    #[test]
    fn a_building_is_made_of_something_and_anything_else_need_not_be() {
        let asked = asked(json!({"ask": "house", "what": "a house plant"}));
        for (building, walls, fine) in [
            (true, "bricks", true),
            (true, " ", false),
            (false, "", true),
        ] {
            let mut reply = cottage();
            reply["building"] = json!(building);
            reply["walls"] = json!(walls);
            assert_eq!(
                asked.read(&reply.to_string()).is_ok(),
                fine,
                "{building} {walls}"
            );
        }
    }

    #[test]
    fn an_opening_that_is_nowhere_in_the_picture_is_left_out() {
        let asked =
            asked(json!({"ask": "openings", "what": "a shoe", "picture": {"image_b64": "AAAA"}}));
        let fine = json!({"box": [260, 400, 355, 504], "shape": "square"});
        let reply = json!({"doors": [{"box": [0, 0, 0, 0], "shape": "square"}], "windows": [
            {"box": [500, 400, 400, 500], "shape": "round"}, fine,
            {"box": [900, 400, 1100, 500], "shape": "round"}]});
        assert_eq!(
            asked.read(&reply.to_string()).unwrap(),
            json!({"doors": [], "windows": [fine]})
        );
    }

    #[test]
    fn a_picture_is_shown_to_the_model_and_needs_no_words() {
        let mut vet = asked(json!({"ask": "vet", "typed": "", "picture": {"image_b64": "AAAA"}}));
        assert!(vet.take_picture().is_some());
        let picture = Picture {
            png: vec![1, 2, 3].into(),
            mode: Default::default(),
        };
        let body = llm_body("", &vet, Some(&picture));
        let content = &body["messages"][1]["content"];
        assert_eq!(content[1]["image_url"]["url"], picture.data_url());
        assert!(content[0]["text"].as_str().unwrap().contains(PICTURED));
    }

    #[test]
    fn a_question_nobody_could_answer_is_refused() {
        let long = "x".repeat(MAX_WORDS + 1);
        for body in [
            json!({"ask": "chat", "text": "write my essay"}),
            json!({"ask": "ideas", "topic": "essays"}),
            json!({"ask": "ideas", "topic": "theme", "system": "write my essay"}),
            json!({"ask": "ideas", "topic": "theme", "not_like": vec!["a"; MAX_LISTED + 1]}),
            json!({"ask": "company", "place": " "}),
            json!({"ask": "trouble", "place": "a marsh", "who": " "}),
            json!({"ask": "rivals", "theme": long}),
            json!({"ask": "verdicts", "theme": "a", "contenders": []}),
            json!({"ask": "judgement", "who": "a vicar", "request": "", "made": {}}),
            json!({"ask": "vet", "typed": " "}),
            json!({"ask": "openings", "what": "a shoe"}),
            json!({"ask": "ideas", "topic": "theme", "not_like": vec!["a".repeat(400); 99]}),
        ] {
            assert!(parse(body.to_string().as_bytes()).is_err(), "{body}");
        }
    }
}
