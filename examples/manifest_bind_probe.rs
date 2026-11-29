//! 只读新建面绑键探针（代码运维 · 2026-11-19 · 站长 02:2x 供料案：三枚 .ai 零盘面源轨绑键）
//! 与 manifest_new_probe 同刃复用引擎本体：
//!   video_identity / output_sha256（storage::sha256 盘面 RETR 现算）
//!   / cache_key（subtitles::cache_key 按跑批基准 toml 现算）/ acquisition_key（subtitles::acquisition_key）
//! 两处形制差异（站长裁定案专用，审计留痕）：
//!   1) source_sha256 由参数传入＝站长供料值（今宵翻译消费的源轨字节 sha，NAS 侧 sha256sum＋本机拉回双道已核），
//!      盘面**无**源轨件（站长 01:4x 令：不准补落额外件）；
//!   2) manifest.source_path = None——read_ready_artifact 对 None 跳过源轨盘面回读（artifact.rs:231），
//!      若 Some 会因 source_missing 判 not_ready（源轨只架存 /tmp，非库内部件）。
//!
//! 不写盘、不 RETR 正片（只 RETR .ai 一件）。
//!
//! 用法: cargo run --release --example manifest_bind_probe -- <config.toml> <video_rel> <source_sha256> <source_kind>
//!
//! 源恢复案（2026-11-29·站长点名单，闸门治理权限内）：本例源自 11-19 起只存在于**未纳管的工作副本**
//! `DS90-wt-5f8e16b6/examples/manifest_bind_probe.rs`（4,559 B，mtime 11-19 02:32），仓内无源、git 无史，
//! 只留无源二进制 `target/release/examples/manifest_bind_probe`（2,358,688 B／sha256 前缀
//! `491b8e12d163e938`；dep-info `.d` 载明上述源路径）——即「无源二进制出件」闸面洞。本次按 `.d` 所载
//! 源路径把原件恢复入仓（未改写判据逻辑），并在 `Cargo.toml` 显式声明 `[[example]]` ＋ CI
//! `cargo build --locked --release --examples` 防再漏；合入前那枚无源二进制停用，manifest 出件一律
//! 改走有源 `manifest_new_probe`（键面引擎本体现算铁律不变）。

use anyhow::Result;
use subtrans::artifact::{
    SubtitleArtifact, artifact_paths, validate_manifest_for_publish, video_identity,
};
use subtrans::config::Config;
use subtrans::subtitles::{acquisition_key, cache_key};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let config_path = args
        .next()
        .expect("usage: <config.toml> <video_rel> <source_sha256> <source_kind>");
    let video_path = args.next().expect("missing <video_rel>");
    let source_sha256 = args.next().expect("missing <source_sha256>");
    let source_kind = args.next().expect("missing <source_kind>");

    if !source_sha256.bytes().all(|c| c.is_ascii_hexdigit()) || source_sha256.len() != 64 {
        anyhow::bail!("source_sha256 须为 64 位 hex，实得 {source_sha256}");
    }

    let mut cfg = Config::load(&config_path)?;
    if let subtrans::config::StorageConfig::Ftp { root, .. } = &mut cfg.source {
        *root = "/".to_string();
    }
    let storage = subtrans::storage::open_storage(&cfg.source)?;

    println!("config = {config_path}");
    println!("video_rel = {video_path}");
    let video = match storage.metadata(&video_path)? {
        Some(entry) => entry,
        None => {
            println!("  RESULT         = NO_VIDEO");
            return Ok(());
        }
    };
    let paths = artifact_paths(&video.path)?;
    let identity = video_identity(&video);
    println!(
        "  connects_after_identity_leg = {}",
        storage.connect_count()
    );

    println!("  video_size     = {}", video.size);
    println!(
        "  video_mtime    = {:?}",
        video
            .modified
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
    );
    println!("  video_identity = {identity}");
    println!("  source_path    = None (站长 01:4x 裁定：盘面零源轨件，源轨架存 /tmp)");
    println!("  source_sha256  = {source_sha256} (供料值＝今宵翻译消费字节 sha)");
    let output_sha256 = if storage.exists(&paths.output)? {
        storage.sha256(&paths.output)?
    } else {
        println!("  RESULT         = NO_OUTPUT output={}", paths.output);
        return Ok(());
    };
    println!("  output_path    = {}", paths.output);
    println!("  output_sha256  = {output_sha256}");
    println!("  manifest_path  = {}", paths.manifest);
    println!("  manifest_exists = {}", storage.exists(&paths.manifest)?);
    println!("  connects_after_bind_leg = {}", storage.connect_count());

    let ck = cache_key(&source_sha256, &cfg.translation)?;
    let ak = acquisition_key(&video, &cfg)?;
    println!("  cache_key      = {ck}");
    println!("  acquisition_key = {ak}");
    println!("  source_kind    = {source_kind} (audit；引擎回读不校验该字段)");

    let manifest = SubtitleArtifact {
        schema: subtrans::artifact::ARTIFACT_SCHEMA,
        status: "ready".to_string(),
        video_path: video.path.clone(),
        video_identity_sha256: identity,
        source_sha256,
        output_sha256,
        cache_key: ck,
        acquisition_key: ak,
        source_kind,
        source_path: None,
        source_evidence: None,
        translation_quality_log: vec![],
        created_unix_seconds: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default(),
    };
    validate_manifest_for_publish(&manifest)?;
    println!("  VALIDATE       = ok");
    println!("---BEGIN-MANIFEST---");
    println!("{}", serde_json::to_string_pretty(&manifest)?);
    println!("---END-MANIFEST---");
    Ok(())
}
