//! Reply parsing and shared context blocks for koblem's "draft with LLM" surfaces (the Director's
//! writers, images, krea2, titles). The name is historical: the prompt craft itself is H3's, in
//! `routes::h3_prompting`.
//!
//! Pure functions, unit-tested below.

use koblem_client::types::StoryContext;
use serde_json::{Value, json};

/// Render a project's [`StoryContext`] as a system-prompt block the LLM must treat as canon.
/// Returned empty when the context is empty (caller skips injection). Prepend this ahead of the
/// craft rules so the established world/characters lead. The paired reference images (from
/// [`story_context_images`]) carry the visual identity.
pub fn story_context_block(ctx: &StoryContext) -> String {
    if ctx.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "PROJECT CANON — treat every detail below (and in any attached reference images labelled \
         as references) as established fact. Describe characters, objects and settings exactly as \
         specified; never invent or contradict their identity or appearance. Expand this canon \
         into vivid cinematic detail, but do not fabricate facts that aren't given.",
    );
    let backstory = ctx.backstory.trim();
    if !backstory.is_empty() {
        s.push_str("\nBackstory / scenario: ");
        s.push_str(backstory);
    }
    let tone = ctx.tone.trim();
    if !tone.is_empty() {
        s.push_str("\nTone / visual style: ");
        s.push_str(tone);
    }
    let rules = ctx.rules.trim();
    if !rules.is_empty() {
        s.push_str("\nRules (always honour): ");
        s.push_str(rules);
    }
    let named: Vec<String> = ctx
        .references
        .iter()
        .filter(|r| !r.label.trim().is_empty() || !r.description.trim().is_empty())
        .map(|r| {
            let label = r.label.trim();
            let desc = r.description.trim();
            let img = if r.image_b64.is_some() {
                " (reference image attached)"
            } else {
                ""
            };
            match (label.is_empty(), desc.is_empty()) {
                (false, false) => format!("- {label}: {desc}{img}"),
                (false, true) => format!("- {label}{img}"),
                (true, false) => format!("- {desc}{img}"),
                (true, true) => String::new(),
            }
        })
        .filter(|l| !l.is_empty())
        .collect();
    if !named.is_empty() {
        s.push_str("\nCharacters & references:\n");
        s.push_str(&named.join("\n"));
    }
    s
}

/// The VL `image_url` content parts for a [`StoryContext`]'s reference images. These are
/// IDENTITY images (describe the subject to match them) — the caller must label them distinctly
/// from a shot's own motion-anchor frames.
pub fn story_context_images(ctx: &StoryContext) -> Vec<Value> {
    ctx.references
        .iter()
        .filter_map(|r| r.image_b64.as_deref())
        .map(|b64| b64.trim())
        .filter(|b64| !b64.is_empty())
        .map(|b64| json!({"type": "image_url", "image_url": {"url": story_data_uri(b64)}}))
        .collect()
}

/// True when any reference carries an image — used to add the "reference images define the look"
/// clause to a system prompt.
pub fn story_has_images(ctx: &StoryContext) -> bool {
    ctx.references
        .iter()
        .any(|r| r.image_b64.as_deref().is_some_and(|b| !b.trim().is_empty()))
}

fn story_data_uri(b64: &str) -> String {
    if b64.starts_with("data:") {
        b64.to_string()
    } else {
        format!("data:image/png;base64,{b64}")
    }
}

/// Format attached images into positional context, e.g.
/// `Image 1 = opening frame; Image 2 = keyframe at 2.0s; Image 3 = final frame`.
pub fn label_images(images: &[(&str, Option<f64>)]) -> String {
    let mut out = String::new();
    for (i, (role, secs)) in images.iter().enumerate() {
        if i > 0 {
            out.push_str("; ");
        }
        let name = match role.trim().to_ascii_lowercase().as_str() {
            "opening" | "scene" | "" => "opening frame".to_string(),
            "keyframe" | "pin" => "keyframe".to_string(),
            "end" | "final" => "final frame".to_string(),
            other => other.to_string(),
        };
        out.push_str(&format!("Image {} = {name}", i + 1));
        if let Some(s) = secs {
            out.push_str(&format!(" at {s:.1}s"));
        }
    }
    out
}

/// User-prompt clause for per-shot visual references ("a shot like this"). Returned empty for
/// `count == 0` (caller skips it). These images follow the shot's own frames in the content list
/// (and precede any story-canon images), so the wording tells the model they are style/composition
/// targets, NOT frames of the shot.
pub fn reference_clause(count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    let noun = if count == 1 {
        "image is a visual reference"
    } else {
        "images are visual references"
    };
    format!(
        "\n\nThe next {count} attached {noun} the user likes for this shot — match their framing, \
         composition, lighting and mood. They are NOT frames of this shot and are never rendered; \
         do not copy their exact subjects, and keep everything consistent with the established canon."
    )
}

