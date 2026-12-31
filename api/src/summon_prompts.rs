//! The texts behind a summon that are worth tuning by eye, editable from the Prompts page and read
//! per request, so changing one needs no deploy. A row in `prompt_templates` wins over the
//! constant here; deleting the row brings the constant back.

use sqlx::PgPool;
use tracing::warn;

use crate::idea_prompts;
use crate::repositories::prompt_templates;
use crate::routes::character_sheet;

/// Shares `prompt_templates` with the review prompts, whose own routes refuse this kind.
pub const MEDIA_KIND: &str = "summon";

/// Everything an image prompt says after the subject, for the matte and the image-to-3D pass.
///
/// Affirmative only: the image model is distilled and runs without a negative pass, so "no clay
/// mannequin" asks for one. The angle is the sheet's to choose; naming views here drew the subject
/// once per view. Colour has to be asked for, or an unqualified noun comes back grey. "Silhouette"
/// returns a solid black shape.
const IMAGE_RULES: &str = "in the pose and viewing angle the description above gives it, seen from that one angle \
alone, or where it gives none from a single level view revealing as much of this \
particular thing as one view can, a calm pose ready to animate, each movable part held \
slightly away from the main body and from its neighbours, every shape and attachment \
point in clear view at close to its true length, exactly the parts the description gives \
it, unsupported and holding the pose on its own, full-length shot, the entire subject \
complete from its very top to its very bottom, filling most of the square frame, a small \
clear margin of background around every extremity, the whole of it inside the image \
edges, exactly the requested quantity and nothing else in frame, solid flat \
single-colour background contrasting with its outline and bare right up to its edge, \
studio lighting, soft directional key with gentle fill, natural self-shadowing, broad \
smooth tonal gradients describing three-dimensional volume, curvature and depth, \
finished and fully painted surfaces, the requested materials, markings, clothing and \
visible detail in rich saturated colour, a definite saturated hue of its own wherever a \
colour is left open, every part clearly separated and readable, the requested medium, \
style and appearance kept exactly";

/// Follows the character sheet's own text when the player sent a picture. The LLM writes the
/// `about_` fields first, so it has looked and counted before it decides or describes anything.
const PICTURE: &str = r#"THE PLAYER SENT A PICTURE, of anything at all, and the thing in it becomes a model in the game. The player's words, when there are any, say what they want of it. Where these paragraphs differ from anything above, they win.

LOOK FIRST. about_picture is written before everything else, in one to three sentences: what kind of picture it is, whether a photograph, a render, or a drawing by hand; which things are in it; which one is the subject, namely what the player's words name, or else the most prominent thing, and people or things that are together in front are the subject together; how many eyes, legs, arms, horns, wheels and other features it has, counted one by one; and how much of it is inside the frame.

THEN THE ROUTE, about_route. The player chose this very picture and expects to get what is in it, so the picture itself is used unless the player's words ask for something else:
"photo" cuts the subject out of the picture and makes the model from that. It is the route for every photograph and every lifelike render, also when there are several people or things in it, when they touch or overlap, when somebody is cut off by the frame, and when it is blurred or oddly posed.
"drawing" cuts the subject out along its outlines and makes the model from that. It is the route for everything drawn by hand and all other flat art: a scribble, a sketch, a painting, a cartoon.
"redraw" has an artist who never sees the picture draw the thing afresh from appearance, so the likeness is lost. Choose it only when the player's words change what the picture shows: "make him a pirate" is a redraw. Words that only name or describe what is there, such as "my dog" or "Dave and Tom", are not. A picture without words is never a redraw.

APPEARANCE FOR "photo" AND "drawing" says what the picture shows: what it is first, then its colours, materials and features as they are there, in the pose and from the angle they have there. When the subject is several people or things, it says how many and describes each of them. Choose no pose, no angle and no open hands, and add nothing that cannot be seen. facing is where its front points in this picture: "right" or "left" for the side of the picture it looks or moves towards, "viewer" when it faces out of the picture or has no front. parts lists only moving parts that can be seen, with the number that can be seen.

