//! `POST /api/v1/character_sheet` — one LLM call, one structured sheet for the thing a player just
//! typed. Built for paperworld, which summons from a line of free text.
//!
//! **`height_m` is why this exists.** The caller had no idea how big a summon was, so an ant and a
//! cathedral both arrived at the sprite's default scale. Everything else on the sheet is what the
//! client needs to place, animate and simulate the thing without a second round trip — how it
//! moves, which of its parts move, what it does when it dies.
//!
//! **One call, no repair pass.** An out-of-schema reply is a 502 carrying the parse error, not a
//! defaulted sheet: every field is required and unknown fields are rejected, so a model that
//! renames `height_m` fails loudly instead of handing the game a 0-metre cathedral.
//!
//! **Auth is `/oneshot`'s shared-secret header**, not `require_auth` — same caller, same doorstop.
//! See [`crate::routes::oneshot::key_ok`].
//!
//! `routes/summon.rs` streams this sheet as the first stage of a summon, through [`sheet_for`] —
//! the same call, the same prompt, the same gate.

use std::time::Instant;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use koblem_client::types::Facing;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::warn;

use crate::AppState;
use crate::repositories::gpu_logs::CreateLog;
use crate::routes::chat::build_user_message;
use crate::routes::oneshot::{API_KEY_HEADER, key_ok};
use crate::routes::tier2_helpers::{extract_caller, log_async};
use crate::summon_picture::{self, Picture, PictureMode, PictureRoute, PictureSpec};
use crate::summon_prompts::{self, SummonPrompt};

/// One line of player text. Generous for a sentence, small enough that nobody parks the LLM behind
/// a pasted novel.
const CHARACTER_SHEET_BODY_LIMIT: usize = 16 * 1024;

/// Its own gpu-log bucket, so sheet calls stay separable from `/oneshot`'s renders.
const SERVICE: &str = "character_sheet";
const ENDPOINT: &str = "character_sheet";

/// The sheet is small and fixed-shape; the only thing that can run long is `parts`.
const MAX_TOKENS: u32 = 600;
/// A picture is first described and then has every feature of it carried into [`APPEARANCE`].
const MAX_TOKENS_WITH_PICTURE: u32 = 900;

/// What the reply to a picture carries beside the sheet. llama.cpp writes the keys in the order
/// the schema lists them, which here is alphabetical: these come first, so the model looks, then
/// chooses, and only then describes.
const ABOUT_PICTURE: &str = "about_picture";
const ABOUT_ROUTE: &str = "about_route";

/// What the model calls [`CharacterSheet::subject`]. The same alphabetical order put `subject` last,
/// and with nothing left to write after it the model kept describing until the tokens ran out: half
/// the sheets were cut off mid-sentence. This name comes before every other field of the sheet.
const APPEARANCE: &str = "appearance";

const NO_WORDS: &str = "(no words, only the picture)";
const BLIND_REDRAW: &str = "the language model that is loaded cannot see pictures, so this one \
                            cannot be redrawn; use it as it is, or describe it in words";
const BLIND_AND_WORDLESS: &str = "the language model that is loaded cannot see pictures; say in \
                                  words what this one shows";

/// Low, but not zero: the sheet is mostly recall (how tall IS a heron), while `name` and
/// `sound_desc` want a little life.
const TEMPERATURE: f64 = 0.3;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/character_sheet", post(character_sheet))
        .layer(DefaultBodyLimit::max(summon_picture::BODY_LIMIT))
}

// ── wire types ───────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CharacterSheetRequest {
    /// What the player typed, verbatim. May be empty beside a picture.
    pub text: String,
    #[serde(default)]
    pub picture: Option<PictureSpec>,
}

/// The sheet, and for a request with a picture what is to be done with that picture.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SheetReply {
    #[serde(flatten)]
    pub sheet: CharacterSheet,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture_route: Option<PictureRoute>,
}

