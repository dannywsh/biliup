//! 会员购「每日上新」商品列表拉取与按日期筛选逻辑。

use super::bilibili::BiliBili;
use crate::error::{Kind, Result};
use chrono::{Datelike, FixedOffset, NaiveDate, TimeZone};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use url::Url;

const NEW_ITEMS_LIST_URL: &str = "https://mall.bilibili.com/mall-c-search/home/newItems/list";
const NEW_ITEMS_REFERER: &str = "https://mall.bilibili.com/neul-next/daily-fresh/channel.html?StandardConfig.selectZY=0&noTitleBar=1&outsideMall=no";
const NEW_ITEMS_ORIGIN: &str = "https://mall.bilibili.com";
const NEW_ITEMS_USER_AGENT: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 BiliApp/92400100 os/ios mobi_app/iphone build/92400100";
const CANONICAL_ITEM_URL_PREFIX: &str = "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?page=detailuniversal_detail&itemsId=";
const CHINA_UTC_OFFSET_SECS: i32 = 8 * 3600;

/// 会员购新品接口默认分类（0 = 全部）。
pub const DEFAULT_NEW_ITEMS_CATE_TYPE: u32 = 0;
/// 会员购新品接口默认 tabType。
pub const DEFAULT_NEW_ITEMS_TAB_TYPE: u32 = 1;
/// 会员购新品接口默认每页条数。
pub const DEFAULT_NEW_ITEMS_PAGE_SIZE: u32 = 20;
/// 会员购新品接口实测可用的最大每页条数（超过 20 会返回空 days）。
pub const MAX_NEW_ITEMS_PAGE_SIZE: u32 = 20;
/// 列表接口遇到临时网关错误（502/503/504）时的最大重试次数。
const LIST_REQUEST_MAX_RETRIES: u32 = 3;
/// `--cate 0`（全部）时直接聚合的分类列表（不请求 `cateType=0` 接口）。
pub const ALL_AGGREGATE_CATEGORIES: &[(u32, &str)] = &[
    (1, "手办"),
    (7, "盲盒"),
    (9, "模型"),
    (3, "周边"),
    (13, "图书漫画"),
];

/// 已知的会员购新品分类表。
pub const KNOWN_NEW_ITEMS_CATEGORIES: &[(u32, &str)] = &[
    (0, "全部"),
    (14, "限时优惠"),
    (1, "手办"),
    (7, "盲盒"),
    (3, "周边"),
    (9, "模型"),
    (13, "图书漫画"),
];

/// 拉取会员购新品列表的查询参数。
#[derive(Debug, Clone)]
pub struct NewItemsQuery {
    /// 目标日期原始输入；为空时取接口 `serverTime` 对应的北京时间当天。
    pub date: Option<String>,
    /// 分类 ID（`0` 全部、`14` 限时优惠、`1` 手办、`7` 盲盒、`3` 周边、`9` 模型、`13` 图书漫画）。
    pub cate_type: u32,
    /// tab 类型，默认 `1`。
    pub tab_type: u32,
    /// 每页条数，合法范围 `1..=20`。
    pub page_size: u32,
    /// 是否仅拉取会员购自营商品。
    pub just_hyg_self: bool,
    /// 最大扫描页数；为 `None` 时持续翻页直到越过目标日期或无下一页。
    pub max_pages: Option<u32>,
}

impl Default for NewItemsQuery {
    fn default() -> Self {
        Self {
            date: None,
            cate_type: DEFAULT_NEW_ITEMS_CATE_TYPE,
            tab_type: DEFAULT_NEW_ITEMS_TAB_TYPE,
            page_size: DEFAULT_NEW_ITEMS_PAGE_SIZE,
            just_hyg_self: false,
            max_pages: None,
        }
    }
}

/// 导出的单条会员购新品记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItemRecord {
    /// 上架日期（北京时间）。
    pub release_date: NaiveDate,
    /// 格式化后的上架日期字符串（`YYYY-MM-DD`）。
    pub release_date_str: String,
    /// 商品 SPU（即接口 `itemsId`，仅允许纯数字）。
    pub spu_id: String,
    /// 商品类型（对应所属分类名称；`全部` 聚合模式下跨分类重复商品以 `" / "` 合并）。
    pub item_type: String,
    /// 商品名称。
    pub name: String,
    /// 规范化后的可点击商品网页链接（严格校验为 `https://mall.bilibili.com/`）。
    pub item_url: String,
    /// 规范化后的商品缩略图 URL（严格校验为 B 站域名 HTTPS，缺失或非法时为空字符串）。
    pub image_url: String,
}