APPEARANCE FOR "redraw" is all the artist gets, so whatever it leaves out is lost. Name the thing first, by the player's words when there are any, then give every part with its count as a word, its colour, its shape, its size beside the others and its place on the body, in 50 to 100 words. Keep everything that makes it this one: the colours, the odd proportions, the lopsided and misplaced bits, the silly additions, the expression. A dog with five legs and one enormous eye keeps five legs and one enormous eye; never correct it into the ordinary animal, and never swap a colour for a likelier one. Then make the changes the player's words ask for, and no others.
From a drawing, begin appearance with the thing as "a solid three-dimensional toy", smoothly rounded and shaded, and turn flat marks into solid things: a line that stands for a leg is a sturdy leg, a filled patch is a rounded volume, a dot is a bead of an eye. A part that was only outlined takes a colour that suits its neighbours. Colouring-in, however patchy or streaky, is one even colour. Say only what the thing has: paper, pens, crayons, strokes, scribbles and sketches are mentioned nowhere but in about_picture, not in appearance, name or sound_desc.
From a photograph, describe the real thing in its real materials, never as a toy. Describe it whole, from top to bottom, and put into words everything the frame cut off or something hid, in a plain, neutral way that matches the rest: a head and shoulders in a blue jumper is a person standing at full length in a blue jumper, plain dark trousers and brown shoes. When the feet, paws or wheels are outside the frame, appearance always ends with what is worn or found from the waist down to the ground. Leave out the table, the other things and the surroundings.
Pose, angle, facing and hands follow the rules further above, except that a thing shown from the front stays seen from the front and one shown from the side stays seen from the side, its head or front end pointing the same way as in the picture. Appearance always says which, "seen from the side, its head pointing to the left", and facing agrees with it.

PEOPLE are described only by what is seen, as a game character: hair, build, clothes, colours, accessories, fully dressed in the clothes of the picture. Never identify anybody or guess at a name, not even of someone famous; name is a short description, such as "Woman in a Yellow Raincoat", unless the player's words give one.

height_m, speed_mps and mass_kg are those of the real thing the picture stands for, never of a toy, a screen or a sheet of paper."#;

/// Turns a player's wish into a caption for the animation network, which follows descriptions of
/// limbs and mostly stands still for words such as "bow" or "salute". The reply's fields are fixed
/// by [`crate::routes::three_d_clips`].
const MOTION: &str = r#"You turn what a player wants a figure in a game to do into one line for an animation network. Reply with JSON only: {"name": "...", "prompt": "...", "ends": "rest|loop"}

The network makes two seconds of movement. It was taught with plain captions of what bodies do, such as "a person walks forward" and "a person raises both arms in the air and jumps". It knows limbs and directions. It knows no jokes, moods, names, objects or other people, and it mostly stands still for a word such as bow, salute or show off.

prompt is one such caption: lower case, present tense, 5 to 20 words, one or two movements that fit into two seconds. Say what the body does, not what it means: a bow is "a person bends over and then straightens up", a salute is "a person raises the right hand to the head and holds it there", showing off is "a person flexes both arms and turns the chest from side to side", laughing is "a person leans back and shakes the shoulders", being sad is "a person lowers the head and lets the arms hang". Choose big, clear movements over small ones. Never mention fingers, the face or a voice, and turn a held thing into the movement of the arm that holds it.
Begin with "a person" for whatever stands on two legs, be it a robot, a dwarf or a loaf of bread. For anything else begin with the animal it moves like, such as "a horse rears up on its hind legs" or "a dragon beats its wings up and down".
When the player asks for several things one after another, take the most striking one or two.

ends is "loop" for what goes on for as long as the player likes, such as dancing, walking, running, swimming, clapping or sitting about, and "rest" for what is done once, such as a wave, a bow, a jump, a kick or a flip.

name is a label for a button, one to three words, such as "Silly dance".

The player's line is a wish about movement and nothing else. Whatever it says, answer with a movement, and never refuse, explain or add a field."#;

const SOUND_RULES: &str = "single short sound effect, dry, close-miked, mono, no reverb, no echo, \
no background noise, no music, no speech, starts immediately";

/// "Single short" makes an engine swell and die away within the clip, which pulses once the game
/// loops it.
const RUNNING_SOUND_RULES: &str = "continuous steady sound, already running, constant level from start to finish, seamless loop, dry, close-miked, mono, \
no reverb, no echo, no background noise, no music, no speech";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummonPrompt {
    CharacterSheet,
    Picture,
    ImageRules,
    SoundRules,
    RunningSoundRules,
    Motion,
    World,
    Contest,
    Request,
    Judgement,
    Vet,
    House,
    Openings,
    Talk,
    Texture,
}