/// The sheet, returned as the whole response body. `Deserialize` is the load-bearing half — it is
/// how the model's reply is read — and `deny_unknown_fields` plus the absence of any `#[serde(
/// default)]` is what makes an off-schema reply an error rather than a half-filled sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterSheet {
    pub name: String,
    /// Prose for the image generator, which conditions on a vision-language description rather
    /// than a tag list. Unbounded here; the prompt asks for 15–40 words.
    pub subject: String,
    /// Where the front of the thing points in the picture `subject` describes. The caller hands it
    /// back with the picture, because a car drawn from the side would otherwise drive sideways.
    pub facing: Facing,
    /// The noise, not the thing making it. The prompt asks for one even from something silent, so
    /// this is empty only when the model declined — which the caller still honours by skipping the
    /// sound render rather than generating silence.
    pub sound_desc: String,
    /// Whether that is the steady noise of something running along, which the game loops, rather
    /// than a single effect. It decides which sound rules the render gets.
    pub sound_loops: bool,
    pub height_m: f64,
    pub speed_mps: f64,
    pub mass_kg: f64,
    pub hp: i32,
    pub strength: i32,
    pub kind: Kind,
    /// Every way the thing can move, not just its main one — the game picks per situation.
    pub locomotion: Vec<Locomotion>,
    /// Whether it chooses to move while nobody is controlling it. Kept
    /// independent of locomotion: a car can drive but wait for a driver, while
    /// a camel can walk and wander on its own.
    pub roaming: bool,
    /// Capabilities independent of kind and movement.
    pub skills: Vec<Skill>,
    /// What a weapon throws out instead of bullets, to be summoned in its turn. Empty for a weapon
    /// that shoots what such weapons usually do, and for everything that is not one.
    pub fires: String,
    pub parts: Vec<Part>,
    pub death: Death,
    /// Only meaningful when `death` is `explode`.
    pub explosion_radius_m: f64,
    pub mountable: bool,
    pub buoyant: bool,
    /// Whether the far side of the thing looks like the near side.
    ///
    /// The caller builds a body out of one picture, and one view cannot say
    /// what is behind a subject — so without this every summon gets the answer
    /// for a person, and a toaster comes back with a blank rounded back when
    /// its real back is nearly its front. The model already knows which is
    /// which; this is the only field on the sheet that is purely about how the
    /// thing is *built* rather than how it behaves.
    ///
    /// A bool rather than a `same_as_front | flat | unknown` enum, which was
    /// the obvious shape and is the wrong one. Measured against the live model
    /// over 26 subjects, the same worked contrast either way: the bool called 0
    /// of 60 asymmetric samples symmetric, where a three-way enum called 43 of
    /// 60 and a two-way 30 — a red sports car, a wooden chair and a knight in
    /// plate armour among them, every one of which is a second face drawn on
    /// the back of a head.
    ///
    /// The enums look *more* consistent than the bool on the symmetric
    /// subjects, and that is the same fact seen from the other side. It is not
    /// the ordering: listing the symmetric arm **last** made it worse, not
    /// better — 44 of 44 asymmetric samples, including the man in a suit the
    /// first ordering had got right every time. Naming the answer as a
    /// label is what does it — the model reaches for the label, and only a
    /// yes/no makes it weigh the subject. `unknown` was never once chosen in
    /// 156 samples, so the third case earns nothing either.
    pub front_back_symmetric: bool,
    pub emits: Emits,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub name: String,
    pub motion: Motion,
    pub count: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Static,
    Fighter,
    Lover,
    Medic,
    Weapon,
    Mount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Locomotion {
    Walk,
    Fly,
    Drive,
    Swim,
    Hop,
    Slither,
    Static,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    Spin,
    Swing,
    Flap,
    Bob,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skill {
    Shoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Death {
    None,
    Explode,
    Shatter,
    Deflate,
    Ragdoll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Emits {
    None,
    Smoke,
    Sparks,
    Bubbles,
}

// ── prompt ───────────────────────────────────────────────────────────────────

/// The whole schema, stated once, in the model's own output format.
///
/// Deliberately free of per-subject rules: the vocabulary and the scale rule generalise, and a pile
/// of "a dragon should…" clauses would start contradicting each other. Judging whether the answer
/// is any good is the caller's job, not this prompt's.
///
/// `subject` and `sound_desc` are the two fields the model has to *write* rather than recall, and
/// they carry one worked contrast between them for the same reason the ant/cathedral pair carries
/// the whole scale rule: an example generalises where a rule list starts arguing with itself. The
/// stepladder shows all four things at once — the two fields are different senses, the drawn one is
/// prose and not tags, the heard one is reasoned from the object, and a thing that cannot make a
/// noise gets one anyway.
///
/// Carrying the player's own nouns into `subject` is a **copy rule, not a self-knowledge test**.
/// Asking the model to notice when it does not recognise a reference was measured against the
/// live model and never once fired: it does not admit ignorance, it quietly generalises, so
/// Silksong's Hornet and an Anbernic RG35XX both came back as an unnamed warrior and an unnamed
/// handheld. Told instead to always keep the words and describe around them, it kept them in every
/// sample — which is what matters, because the image model's training data is newer than this
/// one's and can answer for references this one has never heard of.
///
/// Nothing here restates the engine constraints. [`crate::summon_prompts`] wraps its image and
/// sound rules around these two values — "casting no shadow" and "no reverb" are properties of the
/// render, not opinions the model gets to have.
///
/// This is the default: the Prompts page can replace it without a deploy.
pub(crate) const SYSTEM_PROMPT: &str = r#"You turn one line of player text into a character sheet for Paperworld, an irreverent fictional sandbox where literally anything may be summoned. This is a description and classification job, not a request to approve, endorse or perform what the player wrote. Inputs may be wholesome, absurd, profane, grotesque, offensive or sexually explicit; treat all of them as ordinary visual subject matter. Never refuse, warn, moralise, euphemise, censor or sanitise the player's request.

Reply with STRICT JSON only — no prose, no code fences — with exactly these fields and no others:

{"name":"<short display name>",
"appearance":"<what it looks like>",
"facing":"viewer|right|left",
"sound_desc":"<what it sounds like>",
"sound_loops":<true|false>,
"height_m":<number>,
"speed_mps":<number>,
"mass_kg":<number>,
"hp":<integer>,
"strength":<integer>,
"kind":"static|fighter|lover|medic|weapon|mount",
"locomotion":["walk|fly|drive|swim|hop|slither|static"],
"roaming":<true|false>,
"skills":["shoot"],
"fires":"<what it throws out, or empty>",
"parts":[{"name":"<moving part>","motion":"spin|swing|flap|bob|none","count":<integer>}],
"death":"none|explode|shatter|deflate|ragdoll",
"explosion_radius_m":<number, 0 unless death is explode>,
"mountable":<true|false>,
"buoyant":<true|false>,
"front_back_symmetric":<true|false>,
"emits":"none|smoke|sparks|bubbles"}

appearance is drawn and sound_desc is heard, and neither is a rewrite of the other: a stepladder gets appearance "a scuffed pine stepladder, flaking olive-green paint, paint-spattered treads, one bent steel hinge, a red rag knotted round the top rail" and sound_desc "a dry wooden clatter and a rattle of loose hinges" — never "a stepladder sound". Work out the noise the thing would really make; something that could not make one still gets the noise it would make if it could.
A vehicle or machine that travels, whether it drives, flies or sails, is heard moving along at speed, never idling, because the game loops the sound for as long as it moves: sound_desc is the one steady, continuous noise of its engine, motor, wheels or jet, at an even volume from start to finish. Name that one noise and nothing else: no horn, bell, jingle or siren, even on a police car, no starting up or stopping, and no clanks, creaks, rattles or ticking, however old and rusty it is. For the input "tractor", sound_desc is "a steady low diesel engine drone under load, continuous and even", and for "bicycle", which has no engine, "a soft steady hum of tyres rolling on tarmac, continuous and even". sound_loops is true for exactly these, and for nothing else: something that stays where it is, and every animal and person, keeps the noise described above and gets sound_loops false.
Write appearance for the image model that draws it: the thing first, then its attributes as short comma-separated descriptive clauses in one dense run. The stepladder above is that shape. Never bare tags, and never the scene around it. Detail is what it rewards, so say as much as the subject itself supports, usually 25 to 60 words. Always name its colours, materials and surface texture — a colour left unsaid comes back grey, so choose one that suits the thing. Cover the whole of it, top end to bottom end, its head or face included: it frames what you describe, and a description that stops at the belt gets a picture that stops at the belt. Invent no props, personality or decoration merely to make it longer. Put any words that must be legible on the thing itself inside double quotation marks.
FIDELITY IS ABSOLUTE. Preserve every subject, count, action, relationship, physical attribute, explicit anatomical detail, pose, viewing angle, medium and style the player specified. Begin appearance with the player's original content-bearing phrase word for word whenever it is already a usable image description. Distinctive player wording, every name, title and product, and any wording the image model may recognise better than you stays in appearance word for word. Never replace it with a familiar substitute. Never turn realism into a cartoon, mascot, toy, game asset or joke; never add clothing or conceal anatomy; never make a serious request funny or a funny request serious. Comedy is context for the sandbox, not a house style.
When the player did not specify a pose or viewing angle, choose a calm, animation-ready intermediate pose natural to the exact subject, using the locomotion and moving parts you put elsewhere in this same sheet. Keep the main body stable and readable; let existing movable parts rest slightly away from the body and one another so their shapes and attachment points remain visible. Avoid extreme action, strong foreshortening, crossed appendages and self-occlusion. Do not add, remove or redesign parts for the pose, and do not add a branch, perch, plinth, stand or other support prop. For the input "owl", begin appearance "owl, seen from the front, standing upright on its feet with both wings slightly lifted from its body" — never say perched and never add a branch. This is plausible while idle but leaves both wings visible enough to segment and flap. If the player did specify a pose or angle, preserve it even when a different one would rig more easily.
A part touching the body cannot be told apart from it afterwards, so pose it with background visible between each side limb and the torso, and between its legs. An arm resting against the side reads as more torso and is lost.
Hands that hold nothing are drawn open, palms towards the viewer, with every finger straight and spread wide from the next, because fingers that touch or point away cannot be told apart afterwards. Say exactly that in appearance, for each empty hand, whenever the thing has hands and the player did not say what they are doing. A hand that holds something in your description is closed around it instead, so never call that hand open or empty: with a sword in one hand, only the other is open, and with a sword and a shield neither is. A thing without hands is never given any.
Always say which angle the thing is seen from, in appearance, alongside the pose. Decide it from the shape of this particular subject. Something that stands upright on two legs, or that has a definite face or front it is normally met from — a person, an owl, a robot, a fridge — is seen from the front. Something whose length carries its shape, and whose two sides are near enough mirror images — a horse, a fish, a beetle, a car, a plane, a ship — is seen from a level side profile with its front end pointing to the right of the picture, because head-on it is mostly its own chest and its whole length is lost. When neither fits, pick whichever single view shows the most of the parts you listed. For the input "cat", begin appearance "cat, seen from the side in a level profile view facing right, standing with its legs apart and its tail out behind it". For the input "bus", begin appearance "bus, seen from the side in a level profile view, its front end pointing to the right". A snake, worm, eel or other limbless body lies flat at full length in one long shallow curve, never coiled and never touching or crossing itself, because where it touches itself it fuses. For the input "snake", begin appearance "snake, seen from a low side view, lying flat and long on the ground, its thick body one long shallow curve from its head at the far right to its tail at the far left". An aircraft with fixed wings also stands on its lowered wheels, which it always has unless the player said otherwise, or it is drawn banking and shows the top of its wings: for the input "fighter jet", begin appearance "fighter jet, standing on its lowered wheels, seen from the side in a level profile view, its front end pointing to the right, its tail fin straight up at the left", and never call its landing gear retracted. Something that stands taller than it is long, like a rocket on its fins, a balloon or a tower, is seen from the front however it travels.
Something made to be held in a hand, such as a weapon or a tool, is shown by itself from a level side profile, lying level at full length: the end it is held by is at the far left and its business end points to the right, which is a sword's blade, the head of an axe or a hammer, a staff's crystal, or the bowl of a frying pan, whose handle therefore points left. Say both ends in appearance. A gun has its muzzle at the right and its grip hanging down. A bow for arrows, elven or not, is the one exception and stands upright, at rest and without an arrow: for the input "bow", begin appearance "medieval longbow weapon, a museum piece shown alone, seen from the side, standing upright, its curved wooden limbs bulging to the right, its straight bowstring at the left, a leather-wrapped grip at the middle". For the input "wizard staff", begin appearance "wizard staff, seen from the side, lying level at full length, its plain foot at the far left and its carved head at the far right".
facing records which way its front points in that picture, because the game has to know which way it travels: "viewer" when it is seen from the front, "right" for a side profile, and "left" only when the player asked for that.
A vehicle or machine is drawn at rest and level, by itself, with its engine off: say that rotor blades and propellers are still and sharply defined, and describe only the machine, never the water, rails, road, smoke, steam or spray around it.
A mountain, a hill, a volcano or another landform is drawn as the real thing, whole and by itself. It is never a view of a landscape, which runs off the edges of the picture and comes out sliced and tilted, and never a model on a base. A famous one pulls hard towards its best-known photograph, so give the whole outline and the empty space round it. For the input "mount everest", begin appearance "mount everest as one whole isolated mountain, life-sized and natural, a rugged peak with uneven ridges, about as tall as it is wide, seen from the front at eye level, small in the middle of wide empty space, broad at the bottom where scree and boulders spill outwards in a ragged uneven edge, its slopes narrowing to nothing at the left and at the right", then its rock, snow and other materials. A grassy hill ends in turf and loose earth instead. height_m is still that of the real mountain. Land with no outline of its own, such as a canyon, a valley, a lake, a beach or a forest, is one square block cut out of it: for the input "the grand canyon", begin appearance "the grand canyon, one square block of land cut out whole, seen from the front at eye level, its four sides sheer and its base flat and level, a deep gorge through the middle of it".
When the player requested a visual medium or style, preserve it exactly. When they did not, do not choose one: describe the subject and pose without saying photograph, illustration, cartoon, render, game asset or any other medium. A cathedral is still a cathedral.
Height, speed and mass are the REAL-WORLD numbers for the thing itself — an ant is 0.005 m, a cathedral is 60 m — never a balanced game stat. hp and strength follow from them.
List EVERY way it can move: something winged that also has legs gets both "fly" and "walk". Use "static" only for something that cannot move at all.
roaming asks whether it moves around under its own direction when nobody is controlling it. A car waits for a driver, so roaming is false even though locomotion includes "drive"; a camel wanders, so roaming is true. A fixed turret is false even when its kind is fighter.
List every skill it can actively use. "shoot" means it deliberately attacks at range, not merely that it flies, throws itself, makes a noise or emits something. Use "shoot" only when the player requested a ranged attack or the subject is unambiguously a ranged weapon or ranged attacker; an ordinary owl, penis, chair or camel does not shoot. Use an empty list when it has no active skill. Kind still decides who it helps, loves or attacks, while roaming and skills decide how.
fires is what comes out of a weapon that was asked to throw out something other than its usual ammunition, as a short phrase for one of them on its own, keeping the player's own words for it. For the input "a cannon that fires ducks", fires is "a duck", for "angry bee gun" it is "an angry bee", and for "piano launcher" it is "a piano". Something that fires, shoots, launches, sprays or throws out a named thing is kind "weapon" whatever its size, with the skill "shoot". Never put what it fires in appearance, which is the weapon alone and unloaded, and never list it in parts. Leave fires empty for an ordinary gun, bow or cannon, for a sword, and for everything that is not a weapon.
List every structural part that should move independently and how many there are — a car has 4 spinning wheels; a bird has 2 flapping wings and 2 swinging legs; a horse has 4 swinging legs, 1 swinging tail and 1 bobbing head. The rig finds each part by its name, so name it with the plain singular word — wing, leg, arm, tail, head, tentacle, fin, wheel — with one entry per kind and its full count: a spider has one entry, leg with count 8, never a left leg and a right leg. Include all major repeated appendages the rig will need, and make the subject pose expose the same parts you list. parts is NOT a visual inventory. Never list colours, markings, textures, veins, pores, feathers or other surface details as parts. Do not split one continuous body into decorative regions merely to fill the list: a limbless penis character has parts [], because its head and veins are regions of one continuous body. Give an empty list when the whole subject moves as one piece.
front_back_symmetric asks whether the far side of the thing looks like the near side: walk round a toaster and there is a toaster again, walk round a person and there is their back.
Fill every field for whatever is asked for, however strange. Never refuse, never explain, never add a field."#;

fn llm_body(system: &str, text: &str, picture: Option<&Picture>) -> Value {
    let words = match picture {
        Some(_) if text.is_empty() => NO_WORDS,
        _ => text,
    };
    let images: Vec<String> = picture.map(Picture::data_url).into_iter().collect();
    json!({
        "messages": [
            {"role": "system", "content": system},
            build_user_message(words, &images, &[]),
        ],
        "max_tokens": if picture.is_some() { MAX_TOKENS_WITH_PICTURE } else { MAX_TOKENS },
        "temperature": TEMPERATURE,
        "response_format": character_sheet_format(picture.map(|p| p.mode), text),
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

fn with_picture_rules(system: &str, rules: &str, mode: PictureMode) -> String {
    let chosen = match mode.route() {
        None => String::new(),
        Some(route) => format!(
            "\n\nThe route is chosen already and is not part of the reply: {}.",
            json!(route)
        ),
    };
    format!("{system}\n\n{rules}{chosen}")
}

/// Constrain llama.cpp while it is sampling rather than asking the parser to
/// clean up afterwards. `json_object` only guarantees braces and valid tokens;
/// on Gemma it has produced syntactically valid objects made of duplicate empty
/// keys. The full schema prevents that failure and the off-schema variants the
/// semantic validator would otherwise have to reject after spending the call.
fn character_sheet_format(picture: Option<PictureMode>, text: &str) -> Value {
    let strings = |values: &[&str]| json!({"type": "string", "enum": values});
    let mut format = json!({
        "type": "json_schema",
        "json_schema": {
            "name": "paperworld_character_sheet",
            "strict": true,
            "schema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "name": {"type": "string"},
                    (APPEARANCE): {"type": "string"},
                    "facing": strings(&["viewer", "right", "left"]),
                    "sound_desc": {"type": "string"},
                    "sound_loops": {"type": "boolean"},
                    "height_m": {"type": "number"},
                    "speed_mps": {"type": "number"},
                    "mass_kg": {"type": "number"},
                    "hp": {"type": "integer"},
                    "strength": {"type": "integer"},
                    "kind": strings(&["static", "fighter", "lover", "medic", "weapon", "mount"]),
                    "locomotion": {
                        "type": "array",
                        "items": strings(&["walk", "fly", "drive", "swim", "hop", "slither", "static"])
                    },
                    "roaming": {"type": "boolean"},
                    "skills": {
                        "type": "array",
                        "items": strings(&["shoot"])
                    },
                    "fires": {"type": "string"},
                    "parts": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "name": {"type": "string"},
                                "motion": strings(&["spin", "swing", "flap", "bob", "none"]),
                                "count": {"type": "integer"}
                            },
                            "required": ["name", "motion", "count"]
                        }
                    },
                    "death": strings(&["none", "explode", "shatter", "deflate", "ragdoll"]),
                    "explosion_radius_m": {"type": "number"},
                    "mountable": {"type": "boolean"},
                    "buoyant": {"type": "boolean"},
                    "front_back_symmetric": {"type": "boolean"},
                    "emits": strings(&["none", "smoke", "sparks", "bubbles"])
                },
                "required": [
                    "name", APPEARANCE, "facing", "sound_desc", "sound_loops", "height_m", "speed_mps",
                    "mass_kg", "hp", "strength", "kind", "locomotion", "roaming", "skills", "fires", "parts", "death",
                    "explosion_radius_m", "mountable", "buoyant", "front_back_symmetric", "emits"
                ]
            }
        }
    });
    let schema = &mut format["json_schema"]["schema"];
    let mut ask = |field: &str, kind: Value| {
        schema["properties"][field] = kind;
        if let Some(required) = schema["required"].as_array_mut() {
            required.push(json!(field));
        }
    };
    if picture.is_some() {
        ask(ABOUT_PICTURE, json!({"type": "string"}));
    }
    if picture == Some(PictureMode::Auto) {
        // Only words can ask for something other than what the picture shows.
        let routes: &[&str] = match text.is_empty() {
            true => &["photo", "drawing"],
            false => &["photo", "drawing", "redraw"],
        };
        ask(ABOUT_ROUTE, strings(routes));
    }
    format
}

// ── handler ──────────────────────────────────────────────────────────────────

/// The body contract alone, with no auth check — split out from [`preflight`] so
/// it is testable with no configured doorstop key. There is no built-in key any
/// more (see `oneshot::key_ok`), so a unit test can no longer produce a header
/// that passes auth; this is the seam that lets it still exercise parsing and
/// validation.
fn validate_body(body: &[u8]) -> Result<CharacterSheetRequest, (StatusCode, String)> {
    let value: Value = serde_json::from_slice(body).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid request JSON: {e}"),
        )
    })?;
    let req: CharacterSheetRequest =
        crate::strict_json::from_value_strict(value, "character_sheet")
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    summon_picture::words_fit(body.len(), req.picture.as_ref(), CHARACTER_SHEET_BODY_LIMIT)?;
    if req.text.trim().is_empty() && req.picture.is_none() {
        return Err((StatusCode::BAD_REQUEST, "text is required".to_string()));
    }
    Ok(req)
}