/// 单页响应解析后的结构。
#[derive(Debug, Clone)]
pub struct NewItemsPage {
    /// 当前页是否存在下一页。
    pub has_next_page: bool,
    /// 接口返回的分类总商品数。
    pub total: Option<u64>,
    /// 接口 `serverTime` 对应的北京时间日期。
    pub server_date: NaiveDate,
    /// 接口 `cateTabs` 中与当前分类匹配的显示名称（如有）。
    pub current_cate_name: Option<String>,
    /// 当前页内的日期分组及商品列表。
    pub days: Vec<NewItemsDayGroup>,
}

/// 单页响应中的单个日期分组。
#[derive(Debug, Clone)]
pub struct NewItemsDayGroup {
    /// 该分组对应的北京时间日期。
    pub date: NaiveDate,
    /// 该分组包含的商品列表。
    pub items: Vec<NewItemRecord>,
}

/// 按天拉取会员购新品的最终结果。
#[derive(Debug, Clone)]
pub struct NewItemsResult {
    /// 实际筛选的目标上架日期（北京时间）。
    pub target_date: NaiveDate,
    /// 请求使用的分类 ID。
    pub cate_type: u32,
    /// 分类中文名；未知分类返回数字字符串。
    pub cate_name: String,
    /// 接口声明的总商品数。
    pub total_reported: Option<u64>,
    /// 实际请求的总页数。
    pub pages_fetched: u32,
    /// 是否因达到 `max_pages` 限制而提前停止。
    pub truncated_by_max_pages: bool,
    /// 按接口顺序去重后的目标日期商品列表。
    pub items: Vec<NewItemRecord>,
}

/// 解析分类参数（支持数字 ID 或已知中文名）。
///
/// 输入：`input` 为用户传入的分类字符串。
/// 返回：对应的 `cateType` 数值；为空或无法识别时返回错误。
pub fn parse_new_items_category(input: &str) -> Result<u32> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Kind::Custom("分类不能为空".to_string()));
    }
    if let Ok(id) = trimmed.parse::<u32>() {
        return Ok(id);
    }
    KNOWN_NEW_ITEMS_CATEGORIES
        .iter()
        .find(|(_, name)| *name == trimmed)
        .map(|(id, _)| *id)
        .ok_or_else(|| {
            let options = KNOWN_NEW_ITEMS_CATEGORIES
                .iter()
                .map(|(id, name)| format!("{id}/{name}"))
                .collect::<Vec<_>>()
                .join(", ");
            Kind::Custom(format!("不支持的分类 \"{trimmed}\"，可选：{options}"))
        })
}

/// 获取分类 ID 对应的中文显示名。
///
/// 输入：`cate_type` 为接口分类 ID。
/// 返回：已知分类的中文名；未知 ID 返回 `"分类<ID>"`。
pub fn new_items_category_name(cate_type: u32) -> String {
    KNOWN_NEW_ITEMS_CATEGORIES
        .iter()
        .find(|(id, _)| *id == cate_type)
        .map(|(_, name)| (*name).to_string())
        .unwrap_or_else(|| format!("分类{cate_type}"))
}

/// 校验单页请求条数是否在接口有效范围内。
///
/// 输入：`page_size` 为请求每页条数。
/// 返回：合法时返回原值；越界时返回错误。
pub fn validate_page_size(page_size: u32) -> Result<u32> {
    if page_size == 0 || page_size > MAX_NEW_ITEMS_PAGE_SIZE {
        return Err(Kind::Custom(format!(
            "page_size 必须在 1..={MAX_NEW_ITEMS_PAGE_SIZE} 范围内，当前为 {page_size}"
        )));
    }
    Ok(page_size)
}

/// 校验最大扫描页数是否合法。
///
/// 输入：`max_pages` 为可选最大页数。
/// 返回：合法时返回原值；为 `Some(0)` 时返回错误。
pub fn validate_max_pages(max_pages: Option<u32>) -> Result<Option<u32>> {
    if max_pages == Some(0) {
        return Err(Kind::Custom("max_pages 必须大于 0".to_string()));
    }
    Ok(max_pages)
}

