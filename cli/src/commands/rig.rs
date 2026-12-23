//! `kob rig` — image → rigged 3D asset.
//!
//! The two newest pipelines were browser-only, so none of the
//! CLI's transport properties — streamed uploads, resumable downloads — reached them. The bundle
//! is the artifact where resume actually earns its keep: it is the largest single download the
//! gallery serves, and it is exactly what someone scripting asset generation wants.
//!
//! The image goes up as a multipart part (streamed off disk, `client::file_part`), and every
//! output comes back by URL — no base64 anywhere on this path.

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};
use koblem_client::types::{
    ImageToRigProps, ImageToRigRequest, ImageToRigResponse, RigTextureMode,
};
use reqwest::multipart;

use crate::client::file_part;
use crate::{Ctx, download, output};

#[derive(Subcommand, Debug)]
pub enum RigCmd {
    /// Turn an image into a textured, optionally skinned GLB.
    Generate(GenerateArgs),
    /// Service health + what this deployment supports.
    Props,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
pub enum TextureMode {
    /// The model's own generated texture.
    Generated,
    /// Project the source image onto the visible front (lossless where it is visible).
    ProjectFront,
}

impl From<TextureMode> for RigTextureMode {
    fn from(mode: TextureMode) -> Self {
        match mode {
            TextureMode::Generated => RigTextureMode::Generated,
            TextureMode::ProjectFront => RigTextureMode::ProjectFront,
        }
    }
}

#[derive(Args, Debug)]
pub struct GenerateArgs {
    /// Source image. A cutout works best; `--no-remove-background` if it already is one.
    pub image: PathBuf,
    /// Where to write the GLB (default: `<image stem>.glb`).
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Also download the asset bundle (zip: model, LODs, sources, manifest, README).
    #[arg(long)]
    pub bundle: bool,
    /// Also download the LOD sidecars as separate GLBs.
    #[arg(long)]
    pub lods: bool,
    #[arg(long, value_enum, default_value = "project-front")]
    pub texture_mode: TextureMode,
    #[arg(long, value_name = "N")]
    pub seed: Option<u64>,
    /// Emit glTF skin data (a skeleton). Off by default, as on the API.
    #[arg(long)]
    pub rig: bool,
    /// Keep the image's own alpha channel. An image without one is cut out regardless.
    #[arg(long)]
    pub no_remove_background: bool,
    /// Skip LOD generation server-side.
    #[arg(long)]
    pub no_lods: bool,
}

fn glb_name(input: &Path) -> PathBuf {
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    PathBuf::from(format!("{stem}.glb"))
}

pub async fn run(ctx: &Ctx, cmd: RigCmd) -> Result<()> {
    match cmd {
        RigCmd::Props => props(ctx).await,
        RigCmd::Generate(args) => generate(ctx, args).await,
    }
}

async fn props(ctx: &Ctx) -> Result<()> {
    let resp = ctx.client.get("/api/v1/3d/props", &[]).await?;
    let props: ImageToRigProps = resp.json().await?;
    if ctx.json {
        return output::print_json(&props);
    }
    println!("configured={} healthy={}", props.configured, props.healthy);
    Ok(())
}

async fn generate(ctx: &Ctx, args: GenerateArgs) -> Result<()> {
    let req = ImageToRigRequest {
        seed: args.seed,
        texture_mode: args.texture_mode.into(),
        rig: args.rig,
        remove_background: !args.no_remove_background,
        generate_lods: !args.no_lods,
        parts: Vec::new(),
        facing: None,
        held: false,
    };
    // `request` as JSON text, the picture as a streamed binary part — the shape every other media
    // command here uses, and the one the whole media-transport plan is about.
    let form = multipart::Form::new()
        .text("request", serde_json::to_string(&req)?)
        .part("image", file_part(&args.image).await?);

    let resp = ctx
        .client
        .post_multipart("/api/v1/3d/generate", &[], form)
        .await?;
    let body: ImageToRigResponse = resp.json().await?;
    if ctx.json {
        return output::print_json(&body);
    }

    let target = args.output.clone().unwrap_or_else(|| glb_name(&args.image));
    download::to_named(ctx, &body.url, &target).await?;

    if args.lods {
        for (i, url) in body.lod_urls.iter().enumerate() {
            let stem = target
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("model");
            let lod = target.with_file_name(format!("{stem}.lod{}.glb", i + 1));
            download::to_named(ctx, url, &lod).await?;
        }
    }
    if args.bundle {
        let stem = target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("model");
        let zip = target.with_file_name(format!("{stem}-bundle.zip"));
        // Built on demand from the persisted outputs (§5a-b), and resumable like any other
        // download here — which is the reason this command exists.
        download::to_named(ctx, &body.bundle_url, &zip).await?;
    }

    eprintln!(
        "generation={} texture_mode={:?}{}",
        body.generation_id,
        body.texture_mode,
        body.worker_wall_seconds
            .map(|s| format!(" worker={s:.2}s"))
            .unwrap_or_default(),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_output_name_follows_the_input() {
        assert_eq!(
            glb_name(Path::new("/tmp/hero.png")),
            PathBuf::from("hero.glb")
        );
    }
}
