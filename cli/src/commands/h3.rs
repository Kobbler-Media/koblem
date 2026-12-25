//! `kob h3` — MiniMax-H3, the joint audio+video engine.
//!
//! H3 renders a DIRECTOR PROJECT, because its unit is a GENERATION holding several shots and the
//! packing lives server-side. So this drives a project, polls the job and downloads the clip.
//!
//! The job and media paths sit under the job store's own `/ltx-video` prefix.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use koblem_client::types::VideoJobSubmitResponse;
use serde_json::Value;

use crate::jobs::{self, H3, PollOpts};
use crate::{Ctx, output};

#[derive(Subcommand, Debug)]
pub enum H3Cmd {
    /// Capabilities: health, canvas limits, and what a given geometry would render at.
    Props(PropsArgs),
    /// Render a Director project on H3 and wait for the clip.
    Render(RenderArgs),
    /// List render jobs, or poll/fetch one by id.
    Jobs(JobsArgs),
    /// Cancel the in-flight H3 render.
    Cancel,
}

#[derive(Args, Debug)]
pub struct JobsArgs {
    /// Poll one job to completion and download its clip.
    #[arg(long)]
    pub id: Option<String>,
    /// With --id: print the status once and exit instead of waiting.
    #[arg(long)]
    pub once: bool,
    #[arg(long, default_value_t = 2)]
    pub poll_secs: u64,
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct PropsArgs {
    /// Ask what THIS geometry would actually render at (frames snap up to H3's grid).
    #[arg(long, value_name = "PX")]
    pub width: Option<u32>,
    #[arg(long, value_name = "PX")]
    pub height: Option<u32>,
    #[arg(long, value_name = "N")]
    pub frames: Option<u32>,
}

#[derive(Args, Debug)]
pub struct RenderArgs {
    /// Director project id to render.
    pub project: String,
    /// `final` (default) or `proxy`.
    #[arg(long, default_value = "final")]
    pub tier: String,
    /// Where to write the finished mp4 (default: `h3-<job>.mp4`). H3 encodes x265, which webm
    /// cannot carry — the container is mp4 and not a choice.
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Submit and print the job id without waiting.
    #[arg(long)]
    pub no_wait: bool,
}

pub async fn run(ctx: &Ctx, cmd: H3Cmd) -> Result<()> {
    match cmd {
        H3Cmd::Props(args) => props(ctx, args).await,
        H3Cmd::Render(args) => render(ctx, args).await,
        H3Cmd::Jobs(args) => list_or_poll(ctx, args).await,
        H3Cmd::Cancel => cancel(ctx).await,
    }
}

async fn props(ctx: &Ctx, args: PropsArgs) -> Result<()> {
    let mut query: Vec<(&str, String)> = Vec::new();
    if let Some(w) = args.width {
        query.push(("width", w.to_string()));
    }
    if let Some(h) = args.height {
        query.push(("height", h.to_string()));
    }
    if let Some(f) = args.frames {
        query.push(("frames", f.to_string()));
    }
    let resp = ctx.client.get("/api/v1/minimax-h3/props", &query).await?;
    let body: Value = resp.json().await?;
    output::print_json(&body)
}

async fn list_or_poll(ctx: &Ctx, args: JobsArgs) -> Result<()> {
    let Some(id) = args.id else {
        let all = jobs::list_jobs(ctx, H3).await?;
        if ctx.json {
            return output::print_json(&all);
        }
        if all.is_empty() {
            println!("(no jobs)");
        }
        for j in &all {
            println!("{}", jobs::summarize(j));
        }
        return Ok(());
    };

    if args.once {
        let status = jobs::job_status(ctx, H3, &id).await?;
        if ctx.json {
            return output::print_json(&status);
        }
        println!("{}", jobs::summarize(&status));
        return Ok(());
    }

    let opts = PollOpts {
        interval: Duration::from_secs(args.poll_secs.max(1)),
    };
    let status = jobs::wait(ctx, H3, &id, &opts).await?;
    if ctx.json {
        return output::print_json(&status);
    }
    jobs::download_media(ctx, H3, &id, &args.output).await?;
    jobs::warn_if_partial(&status);
    Ok(())
}

async fn cancel(ctx: &Ctx) -> Result<()> {
    let resp = ctx
        .client
        .post_json("/api/v1/minimax-h3/cancel", &[], &Value::Null)
        .await?;
    let body: Value = resp.json().await?;
    output::print_json(&body)
}

async fn render(ctx: &Ctx, args: RenderArgs) -> Result<()> {
    if !matches!(args.tier.as_str(), "final" | "proxy") {
        bail!("--tier must be `final` or `proxy`, got `{}`", args.tier);
    }
    let path = format!("/api/v1/ltx-director/projects/{}/run", args.project);
    let resp = ctx
        .client
        .post_json(&path, &[("tier", args.tier.clone())], &Value::Null)
        .await?;
    let submitted: VideoJobSubmitResponse = resp.json().await?;
    if args.no_wait {
        return output::print_json(&submitted);
    }
    eprintln!("job {} submitted", submitted.job_id);
    let opts = PollOpts::default();
    let status = jobs::wait(ctx, H3, &submitted.job_id, &opts).await?;
    if ctx.json {
        return output::print_json(&status);
    }
    jobs::download_media(ctx, H3, &submitted.job_id, &args.output).await?;
    eprintln!(
        "generations={} gate={}ms render={}ms",
        status.segments, status.gate_wait_ms, status.render_ms
    );
    Ok(())
}