/// 将 Unix 毫秒时间戳转换为北京时间（UTC+8）日期。
///
/// 输入：`millis` 为毫秒时间戳。
/// 返回：对应的 `NaiveDate`；时间戳越界时返回 `None`。
pub fn china_date_from_millis(millis: i64) -> Option<NaiveDate> {
    let offset = FixedOffset::east_opt(CHINA_UTC_OFFSET_SECS)?;
    let dt = offset.timestamp_millis_opt(millis).single()?;
    Some(dt.date_naive())
}

/// 获取当前北京时间日期。
///
/// 输入：无。
/// 返回：系统当前时间在 UTC+8 下的日期。
pub fn current_china_date() -> NaiveDate {
    let offset = FixedOffset::east_opt(CHINA_UTC_OFFSET_SECS)
        .expect("UTC+8 offset seconds must always be valid");
    chrono::Utc::now().with_timezone(&offset).date_naive()
}

/// 根据月、日和参考日期推断完整公历日期（处理跨年回卷）。
///
/// 输入：`month`/`day` 为月日，`reference_date` 为服务端参考日期。
/// 返回：不晚于 `reference_date`（允许 1 天时钟偏差）的最近有效日期。
fn infer_date_from_month_day(month: u32, day: u32, reference_date: NaiveDate) -> Option<NaiveDate> {
    let year = reference_date.year();
    let candidate = NaiveDate::from_ymd_opt(year, month, day)?;
    if candidate > reference_date.succ_opt().unwrap_or(reference_date) {
        NaiveDate::from_ymd_opt(year - 1, month, day)
    } else {
        Some(candidate)
    }
}

/// 解析目标日期参数。
///
/// 输入：`input` 支持 `YYYY-MM-DD`、`MM-DD`、`M月D日`、`today`/`今天`、`yesterday`/`昨天`；
/// `reference_date` 为服务端当天日期。
/// 返回：解析后的 `NaiveDate`；格式无效时返回错误。
pub fn parse_target_date(input: &str, reference_date: NaiveDate) -> Result<NaiveDate> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Kind::Custom("日期不能为空".to_string()));
    }
    if matches!(trimmed, "today" | "TODAY" | "今天") {
        return Ok(reference_date);
    }
    if matches!(trimmed, "yesterday" | "YESTERDAY" | "昨天") {
        return reference_date
            .pred_opt()
            .ok_or_else(|| Kind::Custom("无法计算昨天日期".to_string()));
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Ok(date);
    }
    if let Some((month, day)) = parse_month_day_str(trimmed) {
        return infer_date_from_month_day(month, day, reference_date)
            .ok_or_else(|| Kind::Custom(format!("无效日期 \"{trimmed}\"")));
    }
    Err(Kind::Custom(format!(
        "无法解析日期 \"{trimmed}\"，支持格式：YYYY-MM-DD、MM-DD、M月D日、today/今天、yesterday/昨天"
    )))
}

/// 解析 `MM-DD` 或 `M月D日` 形式的月日字符串。
///
/// 输入：`text` 为待解析字符串。
/// 返回：成功时为 `(month, day)`，否则为 `None`。
fn parse_month_day_str(text: &str) -> Option<(u32, u32)> {
    let (m_str, d_str) = if let Some((m, rest)) = text.split_once('月') {
        (m, rest.strip_suffix('日')?)
    } else {
        text.split_once('-')?
    };
    let month: u32 = m_str.trim().parse().ok()?;
    let day: u32 = d_str.trim().parse().ok()?;
    NaiveDate::from_ymd_opt(2024, month, day)?;
    Some((month, day))
}

/// 解析单个日期分组对应的完整公历日期。
///
/// 输入：`day` 为接口 `data.days[i]` 对象，`server_date` 为接口参考日期。
/// 返回：推断出的 `NaiveDate`；字段全部缺失或非法时返回 `None`。
pub fn resolve_day_date(day: &Value, server_date: NaiveDate) -> Option<NaiveDate> {
    if day.get("isToday").and_then(Value::as_bool) == Some(true)
        || day.get("today").and_then(Value::as_bool) == Some(true)
    {
        return Some(server_date);
    }
    let month = day
        .get("month")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<u32>().ok()).or_else(|| v.as_u64().map(|n| n as u32)));
    let day_num = day
        .get("day")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<u32>().ok()).or_else(|| v.as_u64().map(|n| n as u32)));
    if let (Some(m), Some(d)) = (month, day_num) {
        if let Some(date) = infer_date_from_month_day(m, d, server_date) {
            return Some(date);
        }
    }
    if let Some(day_no) = day.get("dayNO").and_then(Value::as_str) {
        if let Some((m, d)) = parse_month_day_str(day_no) {
            if let Some(date) = infer_date_from_month_day(m, d, server_date) {
                return Some(date);
            }
        }
    }
    day.get("presaleItems")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("newItemSaleStartTime").and_then(Value::as_i64))
        .and_then(china_date_from_millis)
}

