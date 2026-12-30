use crate::UploadLine;
use crate::error::{AppError, AppResult};
use crate::upload_lock::UploadLock;
use biliup::client::StatelessClient;
use biliup::error::Kind;
use biliup::uploader::bilibili::{Archive, ArchiveEdit, BiliBili, Studio, Vid, Video};
use biliup::uploader::credential::{Credential, LoginInfo, save_login_info};
#[cfg(feature = "goods")]
use biliup::uploader::goods::{
    DEFAULT_CARD_PLACE_TYPE, GoodsAttachOptions, MAX_COMMENT_GOODS, build_cmc_task_payload,
    collect_failed_res_codes, summarize_goods_item,
};
use biliup::uploader::line::Probe;
use biliup::uploader::util::SubmitOption;
use biliup::uploader::{VideoFile, credential, line, load_config};
use bytes::{Buf, Bytes};
use clap::ValueEnum;
use dialoguer::Input;
use dialoguer::Select;
use dialoguer::theme::ColorfulTheme;
use error_stack::ResultExt;
use futures::{Stream, StreamExt};
#[cfg(feature = "goods")]
use image::Luma;
use indicatif::{ProgressBar, ProgressStyle};
use qrcode::QrCode;
use qrcode::render::unicode;
use reqwest::Body;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Instant, UNIX_EPOCH};
use tracing::{info, warn};

// 断点续传的数据结构
#[derive(Serialize, Deserialize, Debug)]
struct UploadCheckpoint {
    manifest: UploadManifest,
    videos: Vec<Video>,
    uploaded_files: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
struct UploadManifest {
    account_id: u64,
    files: Vec<UploadFileIdentity>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
struct UploadFileIdentity {
    path: PathBuf,
    size: u64,
    modified: Option<(u64, u32)>,
}

impl UploadManifest {
    fn new(account_id: u64, paths: &[PathBuf]) -> std::io::Result<Self> {
        let files = paths
            .iter()
            .map(|path| {
                let path = path.canonicalize()?;
                let metadata = std::fs::metadata(&path)?;
                let modified = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| (duration.as_secs(), duration.subsec_nanos()));
                Ok(UploadFileIdentity {
                    path,
                    size: metadata.len(),
                    modified,
                })
            })
            .collect::<std::io::Result<_>>()?;
        Ok(Self { account_id, files })
    }

    fn checkpoint_name(&self) -> std::io::Result<String> {
        let encoded = serde_json::to_vec(self)?;
        Ok(format!(
            "biliup_checkpoint_{:x}.json",
            Sha256::digest(encoded)
        ))
    }
}

impl UploadCheckpoint {
    fn new(manifest: UploadManifest) -> Self {
        Self {
            manifest,
            videos: Vec::new(),
            uploaded_files: Vec::new(),
        }
    }

    fn load(path: &Path, manifest: &UploadManifest, paths: &[PathBuf]) -> Option<Self> {
        let checkpoint: Self = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let expected_files: Vec<_> = paths
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        (checkpoint.manifest == *manifest
            && checkpoint.videos.len() == checkpoint.uploaded_files.len()
            && expected_files.starts_with(&checkpoint.uploaded_files))
        .then_some(checkpoint)
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut temporary, self)?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    fn is_uploaded(&self, file_path: &Path) -> bool {
        let file_name = file_path.to_string_lossy().to_string();
        self.uploaded_files.contains(&file_name)
    }

    fn add_video(&mut self, file_path: &Path, video: Video) {
        self.videos.push(video);
        self.uploaded_files
            .push(file_path.to_string_lossy().to_string());
    }
}

pub async fn login(user_cookie: PathBuf, proxy: Option<&str>) -> AppResult<()> {
    let client = Credential::new(proxy);
    let selection = Select::with_theme(&ColorfulTheme::default())
        .with_prompt("选择一种登录方式")
        .default(1)
        .item("账号密码")
        .item("短信登录")
        .item("扫码登录")
        .item("浏览器登录")
        .item("网页Cookie登录1")
        .item("网页Cookie登录2")
        .interact()
        .change_context_lazy(|| AppError::Unknown)?;
    let info = match selection {
        0 => login_by_password(client).await?,
        1 => login_by_sms(client).await?,
        2 => login_by_qrcode(client).await?,
        3 => login_by_browser(client).await?,
        4 => login_by_web_cookies(client).await?,
        5 => login_by_webqr_cookies(client).await?,
        _ => panic!(),
    };
    save_login_info(&user_cookie, &info)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    info!("登录成功，凭据已保存到 {}", user_cookie.display());
    Ok(())
}

pub async fn renew(user_cookie: PathBuf, proxy: Option<&str>) -> AppResult<()> {
    credential::renew_login_info_file(&user_cookie, proxy)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    info!("登录凭据刷新成功");
    Ok(())
}

pub async fn upload_by_command(
    mut studio: Studio,
    user_cookie: PathBuf,
    video_path: Vec<PathBuf>,
    line: Option<UploadLine>,
    limit: usize,
    chunk_size: Option<usize>,
    submit: SubmitOption,
    proxy: Option<&str>,
) -> AppResult<()> {
    if video_path.is_empty() {
        return Err(AppError::Custom(
            "No video files specified. Please provide at least one video file path.".to_string(),
        )
        .into());
    }
    let bili = login_by_cookies(user_cookie, proxy).await?;
    if studio.title.is_empty() {
        studio.title = video_path[0]
            .file_stem()
            .and_then(OsStr::to_str)
            .map(|s| s.to_string())
            .unwrap();
    }
    cover_up(&mut studio, &bili).await?;
    studio.videos = upload(&video_path, &bili, line, limit, chunk_size).await?;

    match submit {
        SubmitOption::BCutAndroid => bili
            .submit_by_bcut_android(&studio, proxy)
            .await
            .change_context_lazy(|| AppError::Unknown)?,
        SubmitOption::Web => bili
            .submit_by_web(&studio, proxy)
            .await
            .change_context_lazy(|| AppError::Unknown)?,
        _ => bili
            .submit_by_app(&studio, proxy)
            .await
            .change_context_lazy(|| AppError::Unknown)?,
    };

    Ok(())
}

pub async fn upload_by_config(
    config: PathBuf,
    user_cookie: PathBuf,
    chunk_size_override: Option<usize>,
    submit_override: Option<SubmitOption>,
    proxy: Option<&str>,
) -> AppResult<()> {
    // println!("number of concurrent futures: {limit}");
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let config = load_config(&config).change_context_lazy(|| AppError::Unknown)?;
    for (filename_patterns, mut studio) in config.streamers {
        let mut paths = Vec::new();
        for entry in glob::glob(&filename_patterns)
            .change_context_lazy(|| AppError::Unknown)?
            .filter_map(Result::ok)
        {
            paths.push(entry);
        }
        if paths.is_empty() {
            warn!("未搜索到匹配的视频文件：{filename_patterns}");
            continue;
        }
        cover_up(&mut studio, &bilibili).await?;

        studio.videos = upload(
            &paths,
            &bilibili,
            config
                .line
                .as_ref()
                .and_then(|l| UploadLine::from_str(l, true).ok()),
            config.limit,
            chunk_size_override.or(config.chunk_size),
        )
        .await?;
        // 命令行参数优先，如果没有提供则使用配置文件中的设置
        let submit_option = submit_override.clone().unwrap_or(config.submit.clone());
        match submit_option {
            SubmitOption::BCutAndroid => bilibili
                .submit_by_bcut_android(&studio, proxy)
                .await
                .change_context_lazy(|| AppError::Unknown)?,
            SubmitOption::Web => bilibili
                .submit_by_web(&studio, proxy)
                .await
                .change_context_lazy(|| AppError::Unknown)?,
            _ => bilibili
                .submit_by_app(&studio, proxy)
                .await
                .change_context_lazy(|| AppError::Unknown)?,
        };
    }
    Ok(())
}

pub async fn append(
    user_cookie: PathBuf,
    vid: Vid,
    video_path: Vec<PathBuf>,
    line: Option<UploadLine>,
    limit: usize,
    chunk_size: Option<usize>,
    submit: SubmitOption,
    proxy: Option<&str>,
) -> AppResult<()> {
    if video_path.is_empty() {
        return Err(AppError::Custom(
            "No video files specified. Please provide at least one video file path.".to_string(),
        )
        .into());
    }
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let mut uploaded_videos = upload(&video_path, &bilibili, line, limit, chunk_size).await?;
    let mut studio = bilibili
        .studio_data(&vid, proxy)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    studio.videos.append(&mut uploaded_videos);
    match submit {
        SubmitOption::App => bilibili
            .edit_by_app(&studio, proxy)
            .await
            .change_context_lazy(|| AppError::Unknown)?,
        _ => bilibili
            .edit_by_web(&studio)
            .await
            .change_context_lazy(|| AppError::Unknown)?,
    };
    // studio.edit(&login_info).await?;
    Ok(())
}

pub async fn show(user_cookie: PathBuf, vid: Vid, proxy: Option<&str>) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let video_info = bilibili
        .video_data(&vid, proxy)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&video_info).change_context_lazy(|| AppError::Unknown)?
    );
    Ok(())
}

