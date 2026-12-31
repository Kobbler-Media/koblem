//! Typed client for flito, which draws pictures, cuts objects out of them and
//! makes rigged models of them. It owns its queue; Koblem owns admission to the
//! fleet-wide VRAM scheduler and durable gallery storage.
//!
//! flito keeps its weights loaded between jobs, so the client registers it with
//! the gate, which bills it while it idles and can take the card back.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use kob_gpu_gate::{GpuLock, ServiceKind};
use koblem_client::types::{ClipInfo, Facing, ImageToRigRequest, Motion, RigPart, RigTextureMode};
use serde::{Deserialize, Serialize};

use crate::urgency;
use crate::wire::{WireForm, WireMeter};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("flito HTTP request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("flito service returned {0}: {1}")]
    Upstream(u16, String),
    #[error("flito service not configured")]
    NotConfigured,
    #[error("flito service is administratively disabled")]
    Disabled,
    #[error("flito job failed: {0}")]
    JobFailed(String),
    #[error(
        "flito scheduler/service GPU mismatch: scheduler reserved {scheduled}, but the service can only run on {actual}"
    )]
    GpuMismatch { scheduled: String, actual: String },
    #[error("flito scheduler reserved {scheduled}, but its health named no GPU at all")]
    MissingGpuIdentity { scheduled: String },
}

#[derive(Clone)]
pub struct FlitoClient {
    http: reqwest::Client,
    base_url: Arc<RwLock<Option<String>>>,
    gate: GpuLock,
    /// What the last submit and the last result actually cost on the wire. See `wire.rs`.
    wire: WireMeter,
}

#[derive(Debug, Default, Deserialize)]
pub struct Health {
    #[serde(default)]
    pub status: String,
    /// Every card the service works on; it picks one for each job. Checked against the
    /// gate allocation before submitting, so a bad scheduler row cannot reserve
    /// a card the service cannot reach.
    #[serde(default)]
    pub gpus: Vec<String>,
}

/// A finished job, downloaded.
pub struct Asset {
    pub glb: Bytes,
    pub lods: Vec<Bytes>,
    /// The image without its background, when the service removed it.
    pub cutout: Option<Bytes>,
    pub worker_wall_seconds: Option<f64>,
    pub metadata: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct Job {
    status: String,
    #[serde(default)]
    result_url: Option<String>,
    /// Independent LOD GLBs emitted only when requested. Ordinary GLBs rather
    /// than a glTF extension, so Koblem can persist and bundle them unchanged.
    #[serde(default)]
    lod_result_urls: Vec<String>,
    #[serde(default)]
    cutout_url: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    worker_wall_seconds: Option<f64>,
    #[serde(default)]
    queue_seconds: Option<f64>,
    #[serde(default)]
    metadata: serde_json::Value,
}

/// The knobs, without the picture.
///
/// §5a-a: the image travels as a multipart `image` part, never as base64 in here.
#[derive(Serialize)]
struct Submit<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    texture_mode: RigTextureMode,
    rig: bool,
    remove_background: bool,
    generate_lods: bool,
    #[serde(skip_serializing_if = "<[RigPart]>::is_empty")]
    parts: &'a [RigPart],
    #[serde(skip_serializing_if = "Option::is_none")]
    facing: Option<Facing>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    held: bool,
}

/// Clips to make for a model that has a skeleton already.
#[derive(Serialize)]
pub struct Animate<'a> {
    pub animations: &'a BTreeMap<String, Motion>,
    pub hold_poses: bool,
    /// The parts the skeleton was made for, which name its limbs the same way again.
    #[serde(skip_serializing_if = "<[RigPart]>::is_empty")]
    pub parts: &'a [RigPart],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

impl Animate<'_> {
    fn body(&self) -> serde_json::Value {
        let mut body = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        body["clips_only"] = true.into();
        body
    }
}

