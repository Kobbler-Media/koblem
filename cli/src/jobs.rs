use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use koblem_client::types::{VideoJobListResponse, VideoJobState, VideoJobStatus};

use crate::{Ctx, download, output};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Engine {
    pub name: &'static str,
    pub base: &'static str,
}

/// The route prefix is the job store's own name, not an engine's.
pub const H3: Engine = Engine {
    name: "h3",
    base: "/api/v1/ltx-video",
};

impl Engine {
    pub fn jobs_path(&self) -> String {
        format!("{}/jobs", self.base)
    }
    pub fn job_path(&self, id: &str) -> String {
        format!("{}/jobs/{id}", self.base)
    }
    pub fn media_path(&self, id: &str) -> String {
        format!("{}/jobs/{id}/media", self.base)
    }
}

pub struct PollOpts {
    pub interval: Duration,
}

impl Default for PollOpts {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(2),
        }
    }
}

pub async fn job_status(ctx: &Ctx, engine: Engine, id: &str) -> Result<VideoJobStatus> {
    let resp = ctx.client.get(&engine.job_path(id), &[]).await?;
    resp.json().await.context("parsing job status")
}

pub async fn list_jobs(ctx: &Ctx, engine: Engine) -> Result<Vec<VideoJobStatus>> {
    let resp = ctx.client.get(&engine.jobs_path(), &[]).await?;
    let body: VideoJobListResponse = resp.json().await.context("parsing job list")?;
    Ok(body.jobs)
}

/// Consecutive failed polls tolerated before giving up on a running render.
const POLL_RETRIES: u32 = 5;

/// A dropped connection or a koblem restart must not kill the client: the job
/// store is disk-backed, re-attaches on boot, and holds the clip for an hour.
#[derive(Default)]
struct PollRetry(u32);

impl PollRetry {
    fn reached(&mut self) {
        self.0 = 0;
    }

    /// `Some` once `POLL_RETRIES` polls in a row have failed — give up, naming
    /// the command that re-attaches to the still-running render.
    fn lost(&mut self, e: anyhow::Error, engine: Engine, id: &str) -> Option<anyhow::Error> {
        self.0 += 1;
        if self.0 < POLL_RETRIES {
            eprintln!("poll {}/{POLL_RETRIES} failed: {e:#} — retrying", self.0);
            return None;
        }
        Some(e.context(reattach_hint(engine, id)))
    }
}

fn reattach_hint(engine: Engine, id: &str) -> String {
    format!(
        "lost contact with koblem — the render keeps going; re-attach with \
         `kob {} jobs --id {id}`",
        engine.name
    )
}

/// Where the finished clip lands. Without `-o` the name carries the engine and
/// job id, so back-to-back downloads don't overwrite each other.
fn media_target(engine: Engine, id: &str, ext: &str, o: &Option<PathBuf>) -> PathBuf {
    output::single_target(&format!("{}-{id}", engine.name), ext, o)
}

/// The same location minus the extension, which only the response knows. The
/// `.part` file a resume looks for is derived from this.
fn media_stem(engine: Engine, id: &str, o: &Option<PathBuf>) -> PathBuf {
    o.clone()
        .unwrap_or_else(|| PathBuf::from(format!("{}-{id}", engine.name)))
}

/// Poll a submitted render to a terminal state, reporting state transitions and
/// the count of shots delivered on stderr. Renders run for minutes to tens of minutes, so
/// there is no wall-clock deadline here — the client sets no request timeout
/// either.
pub async fn wait(ctx: &Ctx, engine: Engine, id: &str, opts: &PollOpts) -> Result<VideoJobStatus> {
    let mut progress = Progress::new(engine.name);
    let mut retry = PollRetry::default();
    loop {
        let status = match job_status(ctx, engine, id).await {
            Ok(s) => {
                retry.reached();
                s
            }
            Err(e) => {
                progress.suspend();
                if let Some(fatal) = retry.lost(e, engine, id) {
                    return Err(fatal);
                }
                tokio::time::sleep(opts.interval).await;
                continue;
            }
        };
        progress.update(&status);
        if status.status.is_terminal() {
            progress.finish();
            return match status.status {
                VideoJobState::Completed => Ok(status),
                VideoJobState::Failed => {
                    bail!("{}", status.error.as_deref().unwrap_or("render failed"))
                }
                _ => bail!("render cancelled"),
            };
        }
        tokio::time::sleep(opts.interval).await;
    }
}