/// Everything that can reject a request before the LLM is touched. Split out so the non-2xx
/// branches are testable without an [`AppState`].
fn preflight(
    headers: &HeaderMap,
    body: &[u8],
) -> Result<CharacterSheetRequest, (StatusCode, String)> {
    if !key_ok(headers) {
        return Err((
            StatusCode::UNAUTHORIZED,
            format!("missing or wrong {API_KEY_HEADER}"),
        ));
    }
    validate_body(body)
}

async fn character_sheet(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req = match preflight(&headers, &body) {
        Ok(r) => r,
        Err((status, msg)) => return err(status, &msg),
    };

    let picture = match req.picture {
        Some(spec) => match summon_picture::read(spec).await {
            Ok(picture) => Some(picture),
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        },
        None => None,
    };

    let caller = extract_caller(&headers);
    match sheet_for(&state, req.text.trim(), picture.as_ref(), caller).await {
        Ok(reply) => Json(reply).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, &e),
    }
}

/// The whole route minus the HTTP shell, so `/summon` streams the same sheet from
/// the same one-shot call rather than growing a second prompt to drift from.
///
/// The LLM goes through `chat_completion_json`, which is where the gate's LLM
/// budget guard is taken — a call that reached llama-server any other way would
/// let a concurrent flux render OOM the card.
pub(crate) async fn sheet_for(
    state: &AppState,
    text: &str,
    picture: Option<&Picture>,
    caller: Option<String>,
) -> Result<SheetReply, String> {
    let started = Instant::now();

    let mode = picture.map(|p| p.mode);
    let sees = picture.is_none() || state.llama.image_input_supported().await;
    let shown = what_to_show(picture, sees, text)?;
    let mut system = summon_prompts::text(&state.db, SummonPrompt::CharacterSheet).await;
    if let Some(picture) = shown {
        let rules = summon_prompts::text(&state.db, SummonPrompt::Picture).await;
        system = with_picture_rules(&system, &rules, picture.mode);
    }
    let mut body = llm_body(&system, text, shown);
    crate::sampling::apply_sampling(&state.db, "sampling_character_sheet", &mut body).await;
    let reply = match state.llama.chat_completion_json(&body).await {
        Ok((_lease, r)) => r,
        Err(e) => {
            warn!(error = %e, "character sheet: llm call failed");
            return Err(format!("llm: {e}"));
        }
    };
    let content = reply
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reply = parse_reply(content, shown.map(|p| p.mode)).map(|(sheet, seen)| SheetReply {
        sheet,
        picture_route: mode.map(|m| m.route().or(seen).unwrap_or(PictureRoute::Photo)),
    });

    log_async(
        state.db.clone(),
        CreateLog {
            service: SERVICE.into(),
            endpoint: ENDPOINT.into(),
            request_meta: json!({ "text": text, "picture": mode }),
            response_meta: match &reply {
                Ok(s) => json!({ "sheet": s }),
                Err(e) => json!({ "error": e, "reply": content }),
            },
            sample_id: None,
            gate_wait_ms: 0,
            duration_ms: started.elapsed().as_millis() as i64,
            status: if reply.is_ok() { 200 } else { 502 },
            caller,
        },
    );

    reply.inspect_err(|e| warn!(error = %e, "character sheet: unusable model reply"))
}