/// The nodes of the model and its new clips, without a mesh.
#[derive(Debug)]
pub struct Clips {
    pub glb: Bytes,
    pub clips: Vec<ClipInfo>,
}

/// The knobs of a cut-out. `None` leaves flito's own default in place.
#[derive(Debug, Default, Clone, Serialize)]
pub struct MatteOptions {
    /// "ben3" | "rmbg" | "drawing", the last of which follows outlines on paper.
    #[serde(rename = "matting", skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Less drops what the network is unsure about, 0..1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<f32>,
    /// Softens the mask, px.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask_blur: Option<i32>,
    /// Grows (+) or shrinks (-) the mask, px.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask_offset: Option<i32>,
    /// Remove the background's colour from soft edges. On unless switched off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refine: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
    /// "alpha" (RGBA cut-out) | "color" (flattened onto `bg_color`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg_mode: Option<String>,
    /// "#rrggbb".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg_color: Option<String>,
    /// The greyscale mask instead of the cut-out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask_only: Option<bool>,
}

/// Cut-outs, one per input image and in the same order.
#[derive(Debug)]
pub struct Cutouts {
    pub pngs: Vec<Bytes>,
    /// Which network made them.
    pub model: Option<String>,
    pub elapsed_seconds: f64,
}

/// A picture drawn from text, background and all.
#[derive(Debug)]
pub struct Drawing {
    pub png: Bytes,
    pub gate_wait: Duration,
}

/// `pose: "none"` sends the prompt as it is; any other makes flito add its own
/// words about stance and backdrop, which the callers here have already written.
fn draw_body(prompt: &str, seed: u64) -> serde_json::Value {
    serde_json::json!({ "prompt": prompt, "pose": "none", "seed": seed })
}

fn queue_seconds(resp: &reqwest::Response) -> Option<f64> {
    let value = resp.headers().get("x-queue-seconds")?;
    value.to_str().ok()?.parse().ok()
}

fn note_wait(seconds: Option<f64>) {
    if let Some(time) = seconds.and_then(|s| Duration::try_from_secs_f64(s).ok()) {
        urgency::waited("flito", time);
    }
}

impl FlitoClient {
    pub fn new(base_url: Option<String>, gate: GpuLock) -> Self {
        let base_url = base_url.map(|s| s.trim_end_matches('/').to_string());
        gate.set_flito_url(base_url.clone());
        Self {
            http: reqwest::Client::builder()
                .build()
                .expect("flito HTTP client"),
            base_url: Arc::new(RwLock::new(base_url)),
            gate,
            wire: WireMeter::new(),
        }
    }

    /// What the last submit and the last result cost, for instrumentation (§9.2).
    pub fn wire(&self) -> &WireMeter {
        &self.wire
    }

    pub fn set_base_url(&self, base_url: Option<String>) {
        let base_url = base_url.map(|s| s.trim_end_matches('/').to_string());
        self.gate.set_flito_url(base_url.clone());
        *self.base_url.write().expect("flito base_url poisoned") = base_url;
    }

    pub fn is_configured(&self) -> bool {
        self.base_url
            .read()
            .expect("flito base_url poisoned")
            .is_some()
    }

    fn url(&self, path: &str) -> Result<String, Error> {
        self.base_url
            .read()
            .expect("flito base_url poisoned")
            .as_ref()
            .map(|base| format!("{base}{path}"))
            .ok_or(Error::NotConfigured)
    }

    /// A request for a job, which flito puts in line by how urgent it is.
    fn post(&self, path: &str) -> Result<reqwest::RequestBuilder, Error> {
        Ok(urgency::tag(self.http.post(self.url(path)?)))
    }