/// Say so when the bytes just written are a FRAGMENT of the timeline rather than the timeline.
///
/// 🔴 Reachable from `kob h3 jobs --id`, which re-attaches to ANY job in koblem's store — including
/// a Director generation retake, which finishes `completed` and hands back one unit's `/media`.
/// Nothing else in the output distinguishes that file from the render it looks like.
pub fn warn_if_partial(status: &VideoJobStatus) {
    if status.job_is_partial {
        eprintln!(
            "warning: the engine reports this render as PARTIAL — the file above is a fragment of \
             the timeline (one render unit), not the whole cut"
        );
    }
}

pub async fn download_media(
    ctx: &Ctx,
    engine: Engine,
    id: &str,
    o: &Option<PathBuf>,
) -> Result<PathBuf> {
    let stem = media_stem(engine, id, o);
    download::to_file(ctx, &engine.media_path(id), &stem, |headers| {
        let ext = headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|ct| output::ext_for_mime(ct).to_string())
            .filter(|e| e != "bin")
            .unwrap_or_else(|| "webm".to_string());
        media_target(engine, id, &ext, o)
    })
    .await
}

pub fn summarize(s: &VideoJobStatus) -> String {
    let mut line = format!("{}  {:<9}  {} seg", s.job_id, s.status.as_str(), s.segments);
    if s.render_ms > 0 {
        line.push_str(&format!("  {:.1}s", s.render_ms as f64 / 1000.0));
    }
    if !s.partials.is_empty() {
        line.push_str(&format!("  {} shot(s) ready", s.partials.len()));
    }
    // What `/media` on this job IS. A Director retake delivers a fragment of the
    // timeline under a `completed` status, and a listing that omits it invites
    // downloading one and keeping it as the render.
    if s.job_is_partial {
        line.push_str("  partial");
    }
    if let Some(e) = &s.error {
        line.push_str(&format!("  error: {e}"));
    }
    line
}

/// Progress readout for a job with no numeric progress: state transitions,
/// elapsed wall time, and the count of shots delivered so far.
struct Progress {
    engine: &'static str,
    tty: bool,
    painted: usize,
    state: Option<VideoJobState>,
    partials: usize,
    start: Instant,
}

impl Progress {
    fn new(engine: &'static str) -> Self {
        Self {
            engine,
            tty: std::io::stderr().is_terminal(),
            painted: 0,
            state: None,
            partials: 0,
            start: Instant::now(),
        }
    }

    fn update(&mut self, s: &VideoJobStatus) {
        let changed = self.state != Some(s.status) || self.partials != s.partials.len();
        self.state = Some(s.status);
        self.partials = s.partials.len();
        let line = self.line(s);
        if self.tty {
            self.paint(&line);
        } else if changed {
            eprintln!("{line}");
        }
    }

    fn line(&self, s: &VideoJobStatus) -> String {
        let secs = self.start.elapsed().as_secs();
        let mut line = format!(
            "[{}] {}  {}:{:02}",
            self.engine,
            s.status.as_str(),
            secs / 60,
            secs % 60
        );
        if s.gate_wait_ms > 0 {
            line.push_str(&format!("  gate {:.1}s", s.gate_wait_ms as f64 / 1000.0));
        }
        if s.segments > 1 {
            line.push_str(&format!("  shots {}/{}", self.partials, s.segments));
        }
        line
    }

    fn paint(&mut self, line: &str) {
        let pad = self.painted.saturating_sub(line.chars().count());
        eprint!("\r{line}{}", " ".repeat(pad));
        let _ = std::io::stderr().flush();
        self.painted = line.chars().count();
    }

    /// Drop the in-place status line so another writer can print cleanly.
    fn suspend(&mut self) {
        if self.tty && self.painted > 0 {
            eprintln!();
            self.painted = 0;
        }
    }