fn end_of_schedule(vid: &Vid, scheduled: &[Archive]) -> AppResult<u32> {
    const DAY_SECONDS: u32 = 24 * 60 * 60;
    let last = scheduled
        .iter()
        .filter(|archive| !vid.matches(archive))
        .map(|archive| archive.dtime)
        .max()
        .ok_or_else(|| AppError::Custom("没有其他定时稿件，请使用 --dtime 指定发布时间".into()))?;
    u32::try_from(last)
        .ok()
        .and_then(|t| t.checked_add(DAY_SECONDS))
        .ok_or_else(|| AppError::Custom("队尾发布时间超出支持范围".into()).into())
}

/// 编辑已有稿件，不使用新投稿的默认参数。
pub async fn edit(
    user_cookie: PathBuf,
    vid: Vid,
    mut changes: ArchiveEdit,
    to_end: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    if to_end {
        let others = bilibili
            .scheduled_archives()
            .await
            .change_context_lazy(|| AppError::Unknown)?;
        changes.dtime = Some(end_of_schedule(&vid, &others)?);
    }
    if let Some(cover) = &mut changes.cover
        && !cover.starts_with("https://")
        && !cover.starts_with("http://")
    {
        *cover = upload_cover_file(cover, &bilibili).await?;
    }
    bilibili
        .edit_archive(&vid, changes, proxy)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    Ok(())
}

pub async fn comments(
    user_cookie: PathBuf,
    vid: Vid,
    sort: u8,
    pn: u32,
    ps: u32,
    proxy: Option<&str>,
) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let reply_list = bilibili
        .comments(&vid, sort, pn, ps, proxy)
        .await
        .change_context_lazy(|| AppError::Unknown)?;

    if let Some(top) = reply_list.upper.and_then(|upper| upper.top) {
        println!("top rpid={}  uname={}", top.rpid, top.member.uname);
        println!("{}", top.content.message);
        println!();
    }

    for reply in reply_list.replies.unwrap_or_default() {
        println!("rpid={}  uname={}", reply.rpid, reply.member.uname);
        println!("{}", reply.content.message);
        println!();
    }

    Ok(())
}

pub async fn reply(
    user_cookie: PathBuf,
    vid: Vid,
    rpid: u64,
    message: String,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    if !execute {
        println!("dry-run: reply to {vid} rpid={rpid}");
        println!("{message}");
        println!("use --execute to send");
        return Ok(());
    }

    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let ret = bilibili
        .reply_comment(&vid, rpid, &message, proxy)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&ret).change_context_lazy(|| AppError::Unknown)?
    );
    Ok(())
}

/// 置顶或取消置顶视频评论。
///
/// 输入：`user_cookie` 登录文件、`vid` 稿件号、`rpid` 评论 ID、`unpin` 是否取消置顶、`execute` 是否真正提交、`proxy` 可选代理。
/// 返回：成功时打印接口响应；未加 `--execute` 时只打印将要执行的操作。
pub async fn top_reply(
    user_cookie: PathBuf,
    vid: Vid,
    rpid: u64,
    unpin: bool,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let action: u8 = if unpin { 0 } else { 1 };
    let action_desc = if unpin { "unpin" } else { "pin" };
    if !execute {
        println!("dry-run: top-reply {vid} rpid={rpid} action={action} ({action_desc})");
        println!("use --execute to send");
        return Ok(());
    }

    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let ret = bilibili
        .top_reply_comment(&vid, rpid, action, proxy)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&ret).change_context_lazy(|| AppError::Unknown)?
    );
    Ok(())
}

/// 列出当前账号的新版合集。
///
/// 输入：登录凭据路径、页码、每页数量和可选代理。
/// 返回：打印合集接口的 JSON 数据，不输出登录账号信息。
pub async fn season_list(
    user_cookie: PathBuf,
    pn: u32,
    ps: u32,
    proxy: Option<&str>,
) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let seasons = bilibili
        .season_list(pn, ps)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&seasons)
}

/// 构造创建合集的安全预览请求体。
///
/// 输入：合集标题、简介、封面 URL 和合集价格。
/// 返回：不包含 CSRF 或 Cookie 的创建请求体，或返回参数校验错误。
fn build_season_create_payload(
    title: &str,
    desc: &str,
    cover: &str,
    season_price: u32,
) -> Result<Value, AppError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(AppError::Custom("合集标题不能为空".to_string()));
    }
    let cover = cover.trim();
    if cover.is_empty() {
        return Err(AppError::Custom("合集封面 URL 不能为空".to_string()));
    }
    Ok(json!({
        "title": title,
        "desc": desc,
        "cover": cover,
        "season_price": season_price,
    }))
}

/// 创建新版合集，默认只打印待提交请求。
///
/// 输入：登录凭据路径、合集标题、简介、封面 URL、价格、执行开关和可选代理。
/// 返回：dry-run 时打印不含认证信息的请求体；执行时打印 B 站创建接口响应。
pub async fn season_create(
    user_cookie: PathBuf,
    title: String,
    desc: String,
    cover: String,
    season_price: u32,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let payload = build_season_create_payload(&title, &desc, &cover, season_price)?;
    if !execute {
        println!("dry-run: season create");
        return print_json(&payload);
    }

    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let result = bilibili
        .season_create(
            payload["title"].as_str().unwrap_or_default(),
            payload["desc"].as_str().unwrap_or_default(),
            payload["cover"].as_str().unwrap_or_default(),
            payload["season_price"].as_u64().unwrap_or_default() as u32,
        )
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&result)
}

/// 查看指定合集分区中的视频。
///
/// 输入：登录凭据路径、合集分区 ID、可选排序方式和可选代理。
/// 返回：打印合集分区接口的 JSON 数据，不执行任何写操作。
pub async fn season_episodes(
    user_cookie: PathBuf,
    section_id: u64,
    sort: Option<String>,
    proxy: Option<&str>,
) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let episodes = bilibili
        .season_section(section_id, sort.as_deref())
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&episodes)
}

