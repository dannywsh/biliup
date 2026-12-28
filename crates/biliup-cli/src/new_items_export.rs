//! 会员购新品内存缩略图处理与 `.xlsx` 文档导出。
//!
//! 图片下载、解码、等比缩放、PNG 重编码及嵌入工作簿全程在内存中完成，不生成任何临时图片文件；
//! 最终 `.xlsx` 通过同目录临时文件原子替换写入，失败时自动清理。

use crate::server::errors::{AppError, AppResult};
use biliup::ReqwestClientBuilderExt;
use biliup::uploader::new_items::{NewItemRecord, is_allowed_image_host, is_allowed_mall_host};
use error_stack::ResultExt;
use futures::stream::{self, StreamExt};
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use reqwest::redirect::Policy;
use rust_xlsxwriter::{
    Color, Format, FormatAlign, FormatBorder, Image, ObjectMovement, Url as XlsxUrl, Workbook,
};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{info, warn};
use url::Url;

const WORKSHEET_NAME: &str = "会员购新品";
const PUBLIC_UA: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";

const THUMBNAIL_MAX_EDGE_PX: u32 = 160;
const THUMBNAIL_COL_WIDTH_PX: u32 = 112;
const DATA_ROW_HEIGHT_PX: u32 = 112;
const HEADER_ROW_HEIGHT_PX: u32 = 28;
const DEFAULT_CONCURRENCY: usize = 8;
const THUMBNAIL_TIMEOUT_SECS: u64 = 20;
const MAX_REDIRECTS: usize = 3;
/// 单张缩略图允许的最大下载字节数（10 MiB）。
const MAX_THUMBNAIL_BYTES: usize = 10 * 1024 * 1024;
/// 图片解码防炸弹上限：最大宽高与最大内存分配。
const MAX_IMAGE_DIMENSION_PX: u32 = 4096;
const MAX_IMAGE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;

/// 校验导出文件路径必须是 `.xlsx` 文件、包含文件名且不能是已存在的目录。
///
/// 输入：`path` 为用户指定的输出路径。
/// 返回：合法时返回 `Ok(())`；否则返回带中文说明的错误。
pub fn validate_output_path(path: &Path) -> AppResult<()> {
    if path.file_name().is_none() {
        return Err(AppError::Custom("输出路径必须包含文件名".to_string()).into());
    }
    if path.is_dir() {
        return Err(AppError::Custom(format!(
            "输出路径不能是目录：{}",
            path.display()
        ))
        .into());
    }
    let is_xlsx = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"));
    if !is_xlsx {
        return Err(AppError::Custom(format!(
            "输出文件扩展名必须是 .xlsx，当前为：{}",
            path.display()
        ))
        .into());
    }
    Ok(())
}

/// 生成默认的导出文件名。
///
/// 输入：`date_str` 为 `YYYY-MM-DD` 日期字符串，`cate_name` 为分类名。
/// 返回：形如 `new_items_2026-12-28_手办.xlsx` 的相对路径。
pub fn default_output_path(date_str: &str, cate_name: &str) -> PathBuf {
    let safe_cate: String = cate_name
        .chars()
        .map(|ch| {
            if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    PathBuf::from(format!("new_items_{date_str}_{safe_cate}.xlsx"))
}

/// 构造无 Cookie、带严格 HTTPS 主机白名单重定向策略的公共 HTTP 客户端。
///
/// 输入：`timeout_secs` 为请求超时秒数，`proxy` 为可选代理地址，
/// `host_allowed` 为允许的重定向目标主机校验函数。
/// 返回：构建完成的 `reqwest::Client`。
fn build_public_http_client(
    timeout_secs: u64,
    proxy: Option<&str>,
    host_allowed: fn(&str) -> bool,
) -> Result<reqwest::Client, String> {
    let redirect_policy = Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("重定向次数超过限制");
        }
        let target = attempt.url();
        let valid_scheme = target.scheme() == "https";
        let valid_host = target.host_str().is_some_and(host_allowed);
        let no_userinfo = target.username().is_empty() && target.password().is_none();
        if !valid_scheme || !valid_host || !no_userinfo {
            return attempt.error("拒绝不安全的跨源或非 HTTPS 重定向");
        }
        attempt.follow()
    });
    let mut builder = reqwest::Client::tls_builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(redirect_policy)
        .user_agent(PUBLIC_UA);
    if let Some(proxy_url) = proxy.filter(|p| !p.trim().is_empty()) {
        match reqwest::Proxy::all(proxy_url) {
            Ok(p) => builder = builder.proxy(p),
            Err(err) => warn!("公共请求代理配置无效，改为直连: {err}"),
        }
    }
    builder
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
}