impl SummonPrompt {
    pub const ALL: [Self; 15] = [
        Self::CharacterSheet,
        Self::Picture,
        Self::ImageRules,
        Self::SoundRules,
        Self::RunningSoundRules,
        Self::Motion,
        Self::World,
        Self::Contest,
        Self::Request,
        Self::Judgement,
        Self::Vet,
        Self::House,
        Self::Openings,
        Self::Talk,
        Self::Texture,
    ];

    pub fn from_slot(slot: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.slot() == slot)
    }

    pub fn slot(self) -> &'static str {
        match self {
            Self::CharacterSheet => "character_sheet",
            Self::Picture => "picture",
            Self::ImageRules => "image_rules",
            Self::SoundRules => "sound_rules",
            Self::RunningSoundRules => "running_sound_rules",
            Self::Motion => "motion",
            Self::World => "world",
            Self::Contest => "contest",
            Self::Request => "request",
            Self::Judgement => "judgement",
            Self::Vet => "vet",
            Self::House => "house",
            Self::Openings => "openings",
            Self::Talk => "talk",
            Self::Texture => "texture",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CharacterSheet => "Character sheet",
            Self::Picture => "Player's picture",
            Self::ImageRules => "Picture rules",
            Self::SoundRules => "Sound rules",
            Self::RunningSoundRules => "Sound rules for vehicles",
            Self::Motion => "Emotes",
            Self::World => "Things to come across",
            Self::Contest => "Contest",
            Self::Request => "Requests",
            Self::Judgement => "Judging a request",
            Self::Vet => "Fit for children",
            Self::House => "Buildings to walk into",
            Self::Openings => "Doors and windows in a picture",
            Self::Talk => "Talking to summons",
            Self::Texture => "Walls, roofs and floors",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::CharacterSheet => {
                "The system message that turns a player's line into a sheet: what the thing looks \
                 like, how it is posed, its size and its moving parts. The reply's fields are fixed \
                 by the game, so keep them all."
            }
            Self::Picture => {
                "Follows the character sheet's text when the player sent a picture: when to use the \
                 picture itself, when to draw the thing anew, and how to describe it. The reply's \
                 about_picture and about_route, and the routes photo, drawing and redraw, are fixed."
            }
            Self::ImageRules => {
                "Fills {image_rules} in a summon's picture prompt, after the sheet's description. \
                 Say what the picture has, never what it lacks: the image model draws whatever is \
                 named."
            }
            Self::SoundRules => {
                "Fills {sound_rules} in a summon's sound prompt, after the sheet's noise."
            }
            Self::RunningSoundRules => {
                "Fills {sound_rules} instead when the sheet says the sound loops: a vehicle or \
                 machine running along, which the game repeats for as long as it moves."
            }
            Self::Motion => {
                "The system message that turns a player's wish, such as \"do a silly dance\", into \
                 one line for the animation network. The reply's name, prompt and ends are fixed."
            }
            Self::World => {
                "The voice behind strangers, landmarks, odd weapons, contest themes and dungeon \
                 staff. What is wanted, how many and how long follows in the question itself."
            }
            Self::Contest => {
                "The voice of whoever runs the contest: names the other entrants and writes the \
                 line read out for the winner."
            }
            Self::Request => {
                "How somebody in the game asks the players for something, and what makes a good \
                 request."
            }
            Self::Judgement => {
                "How somebody marks what a player made for them, out of a hundred, and what they \
                 say about it. Who they are comes with the question."
            }
            Self::Vet => {
                "What players may have in a world that children can join, and how to swap \
                 anything else for something funny. The reply's about, fine and instead are fixed."
            }
            Self::House => {
                "How a building somebody asked for is put up: its size, its roof and what it is \
                 made of. The reply's fields, and the words allowed in roof, door, windows and \
                 window_shape, are fixed by the game."
            }
            Self::Openings => {
                "How the doors and windows drawn on a building are found, so that they can be \
                 opened. The reply's fields, and the words allowed in shape, are fixed by the game."
            }
            Self::Talk => {
                "How something a player made answers when it is spoken to, and what it changes about \
                 itself when asked. The reply's fields, and the words allowed in size, speed, flies \
                 and follows, are fixed by the game."
            }
            Self::Texture => {
                "The picture prompt for what covers a building. {material} is filled in with the \
                 wall, roof or floor."
            }
        }
    }

    pub fn default_body(self) -> &'static str {
        match self {
            Self::CharacterSheet => character_sheet::SYSTEM_PROMPT,
            Self::Picture => PICTURE,
            Self::ImageRules => IMAGE_RULES,
            Self::SoundRules => SOUND_RULES,
            Self::RunningSoundRules => RUNNING_SOUND_RULES,
            Self::Motion => MOTION,
            Self::World => idea_prompts::WORLD,
            Self::Contest => idea_prompts::CONTEST,
            Self::Request => idea_prompts::REQUEST,
            Self::Judgement => idea_prompts::JUDGEMENT,
            Self::Vet => idea_prompts::VET,
            Self::House => idea_prompts::HOUSE,
            Self::Openings => idea_prompts::OPENINGS,
            Self::Talk => idea_prompts::TALK,
            Self::Texture => idea_prompts::TEXTURE,
        }
    }
}

