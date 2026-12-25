//! Unknown-field rejection for the render-submit bodies.
//!
//! # Why
//!
//! A CLI once posted an LTX-shaped body to a different video engine's `/generate`. That route
//! deserialised its own request type, serde dropped what it did not recognise, and the request
//! 202'd: the opening frame, the reference image and every sampling knob were discarded, and a
//! t2v clip came back from an i2v ask — discovered only after a full render. The CLI is fixed; any
//! other client can still do it.
//!
//! So the render submits deserialise through here instead: a body carrying a field the endpoint's
//! type does not have is a 400 in milliseconds, and the message NAMES the offending fields plus
//! the accepted field each most likely meant.
//!
//! # Why not `#[serde(deny_unknown_fields)]`
//!
//! Several of these types are also the shape of a STORED document that gets re-parsed later, and a
//! `deny_unknown_fields` on the type would reject one saved by an older build — a worse bug than the
//! one being fixed. The strictness therefore lives at the HTTP boundary only.

use serde::de::DeserializeOwned;
use serde_json::Value;

/// Deserialize `value` as `T`, failing when it carries any field `T` does not have — at any depth,
/// so a foreign per-segment key is caught as well as a foreign top-level one.
pub fn from_value_strict<T: DeserializeOwned>(value: Value, endpoint: &str) -> Result<T, String> {
    let mut unknown: Vec<String> = Vec::new();
    let parsed: T = serde_ignored::deserialize(value, |path| unknown.push(path.to_string()))
        .map_err(|e| format!("bad request: {e}"))?;
    if unknown.is_empty() {
        return Ok(parsed);
    }
    Err(unknown_fields_message(
        endpoint,
        &unknown,
        accepted_fields::<T>(),
    ))
}

fn unknown_fields_message(endpoint: &str, unknown: &[String], accepted: &[&str]) -> String {
    let shown: Vec<String> = unknown
        .iter()
        .take(10)
        .map(|f| match closest_accepted(f, accepted) {
            Some(hint) => format!("unknown field `{f}`, expected `{hint}`"),
            None => format!("unknown field `{f}`"),
        })
        .collect();
    let more = unknown.len().saturating_sub(shown.len());
    format!(
        "{endpoint}: {}{} — this body was not built for this endpoint; the unmatched fields would \
         have been dropped and the render would not be the one you asked for",
        shown.join("; "),
        if more > 0 {
            format!("; +{more} more")
        } else {
            String::new()
        },
    )
}

/// The accepted field `unknown` most plausibly meant, or `None` when nothing is close enough.
/// Nested paths (`segments.0.image`) get no suggestion — `accepted` is the top level.
fn closest_accepted<'a>(unknown: &str, accepted: &[&'a str]) -> Option<&'a str> {
    if unknown.contains('.') {
        return None;
    }
    let budget = (unknown.len() / 2).max(2);
    accepted
        .iter()
        .map(|f| (edit_distance(unknown, f), *f))
        .filter(|(d, _)| *d <= budget)
        .min_by_key(|(d, f)| (*d, f.len()))
        .map(|(_, f)| f)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut row = prev.clone();
    for (i, ca) in a.chars().enumerate() {
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != *cb);
            row[j + 1] = sub.min(prev[j + 1] + 1).min(row[j] + 1);
        }
        std::mem::swap(&mut prev, &mut row);
    }
    prev[b.len()]
}

/// The field names `T`'s derived `Deserialize` declares, taken from the derive itself so the list
/// can never drift from the type. A derived struct impl opens with `deserialize_struct(name,
/// FIELDS, visitor)`, so a deserializer that does nothing but fail out of that call hands back
/// `FIELDS`; anything that is not a plain struct yields an empty list and simply gets no
/// "expected" hint.
fn accepted_fields<T: DeserializeOwned>() -> &'static [&'static str] {
    match T::deserialize(FieldProbe) {
        Err(ProbeStop(fields)) => fields.unwrap_or(&[]),
        Ok(_) => &[],
    }
}

struct FieldProbe;

#[derive(Debug)]
struct ProbeStop(Option<&'static [&'static str]>);

impl std::fmt::Display for ProbeStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("field probe")
    }
}

impl std::error::Error for ProbeStop {}

impl serde::de::Error for ProbeStop {
    fn custom<M: std::fmt::Display>(_: M) -> Self {
        ProbeStop(None)
    }
}

impl<'de> serde::Deserializer<'de> for FieldProbe {
    type Error = ProbeStop;

    fn deserialize_struct<V: serde::de::Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, ProbeStop> {
        Err(ProbeStop(Some(fields)))
    }

    fn deserialize_any<V: serde::de::Visitor<'de>>(
        self,
        _visitor: V,
    ) -> Result<V::Value, ProbeStop> {
        Err(ProbeStop(None))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map enum identifier ignored_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koblem_client::types::ImageGenerateRequest;
    use serde_json::json;

    #[test]
    fn accepted_fields_come_from_the_derive() {
        let image = accepted_fields::<ImageGenerateRequest>();
        assert!(image.contains(&"init_image"), "{image:?}");
        assert!(!image.contains(&"image_source"), "{image:?}");
    }

    /// The whole point of the rejection: the message must say which key was wrong AND what the
    /// endpoint wanted instead, or a client author still has to diff two schemas by hand.
    #[test]
    fn the_message_names_the_offending_field_and_its_intended_twin() {
        let msg = from_value_strict::<ImageGenerateRequest>(
            json!({"prompt": "a", "reference_image": ["x"]}),
            "images /generate",
        )
        .expect_err("reference_image is not an image field");
        assert!(msg.contains("images /generate"), "{msg}");
        assert!(msg.contains("unknown field `reference_image`"), "{msg}");
        assert!(msg.contains("expected `reference_images`"), "{msg}");
    }

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct Nested {
        segments: Vec<Segment>,
    }

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct Segment {
        prompt: String,
    }

    #[test]
    fn a_foreign_field_is_caught_inside_a_segment_too() {
        let msg = from_value_strict::<Nested>(
            json!({"segments": [{"prompt": "a", "init_image": "x"}]}),
            "nested /generate",
        )
        .expect_err("an image-endpoint key is not a segment field");
        assert!(msg.contains("segments.0.init_image"), "{msg}");
    }

    #[test]
    fn a_field_with_no_plausible_twin_is_named_without_a_guess() {
        let msg = from_value_strict::<ImageGenerateRequest>(
            json!({"prompt": "a", "hires_chain": []}),
            "images /generate",
        )
        .expect_err("hires_chain is not an image field");
        assert!(msg.contains("unknown field `hires_chain`"), "{msg}");
        assert!(!msg.contains("expected"), "{msg}");
    }
}