/// 按最大字节上限流式读取 HTTP 响应体，防止大响应耗尽内存。
///
/// 输入：`response` 为待读取响应，`max_bytes` 为允许的最大字节数。
/// 返回：不超过上限的完整字节数据。
async fn read_response_bytes_limited(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = response.content_length() {
        if len > max_bytes as u64 {
            return Err(format!("响应体积 {len} 字节超过上限 {max_bytes}"));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("读取响应分块失败: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("响应体超过上限 {max_bytes} 字节"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// 在内存中将原始图片字节校验解码（防解压炸弹）、等比缩放并编码为 PNG。
///
/// 输入：`raw_bytes` 为下载得到的图片字节，`max_edge` 为最大宽高像素。
/// 返回：PNG 格式字节；格式非法、尺寸超限或解码/编码失败时返回错误描述。
pub fn normalize_thumbnail_to_png(raw_bytes: &[u8], max_edge: u32) -> Result<Vec<u8>, String> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION_PX);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION_PX);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);

    let mut reader = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| format!("识别图片格式失败: {e}"))?;
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| format!("图片解码失败: {e}"))?;
    let resized: DynamicImage = if decoded.width() > max_edge || decoded.height() > max_edge {
        decoded.resize(max_edge, max_edge, FilterType::Triangle)
    } else {
        decoded
    };
    let mut output = Cursor::new(Vec::new());
    resized
        .write_to(&mut output, ImageFormat::Png)
        .map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(output.into_inner())
}

/// 校验图片 URL 后在内存中下载单张缩略图并转换为 PNG 字节。
///
/// 输入：`client` 为无 Cookie 客户端，`url` 为待下载缩略图地址。
/// 返回：成功时为 PNG 字节；URL 非法、超时、体积超限或解码失败时返回错误说明。
async fn fetch_thumbnail_png(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("缩略图链接为空".to_string());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "缩略图链接格式非法".to_string())?;
    if parsed.scheme() != "https" || !parsed.host_str().is_some_and(is_allowed_image_host) {
        return Err("缩略图链接未通过 HTTPS 或域名白名单校验".to_string());
    }
    let response = client
        .get(parsed)
        .header("Referer", "https://mall.bilibili.com/")
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let bytes = read_response_bytes_limited(response, MAX_THUMBNAIL_BYTES).await?;
    tokio::task::spawn_blocking(move || normalize_thumbnail_to_png(&bytes, THUMBNAIL_MAX_EDGE_PX))
        .await
        .map_err(|e| format!("图片处理任务异常: {e}"))?
}