    fn finish(&mut self) {
        self.suspend();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koblem_client::types::VideoJobPartial;

    fn status(state: VideoJobState, partials: usize) -> VideoJobStatus {
        VideoJobStatus {
            job_id: "j1".into(),
            status: state,
            created_at: None,
            server_job_id: Some("srv-1".into()),
            resume_job_id: Some("srv-1".into()),
            resumable: state == VideoJobState::Failed,
            segments: 6,
            scripts: Vec::new(),
            gate_wait_ms: 400,
            render_ms: 12_000,
            error: None,
            result_url: None,
            partials: (0..partials)
                .map(|i| VideoJobPartial {
                    segment_index: i as u32,
                    url: format!("/api/v1/ltx-video/jobs/j1/segments/{i}"),
                })
                .collect(),
            job_is_partial: false,
            total_eta_seconds: None,
            progress: None,
            current_step: None,
            total_steps: None,
            phase: None,
            preview_seq: None,
            generation_index: None,
            generations_done: None,
        }
    }

    #[test]
    fn engine_paths_match_the_server_routes() {
        assert_eq!(H3.job_path("x"), "/api/v1/ltx-video/jobs/x");
        assert_eq!(H3.media_path("x"), "/api/v1/ltx-video/jobs/x/media");
        assert_eq!(H3.jobs_path(), "/api/v1/ltx-video/jobs");
    }

    #[test]
    fn job_state_wire_names_are_snake_case() {
        let s: VideoJobStatus =
            serde_json::from_str(r#"{"job_id":"a","status":"rendering"}"#).unwrap();
        assert_eq!(s.status, VideoJobState::Rendering);
        assert_eq!(s.segments, 0);
        assert!(s.partials.is_empty());
        for st in [
            VideoJobState::Queued,
            VideoJobState::Rendering,
            VideoJobState::Completed,
            VideoJobState::Failed,
            VideoJobState::Cancelled,
        ] {
            let json = serde_json::to_string(&st).unwrap();
            assert_eq!(json, format!("\"{}\"", st.as_str()));
        }
    }

    #[test]
    fn progress_tracks_the_shot_count_it_has_painted() {
        let mut p = Progress::new("h3");
        p.tty = false;
        p.update(&status(VideoJobState::Queued, 0));
        assert_eq!(p.partials, 0);
        p.update(&status(VideoJobState::Rendering, 2));
        assert_eq!(p.partials, 2);
        p.update(&status(VideoJobState::Rendering, 3));
        assert_eq!(p.partials, 3);
    }

    /// One dropped connection during a 40-minute render used to kill the client
    /// even though the job store survives a koblem restart.
    #[test]
    fn a_run_of_transient_poll_failures_is_ridden_out() {
        let mut r = PollRetry::default();
        for i in 1..POLL_RETRIES {
            assert!(
                r.lost(anyhow::anyhow!("connection reset"), H3, "j1")
                    .is_none(),
                "failure {i} must not abort the poll"
            );
        }
        // A single good poll clears the run.
        r.reached();
        for _ in 1..POLL_RETRIES {
            assert!(
                r.lost(anyhow::anyhow!("connection reset"), H3, "j1")
                    .is_none()
            );
        }
        // …but a full run of consecutive failures gives up, naming the re-attach.
        let e = r
            .lost(anyhow::anyhow!("connection reset"), H3, "j1")
            .expect("must give up after POLL_RETRIES")
            .to_string();
        assert!(e.contains("kob h3 jobs --id j1"), "{e}");
    }

    #[test]
    fn downloads_do_not_overwrite_each_other() {
        // Without -o the clip carries engine + job id, so two renders coexist.
        assert_eq!(
            media_target(H3, "j1", "webm", &None),
            PathBuf::from("h3-j1.webm")
        );
        assert_eq!(
            media_target(H3, "j2", "mp4", &None),
            PathBuf::from("h3-j2.mp4")
        );
        assert_ne!(
            media_target(H3, "j1", "webm", &None),
            media_target(H3, "j2", "webm", &None)
        );
        let o = Some(PathBuf::from("out/clip.webm"));
        assert_eq!(
            media_target(H3, "j1", "webm", &o),
            o.clone().unwrap()
        );
    }

    #[test]
    fn summary_surfaces_the_error_of_a_failed_render() {
        let mut s = status(VideoJobState::Failed, 1);
        s.error = Some("engine 502".into());
        let line = summarize(&s);
        assert!(line.contains("failed"));
        assert!(line.contains("engine 502"));
        assert!(line.contains("1 shot(s) ready"));
    }

    /// A `completed` job whose `/media` is one render unit reads exactly like a whole render
    /// otherwise — same status, same segment count — so the listing has to say which it is.
    #[test]
    fn summary_marks_a_render_that_delivers_a_fragment() {
        let whole = status(VideoJobState::Completed, 3);
        assert!(!summarize(&whole).contains("partial"));
        let mut fragment = whole.clone();
        fragment.job_is_partial = true;
        assert!(summarize(&fragment).contains("partial"));
    }
}
