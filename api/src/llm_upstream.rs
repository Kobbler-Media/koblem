//! One OpenAI-compatible server an LLM request can be sent to: a local engine, or the
//! external fallback from `LLM_FALLBACK_URL`, used when no local model can answer.
//!
//! The fallback is on another machine, so it takes no GPU guard and none of
//! `LlamaClient`'s single-slot semaphore. It does need its own bearer token, and its own
//! model name in the body: callers send the name of a local model, or none.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::body::Bytes;
use reqwest::{Client, RequestBuilder};
use serde_json::Value;
use serde_json::value::{RawValue, to_raw_value};

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct LlmUpstream {
    base: String,
    api_key: Option<String>,
    model: Option<String>,
}

impl LlmUpstream {
    pub fn local(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            api_key: None,
            model: None,
        }
    }

    /// `url` may end in `/v1`, as most clients write it. Blank values count as unset.
    pub fn external(url: &str, api_key: Option<String>, model: Option<String>) -> Option<Self> {
        let set = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let url = url.trim().trim_end_matches('/');
        let base = url.strip_suffix("/v1").unwrap_or(url).trim_end_matches('/');
        (!base.is_empty()).then(|| Self {
            base: base.to_string(),
            api_key: set(api_key),
            model: set(model),
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn get(&self, http: &Client, path: &str) -> RequestBuilder {
        self.authorize(http.get(format!("{}{path}", self.base)))
    }

    pub fn post(&self, http: &Client, path: &str) -> RequestBuilder {
        self.authorize(http.post(format!("{}{path}", self.base)))
    }

    fn authorize(&self, request: RequestBuilder) -> RequestBuilder {
        match &self.api_key {
            Some(key) => request.bearer_auth(key),
            None => request,
        }
    }

    pub fn name_model(&self, body: &mut Value) {
        if let Some(model) = &self.model
            && let Some(fields) = body.as_object_mut()
        {
            fields.insert("model".to_string(), Value::String(model.clone()));
        }
    }

    /// [`Self::name_model`] for a body that is passed through as bytes. Every other field
    /// keeps its exact text: a round trip through `Value` sorts keys, which changes the
    /// prompt a tool schema renders to and so loses the engine's prefix cache.
    pub fn name_model_in_bytes(&self, body: Bytes) -> Bytes {
        let Some(model) = &self.model else {
            return body;
        };
        let renamed = serde_json::from_slice::<BTreeMap<String, Box<RawValue>>>(&body).and_then(
            |mut fields| {
                fields.insert("model".to_string(), to_raw_value(model)?);
                serde_json::to_vec(&fields)
            },
        );
        match renamed {
            Ok(bytes) => Bytes::from(bytes),
            Err(_) => body,
        }
    }

    /// The first model the server lists; `None` when it does not answer in time.
    pub async fn listed_model(&self, http: &Client) -> Option<String> {
        let resp = self
            .get(http, "/v1/models")
            .timeout(PROBE_TIMEOUT)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let list: Value = resp.json().await.ok()?;
        list.pointer("/data/0/id")
            .and_then(Value::as_str)
            .map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external(url: &str) -> LlmUpstream {
        LlmUpstream::external(url, None, Some("big".to_string())).unwrap()
    }

    #[test]
    fn a_v1_suffix_is_optional() {
        assert_eq!(external("http://host:1/v1/").base(), "http://host:1");
        assert_eq!(external("http://host:1").base(), "http://host:1");
        assert!(LlmUpstream::external(" ", None, None).is_none());
    }

    #[test]
    fn only_the_model_changes_in_a_passed_through_body() {
        let body = Bytes::from_static(br#"{"model":"beefy","tools":[{"z":1,"a":2}]}"#);
        assert_eq!(
            external("http://host").name_model_in_bytes(body.clone()),
            Bytes::from_static(br#"{"model":"big","tools":[{"z":1,"a":2}]}"#)
        );
        assert_eq!(
            LlmUpstream::local("http://host").name_model_in_bytes(body.clone()),
            body
        );
    }
}