/// 并发在内存中下载并处理商品缩略图（单张失败不影响整体导出，无 Cookie 泄露）。
///
/// 输入：`items` 为待导出商品列表，`proxy` 为可选代理地址。
/// 返回：与 `items` 一一对应的 PNG 字节列表（失败项为 `None`）。
pub async fn download_thumbnails(
    items: &[NewItemRecord],
    proxy: Option<&str>,
) -> Vec<Option<Vec<u8>>> {
    if items.is_empty() {
        return Vec::new();
    }
    let client = match build_public_http_client(THUMBNAIL_TIMEOUT_SECS, proxy, is_allowed_image_host)
    {
        Ok(c) => c,
        Err(err) => {
            warn!("创建缩略图下载客户端失败，跳过缩略图嵌入: {err}");
            return vec![None; items.len()];
        }
    };

    info!(
        "开始在内存中下载并处理 {} 张商品缩略图（无 Cookie，并发 {}）...",
        items.len(),
        DEFAULT_CONCURRENCY
    );
    stream::iter(items.iter().enumerate())
        .map(|(idx, item)| {
            let client = client.clone();
            let url = item.image_url.clone();
            let spu = item.spu_id.clone();
            async move {
                match fetch_thumbnail_png(&client, &url).await {
                    Ok(png) => Some(png),
                    Err(err) => {
                        warn!("第 {} 条商品（SPU={spu}）缩略图下载失败: {err}", idx + 1);
                        None
                    }
                }
            }
        })
        .buffered(DEFAULT_CONCURRENCY)
        .collect()
        .await
}

/// 校验可作为 Excel 超链接写入的会员购商品 URL。
///
/// 输入：`raw_url` 为待写入链接。
/// 返回：合法的 `https://mall.bilibili.com/...` URL；非法时返回 `None`。
fn validated_hyperlink_url(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    let valid_scheme = parsed.scheme() == "https";
    let valid_host = parsed.host_str().is_some_and(is_allowed_mall_host);
    let no_userinfo = parsed.username().is_empty() && parsed.password().is_none();
    (valid_scheme && valid_host && no_userinfo).then(|| parsed.to_string())
}