/// 添加视频到合集，默认只打印待提交请求。
///
/// 输入：登录凭据路径、合集分区 ID、视频 AV/BV 号列表、执行开关和可选代理。
/// 返回：dry-run 时打印请求预览；执行时打印 B 站接口响应。
pub async fn season_add(
    user_cookie: PathBuf,
    section_id: u64,
    vids: Vec<Vid>,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let mut episodes = Vec::with_capacity(vids.len());
    for vid in &vids {
        episodes.push(
            bilibili
                .season_video_episode(vid)
                .await
                .change_context_lazy(|| AppError::Unknown)?,
        );
    }
    let payload = json!({
        "sectionId": section_id,
        "episodes": episodes,
    });
    if !execute {
        println!("dry-run: season add");
        return print_json(&payload);
    }

    let result = bilibili
        .season_add(
            section_id,
            payload["episodes"].as_array().cloned().unwrap_or_default(),
        )
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&result)
}

/// 从合集分区响应中构造标题编辑请求体。
///
/// 输入：合集分区 JSON、目标 episode ID 和新标题。
/// 返回：保留原始合集字段、仅替换 `title` 后的请求体，或返回校验错误。
fn build_season_edit_payload(
    section: &Value,
    episode_id: u64,
    title: &str,
) -> Result<Value, AppError> {
    if episode_id == 0 {
        return Err(AppError::Custom(
            "合集视频 episode ID 必须大于 0".to_string(),
        ));
    }
    let title = title.trim();
    if title.is_empty() {
        return Err(AppError::Custom("合集视频标题不能为空".to_string()));
    }
    let episodes = section
        .get("episodes")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::Custom("合集分区响应缺少 episodes 列表".to_string()))?;
    let mut episode = episodes
        .iter()
        .find(|episode| episode.get("id").and_then(Value::as_u64) == Some(episode_id))
        .cloned()
        .ok_or_else(|| {
            AppError::Custom(format!("合集分区中未找到 episode_id={episode_id} 的视频"))
        })?;
    episode["title"] = Value::String(title.to_string());
    Ok(episode)
}

/// 修改合集内视频标题，默认只打印待提交请求。
///
/// 输入：登录凭据路径、合集分区 ID、合集内部 episode ID、新标题、执行开关和可选代理。
/// 返回：dry-run 时打印完整请求体；执行时打印 B 站接口响应。
pub async fn season_edit(
    user_cookie: PathBuf,
    section_id: u64,
    episode_id: u64,
    title: String,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let section = bilibili
        .season_section(section_id, None)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    let payload = build_season_edit_payload(&section, episode_id, &title)?;
    if !execute {
        println!("dry-run: season edit");
        return print_json(&payload);
    }

    let result = bilibili
        .season_edit_episode(payload)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&result)
}

/// 从合集移除视频，默认只打印待提交操作。
///
/// 输入：登录凭据路径、合集内部 episode ID、执行开关和可选代理。
/// 返回：dry-run 时打印操作预览；执行时打印 B 站接口响应。
pub async fn season_remove(
    user_cookie: PathBuf,
    episode_id: u64,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    if !execute {
        println!("dry-run: season remove episode_id={episode_id}");
        println!("use --execute to remove the episode");
        return Ok(());
    }

    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let result = bilibili
        .season_remove(episode_id)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&result)
}

/// 重新排序合集分区，默认只打印待提交请求。
///
/// 输入：登录凭据路径、合集和分区 ID、分区标题、按目标顺序排列的全部 episode ID、
/// 执行开关和可选代理。返回：dry-run 时打印排序请求；执行时打印 B 站接口响应。
pub async fn season_sort(
    user_cookie: PathBuf,
    season_id: u64,
    section_id: u64,
    section_title: String,
    episode_ids: Vec<u64>,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let sorts: Vec<Value> = episode_ids
        .iter()
        .enumerate()
        .map(|(index, episode_id)| json!({ "id": episode_id, "sort": index + 1 }))
        .collect();
    let payload = json!({
        "section": {
            "id": section_id,
            "type": 1,
            "seasonId": season_id,
            "title": section_title,
        },
        "sorts": sorts,
        "captcha_token": "",
    });
    if !execute {
        println!("dry-run: season sort");
        return print_json(&payload);
    }

    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let result = bilibili
        .season_sort(
            section_id,
            season_id,
            payload["section"]["title"].as_str().unwrap_or("正片"),
            payload["sorts"].as_array().cloned().unwrap_or_default(),
        )
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&result)
}

/// 通过商品链接或 itemId 精确识别可售会员购商品。
///
/// 输入：`user_cookie` 登录文件、`query` 商品链接或 itemId、`proxy` 可选代理。
/// 返回：打印链接识别出的商品列表，不执行标题模糊搜索。
#[cfg(feature = "goods")]
pub async fn goods_search(
    user_cookie: PathBuf,
    query: String,
    proxy: Option<&str>,
) -> AppResult<()> {
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let items = bilibili
        .search_goods(&query)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    let summarized: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(index, item)| summarize_goods_item(item, index))
        .collect();
    print_json(&Value::Array(summarized))
}

/// 预览或执行商品加入选品车。
///
/// 输入：登录文件、商品链接或 itemId、候选下标和执行标志。
/// 返回：未加 `--execute` 时打印识别商品与请求预览；执行后打印每个商品的接口结果。
#[cfg(feature = "goods")]
pub async fn goods_cart(
    user_cookie: PathBuf,
    queries: Vec<String>,
    index: usize,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let queries = expand_goods_queries(queries)?;
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let mut plans = Vec::with_capacity(queries.len());
    for query in &queries {
        plans.push(
            bilibili
                .plan_goods_cart(query, index)
                .await
                .change_context_lazy(|| AppError::Unknown)?,
        );
    }
    print_json(&json!({
        "selectedItems": plans
            .iter()
            .map(|plan| summarize_goods_item(&plan.item, index))
            .collect::<Vec<_>>(),
        "addToCart": plans.iter().map(|plan| &plan.cart_payload).collect::<Vec<_>>(),
    }))?;
    if !execute {
        println!("dry-run: goods cart，共 {} 个商品", plans.len());
        println!("use --execute to send");
        return Ok(());
    }
    let mut results = Vec::with_capacity(plans.len());
    let mut success_count = 0;
    for plan in &plans {
        let result = bilibili
            .execute_goods_cart(plan)
            .await
            .change_context_lazy(|| AppError::Unknown)?;
        let failed_res_codes = collect_failed_res_codes(&result);
        let code = result.get("code").and_then(Value::as_i64);
        let succeeded =
            !plan.needs_add_to_cart() || (code == Some(0) && failed_res_codes.is_empty());
        if succeeded {
            success_count += 1;
        }
        results.push(json!({
            "item": summarize_goods_item(&plan.item, index),
            "success": succeeded,
            "failedResCodes": failed_res_codes,
            "result": result,
        }));
    }
    print_json(&json!({
        "successCount": success_count,
        "failureCount": plans.len() - success_count,
        "cartResults": results,
    }))
}

