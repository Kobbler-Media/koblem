//! The texts behind a summon that are worth tuning by eye, editable from the Prompts page and read
//! per request, so changing one needs no deploy. A row in `prompt_templates` wins over the
//! constant here; deleting the row brings the constant back.

use sqlx::PgPool;
use tracing::warn;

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

const SOUND_RULES: &str = "single short sound effect, dry, close-miked, mono, no reverb, no echo, \
no background noise, no music, no speech, starts immediately";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummonPrompt {
    CharacterSheet,
    ImageRules,
    SoundRules,
}

impl SummonPrompt {
    pub const ALL: [Self; 3] = [Self::CharacterSheet, Self::ImageRules, Self::SoundRules];

    pub fn from_slot(slot: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.slot() == slot)
    }

    pub fn slot(self) -> &'static str {
        match self {
            Self::CharacterSheet => "character_sheet",
            Self::ImageRules => "image_rules",
            Self::SoundRules => "sound_rules",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CharacterSheet => "Character sheet",
            Self::ImageRules => "Picture rules",
            Self::SoundRules => "Sound rules",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::CharacterSheet => {
                "The system message that turns a player's line into a sheet: what the thing looks \
                 like, how it is posed, its size and its moving parts. The reply's fields are fixed \
                 by the game, so keep them all."
            }
            Self::ImageRules => {
                "Fills {image_rules} in a summon's picture prompt, after the sheet's description. \
                 Say what the picture has, never what it lacks: the image model draws whatever is \
                 named."
            }
            Self::SoundRules => {
                "Fills {sound_rules} in a summon's sound prompt, after the sheet's noise."
            }
        }
    }

    pub fn default_body(self) -> &'static str {
        match self {
            Self::CharacterSheet => character_sheet::SYSTEM_PROMPT,
            Self::ImageRules => IMAGE_RULES,
            Self::SoundRules => SOUND_RULES,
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