/// 将商品记录及内存中的缩略图导出为带样式的 6 列 `.xlsx` 文件。
///
/// 所有文本单元格统一使用 `write_string_with_format` 写入为纯文本（禁止公式解析），
/// 超链接仅在通过 `https://mall.bilibili.com/` 校验后写入，避免公式注入与恶意链接风险。
///
/// 输入：`items` 为商品列表，`thumbnails` 为与 `items` 等长的 PNG 字节切片，
/// `output_path` 为目标 `.xlsx` 路径。
/// 返回：成功嵌入缩略图的数量。
pub fn export_new_items_xlsx(
    items: &[NewItemRecord],
    thumbnails: &[Option<Vec<u8>>],
    output_path: &Path,
) -> AppResult<usize> {
    validate_output_path(output_path)?;
    if items.len() != thumbnails.len() {
        return Err(AppError::Custom("商品数量与缩略图数量不一致".to_string()).into());
    }

    let mut workbook = Workbook::new();
    let worksheet = workbook
        .add_worksheet()
        .set_name(WORKSHEET_NAME)
        .change_context_lazy(|| AppError::Unknown)?;

    let header_format = Format::new()
        .set_bold()
        .set_font_color(Color::White)
        .set_background_color(Color::RGB(0xFB7299))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xE0E0E0));

    let center_format = Format::new()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xE0E0E0));

    let wrap_format = Format::new()
        .set_text_wrap()
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xE0E0E0));

    let link_format = Format::new()
        .set_font_color(Color::RGB(0x00A1D6))
        .set_underline(rust_xlsxwriter::FormatUnderline::Single)
        .set_text_wrap()
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xE0E0E0));

    let headers = ["上架日期", "SPU", "商品类型", "商品名称", "商品链接", "商品缩略图"];
    let last_col = (headers.len() - 1) as u16;
    worksheet
        .set_row_height_pixels(0, HEADER_ROW_HEIGHT_PX)
        .change_context_lazy(|| AppError::Unknown)?;
    for (col, title) in headers.iter().enumerate() {
        worksheet
            .write_string_with_format(0, col as u16, *title, &header_format)
            .change_context_lazy(|| AppError::Unknown)?;
    }

    worksheet
        .set_column_width(0, 14.0)
        .change_context_lazy(|| AppError::Unknown)?;
    worksheet
        .set_column_width(1, 14.0)
        .change_context_lazy(|| AppError::Unknown)?;
    worksheet
        .set_column_width(2, 14.0)
        .change_context_lazy(|| AppError::Unknown)?;
    worksheet
        .set_column_width(3, 48.0)
        .change_context_lazy(|| AppError::Unknown)?;
    worksheet
        .set_column_width(4, 46.0)
        .change_context_lazy(|| AppError::Unknown)?;
    worksheet
        .set_column_width_pixels(5, THUMBNAIL_COL_WIDTH_PX)
        .change_context_lazy(|| AppError::Unknown)?;

    let mut embedded_images = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let row = (idx + 1) as u32;
        worksheet
            .set_row_height_pixels(row, DATA_ROW_HEIGHT_PX)
            .change_context_lazy(|| AppError::Unknown)?;
        worksheet
            .write_string_with_format(row, 0, &item.release_date_str, &center_format)
            .change_context_lazy(|| AppError::Unknown)?;
        worksheet
            .write_string_with_format(row, 1, &item.spu_id, &center_format)
            .change_context_lazy(|| AppError::Unknown)?;
        worksheet
            .write_string_with_format(row, 2, &item.item_type, &center_format)
            .change_context_lazy(|| AppError::Unknown)?;
        worksheet
            .write_string_with_format(row, 3, &item.name, &wrap_format)
            .change_context_lazy(|| AppError::Unknown)?;
        if let Some(safe_url) = validated_hyperlink_url(&item.item_url) {
            let link = XlsxUrl::new(&safe_url).set_text(&safe_url);
            worksheet
                .write_url_with_format(row, 4, &link, &link_format)
                .change_context_lazy(|| AppError::Unknown)?;
        } else {
            worksheet
                .write_string_with_format(row, 4, &item.item_url, &wrap_format)
                .change_context_lazy(|| AppError::Unknown)?;
        }

        // 先写带边框的空单元格，再将内存中的 PNG 缩略图居中自适应插入单元格。
        worksheet
            .write_blank(row, 5, &center_format)
            .change_context_lazy(|| AppError::Unknown)?;
        if let Some(png_bytes) = &thumbnails[idx] {
            match Image::new_from_buffer(png_bytes) {
                Ok(img) => {
                    let img = img
                        .set_alt_text(&item.name)
                        .set_object_movement(ObjectMovement::MoveAndSizeWithCells);
                    worksheet
                        .insert_image_fit_to_cell_centered(row, 5, &img)
                        .change_context_lazy(|| AppError::Unknown)?;
                    embedded_images += 1;
                }
                Err(err) => {
                    warn!("SPU={} 缩略图写入 Excel 失败: {err}", item.spu_id);
                    if !item.image_url.is_empty() {
                        worksheet
                            .write_string_with_format(row, 5, &item.image_url, &wrap_format)
                            .change_context_lazy(|| AppError::Unknown)?;
                    }
                }
            }
        } else if !item.image_url.is_empty() {
            worksheet
                .write_string_with_format(row, 5, &item.image_url, &wrap_format)
                .change_context_lazy(|| AppError::Unknown)?;
        }
    }

    worksheet
        .set_freeze_panes(1, 0)
        .change_context_lazy(|| AppError::Unknown)?;
    worksheet
        .autofilter(0, 0, items.len() as u32, last_col)
        .change_context_lazy(|| AppError::Unknown)?;

    let buffer = workbook
        .save_to_buffer()
        .change_context_lazy(|| AppError::Unknown)?;
    write_bytes_atomically(output_path, &buffer)?;
    Ok(embedded_images)
}

