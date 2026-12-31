//! How something came out that a player only described. It is asked about after the marks have been
//! given, because a judge with the picture in front of them marks the picture.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{object, typed};
use crate::idea_prompts::CAME_OUT;
use crate::routes::chat::build_user_message;
use crate::summon_picture::Picture;

const MAX_TOKENS: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CameOut {
    Fine,
    Odd,
    Wrong,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Looked {
    came_out: CameOut,
    verdict: String,
}

/// What the player typed, unless a picture was all they sent.
pub fn words(made: &Map<String, Value>) -> Option<&str> {
    let typed = made.get("typed")?.as_str()?.trim();
    (!typed.is_empty()).then_some(typed)
}

pub fn body(who: &str, request: &str, typed: &str, picture: &Picture, temperature: f64) -> Value {
    let words = format!("You are {who}.\nYou asked: {request}\nThey typed: {typed}");
    json!({
        "messages": [
            {"role": "system", "content": CAME_OUT},
            build_user_message(&words, &[picture.data_url()], &[]),
        ],
        "max_tokens": MAX_TOKENS,
        "temperature": temperature,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "paperworld_look",
                "strict": true,
                "schema": object(json!({
                    "came_out": {"type": "string", "enum": ["fine", "odd", "wrong"]},
                    "verdict": {"type": "string"},
                })),
            },
        },
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

/// Something to say about it, when it did not come out as it was described.
pub fn remark(reply: &str) -> Option<String> {
    let value = crate::think::extract_json_payload(reply, None)?;
    let looked: Looked = typed(value).ok()?;
    let said = looked.verdict.trim();
    (looked.came_out != CameOut::Fine && !said.is_empty()).then(|| super::sentence(said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_came_out_wrong_is_remarked_on() {
        let reply = |came_out: &str, verdict: &str| {
            json!({"came_out": came_out, "verdict": verdict}).to_string()
        };
        let wrong = Some("It is a giraffe.".to_owned());
        assert_eq!(remark(&reply("wrong", "it is a giraffe.")), wrong);
        assert_eq!(remark(&reply("odd", "It is a giraffe.")), wrong);
        for nothing in [
            reply("fine", "A ladder."),
            reply("odd", " "),
            "Lovely.".into(),
        ] {
            assert_eq!(remark(&nothing), None, "{nothing}");
        }
    }

    #[test]
    fn a_picture_with_no_words_is_the_idea_itself() {
        let made = |typed: Value| json!({"typed": typed}).as_object().unwrap().clone();
        assert_eq!(words(&made(json!(" a ladder "))), Some("a ladder"));
        assert_eq!(words(&made(json!(" "))), None);
        assert_eq!(words(&Map::new()), None);
    }
}