/// 预览或执行商品挂载。
///
/// 输入：登录文件、稿件号、商品链接或 itemId、候选下标、展示位、卡片文案、视频框下标题、可选商品 ID 白名单、是否真正提交。
/// 返回：未加 `--execute` 时只打印将要提交的内容；提交后打印接口响应和 `finalResult`。
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "goods")]
pub async fn goods_attach(
    user_cookie: PathBuf,
    vid: Vid,
    queries: Vec<String>,
    index: usize,
    place_type: u32,
    prefix_text: String,
    postfix_text: String,
    another_name: String,
    frame_title: String,
    expected_item_ids: Vec<String>,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    let queries = expand_goods_queries(queries)?;
    let expected_item_ids = match expected_item_ids.len() {
        0 => vec![None; queries.len()],
        1 => vec![Some(expected_item_ids[0].as_str()); queries.len()],
        count if count == queries.len() => expected_item_ids
            .iter()
            .map(|item_id| Some(item_id.as_str()))
            .collect(),
        count => {
            return Err(AppError::Custom(format!(
                "--expected-item-id 需要传 1 个或与商品数量相同（当前商品 {} 个，ID {} 个）",
                queries.len(),
                count
            ))
            .into());
        }
    };
    if queries.len() > MAX_COMMENT_GOODS {
        return Err(AppError::Custom(format!(
            "一条评论蓝链最多挂载 {MAX_COMMENT_GOODS} 个商品，当前为 {} 个",
            queries.len()
        ))
        .into());
    }
    if queries.len() > 1 && place_type != DEFAULT_CARD_PLACE_TYPE {
        return Err(AppError::Custom(
            "多商品挂载生成一条评论蓝链，--place-type 必须为 12".to_string(),
        )
        .into());
    }
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let mut plans = Vec::with_capacity(queries.len());
    for (query, expected_item_id) in queries.iter().zip(expected_item_ids) {
        let plan = bilibili
            .plan_goods_attach(GoodsAttachOptions {
                query,
                vid: &vid,
                index,
                place_type,
                prefix_text: &prefix_text,
                postfix_text: &postfix_text,
                another_name: &another_name,
                frame_title: Some(frame_title.as_str())
                    .filter(|title| queries.len() == 1 && !title.trim().is_empty()),
                expected_item_id,
            })
            .await
            .change_context_lazy(|| AppError::Unknown)?;
        plans.push(plan);
    }
    let attach_preview = if plans.len() > 1 {
        let aid = plans[0]
            .attach_payload
            .pointer("/videoInfos/0/avId")
            .and_then(Value::as_str)
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| AppError::Custom("商品挂载计划缺少有效视频 AID".to_string()))?;
        build_cmc_task_payload(&plans, aid).change_context_lazy(|| AppError::Unknown)?
    } else {
        json!(
            plans
                .iter()
                .map(|plan| &plan.attach_payload)
                .collect::<Vec<_>>()
        )
    };
    print_json(&json!({
        "selectedItems": plans
            .iter()
            .map(|plan| summarize_goods_item(&plan.item, index))
            .collect::<Vec<_>>(),
        "addToCart": plans.iter().map(|plan| &plan.cart_payload).collect::<Vec<_>>(),
        "attach": attach_preview,
    }))?;
    if !execute {
        println!("dry-run: goods attach {vid}，共 {} 个商品", plans.len());
        println!("use --execute to send");
        let previews = plans
            .iter()
            .map(|plan| {
                plan.final_result("preview", json!("not_executed"), json!("not_executed"))
                    .change_context_lazy(|| AppError::Unknown)
            })
            .collect::<Result<Vec<_>, _>>()?;
        print_json(&json!({ "finalResults": previews }))?;
        return Ok(());
    }
    if plans.len() > 1 {
        let (cart_results, attach_result) = bilibili
            .execute_cmc_task(&plans)
            .await
            .change_context_lazy(|| AppError::Unknown)?;
        print_json(&json!({
            "commentGoodsCount": plans.len(),
            "cartResults": cart_results,
            "commentAttachResult": attach_result,
        }))?;
        return Ok(());
    }
    let mut final_results = Vec::with_capacity(plans.len());
    for plan in &plans {
        if !plan.needs_add_to_cart() {
            println!("商品已在选品车，跳过加入步骤。");
        }
        let (cart_result, attach_result) = bilibili
            .execute_goods_attach(plan)
            .await
            .change_context_lazy(|| AppError::Unknown)?;
        final_results.push(
            plan.final_result("executed", cart_result, attach_result)
                .change_context_lazy(|| AppError::Unknown)?,
        );
    }
    print_json(&json!({ "finalResults": final_results }))
}

/// 展开商品参数，支持重复参数、空白分隔和逗号分隔的商品链接。
///
/// 输入：命令行收集到的原始商品参数。返回：去除空值后的商品查询列表。
#[cfg(feature = "goods")]
fn expand_goods_queries(raw_queries: Vec<String>) -> AppResult<Vec<String>> {
    let queries = raw_queries
        .into_iter()
        .flat_map(|query| {
            query
                .split(',')
                .map(str::trim)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|query| !query.is_empty())
        .collect::<Vec<_>>();
    if queries.is_empty() {
        return Err(AppError::Custom("至少需要传入一个商品链接或 itemId".to_string()).into());
    }
    Ok(queries)
}

fn print_json(value: &Value) -> AppResult<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).change_context_lazy(|| AppError::Unknown)?
    );
    Ok(())
}

#[cfg(all(test, feature = "goods"))]
mod goods_attach_tests {
    use super::expand_goods_queries;

    #[test]
    fn expands_repeated_and_comma_separated_queries() {
        let queries =
            expand_goods_queries(vec!["100, 200".to_string(), "300".to_string()]).unwrap();
        assert_eq!(queries, vec!["100", "200", "300"]);
    }
}

pub async fn list(
    user_cookie: PathBuf,
    is_pubing: bool,
    pubed: bool,
    not_pubed: bool,
    proxy: Option<&str>,
    from_page: u32,
    max_pages: Option<u32>,
) -> AppResult<()> {
    let status = match (is_pubing, pubed, not_pubed) {
        (true, false, false) => "is_pubing",
        (false, true, false) => "pubed",
        (false, false, true) => "not_pubed",
        (false, false, false) => "is_pubing,pubed,not_pubed",
        _ => {
            tracing::warn!("选项互斥，默认列出所有状态的稿件");
            "is_pubing,pubed,not_pubed"
        }
    };

    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    bilibili
        .recent_archives(status, from_page, max_pages)
        .await
        .change_context_lazy(|| AppError::Unknown)?
        .iter()
        .for_each(|arc| println!("{}", arc.to_string_pretty()));
    Ok(())
}

pub(crate) async fn login_by_cookies(
    user_cookie: PathBuf,
    proxy: Option<&str>,
) -> AppResult<BiliBili> {
    let result = credential::login_by_cookies(&user_cookie, proxy).await;
    Ok(match result {
        Err(Kind::IO(_)) => result.change_context_lazy(|| {
            AppError::Custom(String::from("open cookies file: ") + &user_cookie.to_string_lossy())
        })?,
        _ => {
            let bili = result.change_context_lazy(|| AppError::Unknown)?;
            let info = bili
                .my_info()
                .await
                .change_context_lazy(|| AppError::Unknown)?;
            if !info["data"]["name"].is_string() {
                return Err(AppError::Custom("登录接口未返回账号信息".to_string()).into());
            }
            info!("登录凭据已验证");
            bili
        }
    })
}

async fn upload_cover_file(path: &str, bili: &BiliBili) -> AppResult<String> {
    let path = crate::cli::expand_path(PathBuf::from(path));
    let bytes = std::fs::read(&path)
        .change_context_lazy(|| AppError::Custom(format!("cover: {}", path.display())))?;
    let url = bili
        .cover_up(&bytes)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    info!("{url}");
    Ok(url)
}

pub async fn cover_up(studio: &mut Studio, bili: &BiliBili) -> AppResult<()> {
    if !studio.cover.is_empty() {
        studio.cover = upload_cover_file(&studio.cover, bili).await?;
    }
    if !studio.cover43.is_empty() {
        studio.cover43 = upload_cover_file(&studio.cover43, bili).await?;
    }
    Ok(())
}