/// 原子写入输出文件，避免中途失败损坏已有文档或留下临时文件。
///
/// 输入：`output_path` 为目标文件路径，`bytes` 为完整文件内容。
/// 返回：写入结果。
fn write_bytes_atomically(output_path: &Path, bytes: &[u8]) -> AppResult<()> {
    let parent = match output_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent).change_context_lazy(|| {
        AppError::Custom(format!("创建输出目录失败：{}", parent.display()))
    })?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).change_context_lazy(|| {
        AppError::Custom(format!("创建临时文件失败：{}", parent.display()))
    })?;
    temp.write_all(bytes)
        .change_context_lazy(|| AppError::Custom("写入临时 xlsx 文件失败".to_string()))?;
    temp.as_file()
        .sync_all()
        .change_context_lazy(|| AppError::Custom("刷新临时 xlsx 文件失败".to_string()))?;
    temp.persist(output_path).map_err(|err| {
        AppError::Custom(format!(
            "保存 xlsx 文件失败（{}）：{}",
            output_path.display(),
            err.error
        ))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use image::{Rgb, RgbImage};

    fn make_test_png(width: u32, height: u32) -> Vec<u8> {
        let img = RgbImage::from_pixel(width, height, Rgb([251, 114, 153]));
        let mut cursor = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    #[test]
    fn validates_output_path_extension_and_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(validate_output_path(Path::new("out.xlsx")).is_ok());
        assert!(validate_output_path(Path::new("dir/out.XLSX")).is_ok());
        assert!(validate_output_path(Path::new("out.csv")).is_err());
        assert!(validate_output_path(Path::new("out")).is_err());
        assert!(validate_output_path(dir.path()).is_err());
    }

    #[test]
    fn validates_hyperlink_urls_strictly() {
        assert!(validated_hyperlink_url("https://mall.bilibili.com/detail.html?itemsId=1").is_some());
        assert!(validated_hyperlink_url("http://mall.bilibili.com/detail.html?itemsId=1").is_none());
        assert!(validated_hyperlink_url("https://mall.bilibili.com.evil.example/x").is_none());
        assert!(validated_hyperlink_url("javascript:alert(1)").is_none());
    }

    #[test]
    fn builds_safe_default_output_path() {
        assert_eq!(
            default_output_path("2026-12-28", "手办"),
            PathBuf::from("new_items_2026-12-28_手办.xlsx")
        );
        assert_eq!(
            default_output_path("2026-12-28", "手办/模型"),
            PathBuf::from("new_items_2026-12-28_手办_模型.xlsx")
        );
    }

    #[test]
    fn resizes_large_images_to_png_and_rejects_oversized_dimensions() {
        let raw = make_test_png(400, 200);
        let resized = normalize_thumbnail_to_png(&raw, 160).unwrap();
        let decoded = image::load_from_memory(&resized).unwrap();
        assert_eq!(decoded.width(), 160);
        assert_eq!(decoded.height(), 80);

        let too_wide = make_test_png(MAX_IMAGE_DIMENSION_PX + 1, 1);
        assert!(normalize_thumbnail_to_png(&too_wide, 160).is_err());
    }

    #[test]
    fn exports_valid_six_column_xlsx_with_embedded_image_and_formula_like_text() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("items.xlsx");
        let item = NewItemRecord {
            release_date: NaiveDate::from_ymd_opt(2026, 12, 28).unwrap(),
            release_date_str: "2026-12-28".to_string(),
            spu_id: "13698949".to_string(),
            item_type: "手办雕像 / 比例手办".to_string(),
            name: "=1+1 测试手办".to_string(),
            item_url: "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?itemsId=13698949".to_string(),
            image_url: "https://i0.hdslb.com/bfs/mall/test.png".to_string(),
        };
        let png = make_test_png(120, 120);
        let embedded = export_new_items_xlsx(&[item], &[Some(png)], &out).unwrap();
        assert_eq!(embedded, 1);
        let meta = std::fs::metadata(&out).unwrap();
        assert!(meta.len() > 1024);
        // 确认同目录无残留临时文件
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