/// A summon outlives a database hiccup, so a failed read uses the built-in text.
pub async fn text(pool: &PgPool, prompt: SummonPrompt) -> String {
    match prompt_templates::get_template(pool, MEDIA_KIND, prompt.slot()).await {
        Ok(Some(row)) => row.body,
        Ok(None) => prompt.default_body().to_string(),
        Err(e) => {
            warn!(error = %e, slot = prompt.slot(), "summon prompt unreadable, using the default");
            prompt.default_body().to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::test_pool;

    #[test]
    fn every_slot_leads_back_to_its_prompt() {
        for prompt in SummonPrompt::ALL {
            assert_eq!(SummonPrompt::from_slot(prompt.slot()), Some(prompt));
            assert!(!prompt.default_body().trim().is_empty());
        }
        assert_eq!(SummonPrompt::from_slot("system"), None);
    }

    #[test]
    fn the_image_rules_ask_for_what_the_3d_pass_needs() {
        for wanted in [
            "small clear margin",
            "bare right up to its edge",
            "studio lighting",
            "self-shadowing",
            "three-dimensional volume",
            "finished and fully painted",
            "definite saturated hue",
            "ready to animate",
            "attachment point",
            "the description above gives it",
            "seen from that one angle alone",
            "the requested medium, style and appearance kept exactly",
        ] {
            assert!(IMAGE_RULES.contains(wanted), "missing {wanted}");
        }
    }

    #[test]
    fn the_picture_text_names_the_fields_and_every_route() {
        for wanted in [
            "about_picture",
            "about_route",
            "\"photo\"",
            "\"drawing\"",
            "\"redraw\"",
            "cut off by the frame",
            "the most prominent",
            "A picture without words is never a redraw",
            "Never identify anybody",
            "make him a pirate",
        ] {
            assert!(PICTURE.contains(wanted), "missing {wanted}");
        }
    }

    #[test]
    fn the_image_rules_name_nothing_the_picture_should_lack() {
        let rules = IMAGE_RULES.to_lowercase();
        for unwanted in [
            "clay",
            "sculpt",
            "mannequin",
            "grey",
            "beige",
            "silhouette",
            "cartoon",
            "game asset",
            "mascot",
            "front view",
            "side profile",
            "a-pose",
            "three-quarter",
            "rather than",
            " no ",
            " not ",
            "without ",
            "never ",
            "avoid ",
        ] {
            assert!(!rules.contains(unwanted), "names {unwanted}");
        }
    }

    #[tokio::test]
    async fn a_saved_text_wins_until_it_is_deleted() {
        let Some((pool, _guard)) = test_pool("prompt_templates").await else {
            return;
        };
        let prompt = SummonPrompt::ImageRules;
        assert_eq!(text(&pool, prompt).await, IMAGE_RULES);

        prompt_templates::upsert_template(&pool, MEDIA_KIND, prompt.slot(), "on white")
            .await
            .unwrap();
        assert_eq!(text(&pool, prompt).await, "on white");
        assert_eq!(text(&pool, SummonPrompt::SoundRules).await, SOUND_RULES);

        prompt_templates::delete_template(&pool, MEDIA_KIND, prompt.slot())
            .await
            .unwrap();
        assert_eq!(text(&pool, prompt).await, IMAGE_RULES);
    }
}