pub async fn upload(
    video_path: &[PathBuf],
    bili: &BiliBili,
    line: Option<UploadLine>,
    limit: usize,
    chunk_size: Option<usize>,
) -> AppResult<Vec<Video>> {
    info!("number of concurrent futures: {limit}");

    let manifest = UploadManifest::new(bili.login_info.token_info.mid, video_path)
        .change_context_lazy(|| AppError::Custom("读取上传文件状态失败".into()))?;
    let checkpoint_filename = manifest
        .checkpoint_name()
        .change_context(AppError::Unknown)?;

    // 使用平台相关的本地数据目录，Windows 下是 %LOCALAPPDATA%，Linux/macOS 下是 /tmp
    let checkpoint_path = if let Some(data_dir) = dirs::data_local_dir() {
        data_dir.join(checkpoint_filename)
    } else {
        // 如果无法获取数据目录，回退到临时目录
        std::env::temp_dir().join(checkpoint_filename)
    };

    // 尝试加载已有的断点续传数据
    let mut checkpoint = UploadCheckpoint::load(&checkpoint_path, &manifest, video_path)
        .unwrap_or_else(|| {
            info!("No checkpoint found, starting fresh upload");
            UploadCheckpoint::new(manifest)
        });

    if !checkpoint.uploaded_files.is_empty() {
        info!(
            "Found checkpoint with {} uploaded files, resuming...",
            checkpoint.uploaded_files.len()
        );
    }

    let mut videos = checkpoint.videos.clone();
    let client = StatelessClient::default();
    let line = match line {
        Some(UploadLine::Bldsa) => line::bldsa(),
        Some(UploadLine::Cnbldsa) => line::cnbldsa(),
        Some(UploadLine::Andsa) => line::andsa(),
        Some(UploadLine::Atdsa) => line::atdsa(),
        Some(UploadLine::Bda2) => line::bda2(),
        Some(UploadLine::Cnbd) => line::cnbd(),
        Some(UploadLine::Anbd) => line::anbd(),
        Some(UploadLine::Atbd) => line::atbd(),
        Some(UploadLine::Tx) => line::tx(),
        Some(UploadLine::Cntx) => line::cntx(),
        Some(UploadLine::Antx) => line::antx(),
        Some(UploadLine::Attx) => line::attx(),
        Some(UploadLine::Txa) => line::txa(),
        Some(UploadLine::Alia) => line::alia(),
        Some(UploadLine::Estx) => line::estx(),
        Some(UploadLine::Akbd) => line::akbd(),
        _ => Probe::probe(&client.client).await.unwrap_or_default(),
    };
    // let line = line::kodo();
    for video_path in video_path {
        // 检查文件是否已经上传
        if checkpoint.is_uploaded(video_path) {
            info!("Skipping already uploaded file: {}", video_path.display());
            continue;
        }

        info!("{line:?}");
        let video_file = VideoFile::new(video_path).change_context_lazy(|| {
            AppError::Custom(format!("file {}", video_path.to_string_lossy()))
        })?;
        let total_size = video_file.total_size;
        let file_name = video_file.file_name.clone();

        // 使用通用的 retry 函数处理限流错误（code: 601）
        // 配合账号级互斥锁防止多进程同时重试
        let credential_id = format!("{}", bili.login_info.token_info.mid);
        let upload_lock = Arc::new(Mutex::new(
            UploadLock::new(&credential_id)
                .map_err(|e| AppError::Custom(format!("Failed to create upload lock: {}", e)))?,
        ));

        // 在开始上传前检查是否有其他进程正在等待限流恢复
        {
            let lock = upload_lock.lock().unwrap();
            if lock.is_locked() {
                return Err(AppError::Custom(format!(
                    "另一个使用该账号 ({}) 的上传进程正在等待限流恢复，请稍后重试。\n\
                     如果确认当前没有其他上传进程在运行，可能是上次异常退出残留的锁文件，\n\
                     可手动删除以下文件后重试：\n  {}",
                    credential_id,
                    lock.path().display()
                ))
                .into());
            }
        }

        // 用于追踪是否已经尝试获取锁
        let lock_acquired = Arc::new(Mutex::new(false));

        // 执行上传，遇到限流错误时自动重试
        let uploader = {
            let upload_lock_clone = Arc::clone(&upload_lock);
            let lock_acquired_clone = Arc::clone(&lock_acquired);

            biliup::retry_with_config(
                || async {
                    let video_file_clone = VideoFile::new(video_path).map_err(|e| {
                        Kind::Custom(format!("file {}: {}", video_path.to_string_lossy(), e))
                    })?;
                    line.pre_upload(bili, video_file_clone)
                        .await
                        .map(|parcel| parcel.with_chunk_size(chunk_size))
                },
                5,
                Some(move |e: &Kind| {
                    if matches!(e, Kind::RateLimit { .. }) {
                        let mut acquired = lock_acquired_clone.lock().unwrap();
                        if !*acquired {
                            // 第一次遇到限流错误，尝试获取锁
                            let mut lock = upload_lock_clone.lock().unwrap();
                            match lock.try_acquire() {
                                Ok(true) => {
                                    info!("检测到限流，成功获取上传锁，将进行重试");
                                    *acquired = true;
                                    true
                                }
                                Ok(false) => {
                                    warn!("检测到其他进程正在处理限流，本进程退出");
                                    false
                                }
                                Err(e) => {
                                    warn!("尝试获取锁时出错: {}", e);
                                    true // 出错时仍然尝试重试
                                }
                            }
                        } else {
                            // 已经获取锁，继续重试
                            true
                        }
                    } else {
                        false
                    }
                }),
            )
            .await
            .change_context_lazy(|| AppError::Custom("after retries".to_owned()))?
        };

        // 上传成功后释放锁
        if *lock_acquired.lock().unwrap() {
            let mut lock = upload_lock.lock().unwrap();
            let _ = lock.release();
        }
        //Progress bar
        let pb = ProgressBar::new(total_size);
        pb.set_style(ProgressStyle::default_bar()
            .template("{spinner:.green} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {bytes}/{total_bytes} ({bytes_per_sec}, {eta})").change_context_lazy(|| AppError::Unknown)?);
        // pb.enable_steady_tick(Duration::from_secs(1));
        // pb.tick()

        let instant = Instant::now();

        let video = uploader
            .upload(client.clone(), limit, |vs| {
                vs.map(|chunk| {
                    let pb = pb.clone();
                    let chunk = chunk?;
                    let len = chunk.len();
                    Ok((Progressbar::new(chunk, pb), len))
                })
            })
            .await
            .change_context_lazy(|| AppError::Unknown)?;
        pb.finish_and_clear();
        let t = instant.elapsed().as_millis();
        info!(
            "Upload completed: {file_name} => cost {:.2}s, {:.2} MB/s.",
            t as f64 / 1000.,
            total_size as f64 / 1000. / t as f64
        );

        // 保存断点续传信息
        checkpoint.add_video(video_path, video.clone());
        if let Err(e) = checkpoint.save(&checkpoint_path) {
            warn!("Failed to save checkpoint: {}", e);
        } else {
            info!(
                "Checkpoint saved: {} files uploaded",
                checkpoint.uploaded_files.len()
            );
        }

        videos.push(video);
    }

    // 上传完成后删除断点续传文件
    if checkpoint_path.exists() {
        let _ = std::fs::remove_file(&checkpoint_path);
        info!("All files uploaded successfully, checkpoint removed");
    }

    Ok(videos)
}

pub async fn login_by_password(credential: Credential) -> AppResult<LoginInfo> {
    let username: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入账号")
        .interact()
        .change_context_lazy(|| AppError::Unknown)?;
    let password: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入密码")
        .interact()
        .change_context_lazy(|| AppError::Unknown)?;
    credential
        .login_by_password(&username, &password)
        .await
        .change_context_lazy(|| AppError::Unknown)
}