/// Parse an LLM reply into up to `n` shot prompts. Prefers a JSON `{"shots":[...]}` object (or a
/// bare `[...]` array; elements may be plain strings or `{"prompt":...}` objects); falls back to
/// one shot per non-empty line (stripping list markers + any "Here are the shots:" preamble).
pub fn parse_shots(text: &str, n: usize) -> Vec<String> {
    if let Some(shots) = parse_shots_json(text) {
        return shots
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(n)
            .collect();
    }
    text.lines()
        .map(|l| strip_list_marker(l.trim()).to_string())
        .filter(|l| !l.is_empty() && !l.ends_with(':'))
        .take(n)
        .collect()
}

fn parse_shots_json(text: &str) -> Option<Vec<String>> {
    let t = text.trim();
    let val: Value = if t.starts_with('[') {
        serde_json::from_str(t).ok()?
    } else {
        serde_json::from_str(extract_json_object(t)).ok()?
    };
    let arr = match val {
        Value::Array(a) => a,
        Value::Object(ref o) => o.get("shots")?.as_array()?.clone(),
        _ => return None,
    };
    let out: Vec<String> = arr.iter().filter_map(shot_string).collect();
    if out.is_empty() { None } else { Some(out) }
}

/// A shot list element may be a plain string or an object carrying a `prompt` field.
fn shot_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("prompt").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// Clean a single-paragraph prompt reply: strip code fences, surrounding quotes, and a leading
/// "Prompt:"-style label line the model sometimes adds despite instructions.
pub fn clean_prompt(text: &str) -> String {
    let mut t = text.trim();
    if let Some(rest) = t.strip_prefix("```") {
        // Drop the opening fence (and an optional language tag on its line) + the closing fence.
        let rest = rest.split_once('\n').map(|x| x.1).unwrap_or(rest);
        t = rest.trim_end_matches("```").trim();
    }
    // Drop a short leading label line like "Prompt:" / "Here is the prompt:".
    if let Some((first, rest)) = t.split_once('\n') {
        let f = first.trim();
        if f.ends_with(':') && f.len() <= 40 {
            t = rest.trim();
        }
    }
    t.trim().trim_matches('"').trim().to_string()
}

/// Extract the first balanced `{ … }` JSON object from a reply that may wrap it in ```json fences
/// or prose. Returns the slice, or the trimmed whole string when no object is found.
pub fn extract_json_object(s: &str) -> &str {
    let bytes = s.as_bytes();
    let Some(start) = s.find('{') else {
        return s.trim();
    };
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &s[start..=i];
                }
            }
            _ => {}
        }
    }
    &s[start..]
}

/// Recover every COMPLETE top-level element of the first JSON array in `s`, even when the array was
/// truncated mid-stream (an LLM reply cut off by `max_tokens`, or trailing prose). Walks the array
/// body tracking string/brace/bracket state, parses each element between depth-0 commas, and drops
/// the final partial element. Handles object, string and number elements. Returns `[]` if no array.
///
/// Lets batch handlers degrade a truncated `{"items":[{…},{…},{…` into "keep the N complete items"
/// instead of failing the whole request.
pub fn salvage_array_elements(s: &str) -> Vec<serde_json::Value> {
    let Some(open) = s.find('[') else {
        return Vec::new();
    };
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut out = Vec::new();
    let mut i = open + 1;
    let mut elem_start: Option<usize> = None;
    let mut depth = 0i32; // nesting of {}/[] INSIDE the array
    let mut in_str = false;
    let mut esc = false;

    let flush = |from: usize, to: usize, out: &mut Vec<serde_json::Value>| {
        let piece = s[from..to].trim();
        if !piece.is_empty()
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(piece)
        {
            out.push(v);
        }
    };

    while i < n {
        let c = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => {
                if elem_start.is_none() {
                    elem_start = Some(i);
                }
                in_str = true;
            }
            b'{' | b'[' => {
                if elem_start.is_none() {
                    elem_start = Some(i);
                }
                depth += 1;
            }
            b']' if depth == 0 => {
                if let Some(st) = elem_start.take() {
                    flush(st, i, &mut out);
                }
                return out; // clean end of array
            }
            b'}' | b']' => depth -= 1,
            b',' if depth == 0 => {
                if let Some(st) = elem_start.take() {
                    flush(st, i, &mut out);
                }
            }
            b' ' | b'\n' | b'\t' | b'\r' => {}
            _ => {
                if elem_start.is_none() {
                    elem_start = Some(i);
                }
            }
        }
        i += 1;
    }
    // Truncated (no closing ']') — flush the trailing element only if it happens to parse whole.
    if let Some(st) = elem_start.take() {
        flush(st, n, &mut out);
    }
    out
}