/// 判断域名是否为允许的会员购页面域名。
///
/// 输入：`host` 为解析出的 URL 主机名。
/// 返回：严格等于 `mall.bilibili.com` 时为 `true`。
pub fn is_allowed_mall_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("mall.bilibili.com")
}

/// 判断域名是否为允许的 B 站图片 CDN 域名。
///
/// 输入：`host` 为解析出的 URL 主机名。
/// 返回：属于 `hdslb.com` 或 `bilibili.com`（含子域名）时为 `true`。
pub fn is_allowed_image_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == "hdslb.com"
        || lower.ends_with(".hdslb.com")
        || lower == "bilibili.com"
        || lower.ends_with(".bilibili.com")
}

/// 将商品并入聚合列表：新 SPU 追加记录，已存在 SPU 合并其分类名称。
///
/// 输入：`items` 为已收集商品列表，`spu_index` 为 `SPU -> 下标` 索引表，
/// `record` 为待并入商品（其 `item_type` 已填入当前分类名）。
/// 返回：无。
pub fn merge_new_item_record(
    items: &mut Vec<NewItemRecord>,
    spu_index: &mut HashMap<String, usize>,
    record: NewItemRecord,
) {
    if let Some(&idx) = spu_index.get(&record.spu_id) {
        let existing_type = &mut items[idx].item_type;
        if !record.item_type.is_empty()
            && !existing_type.split(" / ").any(|part| part == record.item_type)
        {
            if existing_type.is_empty() {
                *existing_type = record.item_type;
            } else {
                existing_type.push_str(" / ");
                existing_type.push_str(&record.item_type);
            }
        }
        return;
    }
    let idx = items.len();
    spu_index.insert(record.spu_id.clone(), idx);
    items.push(record);
}

/// 判断商品 SPU 是否为合法的非空纯数字 ID。
///
/// 输入：`spu_id` 为待校验字符串。
/// 返回：非空且全部为 ASCII 数字时为 `true`。
pub fn is_valid_spu_id(spu_id: &str) -> bool {
    !spu_id.is_empty() && spu_id.bytes().all(|b| b.is_ascii_digit())
}

/// 规范化商品详情链接，确保导出到 Excel 后始终为安全的 HTTPS 会员购地址。
///
/// 输入：`items_id` 为纯数字商品 SPU，`raw_url` 为接口返回的 `itemUrl`。
/// 返回：经过 `url::Url` 解析与主机白名单校验的 `https://mall.bilibili.com/...` 链接。
pub fn normalize_item_url(items_id: &str, raw_url: Option<&str>) -> String {
    if let Some(raw) = raw_url.map(str::trim).filter(|u| !u.is_empty()) {
        if let Ok(mut parsed) = Url::parse(raw) {
            let valid_scheme = matches!(parsed.scheme(), "https" | "http");
            let valid_host = parsed.host_str().is_some_and(is_allowed_mall_host);
            let no_userinfo = parsed.username().is_empty() && parsed.password().is_none();
            if valid_scheme && valid_host && no_userinfo {
                let _ = parsed.set_scheme("https");
                parsed.set_fragment(None);
                return parsed.to_string();
            }
        }
    }
    format!("{CANONICAL_ITEM_URL_PREFIX}{items_id}")
}

/// 规范化并校验商品缩略图 URL（仅允许 B 站 CDN 的 HTTPS 地址）。
///
/// 输入：`raw_url` 为接口返回的 `img` 字段。
/// 返回：合法的 `https://` 图片地址；为空、非 B 站域名或协议非法时返回空字符串。
pub fn normalize_image_url(raw_url: Option<&str>) -> String {
    let trimmed = raw_url.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return String::new();
    }
    let candidate = if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else {
        trimmed.to_string()
    };
    let Ok(mut parsed) = Url::parse(&candidate) else {
        return String::new();
    };
    let valid_scheme = matches!(parsed.scheme(), "https" | "http");
    let valid_host = parsed.host_str().is_some_and(is_allowed_image_host);
    let no_userinfo = parsed.username().is_empty() && parsed.password().is_none();
    if !valid_scheme || !valid_host || !no_userinfo {
        return String::new();
    }
    let _ = parsed.set_scheme("https");
    parsed.set_fragment(None);
    parsed.to_string()
}