    pub async fn health(&self) -> Result<Health, Error> {
        let resp = self.http.get(self.url("/v1/health")?).send().await?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(
                resp.status().as_u16(),
                resp.text().await.unwrap_or_default(),
            ));
        }
        Ok(resp.json().await?)
    }

    async fn check_card(&self, scheduled: Option<&str>) -> Result<(), Error> {
        let Some(scheduled) = scheduled else {
            return Ok(());
        };
        let supported = self.health().await?.gpus;
        if supported.is_empty() {
            return Err(Error::MissingGpuIdentity {
                scheduled: scheduled.to_string(),
            });
        }
        if !supported.iter().any(|gpu| gpu == scheduled) {
            return Err(Error::GpuMismatch {
                scheduled: scheduled.to_string(),
                actual: supported.join(", "),
            });
        }
        Ok(())
    }

    /// Draw `prompt`, 768×768.
    pub async fn draw(&self, prompt: &str, seed: u64) -> Result<Drawing, Error> {
        let queued = Instant::now();
        let permit = self
            .gate
            .acquire(ServiceKind::Flito)
            .await
            .ok_or(Error::Disabled)?;
        let gate_wait = queued.elapsed();
        self.check_card(permit.chosen_gpu()).await?;
        let resp = self
            .post("/v1/draw")?
            .json(&draw_body(prompt, seed))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(
                resp.status().as_u16(),
                resp.text().await.unwrap_or_default(),
            ));
        }
        note_wait(queue_seconds(&resp));
        let png = resp.bytes().await?;
        self.wire.fetched_raw("flito", png.len() as u64);
        Ok(Drawing { png, gate_wait })
    }

    /// Cut the object out of every image under one admission, all or nothing.
    pub async fn matte(&self, images: &[Bytes], opts: &MatteOptions) -> Result<Cutouts, Error> {
        let permit = self
            .gate
            .acquire(ServiceKind::Flito)
            .await
            .ok_or(Error::Disabled)?;
        self.check_card(permit.chosen_gpu()).await?;
        let request = serde_json::to_value(opts).unwrap_or(serde_json::Value::Null);
        let mut out = Cutouts {
            pngs: Vec::with_capacity(images.len()),
            model: None,
            elapsed_seconds: 0.0,
        };
        for image in images {
            let form = WireForm::new()
                .json("request", &request)
                .bytes(
                    "image",
                    "input.png",
                    "application/octet-stream",
                    image.to_vec(),
                )
                .map_err(Error::Request)?;
            self.wire.submitted("flito", "matte", form.size());
            let resp = self
                .post("/v1/matte")?
                .multipart(form.into_form())
                .send()
                .await?;
            if !resp.status().is_success() {
                return Err(Error::Upstream(
                    resp.status().as_u16(),
                    resp.text().await.unwrap_or_default(),
                ));
            }
            note_wait(queue_seconds(&resp));
            let header = |name: &str| {
                resp.headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            };
            out.elapsed_seconds += header("x-seconds")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or_default();
            out.model = header("x-matting");
            let png = resp.bytes().await?;
            self.wire.fetched_raw("flito", png.len() as u64);
            out.pngs.push(png);
        }
        Ok(out)
    }

    /// Submit and wait. Holding the scheduler acquisition for the service's
    /// queue wait is intentional: it prevents another Koblem workload from
    /// being admitted onto the card while this job is about to load.
    pub async fn image_to_rig(
        &self,
        image: Bytes,
        req: &ImageToRigRequest,
    ) -> Result<Asset, Error> {
        let permit = self
            .gate
            .acquire(ServiceKind::Flito)
            .await
            .ok_or(Error::Disabled)?;
        self.check_card(permit.chosen_gpu()).await?;
        let body = Submit {
            seed: req.seed,
            texture_mode: req.texture_mode,
            rig: req.rig,
            remove_background: req.remove_background,
            generate_lods: req.generate_lods,
            parts: &req.parts,
            facing: req.facing,
            held: req.held,
        };
        let form = WireForm::new()
            .json(
                "request",
                &serde_json::to_value(&body).unwrap_or(serde_json::Value::Null),
            )
            .bytes(
                "image",
                "input.png",
                "application/octet-stream",
                image.to_vec(),
            )
            .map_err(Error::Request)?;
        self.wire.submitted("flito", "image-to-rig", form.size());
        let resp = self
            .post("/v1/image-to-rig?wait=1")?
            .multipart(form.into_form())
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(
                resp.status().as_u16(),
                resp.text().await.unwrap_or_default(),
            ));
        }
        let job: Job = resp.json().await?;
        note_wait(job.queue_seconds);
        if job.status != "completed" {
            return Err(Error::JobFailed(job.error.unwrap_or(job.status)));
        }
        let result_url = job
            .result_url
            .ok_or_else(|| Error::JobFailed("completed job omitted result_url".into()))?;
        if req.generate_lods && job.lod_result_urls.len() != 2 {
            return Err(Error::JobFailed(format!(
                "completed LOD job returned {} sidecars (expected 2)",
                job.lod_result_urls.len()
            )));
        }
        let glb = self.fetch(&result_url).await?;
        let mut lods = Vec::with_capacity(job.lod_result_urls.len());
        for lod_url in &job.lod_result_urls {
            lods.push(self.fetch(lod_url).await?);
        }
        let cutout = match &job.cutout_url {
            Some(url) => Some(self.fetch(url).await?),
            None => None,
        };
        let returned: u64 = std::iter::once(&glb)
            .chain(&lods)
            .chain(&cutout)
            .map(|bytes| bytes.len() as u64)
            .sum();
        self.wire.fetched_raw("flito", returned);
        Ok(Asset {
            glb,
            lods,
            cutout,
            worker_wall_seconds: job.worker_wall_seconds,
            metadata: job.metadata,
        })
    }

    pub async fn animate(&self, model: Bytes, req: &Animate<'_>) -> Result<Clips, Error> {
        let permit = self
            .gate
            .acquire(ServiceKind::Flito)
            .await
            .ok_or(Error::Disabled)?;
        self.check_card(permit.chosen_gpu()).await?;
        let form = WireForm::new()
            .json("request", &req.body())
            .bytes("model", "model.glb", "model/gltf-binary", model.to_vec())
            .map_err(Error::Request)?;
        self.wire.submitted("flito", "animate", form.size());
        let resp = self
            .post("/v1/animate")?
            .multipart(form.into_form())
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(
                resp.status().as_u16(),
                resp.text().await.unwrap_or_default(),
            ));
        }
        note_wait(queue_seconds(&resp));
        let clips = resp
            .headers()
            .get("x-clips")
            .and_then(|v| serde_json::from_slice(v.as_bytes()).ok())
            .ok_or_else(|| Error::JobFailed("the answer did not say which clips it has".into()))?;
        let glb = resp.bytes().await?;
        self.wire.fetched_raw("flito", glb.len() as u64);
        Ok(Clips { glb, clips })
    }

    async fn fetch(&self, path: &str) -> Result<Bytes, Error> {
        let resp = self.http.get(self.url(path)?).send().await?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(
                resp.status().as_u16(),
                resp.text().await.unwrap_or_default(),
            ));
        }
        Ok(resp.bytes().await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clips_are_asked_for_without_the_mesh() {
        let animations = BTreeMap::from([(
            "Bow".to_string(),
            Motion {
                prompt: "a person bends over".into(),
                ends: koblem_client::types::ClipEnds::Rest,
            },
        )]);
        let req = Animate {
            animations: &animations,
            hold_poses: true,
            parts: &[],
            seed: None,
        };
        assert_eq!(
            req.body(),
            json!({
                "animations": {"Bow": {"prompt": "a person bends over", "ends": "rest"}},
                "hold_poses": true,
                "clips_only": true,
            })
        );
    }

    #[test]
    fn a_drawing_is_asked_for_in_the_callers_words_alone() {
        assert_eq!(
            draw_body("a goose, side profile", 7),
            json!({ "prompt": "a goose, side profile", "pose": "none", "seed": 7 })
        );
    }
}