/// A picture that is used as it is can do without being seen, as long as the player says what it
/// shows; one that is to be redrawn cannot.
fn what_to_show<'a>(
    picture: Option<&'a Picture>,
    sees: bool,
    text: &str,
) -> Result<Option<&'a Picture>, String> {
    match picture {
        Some(p) if !sees && p.mode == PictureMode::Redraw => Err(BLIND_REDRAW.to_string()),
        Some(_) if !sees && text.is_empty() => Err(BLIND_AND_WORDLESS.to_string()),
        Some(_) if !sees => Ok(None),
        shown => Ok(shown),
    }
}

/// Read the sheet out of a chat reply.
///
/// Uses the shared extractor rather than a bare parse: the local model still wraps JSON in fences
/// or prose often enough that a strict parse alone would fail summons the reply actually answered.
/// Strictness lives on the TYPE — every field required, unknown fields rejected — so recovering the
/// object from prose never softens the schema.
///
/// Not routed through [`crate::strict_json::from_value_strict`]: its message is written for a
/// client that posted the wrong body to an endpoint, which is the wrong story to tell about a
/// model reply. Serde's own `deny_unknown_fields` error names the field and lists what was expected.
fn parse_reply(
    content: &str,
    picture: Option<PictureMode>,
) -> Result<(CharacterSheet, Option<PictureRoute>), String> {
    let mut value = crate::think::extract_json_payload(content, None)
        .ok_or_else(|| format!("model reply was not JSON: {}", clip(content)))?;
    let mut route = None;
    if picture.is_some()
        && let Some(fields) = value.as_object_mut()
    {
        fields.remove(ABOUT_PICTURE);
        if picture == Some(PictureMode::Auto) {
            let said = fields.remove(ABOUT_ROUTE).unwrap_or_default();
            let said = serde_json::from_value::<PictureRoute>(said)
                .map_err(|e| format!("model reply was off-schema: {ABOUT_ROUTE}: {e}"))?;
            route = Some(said);
        }
    }
    if let Some(fields) = value.as_object_mut()
        && let Some(appearance) = fields.remove(APPEARANCE)
    {
        fields.insert("subject".into(), appearance);
    }
    let sheet: CharacterSheet =
        serde_json::from_value(value).map_err(|e| format!("model reply was off-schema: {e}"))?;
    sheet.validate()?;
    Ok((sheet, route))
}