pub async fn login_by_sms(credential: Credential) -> AppResult<LoginInfo> {
    let country_code: u32 = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入手机国家代码")
        .default(86)
        .interact_text()
        .change_context_lazy(|| AppError::Unknown)?;
    let phone: u64 = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入手机号")
        .interact_text()
        .change_context_lazy(|| AppError::Unknown)?;
    let res = credential
        .send_sms_handle_recaptcha(phone, country_code, |url| async move {
            println!("{url}");
            println!("请复制此链接至浏览器打开并启动开发者工具，完成滑动验证后查看网络请求");

            let challenge: String = Input::with_theme(&ColorfulTheme::default())
                .with_prompt("请输入get.php响应中的challenge值")
                .interact_text()
                .map_err(|e| e.to_string())?;

            let valiate: String = Input::with_theme(&ColorfulTheme::default())
                .with_prompt("请输入ajax.php响应中的validate值")
                .interact_text()
                .map_err(|e| e.to_string())?;

            Ok((challenge, valiate))
        })
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    let input: u32 = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入验证码")
        .interact_text()
        .change_context_lazy(|| AppError::Unknown)?;
    // println!("{}", payload);
    credential
        .login_by_sms(input, res)
        .await
        .change_context_lazy(|| AppError::Unknown)
}

pub async fn login_by_qrcode(credential: Credential) -> AppResult<LoginInfo> {
    let value = credential
        .get_qrcode()
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    let code = QrCode::new(
        value["data"]["url"]
            .as_str()
            .unwrap()
            .replace("https", "http"),
    )
    .unwrap();
    let image = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Light)
        .light_color(unicode::Dense1x2::Dark)
        .build();
    println!("{}", image);
    #[cfg(feature = "goods")]
    {
        println!(
            "在Windows下建议使用Windows Terminal(支持utf8，可完整显示二维码)\n否则可能无法正常显示，此时请打开./qrcode.png扫码"
        );
        // Save the image.
        let image = code.render::<Luma<u8>>().build();
        image.save("qrcode.png").unwrap();
    }
    #[cfg(not(feature = "goods"))]
    println!("在Windows下建议使用Windows Terminal(支持utf8，可完整显示二维码)");
    credential
        .login_by_qrcode(value)
        .await
        .change_context_lazy(|| AppError::Unknown)
}

pub async fn login_by_browser(credential: Credential) -> AppResult<LoginInfo> {
    let value = credential
        .get_qrcode()
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    println!(
        "{}",
        value["data"]["url"]
            .as_str()
            .ok_or_else(|| AppError::Custom(value.to_string()))?
    );
    println!("请复制此链接至浏览器中完成登录");
    credential
        .login_by_qrcode(value)
        .await
        .change_context_lazy(|| AppError::Unknown)
}

pub async fn login_by_web_cookies(credential: Credential) -> AppResult<LoginInfo> {
    let sess_data: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入SESSDATA")
        .interact_text()
        .change_context_lazy(|| AppError::Unknown)?;
    let bili_jct: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入bili_jct")
        .interact_text()
        .change_context_lazy(|| AppError::Unknown)?;
    credential
        .login_by_web_cookies(&sess_data, &bili_jct)
        .await
        .change_context_lazy(|| AppError::Unknown)
}

pub async fn login_by_webqr_cookies(credential: Credential) -> AppResult<LoginInfo> {
    let sess_data: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入SESSDATA")
        .interact_text()
        .change_context_lazy(|| AppError::Unknown)?;
    let dede_user_id: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入DedeUserID")
        .interact_text()
        .change_context_lazy(|| AppError::Unknown)?;
    credential
        .login_by_web_qrcode(&sess_data, &dede_user_id)
        .await
        .change_context_lazy(|| AppError::Unknown)
}

impl From<Progressbar> for Body {
    fn from(async_stream: Progressbar) -> Self {
        Body::wrap_stream(async_stream)
    }
}

#[inline]
pub fn fopen_rw<P: AsRef<Path>>(path: P) -> AppResult<std::fs::File> {
    let path = path.as_ref();
    std::fs::File::options()
        .read(true)
        .write(true)
        .open(path)
        .change_context_lazy(|| {
            AppError::Custom(String::from("open cookies file: ") + &path.to_string_lossy())
        })
}

#[derive(Clone)]
struct Progressbar {
    bytes: Bytes,
    pb: ProgressBar,
}

impl Progressbar {
    pub fn new(bytes: Bytes, pb: ProgressBar) -> Self {
        Self { bytes, pb }
    }

    pub fn progress(&mut self) -> AppResult<Option<Bytes>> {
        let pb = &self.pb;

        let content_bytes = &mut self.bytes;

        let n = content_bytes.remaining();

        let pc = 4096;
        if n == 0 {
            Ok(None)
        } else if n < pc {
            pb.inc(n as u64);
            Ok(Some(content_bytes.copy_to_bytes(n)))
        } else {
            pb.inc(pc as u64);

            Ok(Some(content_bytes.copy_to_bytes(pc)))
        }
    }
}

impl Stream for Progressbar {
    type Item = AppResult<Bytes>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        match self.progress()? {
            None => Poll::Ready(None),
            Some(s) => Poll::Ready(Some(Ok(s))),
        }
    }
}

/// 预览或提交测评团申请。输入：Cookie 文件、商品 ID、BV 号、执行标志、代理。
/// 返回：打印请求或完整响应；参数或业务失败时返回错误。
#[cfg(feature = "goods")]
pub async fn goods_apply_review(
    user_cookie: PathBuf,
    item_id: String,
    bv_id: String,
    execute: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    use biliup::uploader::goods::{
        build_review_application_payload, validate_review_application_response,
    };
    let payload = build_review_application_payload(&item_id, &bv_id)
        .change_context_lazy(|| AppError::Unknown)?;
    if !execute {
        println!("dry-run: goods apply-review，使用 --execute 提交申请");
        return print_json(&payload);
    }
    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let response = bilibili
        .apply_goods_review(&item_id, &bv_id)
        .await
        .change_context_lazy(|| AppError::Unknown)?;
    print_json(&response)?;
    validate_review_application_response(&response).change_context_lazy(|| AppError::Unknown)
}

/// 拉取指定日期的会员购新品并导出为 `.xlsx` 文档。
///
/// 输入：Cookie 文件路径、目标日期、分类 ID 或名称、仅自营标志、每页条数、最大页数、输出路径和可选代理。
/// 返回：打印导出摘要 JSON；参数无效、接口失败或文件写入失败时返回错误。
/// 从图片 URL 推导文件扩展名，回退到响应 Content-Type。
#[cfg(feature = "goods")]
fn ticket_image_extension(url: &str, content_type: Option<&str>) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    if path.ends_with(".png") {
        "png"
    } else if path.ends_with(".jpeg") {
        "jpeg"
    } else if path.ends_with(".jpg") {
        "jpg"
    } else if path.ends_with(".webp") {
        "webp"
    } else if path.ends_with(".gif") {
        "gif"
    } else if let Some(ct) = content_type {
        let ct = ct.to_ascii_lowercase();
        if ct.contains("png") {
            "png"
        } else if ct.contains("webp") {
            "webp"
        } else if ct.contains("gif") {
            "gif"
        } else {
            "jpg"
        }
    } else {
        "jpg"
    }
}