/// 构造 `home/newItems/list` 接口的请求体。
///
/// 输入：`page_num` 为从 1 开始的页码，`query` 为查询条件。
/// 返回：接口所需的 JSON 请求体。
pub fn build_new_items_request_body(page_num: u32, query: &NewItemsQuery) -> Value {
    json!({
        "pageNum": page_num,
        "pageSize": query.page_size,
        "tabType": query.tab_type,
        "cateType": query.cate_type,
        "filters": [],
        "justHygSelf": query.just_hyg_self,
        "recItemsId": Value::Null,
        "isFeed": true,
    })
}

/// 将单条 JSON 商品对象解析为 [`NewItemRecord`]。
///
/// 输入：`item` 为 `presaleItems` 中的单个对象，`release_date` 为所属分组日期。
/// 返回：成功时返回商品记录；缺少合法纯数字 `itemsId` 时返回 `None`。
fn parse_new_item_record(item: &Value, release_date: NaiveDate) -> Option<NewItemRecord> {
    let spu_id = match item.get("itemsId")? {
        Value::Number(num) => num.to_string(),
        Value::String(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return None,
    };
    if !is_valid_spu_id(&spu_id) {
        return None;
    }
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let item_url = normalize_item_url(&spu_id, item.get("itemUrl").and_then(Value::as_str));
    let image_url = normalize_image_url(item.get("img").and_then(Value::as_str));
    Some(NewItemRecord {
        release_date,
        release_date_str: release_date.format("%Y-%m-%d").to_string(),
        spu_id,
        item_type: String::new(),
        name,
        item_url,
        image_url,
    })
}

/// 校验并解析 `home/newItems/list` 的单页 JSON 响应。
///
/// 输入：`response` 为接口返回的完整 JSON 对象。
/// 返回：解析后的 [`NewItemsPage`]；业务失败或结构缺失时返回错误。
pub fn extract_new_items_page(response: &Value) -> Result<NewItemsPage> {
    let success = response.get("success").and_then(Value::as_bool) == Some(true);
    let code = response.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if !success || code != 0 {
        let message = response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("");
        return Err(Kind::Custom(format!(
            "新品列表接口返回失败：code={code} message={message}"
        )));
    }
    let data = response
        .get("data")
        .ok_or_else(|| Kind::Custom("新品列表接口响应缺少 data 字段".to_string()))?;
    let server_date = data
        .get("serverTime")
        .and_then(Value::as_i64)
        .and_then(china_date_from_millis)
        .unwrap_or_else(current_china_date);
    let has_next_page = data
        .get("hasNextPage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let total = data.get("total").and_then(Value::as_u64);
    let current_cate_type = data.get("currentCateType").and_then(Value::as_u64);
    let current_cate_name = current_cate_type.and_then(|target_id| {
        data.get("cateTabs")
            .and_then(Value::as_array)
            .and_then(|tabs| {
                tabs.iter().find(|tab| {
                    tab.get("cateType").and_then(Value::as_u64) == Some(target_id)
                })
            })
            .and_then(|tab| tab.get("cateName").and_then(Value::as_str))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    });

    let mut days = Vec::new();
    if let Some(raw_days) = data.get("days").and_then(Value::as_array) {
        for raw_day in raw_days {
            let Some(day_date) = resolve_day_date(raw_day, server_date) else {
                continue;
            };
            let mut items = Vec::new();
            if let Some(raw_items) = raw_day.get("presaleItems").and_then(Value::as_array) {
                for raw_item in raw_items {
                    if let Some(record) = parse_new_item_record(raw_item, day_date) {
                        items.push(record);
                    }
                }
            }
            if !items.is_empty() {
                days.push(NewItemsDayGroup {
                    date: day_date,
                    items,
                });
            }
        }
    }

    Ok(NewItemsPage {
        has_next_page,
        total,
        server_date,
        current_cate_name,
        days,
    })
}

impl BiliBili {
    /// 请求会员购「每日上新」接口的指定页（对 502/503/504 等临时网关错误自动重试）。
    ///
    /// 输入：`page_num` 为页码（从 1 开始），`query` 为筛选参数。
    /// 返回：接口返回的完整 JSON 对象。
    pub async fn fetch_new_items_page(&self, page_num: u32, query: &NewItemsQuery) -> Result<Value> {
        let body = build_new_items_request_body(page_num, query);
        let mut attempt = 0;
        loop {
            let response = self
                .client
                .post(NEW_ITEMS_LIST_URL)
                .header("User-Agent", NEW_ITEMS_USER_AGENT)
                .header("Origin", NEW_ITEMS_ORIGIN)
                .header("Referer", NEW_ITEMS_REFERER)
                .header("Accept", "application/json, text/plain, */*")
                .json(&body)
                .send()
                .await?;
            let status = response.status();
            if matches!(status.as_u16(), 502 | 503 | 504) && attempt + 1 < LIST_REQUEST_MAX_RETRIES {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(300 * u64::from(attempt))).await;
                continue;
            }
            return Self::json_from_response(response).await;
        }
    }

    /// 拉取单个分类在目标日期内的全部商品。
    ///
    /// 输入：`cate_type` 为分类 ID，`fallback_name` 为分类默认名，`query` 为公共查询参数，
    /// `fixed_target_date` 为已解析的固定目标日期（首批请求时为 `None`）。
    /// 返回：`(目标日期, 分类名, total, 扫描页数, 是否触及 max_pages, 商品列表)`。
    async fn fetch_single_category_by_date(
        &self,
        cate_type: u32,
        fallback_name: &str,
        query: &NewItemsQuery,
        fixed_target_date: Option<NaiveDate>,
    ) -> Result<(NaiveDate, String, Option<u64>, u32, bool, Vec<NewItemRecord>)> {
        let cate_query = NewItemsQuery {
            date: query.date.clone(),
            cate_type,
            tab_type: query.tab_type,
            page_size: query.page_size,
            just_hyg_self: query.just_hyg_self,
            max_pages: query.max_pages,
        };
        let mut page_num: u32 = 1;
        let mut target_date = fixed_target_date;
        let mut total_reported: Option<u64> = None;
        let mut resolved_cate_name: Option<String> = None;
        let mut seen_spu: HashSet<String> = HashSet::new();
        let mut items: Vec<NewItemRecord> = Vec::new();
        let mut truncated_by_max_pages = false;
        let mut pages_fetched: u32;

        loop {
            let raw = self.fetch_new_items_page(page_num, &cate_query).await?;
            let page = extract_new_items_page(&raw)?;
            pages_fetched = page_num;

            if total_reported.is_none() {
                total_reported = page.total;
            }
            if resolved_cate_name.is_none() {
                resolved_cate_name = page.current_cate_name;
            }
            let resolved_target = match target_date {
                Some(date) => date,
                None => {
                    let date = match query.date.as_deref() {
                        Some(raw_date) => parse_target_date(raw_date, page.server_date)?,
                        None => page.server_date,
                    };
                    target_date = Some(date);
                    date
                }
            };

            let mut page_item_count = 0usize;
            let mut saw_older_day = false;
            for day in page.days {
                if day.date < resolved_target {
                    saw_older_day = true;
                    continue;
                }
                if day.date == resolved_target {
                    for record in day.items {
                        page_item_count += 1;
                        if seen_spu.insert(record.spu_id.clone()) {
                            items.push(record);
                        }
                    }
                } else {
                    page_item_count += day.items.len();
                }
            }

            if saw_older_day || !page.has_next_page || page_item_count == 0 {
                break;
            }
            if query.max_pages.is_some_and(|limit| page_num >= limit) {
                truncated_by_max_pages = true;
                break;
            }
            page_num += 1;
        }

        let cate_name = resolved_cate_name.unwrap_or_else(|| fallback_name.to_string());
        for item in &mut items {
            item.item_type = cate_name.clone();
        }
        let resolved_date = target_date.unwrap_or_else(current_china_date);
        Ok((
            resolved_date,
            cate_name,
            total_reported,
            pages_fetched,
            truncated_by_max_pages,
            items,
        ))
    }

    /// 按目标日期自动翻页拉取会员购新品并去重。
    ///
    /// 指定 `--cate 0`（全部）时不请求 `cateType=0` 接口，而是依次拉取
    /// `手办`、`盲盒`、`模型`、`周边`、`图书漫画` 五个分类并按 SPU 合并去重；
    /// 指定具体分类时仅拉取对应分类。
    ///
    /// 输入：`query` 为包含日期、分类、自营开关、每页条数与最大扫描页数的查询参数。
    /// 返回：包含目标日期所有已拉取商品的 [`NewItemsResult`]。
    pub async fn fetch_new_items_by_date(&self, query: &NewItemsQuery) -> Result<NewItemsResult> {
        validate_page_size(query.page_size)?;
        validate_max_pages(query.max_pages)?;

        if query.cate_type == DEFAULT_NEW_ITEMS_CATE_TYPE {
            let mut target_date: Option<NaiveDate> = None;
            let mut total_pages: u32 = 0;
            let mut any_truncated = false;
            let mut items: Vec<NewItemRecord> = Vec::new();
            let mut spu_index: HashMap<String, usize> = HashMap::new();

            for &(sub_cate_id, sub_cate_name) in ALL_AGGREGATE_CATEGORIES {
                let (resolved_date, _name, _total, pages, truncated, sub_items) = self
                    .fetch_single_category_by_date(sub_cate_id, sub_cate_name, query, target_date)
                    .await?;
                if target_date.is_none() {
                    target_date = Some(resolved_date);
                }
                total_pages = total_pages.saturating_add(pages);
                any_truncated |= truncated;
                for record in sub_items {
                    merge_new_item_record(&mut items, &mut spu_index, record);
                }
            }

            return Ok(NewItemsResult {
                target_date: target_date.unwrap_or_else(current_china_date),
                cate_type: query.cate_type,
                cate_name: new_items_category_name(query.cate_type),
                total_reported: None,
                pages_fetched: total_pages,
                truncated_by_max_pages: any_truncated,
                items,
            });
        }

        let fallback_name = new_items_category_name(query.cate_type);
        let (target_date, cate_name, total_reported, pages_fetched, truncated_by_max_pages, items) =
            self.fetch_single_category_by_date(query.cate_type, &fallback_name, query, None)
                .await?;
        Ok(NewItemsResult {
            target_date,
            cate_type: query.cate_type,
            cate_name,
            total_reported,
            pages_fetched,
            truncated_by_max_pages,
            items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_categories_by_id_or_name() {
        assert_eq!(parse_new_items_category("0").unwrap(), 0);
        assert_eq!(parse_new_items_category("全部").unwrap(), 0);
        assert_eq!(parse_new_items_category("手办").unwrap(), 1);
        assert_eq!(parse_new_items_category("限时优惠").unwrap(), 14);
        assert_eq!(parse_new_items_category("99").unwrap(), 99);
        assert!(parse_new_items_category("").is_err());
        assert!(parse_new_items_category("不存在").is_err());
    }

    #[test]
    fn validates_page_size_and_max_pages() {
        assert_eq!(validate_page_size(1).unwrap(), 1);
        assert_eq!(validate_page_size(20).unwrap(), 20);
        assert!(validate_page_size(0).is_err());
        assert!(validate_page_size(21).is_err());
        assert!(validate_max_pages(None).unwrap().is_none());
        assert_eq!(validate_max_pages(Some(5)).unwrap(), Some(5));
        assert!(validate_max_pages(Some(0)).is_err());
    }

    #[test]
    fn parses_target_dates_including_year_rollover() {
        let server = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        assert_eq!(parse_target_date("today", server).unwrap(), server);
        assert_eq!(parse_target_date("今天", server).unwrap(), server);
        assert_eq!(
            parse_target_date("yesterday", server).unwrap(),
            NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()
        );
        assert_eq!(
            parse_target_date("12月31日", server).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap()
        );
        assert_eq!(
            parse_target_date("12-28", server).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 28).unwrap()
        );
        assert_eq!(
            parse_target_date("2026-12-25", server).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 25).unwrap()
        );
        assert!(parse_target_date("2026-13-01", server).is_err());
        assert!(parse_target_date("not-a-date", server).is_err());
    }

    #[test]
    fn normalizes_item_and_image_urls_with_allowlist() {
        assert_eq!(
            normalize_item_url(
                "13698949",
                Some("https://mall.bilibili.com/neul-next/detailuniversal/detail.html?itemsId=13698949#noReffer=true"),
            ),
            "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?itemsId=13698949"
        );
        assert_eq!(
            normalize_item_url("43204214", Some("bilibili://mall/compose/product_details_page?itemsId=43204214")),
            "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?page=detailuniversal_detail&itemsId=43204214"
        );
        assert_eq!(
            normalize_item_url("13698949", Some("https://mall.bilibili.com.evil.example/x")),
            "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?page=detailuniversal_detail&itemsId=13698949"
        );
        assert_eq!(
            normalize_item_url("13698949", Some("https://user:pass@mall.bilibili.com/x")),
            "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?page=detailuniversal_detail&itemsId=13698949"
        );
        assert_eq!(
            normalize_image_url(Some("//i0.hdslb.com/bfs/mall/a.png")),
            "https://i0.hdslb.com/bfs/mall/a.png"
        );
        assert_eq!(
            normalize_image_url(Some("http://i0.hdslb.com/bfs/mall/a.png")),
            "https://i0.hdslb.com/bfs/mall/a.png"
        );
        assert_eq!(normalize_image_url(Some("https://127.0.0.1/secret.png")), "");
        assert_eq!(normalize_image_url(Some("https://hdslb.com.evil.example/a.png")), "");
        assert_eq!(normalize_image_url(Some("file:///etc/passwd")), "");
        assert_eq!(normalize_image_url(None), "");
    }

    #[test]
    fn validates_spu_and_extracts_current_cate_name() {
        assert!(is_valid_spu_id("13698949"));
        assert!(!is_valid_spu_id(""));
        assert!(!is_valid_spu_id("123&evil=1"));

        let payload = json!({
            "success": true,
            "code": 0,
            "data": {
                "hasNextPage": false,
                "currentCateType": 1,
                "cateTabs": [
                    {"cateType": 0, "cateName": "全部"},
                    {"cateType": 1, "cateName": "手办"}
                ],
                "serverTime": 1798446276346i64,
                "days": []
            }
        });
        let page = extract_new_items_page(&payload).unwrap();
        assert_eq!(page.current_cate_name.as_deref(), Some("手办"));
    }

    #[test]
    fn merges_duplicate_spus_across_categories_without_repeating_labels() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let make = |spu: &str, item_type: &str| NewItemRecord {
            release_date: date,
            release_date_str: "2026-12-29".to_string(),
            spu_id: spu.to_string(),
            item_type: item_type.to_string(),
            name: "测试商品".to_string(),
            item_url: format!(
                "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?itemsId={spu}"
            ),
            image_url: String::new(),
        };

        let mut items = Vec::new();
        let mut index = HashMap::new();
        merge_new_item_record(&mut items, &mut index, make("100", "手办"));
        merge_new_item_record(&mut items, &mut index, make("200", "盲盒"));
        merge_new_item_record(&mut items, &mut index, make("200", "模型"));
        merge_new_item_record(&mut items, &mut index, make("200", "盲盒"));

        assert_eq!(items.len(), 2);
        assert_eq!(items[0].item_type, "手办");
        assert_eq!(items[1].item_type, "盲盒 / 模型");
    }

    #[test]
    fn extracts_page_and_rejects_business_error() {
        let ok = json!({
            "success": true,
            "code": 0,
            "data": {
                "hasNextPage": true,
                "total": 112,
                "serverTime": 1798446276346i64,
                "days": [{
                    "dayNO": "12月28日",
                    "month": "12",
                    "day": "28",
                    "isToday": true,
                    "presaleItems": [{
                        "itemsId": 13698949,
                        "name": "樱岛麻衣 手办",
                        "img": "https://i0.hdslb.com/bfs/mall/a.jpg",
                        "itemUrl": "https://mall.bilibili.com/neul-next/detailuniversal/detail.html?itemsId=13698949#noReffer=true"
                    }]
                }]
            }
        });
        let page = extract_new_items_page(&ok).unwrap();
        assert!(page.has_next_page);
        assert_eq!(page.total, Some(112));
        assert_eq!(page.days.len(), 1);
        assert_eq!(page.days[0].items[0].spu_id, "13698949");
        assert_eq!(page.days[0].items[0].name, "樱岛麻衣 手办");
        assert_eq!(page.days[0].items[0].release_date_str, "2026-12-28");

        let err = json!({"success": false, "code": -101, "message": "账号未登录"});
        assert!(extract_new_items_page(&err).is_err());
    }
}