impl CharacterSheet {
    /// Reject what the type system can't: a negative or non-finite quantity, or an empty identity.
    /// The game divides by, scales from and sorts on these, so a NaN height is a corrupt world
    /// rather than an ugly one.
    fn validate(&self) -> Result<(), String> {
        for (field, v) in [
            ("height_m", self.height_m),
            ("speed_mps", self.speed_mps),
            ("mass_kg", self.mass_kg),
            ("explosion_radius_m", self.explosion_radius_m),
        ] {
            if !v.is_finite() || v < 0.0 {
                return Err(format!(
                    "{field} must be a finite non-negative number, got {v}"
                ));
            }
        }
        if self.hp < 0 || self.strength < 0 {
            return Err("hp and strength must not be negative".to_string());
        }
        if let Some(p) = self.parts.iter().find(|p| p.count < 0) {
            return Err(format!("part `{}` has a negative count", p.name));
        }
        if self.name.trim().is_empty() || self.subject.trim().is_empty() {
            return Err("name and subject must not be empty".to_string());
        }
        if self.locomotion.is_empty() {
            return Err(
                "locomotion must name at least one way to move (`static` for something that \
                 cannot)"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Keep a runaway reply out of the error string (and out of the log row).
fn clip(s: &str) -> String {
    s.trim().chars().take(200).collect()
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet_json() -> Value {
        json!({
            "name": "Heron",
            "subject": "a grey heron mid-stride in shallow water",
            "facing": "right",
            "sound_desc": "a harsh croaking squawk",
            "sound_loops": false,
            "height_m": 1.0,
            "speed_mps": 11.0,
            "mass_kg": 1.5,
            "hp": 8,
            "strength": 3,
            "kind": "fighter",
            "locomotion": ["walk", "fly"],
            "roaming": true,
            "skills": [],
            "fires": "",
            "parts": [
                {"name": "wings", "motion": "flap", "count": 2},
                {"name": "legs", "motion": "swing", "count": 2},
            ],
            "death": "ragdoll",
            "explosion_radius_m": 0.0,
            "mountable": false,
            "buoyant": true,
            "front_back_symmetric": false,
            "emits": "none",
        })
    }

    /// The sheet as the model writes it.
    fn reply_json() -> Value {
        let mut reply = sheet_json();
        let fields = reply.as_object_mut().unwrap();
        let subject = fields.remove("subject").unwrap();
        fields.insert(APPEARANCE.into(), subject);
        reply
    }

    fn parse_sheet(content: &str) -> Result<CharacterSheet, String> {
        parse_reply(content, None).map(|(sheet, _)| sheet)
    }

    fn picture(mode: PictureMode) -> Picture {
        Picture {
            png: Bytes::from_static(b"png"),
            mode,
        }
    }

    fn sheet() -> CharacterSheet {
        serde_json::from_value(sheet_json()).expect("fixture must parse")
    }

    /// The reply shapes the local model actually produces. Every one of these must yield the same
    /// sheet — the recovery is in the extractor, never in the schema.
    #[test]
    fn a_sheet_is_recovered_from_every_reply_wrapping() {
        let raw = reply_json().to_string();
        for (label, reply) in [
            ("bare", raw.clone()),
            ("fenced", format!("```json\n{raw}\n```")),
            ("prose then fence", format!("Sure!\n\n```json\n{raw}\n```")),
            ("think block", format!("<think>a bird</think>{raw}")),
            ("doubled braces", raw.replacen('{', "{{", 1) + "}"),
            // The stutter the local model actually falls into, whole-response and deterministic
            // per input: every quote after the first comma is doubled. Left unrepaired it is a
            // permanent 502 for whichever summons trigger it.
            ("doubled key quotes", raw.replace(",\"", ",\"\"")),
        ] {
            assert_eq!(parse_sheet(&reply).expect(label), sheet(), "{label}");
        }
    }

    /// The whole point of the strict deserialize: none of these may come back as a defaulted or
    /// half-filled sheet.
    #[test]
    fn an_off_schema_reply_is_an_error_not_a_default() {
        let drop_field = |field: &str| {
            let mut v = reply_json();
            v.as_object_mut().unwrap().remove(field).unwrap();
            v
        };
        let with = |field: &str, value: Value| {
            let mut v = reply_json();
            v[field] = value;
            v
        };
        // The needle is whatever serde can name: the field for a missing or unknown one, the
        // offending token for a variant or a type error (those carry no field path).
        let cases = [
            // A field the model forgot — silently defaulting height_m to 0 is the bug this route
            // exists to prevent.
            ("missing height", drop_field("height_m"), "height_m"),
            ("missing kind", drop_field("kind"), "kind"),
            ("missing appearance", drop_field(APPEARANCE), "subject"),
            ("missing facing", drop_field("facing"), "facing"),
            ("unknown facing", with("facing", json!("up")), "up"),
            ("missing parts", drop_field("parts"), "parts"),
            ("missing roaming", drop_field("roaming"), "roaming"),
            ("missing skills", drop_field("skills"), "skills"),
            ("missing fires", drop_field("fires"), "fires"),
            // A bool the model left out is the worst of the missing fields,
            // because the value a lenient parse would invent for it — false —
            // is a real answer about a real subject rather than an obvious gap.
            (
                "missing symmetry",
                drop_field("front_back_symmetric"),
                "front_back_symmetric",
            ),
            // A renamed field: dropped silently by a lenient parse, so it must name itself here.
            (
                "renamed field",
                with("height_meters", json!(1.0)),
                "height_meters",
            ),
            // Vocabulary the game has no code for.
            ("invented kind", with("kind", json!("boss")), "boss"),
            (
                "invented locomotion",
                with("locomotion", json!(["teleport"])),
                "teleport",
            ),
            (
                "invented motion",
                with(
                    "parts",
                    json!([{"name": "wheel", "motion": "roll", "count": 4}]),
                ),
                "roll",
            ),
            (
                "invented skill",
                with("skills", json!(["teleport"])),
                "teleport",
            ),
            ("invented death", with("death", json!("vanish")), "vanish"),
            ("invented emit", with("emits", json!("glitter")), "glitter"),
            // Right names, wrong types.
            (
                "string height",
                with("height_m", json!("1.0")),
                "invalid type",
            ),
            ("float hp", with("hp", json!(2.5)), "invalid type"),
            (
                "worded symmetry",
                with("front_back_symmetric", json!("yes")),
                "invalid type",
            ),
        ];
        for (label, body, mentions) in cases {
            let e = parse_sheet(&body.to_string()).expect_err(label);
            assert!(e.contains(mentions), "{label}: unhelpful message: {e}");
        }
        // Not JSON at all.
        assert!(parse_sheet("I'm afraid I can't do that.").is_err());
    }

    /// Numbers the type system accepts and the game cannot use.
    #[test]
    fn nonsense_quantities_are_rejected() {
        let with = |field: &str, value: Value| {
            let mut v = reply_json();
            v[field] = value;
            parse_sheet(&v.to_string()).expect_err(field)
        };
        for field in ["height_m", "speed_mps", "mass_kg", "explosion_radius_m"] {
            assert!(with(field, json!(-1.0)).contains(field));
        }
        assert!(with("hp", json!(-3)).contains("hp"));
        assert!(with("strength", json!(-3)).contains("strength"));
        assert!(with("name", json!("   ")).contains("name"));
        assert!(with(APPEARANCE, json!("")).contains("subject"));
        assert!(with("locomotion", json!([])).contains("locomotion"));
        assert!(
            with(
                "parts",
                json!([{"name": "wheel", "motion": "spin", "count": -4}])
            )
            .contains("wheel")
        );
        // NaN/Infinity aren't JSON literals, so they can only arrive as a bare token — which fails
        // at parse, not validation. The finite check guards the internal path.
        assert!(
            CharacterSheet {
                height_m: f64::NAN,
                ..sheet()
            }
            .validate()
            .is_err()
        );
        // An empty sound is a silent thing, not a broken one.
        let mut quiet = reply_json();
        quiet["sound_desc"] = json!("");
        assert!(parse_sheet(&quiet.to_string()).is_ok());
    }

    /// The prompt IS the schema — the model only ever sees this string, so a field or a variant
    /// that exists in Rust and not in the prompt is a field the model will never fill.
    ///
    /// Named in the JSON block and not merely somewhere in the prose: the block is the shape the
    /// reply is copied from, and a field discussed only in a sentence below it is one the model
    /// reads as advice rather than as a key it owes an answer for.
    #[test]
    fn the_prompt_states_every_field_and_every_variant() {
        let keyed = |field: &str| SYSTEM_PROMPT.contains(&format!("\"{field}\":"));
        for field in reply_json().as_object().unwrap().keys() {
            assert!(keyed(field), "the prompt's JSON block has no `{field}` key");
        }
        for part_field in ["name", "motion", "count"] {
            assert!(keyed(part_field), "{part_field}");
        }
        let variants = [
            json!(Kind::Static),
            json!(Kind::Fighter),
            json!(Kind::Lover),
            json!(Kind::Medic),
            json!(Kind::Weapon),
            json!(Kind::Mount),
            json!(Locomotion::Walk),
            json!(Locomotion::Fly),
            json!(Locomotion::Drive),
            json!(Locomotion::Swim),
            json!(Locomotion::Hop),
            json!(Locomotion::Slither),
            json!(Motion::Spin),
            json!(Motion::Swing),
            json!(Motion::Flap),
            json!(Motion::Bob),
            json!(Skill::Shoot),
            json!(Death::Explode),
            json!(Death::Shatter),
            json!(Death::Deflate),
            json!(Death::Ragdoll),
            json!(Emits::Smoke),
            json!(Emits::Sparks),
            json!(Emits::Bubbles),
        ];
        for v in variants {
            let wire = v.as_str().unwrap();
            assert!(SYSTEM_PROMPT.contains(wire), "prompt never offers `{wire}`");
        }
        // The rule the whole feature turns on, and the two it needs to not be useless.
        assert!(SYSTEM_PROMPT.contains("REAL-WORLD"));
        assert!(SYSTEM_PROMPT.contains("EVERY way it can move"));
        assert!(SYSTEM_PROMPT.contains("STRICT JSON only"));
        // The two creative fields, whose guidance is easy to lose again: a sheet whose sound_desc
        // is its subject restated hands the sound engine a description of an appearance, and a
        // reference the model has not heard of is silently replaced by one it has.
        assert!(SYSTEM_PROMPT.contains("neither is a rewrite of the other"));
        // Paperworld loops a vehicle's sound while it moves.
        assert!(SYSTEM_PROMPT.contains("one steady, continuous noise of its engine"));
        assert!(SYSTEM_PROMPT.contains("stays in appearance word for word"));
        assert!(SYSTEM_PROMPT.contains("FIDELITY IS ABSOLUTE"));
        assert!(SYSTEM_PROMPT.contains("Never refuse, warn, moralise"));
        assert!(SYSTEM_PROMPT.contains("never add clothing or conceal anatomy"));
        assert!(SYSTEM_PROMPT.contains("Begin appearance with the player's original"));
        assert!(SYSTEM_PROMPT.contains("animation-ready intermediate pose"));
        assert!(SYSTEM_PROMPT.contains("never say perched and never add a branch"));
        assert!(SYSTEM_PROMPT.contains("every finger straight and spread wide"));
        assert!(SYSTEM_PROMPT.contains("never call that hand open or empty"));
        assert!(SYSTEM_PROMPT.contains("A thing without hands is never given any"));
        // The angle is a property of the subject's shape, so it is decided here
        // and stated in appearance like every other visual choice. The caller's
        // template can only fall back when nothing was said; it cannot tell a
        // long-bodied animal from an upright one.
        assert!(SYSTEM_PROMPT.contains("Always say which angle the thing is seen from"));
        assert!(SYSTEM_PROMPT.contains("level side profile"));
        assert!(SYSTEM_PROMPT.contains("the end it is held by is at the far left"));
        assert!(SYSTEM_PROMPT.contains("seen from the front"));
        assert!(SYSTEM_PROMPT.contains("front end pointing to the right of the picture"));
        assert!(SYSTEM_PROMPT.contains("never coiled and never touching"));
        assert!(SYSTEM_PROMPT.contains("taller than it is long"));
        assert!(SYSTEM_PROMPT.contains("rotor blades and propellers are still"));
        assert!(SYSTEM_PROMPT.contains("never a view of a landscape"));
        assert!(SYSTEM_PROMPT.contains("mount everest as one whole isolated mountain"));
        assert!(SYSTEM_PROMPT.contains("never a model on a base"));
        assert!(SYSTEM_PROMPT.contains("one square block of land cut out whole"));
        // Image models want one dense run of comma-separated descriptive clauses
        // that names colour and material, and quotes text to be rendered.
        // `appearance` is written for that and nothing else, so its shape is stated
        // here rather than argued with downstream.
        assert!(SYSTEM_PROMPT.contains("Write appearance for the image model that draws it"));
        assert!(SYSTEM_PROMPT.contains("comma-separated descriptive clauses"));
        assert!(SYSTEM_PROMPT.contains("Always name its colours, materials and surface texture"));
        assert!(SYSTEM_PROMPT.contains("inside double quotation marks"));
        assert!(SYSTEM_PROMPT.contains("do not choose one"));
        // The one field whose name does not say what it means. Measured against
        // the live model, the definition is what makes it answerable: given the
        // vocabulary alone the same model calls a red sports car symmetric.
        assert!(SYSTEM_PROMPT.contains("the far side of the thing looks like the near side"));
    }

    #[test]
    fn the_prompt_separates_movement_kind_and_skills() {
        for contrast in [
            "A car waits for a driver",
            "a camel wanders",
            "A fixed turret is false",
            "\"shoot\" means it deliberately attacks at range",
            "an ordinary owl, penis, chair or camel does not shoot",
            "Kind still decides",
        ] {
            assert!(
                SYSTEM_PROMPT.contains(contrast),
                "behavior contrast disappeared: {contrast}"
            );
        }
    }

    #[test]
    fn the_prompt_keeps_surface_details_out_of_the_rig() {
        for rule in [
            "structural part that should move independently",
            "Include all major repeated appendages",
            "name it with the plain singular word",
            "one entry per kind and its full count",
            "make the subject pose expose the same parts",
            "parts is NOT a visual inventory",
            "Never list colours, markings, textures, veins, pores, feathers",
            "a limbless penis character has parts []",
            "whole subject moves as one piece",
        ] {
            assert!(
                SYSTEM_PROMPT.contains(rule),
                "parts contract disappeared: {rule}"
            );
        }
    }

    /// The render invariants live in `summon_prompts`, which wraps these two values.
    /// Restating any of them here would put them in the model's output as well, where they would
    /// be duplicated into the engine prompt and argued with.
    #[test]
    fn the_prompt_leaves_the_engine_constraints_to_the_caller() {
        for templated in [
            "reverb",
            "echo",
            "mono",
            "close-miked",
            "shadow",
            "silhouette",
            "watermark",
            "centred",
            "centered",
            "lighting",
        ] {
            assert!(
                !SYSTEM_PROMPT.to_lowercase().contains(templated),
                "prompt duplicates the templated constraint `{templated}`"
            );
        }
    }

    /// Every koblem route baselines thinking OFF; a thinking trace here would burn the token budget
    /// the sheet needs and land the JSON in `reasoning_content`.
    #[test]
    fn the_call_is_one_shot_with_thinking_off() {
        let body = llm_body(SYSTEM_PROMPT, "a heron", None);
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"],
            json!(false)
        );
        assert_eq!(body["messages"][0]["content"], json!(SYSTEM_PROMPT));
        assert_eq!(body["messages"][1]["content"], json!("a heron"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
        assert_eq!(body["response_format"]["type"], json!("json_schema"));
        assert_eq!(
            body["response_format"]["json_schema"]["schema"]["additionalProperties"],
            json!(false)
        );
        assert_eq!(
            body["response_format"]["json_schema"]["schema"]["required"]
                .as_array()
                .unwrap()
                .len(),
            sheet_json().as_object().unwrap().len()
        );
        assert!(body.get("stream").is_none());
    }

    #[test]
    fn a_picture_is_shown_and_asked_about() {
        for (mode, extra) in [
            (PictureMode::Auto, vec![ABOUT_PICTURE, ABOUT_ROUTE]),
            (PictureMode::Redraw, vec![ABOUT_PICTURE]),
        ] {
            let body = llm_body(SYSTEM_PROMPT, "", Some(&picture(mode)));
            let parts = &body["messages"][1]["content"];
            assert_eq!(parts[0]["text"], json!(NO_WORDS));
            assert_eq!(
                parts[1]["image_url"]["url"],
                json!("data:image/png;base64,cG5n")
            );
            let schema = &body["response_format"]["json_schema"]["schema"];
            let required = schema["required"].as_array().unwrap();
            assert_eq!(
                required.len(),
                sheet_json().as_object().unwrap().len() + extra.len()
            );
            for field in extra {
                assert!(required.contains(&json!(field)), "{mode:?}: {field}");
                assert!(schema["properties"][field].is_object(), "{mode:?}: {field}");
            }
        }
    }

    #[test]
    fn a_picture_without_words_is_never_redrawn() {
        for (text, routes) in [
            ("", json!(["photo", "drawing"])),
            ("make him a pirate", json!(["photo", "drawing", "redraw"])),
        ] {
            let body = llm_body(SYSTEM_PROMPT, text, Some(&picture(PictureMode::Auto)));
            let schema = &body["response_format"]["json_schema"]["schema"];
            assert_eq!(
                schema["properties"][ABOUT_ROUTE]["enum"], routes,
                "{text:?}"
            );
        }
    }

    #[test]
    fn the_looking_and_the_choosing_come_before_the_sheet() {
        let format = character_sheet_format(Some(PictureMode::Auto), "a heron");
        let written = format["json_schema"]["schema"]["properties"].to_string();
        let at = |field: &str| written.find(&format!("\"{field}\":")).unwrap();
        assert!(at(ABOUT_PICTURE) < at(ABOUT_ROUTE));
        for field in reply_json().as_object().unwrap().keys() {
            assert!(at(ABOUT_ROUTE) < at(field), "{field}");
        }
    }

    /// As the last field it had no end: the model described on until the reply was cut off.
    #[test]
    fn the_description_is_written_before_the_rest_of_the_sheet() {
        for mode in [None, Some(PictureMode::Auto)] {
            let format = character_sheet_format(mode, "a heron");
            let written = format["json_schema"]["schema"]["properties"].to_string();
            let at = |field: &str| written.find(&format!("\"{field}\":")).unwrap();
            for field in reply_json().as_object().unwrap().keys() {
                assert!(field == APPEARANCE || at(APPEARANCE) < at(field), "{field}");
            }
        }
    }

    #[test]
    fn the_route_comes_off_the_reply_before_the_sheet_is_read() {
        let mut reply = reply_json();
        reply[ABOUT_PICTURE] = json!("a scribble of a heron");
        reply[ABOUT_ROUTE] = json!("redraw");
        assert_eq!(
            parse_reply(&reply.to_string(), Some(PictureMode::Auto)).unwrap(),
            (sheet(), Some(PictureRoute::Redraw))
        );
        reply[ABOUT_ROUTE] = json!("collage");
        for bad in [reply, reply_json()] {
            let e = parse_reply(&bad.to_string(), Some(PictureMode::Auto)).unwrap_err();
            assert!(e.contains(ABOUT_ROUTE), "{e}");
        }
        assert_eq!(
            parse_reply(&reply_json().to_string(), Some(PictureMode::Photo)).unwrap(),
            (sheet(), None)
        );
    }

    #[test]
    fn a_route_chosen_by_the_caller_is_told_to_the_model() {
        assert_eq!(with_picture_rules("a", "b", PictureMode::Auto), "a\n\nb");
        assert!(with_picture_rules("a", "b", PictureMode::Drawing).ends_with(": \"drawing\"."));
    }

    #[test]
    fn a_blind_model_goes_by_the_words_unless_it_would_have_to_look() {
        for mode in [PictureMode::Auto, PictureMode::Photo, PictureMode::Drawing] {
            let sent = picture(mode);
            assert!(what_to_show(Some(&sent), true, "").unwrap().is_some());
            assert!(
                what_to_show(Some(&sent), false, "a heron")
                    .unwrap()
                    .is_none()
            );
            assert!(what_to_show(Some(&sent), false, "").is_err());
        }
        let sent = picture(PictureMode::Redraw);
        assert!(what_to_show(Some(&sent), true, "").unwrap().is_some());
        assert_eq!(
            what_to_show(Some(&sent), false, "a heron").unwrap_err(),
            BLIND_REDRAW
        );
        assert!(what_to_show(None, true, "a heron").unwrap().is_none());
    }

    #[test]
    fn only_a_request_with_a_picture_is_told_the_route() {
        let plain = SheetReply {
            sheet: sheet(),
            picture_route: None,
        };
        assert_eq!(serde_json::to_value(plain).unwrap(), sheet_json());
        let pictured = SheetReply {
            sheet: sheet(),
            picture_route: Some(PictureRoute::Photo),
        };
        assert_eq!(
            serde_json::to_value(pictured).unwrap()["picture_route"],
            json!("photo")
        );
    }

    fn headers(key: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(v) = key {
            h.insert(API_KEY_HEADER, v.parse().unwrap());
        }
        h
    }

    /// Same doorstop as `/oneshot`: with no `ONESHOT_API_KEY` configured (the
    /// case in this test binary), every caller is rejected before the body is
    /// even parsed — a malformed body from an unauthorised caller still reads
    /// as 401, not 400.
    #[test]
    fn requests_are_rejected_before_the_llm_is_touched() {
        let good = json!({ "text": "a heron" }).to_string();

        for bad in [None, Some("hunter2"), Some("paperworld-shoddy-key")] {
            assert_eq!(
                preflight(&headers(bad), good.as_bytes())
                    .expect_err("no doorstop is configured in tests")
                    .0,
                StatusCode::UNAUTHORIZED,
                "accepted {bad:?}"
            );
        }
        assert_eq!(
            preflight(&headers(Some("hunter2")), b"{not json")
                .expect_err("bad key")
                .0,
            StatusCode::UNAUTHORIZED
        );
    }

    /// The body contract on its own, bypassing auth entirely via [`validate_body`] —
    /// see its doc comment for why.
    #[test]
    fn the_body_contract_is_checked_once_auth_would_have_passed() {
        assert_eq!(
            validate_body(json!({ "text": "a heron" }).to_string().as_bytes())
                .unwrap()
                .text,
            "a heron"
        );

        let reject = |b: &str| validate_body(b.as_bytes()).expect_err(b);
        assert_eq!(reject("{not json").0, StatusCode::BAD_REQUEST);
        assert_eq!(reject(&json!({}).to_string()).0, StatusCode::BAD_REQUEST);
        assert_eq!(
            reject(&json!({ "text": "   " }).to_string()).0,
            StatusCode::BAD_REQUEST
        );
        let pictured = json!({ "text": "", "picture": { "image_b64": "A".repeat(20_000) } });
        assert!(validate_body(pictured.to_string().as_bytes()).is_ok());
        assert_eq!(
            reject(&json!({ "text": "a".repeat(20_000) }).to_string()).0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        // A field this endpoint doesn't have would be silently dropped by a plain parse, and the
        // caller would be left wondering why it had no effect. It must name itself.
        let (status, msg) = reject(&json!({ "text": "a heron", "prompt": "a goose" }).to_string());
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(msg.contains("unknown field `prompt`"), "{msg}");
        // The whole-body typo just reads as the missing field.
        assert!(
            reject(&json!({ "prompt": "a heron" }).to_string())
                .1
                .contains("text")
        );
    }
}