/// 收集需要下载的票务图片列表（带分类前缀，便于按顺序保存）。
#[cfg(feature = "goods")]
fn collect_ticket_image_targets(detail: &Value, detail_only: bool) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut targets = Vec::new();
    let mut push = |label: String, url: &str| {
        let url = url.trim();
        if !url.is_empty() && seen.insert(url.to_string()) {
            targets.push((label, url.to_string()));
        }
    };

    if detail_only {
        if let Some(list) = detail.get("detailImages").and_then(Value::as_array) {
            for (idx, item) in list.iter().enumerate() {
                if let Some(url) = item.as_str() {
                    push(format!("detail_{:02}", idx + 1), url);
                }
            }
        }
        return targets;
    }

    if let Some(url) = detail.get("cover").and_then(Value::as_str) {
        push("cover".to_string(), url);
    }
    if let Some(url) = detail.get("banner").and_then(Value::as_str) {
        push("banner".to_string(), url);
    }
    if let Some(list) = detail.get("detailImages").and_then(Value::as_array) {
        for (idx, item) in list.iter().enumerate() {
            if let Some(url) = item.as_str() {
                push(format!("detail_{:02}", idx + 1), url);
            }
        }
    }
    if let Some(url) = detail.get("venueImage").and_then(Value::as_str) {
        push("venue".to_string(), url);
    }
    if let Some(list) = detail.get("guestImages").and_then(Value::as_array) {
        for (idx, item) in list.iter().enumerate() {
            if let Some(url) = item.as_str() {
                push(format!("guest_{:02}", idx + 1), url);
            }
        }
    }
    if let Some(list) = detail.get("images").and_then(Value::as_array) {
        for (idx, item) in list.iter().enumerate() {
            if let Some(url) = item.as_str() {
                push(format!("extra_{:02}", idx + 1), url);
            }
        }
    }
    targets
}

/// 获取票务项目详情长图及相关图片素材（无需登录），默认下载到本地目录。
#[cfg(feature = "goods")]
pub async fn goods_ticket_images(
    query: String,
    output: Option<PathBuf>,
    detail_only: bool,
    list_only: bool,
    proxy: Option<&str>,
) -> AppResult<()> {
    use biliup::uploader::goods::fetch_ticket_public_detail;

    let stateless = StatelessClient::new(reqwest::header::HeaderMap::new(), proxy);
    let detail = fetch_ticket_public_detail(&stateless.client, &query)
        .await
        .change_context_lazy(|| AppError::Unknown)?;

    let item_id = detail
        .get("itemsId")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let targets = collect_ticket_image_targets(&detail, detail_only);

    if list_only {
        return print_json(&json!({
            "itemId": item_id,
            "name": detail.get("name"),
            "detailOnly": detail_only,
            "total": targets.len(),
            "cover": detail.get("cover"),
            "banner": detail.get("banner"),
            "venueImage": detail.get("venueImage"),
            "detailImages": detail.get("detailImages"),
            "guestImages": detail.get("guestImages"),
            "images": targets.iter().map(|(_, url)| url).collect::<Vec<_>>(),
        }));
    }

    let out_dir = output.unwrap_or_else(|| PathBuf::from(format!("ticket_images_{item_id}")));
    std::fs::create_dir_all(&out_dir).change_context_lazy(|| {
        AppError::Custom(format!("创建输出目录失败: {}", out_dir.display()))
    })?;

    let mut downloaded = Vec::with_capacity(targets.len());
    let mut failed = Vec::new();
    for (idx, (label, url)) in targets.iter().enumerate() {
        let resp = stateless
            .client
            .get(url)
            .header(
                "User-Agent",
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
            )
            .header("Referer", "https://show.bilibili.com/")
            .send()
            .await;
        match resp {
            Ok(response) if response.status().is_success() => {
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                match response.bytes().await {
                    Ok(bytes) => {
                        let ext = ticket_image_extension(url, content_type.as_deref());
                        let file_name = format!("{:02}_{label}.{ext}", idx + 1);
                        let file_path = out_dir.join(&file_name);
                        if let Err(err) = std::fs::write(&file_path, &bytes) {
                            failed.push(json!({ "url": url, "error": err.to_string() }));
                        } else {
                            downloaded.push(json!({
                                "label": label,
                                "url": url,
                                "path": file_path.display().to_string(),
                                "bytes": bytes.len(),
                            }));
                        }
                    }
                    Err(err) => failed.push(json!({ "url": url, "error": err.to_string() })),
                }
            }
            Ok(response) => {
                failed.push(json!({ "url": url, "error": format!("HTTP {}", response.status()) }));
            }
            Err(err) => {
                failed.push(json!({ "url": url, "error": err.to_string() }));
            }
        }
    }

    print_json(&json!({
        "itemId": item_id,
        "name": detail.get("name"),
        "outputDir": out_dir.display().to_string(),
        "detailOnly": detail_only,
        "total": targets.len(),
        "downloadedCount": downloaded.len(),
        "failedCount": failed.len(),
        "downloaded": downloaded,
        "failed": failed,
    }))
}

#[cfg(feature = "goods")]
#[allow(clippy::too_many_arguments)]
pub async fn goods_new_items(
    user_cookie: PathBuf,
    date: Option<String>,
    cate: String,
    just_hyg_self: bool,
    page_size: u32,
    max_pages: Option<u32>,
    output: Option<PathBuf>,
    proxy: Option<&str>,
) -> AppResult<()> {
    use crate::new_items_export::{
        default_output_path, download_thumbnails, export_new_items_xlsx, validate_output_path,
    };
    use biliup::uploader::new_items::{
        NewItemsQuery, parse_new_items_category, validate_max_pages, validate_page_size,
    };

    let cate_type = parse_new_items_category(&cate).change_context_lazy(|| AppError::Unknown)?;
    validate_page_size(page_size).change_context_lazy(|| AppError::Unknown)?;
    validate_max_pages(max_pages).change_context_lazy(|| AppError::Unknown)?;
    if let Some(ref path) = output {
        validate_output_path(path)?;
    }

    let query = NewItemsQuery {
        date,
        cate_type,
        page_size,
        just_hyg_self,
        max_pages,
        ..NewItemsQuery::default()
    };

    let bilibili = login_by_cookies(user_cookie, proxy).await?;
    let result = bilibili
        .fetch_new_items_by_date(&query)
        .await
        .change_context_lazy(|| AppError::Unknown)?;

    let date_str = result.target_date.format("%Y-%m-%d").to_string();
    let output_path = output.unwrap_or_else(|| default_output_path(&date_str, &result.cate_name));
    info!(
        "拉取完成：日期={date_str} 分类={}({}) 共 {} 件商品（扫描 {} 页）",
        result.cate_name,
        result.cate_type,
        result.items.len(),
        result.pages_fetched
    );
    if result.truncated_by_max_pages {
        warn!(
            "已达到 max_pages={} 上限，结果可能不完整",
            max_pages.unwrap_or(0)
        );
    }

    let thumbnails = download_thumbnails(&result.items, proxy).await;
    let embedded_images = export_new_items_xlsx(&result.items, &thumbnails, &output_path)?;

    print_json(&json!({
        "date": date_str,
        "cateType": result.cate_type,
        "cateName": result.cate_name,
        "justHygSelf": just_hyg_self,
        "totalReported": result.total_reported,
        "pagesFetched": result.pages_fetched,
        "truncatedByMaxPages": result.truncated_by_max_pages,
        "itemCount": result.items.len(),
        "embeddedImages": embedded_images,
        "output": output_path.display().to_string(),
    }))
}

#[cfg(test)]
mod season_tests {
    use super::{build_season_create_payload, build_season_edit_payload};
    use serde_json::json;