/// The text that trails the first balanced `{…}` object in `s` (trimmed). Empty when the object
/// runs to the end, or there is no object. Lets the chat parser recover an answer a model dumped
/// AFTER closing a short JSON reply (e.g. `{"reply":"Here are the locations:"}` then the actual list).
pub fn text_after_json_object(s: &str) -> &str {
    if !s.contains('{') {
        return "";
    }
    let obj = extract_json_object(s);
    // `obj` is a subslice of `s`, so its start pointer sits inside `s`'s buffer — the offset is exact.
    let end = (obj.as_ptr() as usize - s.as_ptr() as usize) + obj.len();
    if end >= s.len() {
        return "";
    }
    s[end..].trim()
}

/// Leniently pull a JSON string field's value out of text that may not be valid JSON — e.g. an LLM
/// reply whose string contains a raw newline or unescaped quote (which `serde_json` rejects), so the
/// user never sees a raw `{"reply":"…"}` blob. Finds `"<key>"`, skips `:` and whitespace, then reads
/// the quoted value, decoding `\n \t \r \" \\` and tolerating a truncated (unterminated) string.
pub fn lenient_json_string_field(s: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = s.find(&needle)? + needle.len();
    let after = s[idx..].trim_start();
    let after = after.strip_prefix(':')?.trim_start();
    let inner = after.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for c in inner.chars() {
        if esc {
            out.push(match c {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    Some(out) // unterminated (truncated) — return what we have
}

/// Strip a single leading enumeration marker (`1.`, `2)`, `-`, `*`, `•`) without eating a natural
/// leading number like "3 dancers spin…".
pub fn strip_list_marker(s: &str) -> &str {
    let s = s.trim_start();
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && let Some(rest) = s[digits..]
            .strip_prefix('.')
            .or_else(|| s[digits..].strip_prefix(')'))
    {
        return rest.trim_start();
    }
    s.strip_prefix(['-', '*', '•'])
        .map(|r| r.trim_start())
        .unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use koblem_client::types::StoryReference;

    #[test]
    fn story_context_block_empty_is_empty() {
        assert!(story_context_block(&StoryContext::default()).is_empty());
        assert!(!story_has_images(&StoryContext::default()));
        assert!(story_context_images(&StoryContext::default()).is_empty());
    }

    #[test]
    fn salvage_full_array_objects() {
        let s = r#"{"shots":[{"prompt":"a"},{"prompt":"b"},{"prompt":"c"}]}"#;
        let items = salvage_array_elements(s);
        assert_eq!(items.len(), 3);
        assert_eq!(items[2]["prompt"], "c");
    }

    #[test]
    fn salvage_truncated_array_keeps_complete_prefix() {
        // JSON cut off mid-object (hit max_tokens): keep the two complete entries, drop the partial.
        let s = r#"{"shots":[{"prompt":"one"},{"prompt":"two"},{"prompt":"thr"#;
        let items = salvage_array_elements(s);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["prompt"], "one");
        assert_eq!(items[1]["prompt"], "two");
    }

    #[test]
    fn salvage_string_array_and_brace_in_string() {
        // String elements + a brace/bracket inside a string must not confuse the walker.
        let s = r#"{"gists":["he says {hi}","she [waves]","cut"]}"#;
        let items = salvage_array_elements(s);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0], "he says {hi}");
        assert_eq!(items[1], "she [waves]");
    }

    #[test]
    fn salvage_no_array_is_empty() {
        assert!(salvage_array_elements("sorry, I can't do that").is_empty());
    }

    #[test]
    fn lenient_reply_extracts_from_invalid_json() {
        // Raw newline in the value makes this invalid JSON (serde rejects it) — must still recover.
        let s = "{\"reply\": \"Sure!\nDarkened shot 3.\", \"actions\": []}";
        assert!(serde_json::from_str::<serde_json::Value>(s).is_err());
        assert_eq!(
            lenient_json_string_field(s, "reply").as_deref(),
            Some("Sure!\nDarkened shot 3.")
        );
    }

    #[test]
    fn text_after_json_object_recovers_trailing_list() {
        // The exact failure: model closes a short reply, then dumps the real answer after the brace.
        let s = "{\"reply\": \"Here are the locations:\"}\n1. desert\n2. city rooftop";
        assert_eq!(text_after_json_object(s), "1. desert\n2. city rooftop");
        // Object runs to the end → no trailing.
        assert_eq!(text_after_json_object(r#"{"reply":"hi","actions":[]}"#), "");
        // No object at all → no trailing.
        assert_eq!(text_after_json_object("just prose"), "");
    }

    #[test]
    fn lenient_reply_handles_escapes_and_truncation() {
        assert_eq!(
            lenient_json_string_field(r#"{"reply":"a \"quote\" ok"}"#, "reply").as_deref(),
            Some("a \"quote\" ok")
        );
        // Truncated mid-string: return the partial rather than nothing.
        assert_eq!(
            lenient_json_string_field("{\"reply\":\"cut off here", "reply").as_deref(),
            Some("cut off here")
        );
        assert_eq!(
            lenient_json_string_field(r#"{"actions":[]}"#, "reply"),
            None
        );
    }

    #[test]
    fn story_context_block_populated_carries_canon_and_refs() {
        let ctx = StoryContext {
            backstory: "A derelict Mars colony run by one lonely android.".into(),
            tone: "melancholy, rust-orange, Super-8 grain".into(),
            rules: "never show human faces".into(),
            references: vec![
                StoryReference {
                    label: "ARIA-7".into(),
                    description: "a brass android with one cracked green optic".into(),
                    image_b64: Some("Zm9v".into()),
                },
                StoryReference::default(), // ignored (all-empty)
            ],
        };
        let block = story_context_block(&ctx);
        assert!(block.contains("PROJECT CANON"));
        assert!(block.contains("never invent or contradict"));
        assert!(block.contains("derelict Mars colony"));
        assert!(block.contains("Super-8 grain"));
        assert!(block.contains("never show human faces"));
        assert!(block.contains("ARIA-7"));
        assert!(block.contains("cracked green optic"));
        assert!(story_has_images(&ctx));
        assert_eq!(story_context_images(&ctx).len(), 1);
    }

    #[test]
    fn reference_clause_present_only_when_refs_supplied() {
        assert!(reference_clause(0).is_empty());
        let one = reference_clause(1);
        assert!(one.contains("next 1 attached image is a visual reference"));
        assert!(one.contains("NOT frames of this shot"));
        let many = reference_clause(3);
        assert!(many.contains("next 3 attached images are visual references"));
    }

    #[test]
    fn label_images_formats_roles_and_positions() {
        let s = label_images(&[
            ("opening", None),
            ("keyframe", Some(2.0)),
            ("end", Some(4.0)),
        ]);
        assert_eq!(
            s,
            "Image 1 = opening frame; Image 2 = keyframe at 2.0s; Image 3 = final frame at 4.0s"
        );
    }

    #[test]
    fn parse_shots_json_object() {
        let text = r#"{"shots":["A wide shot of a city.","A close-up of a face."]}"#;
        let got = parse_shots(text, 8);
        assert_eq!(got, vec!["A wide shot of a city.", "A close-up of a face."]);
    }

    #[test]
    fn parse_shots_bare_array_and_prompt_objects() {
        assert_eq!(parse_shots(r#"["one","two"]"#, 8), vec!["one", "two"]);
        assert_eq!(
            parse_shots(r#"{"shots":[{"prompt":"alpha"},{"prompt":"beta"}]}"#, 8),
            vec!["alpha", "beta"]
        );
    }

    #[test]
    fn parse_shots_fenced_json() {
        let text = "```json\n{\"shots\":[\"first\",\"second\"]}\n```";
        assert_eq!(parse_shots(text, 8), vec!["first", "second"]);
    }

    #[test]
    fn parse_shots_line_fallback_and_cap() {
        let text = "Here are the shots:\n1. First shot here\n2) Second shot\n- Third shot";
        // Preamble line ending in ':' is dropped; list markers stripped; capped to n.
        assert_eq!(parse_shots(text, 2), vec!["First shot here", "Second shot"]);
    }

    #[test]
    fn clean_prompt_strips_fences_and_quotes() {
        assert_eq!(clean_prompt("\"a tidy prompt\""), "a tidy prompt");
        assert_eq!(
            clean_prompt("```\nfenced prompt body\n```"),
            "fenced prompt body"
        );
        assert_eq!(
            clean_prompt("Prompt:\nthe real prompt paragraph"),
            "the real prompt paragraph"
        );
    }
}