    #[test]
    fn create_payload_contains_only_safe_form_fields() {
        let payload = build_season_create_payload(
            "  示例合集  ",
            "示例简介",
            " https://example.com/cover.jpg ",
            0,
        )
        .unwrap();

        assert_eq!(payload["title"], "示例合集");
        assert_eq!(payload["desc"], "示例简介");
        assert_eq!(payload["cover"], "https://example.com/cover.jpg");
        assert_eq!(payload["season_price"], 0);
        assert!(payload.get("csrf").is_none());
    }

    #[test]
    fn create_payload_rejects_missing_title_or_cover() {
        assert!(
            build_season_create_payload(" ", "", "https://example.com/cover.jpg", 0)
                .unwrap_err()
                .to_string()
                .contains("合集标题不能为空")
        );
        assert!(
            build_season_create_payload("示例合集", "", " ", 0)
                .unwrap_err()
                .to_string()
                .contains("合集封面 URL 不能为空")
        );
    }

    #[test]
    fn edit_payload_replaces_only_the_episode_title() {
        let section = json!({
            "episodes": [{
                "id": 11,
                "title": "旧合集标题",
                "aid": 22,
                "cid": 33,
                "seasonId": 44,
                "sectionId": 55,
                "sorts": [{"id": 11, "sort": 1}],
                "order": 1
            }]
        });

        let payload = build_season_edit_payload(&section, 11, "  新合集标题  ").unwrap();

        assert_eq!(payload["title"], "新合集标题");
        assert_eq!(payload["aid"], 22);
        assert_eq!(payload["cid"], 33);
        assert_eq!(payload["seasonId"], 44);
        assert_eq!(payload["sectionId"], 55);
        assert_eq!(payload["sorts"][0]["sort"], 1);
        assert_eq!(payload["order"], 1);
    }

    #[test]
    fn edit_payload_rejects_empty_title() {
        let section = json!({"episodes": [{"id": 11, "title": "旧标题"}]});

        let error = build_season_edit_payload(&section, 11, "  ").unwrap_err();

        assert!(error.to_string().contains("标题不能为空"));
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    #[test]
    fn queue_tail_excludes_target_and_rejects_empty_or_overflowing_schedules() {
        let make = |aid, dtime| Archive {
            aid,
            bvid: format!("BV{aid}"),
            dtime,
            ..Default::default()
        };
        let target = Vid::Bvid("BV1".into());
        let scheduled = [
            make(1, 1_900_200_000),
            make(2, 1_900_100_000),
            make(3, 1_900_000_000),
        ];
        assert_eq!(end_of_schedule(&target, &scheduled).unwrap(), 1_900_186_400);
        assert!(end_of_schedule(&target, &scheduled[..1]).is_err());
        assert!(end_of_schedule(&target, &[make(2, u32::MAX.into())]).is_err());
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;

    #[test]
    fn checkpoints_resume_only_the_same_account_and_unchanged_physical_files() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("a.mp4");
        std::fs::write(&video, b"first video").unwrap();
        let paths = vec![video.clone()];
        let manifest = UploadManifest::new(42, &paths).unwrap();
        let original_name = manifest.checkpoint_name().unwrap();
        let checkpoint_path = dir.path().join("nested/checkpoint.json");
        let mut checkpoint = UploadCheckpoint::new(manifest);
        checkpoint.add_video(&video, Video::new("uploaded-key"));
        checkpoint.save(&checkpoint_path).unwrap();

        let same = UploadManifest::new(42, &paths).unwrap();
        let resumed = UploadCheckpoint::load(&checkpoint_path, &same, &paths).unwrap();
        assert_eq!(resumed.videos[0].filename, "uploaded-key");
        assert!(resumed.is_uploaded(&video));

        let other_account = UploadManifest::new(43, &paths).unwrap();
        assert_ne!(original_name, other_account.checkpoint_name().unwrap());
        assert!(UploadCheckpoint::load(&checkpoint_path, &other_account, &paths).is_none());

        let other_dir = tempfile::tempdir().unwrap();
        let other = other_dir.path().join("a.mp4");
        std::fs::write(&other, b"first video").unwrap();
        let other_paths = vec![other];
        let other_manifest = UploadManifest::new(42, &other_paths).unwrap();
        assert_ne!(original_name, other_manifest.checkpoint_name().unwrap());
        assert!(UploadCheckpoint::load(&checkpoint_path, &other_manifest, &other_paths).is_none());

        std::fs::write(&video, b"a replacement video").unwrap();
        let replaced = UploadManifest::new(42, &paths).unwrap();
        assert_ne!(original_name, replaced.checkpoint_name().unwrap());
        assert!(UploadCheckpoint::load(&checkpoint_path, &replaced, &paths).is_none());
    }

    #[test]
    fn checkpoints_require_a_complete_ordered_prefix_and_reject_legacy_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = ["a.mp4", "b.mp4"].map(|name| dir.path().join(name)).into();
        for path in &paths {
            std::fs::write(path, b"video").unwrap();
        }
        let manifest = UploadManifest::new(42, &paths).unwrap();
        let path = dir.path().join("checkpoint.json");
        let mut checkpoint = UploadCheckpoint::new(UploadManifest::new(42, &paths).unwrap());
        checkpoint.add_video(&paths[0], Video::new("uploaded-key"));
        checkpoint.save(&path).unwrap();
        assert!(UploadCheckpoint::load(&path, &manifest, &paths).is_some());

        checkpoint.videos.clear();
        checkpoint.save(&path).unwrap();
        assert!(UploadCheckpoint::load(&path, &manifest, &paths).is_none());

        checkpoint.videos.push(Video::new("uploaded-key"));
        checkpoint.uploaded_files[0] = paths[1].to_string_lossy().to_string();
        checkpoint.save(&path).unwrap();
        assert!(UploadCheckpoint::load(&path, &manifest, &paths).is_none());

        std::fs::write(&path, r#"{"videos":[],"uploaded_files":[]}"#).unwrap();
        assert!(UploadCheckpoint::load(&path, &manifest, &paths).is_none());
        assert!(
            path.exists(),
            "untrusted legacy checkpoints are left untouched"
        );
        assert!(UploadManifest::new(42, &[dir.path().join("missing.mp4")]).is_err());
    }

    #[test]
    fn checkpoints_change_when_equal_sized_files_are_modified() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.mp4");
        std::fs::write(&path, b"first").unwrap();
        let paths = [path.clone()];
        let original = UploadManifest::new(42, &paths).unwrap();
        let original_time = original.files[0].modified.unwrap();

        std::fs::write(&path, b"other").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(original_time.0 + 60))
            .unwrap();

        let changed = UploadManifest::new(42, &paths).unwrap();
        assert_eq!(original.files[0].size, changed.files[0].size);
        assert_ne!(
            original.checkpoint_name().unwrap(),
            changed.checkpoint_name().unwrap()
        );
    }

    #[test]
    fn saving_a_checkpoint_atomically_replaces_the_previous_progress() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [dir.path().join("a.mp4"), dir.path().join("b.mp4")];
        for path in &paths {
            std::fs::write(path, b"video").unwrap();
        }
        let manifest = UploadManifest::new(42, &paths).unwrap();
        let checkpoint_path = dir.path().join("checkpoint.json");
        let mut checkpoint = UploadCheckpoint::new(UploadManifest::new(42, &paths).unwrap());
        checkpoint.add_video(&paths[0], Video::new("first-key"));
        checkpoint.save(&checkpoint_path).unwrap();
        checkpoint.add_video(&paths[1], Video::new("second-key"));
        checkpoint.save(&checkpoint_path).unwrap();

        let resumed = UploadCheckpoint::load(&checkpoint_path, &manifest, &paths).unwrap();
        assert_eq!(resumed.videos.len(), 2);
        assert_eq!(resumed.videos[1].filename, "second-key");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }
}
