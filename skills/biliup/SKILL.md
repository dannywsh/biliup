---
name: biliup
description: Use the biliup CLI to log in, upload and download Bilibili videos, run the WebUI/recorder, list archives, manage comments (comments, reply, top-reply), manage新版合集 (season list, create, episodes, add, edit, remove, sort), inspect Membership Shop promotions by itemId, add Membership Shop goods to the selection cart, and attach Membership Shop or ticketing goods by mall URL, ticketing-page id, or itemId (goods search, goods cart, goods attach), and apply for Membership Shop review teams (goods apply-review). Use for B站会员购促销查询、商品挂载、票务挂载、选品车、视频框下、带货编辑或申请测评团; not for posting ordinary comments or title-based product search.
---

# biliup

Use this skill to install and operate `biliup`. Inspect `biliup <command> --help` (or `-h`) before generating a command. Include concrete paths for cookies, configs, covers, and videos.

This repository adds `--post-upload-goods`, `--cover43`, `top-reply`, `season` (including collection creation and collection-entry title editing), and `goods` (`search`, `cart`, `attach`, `apply-review`, and `new-items`). Use the binary from this repo's GitHub Releases. Do not use PyPI `biliup`, `uv tool install biliup`, or upstream `biliup/biliup` releases.

## Install

Download the matching zip from https://github.com/dannywsh/biliup/releases/latest and put `biliup` (Windows: `biliup.exe`) on `PATH`. Do not compile from source unless you are changing the code.

| Platform | Asset |
| --- | --- |
| macOS Apple Silicon | `biliup-*-aarch64-macos.zip` |
| macOS Intel | `biliup-*-x86_64-macos.zip` |
| Linux x86_64 (glibc) | `biliup-*-x86_64-linux.zip` |
| Linux x86_64 (musl) | `biliup-*-x86_64-linux-musl.zip` |
| Linux ARM64 | `biliup-*-aarch64-linux.zip` |
| Linux ARM | `biliup-*-arm-linux.zip` |
| Windows x64 | `biliup-*-x86_64-windows.zip` |

The binary is `biliup-<version>-<platform>/biliup` inside the zip.

```bash
unzip biliup-*-aarch64-macos.zip
install -m 755 biliup-*-aarch64-macos/biliup "$HOME/.local/bin/biliup"
```

If `$HOME/.local/bin` is not on `PATH`, call the binary by full path. Confirm `biliup --help` lists `top-reply`, `season`, and `goods`, `biliup upload --help` lists `--post-upload-goods`, `--cover43`, and `--tid-v2`, and `biliup goods attach --help` lists `--frame-title`. Confirm `biliup goods apply-review --help` lists `--execute`.

## Upload with post-upload goods

### Fixed category IDs

- Model figures/手办: use `--tid 210` (「动画 → 模玩·周边」).
- Exhibition videos: use `--tid 21` (「生活 → 日常」).

For the creator-center option 商业推广 → 视频带货 → 投稿后再添加商品, use `--submit web --post-upload-goods`. The flag generates a random `adorder_id` in the same range as the web page and sets `adorder_type: 2`. Use it only with `--submit web`; APP and Bcut reject it. Pass `--cover` (16:9) and `--cover43` (4:3 homepage cover) together when both images exist.

```bash
biliup upload \
  --submit web \
  --post-upload-goods \
  --cover /absolute/path/cover.jpg \
  --cover43 /absolute/path/cover-4x3.jpg \
  --title "title" \
  --tid 65 \
  --tag "tag1,tag2" \
  /absolute/path/video.mp4
```

During review, `biliup show` may report `adorder_id: 0` and `has_porder: 0` even after a successful declaration. Confirm on the creator-center edit-detail response: nonzero `archive.adorder_id` and `archive.new_adorder_info.adorder_type == 2`.

## Comments

Cookie file defaults to `cookies.json` in the current working directory. Override with `-u/--user-cookie`.

`reply` and `top-reply` are dry-run unless `--execute` is passed. `rpid=0` posts a top-level comment. After a pin, `biliup comments <vid>` prints `top rpid=<rpid>` first. Newly posted comments may lag because of audit or cache.

```bash
biliup comments BV1xxx
biliup comments BV1xxx --sort 2 --pn 1 --ps 20
biliup reply BV1xxx 0 "comment" --execute
biliup top-reply BV1xxx <rpid> --execute
biliup top-reply BV1xxx <rpid> --unpin --execute
```

## Membership Shop goods

`goods cart` adds Membership Shop items to the selection cart without requiring a video. It is dry-run unless `--execute` is passed. `goods attach` also adds an item to the selection cart when needed, then attaches it to a published video; it is dry-run unless `--execute` is passed. A single-product attach writes two placements at once:

- under the player (`cmcPlaceType=1`): `--frame-title` + product `main_image_url`
- comment blue-link (default `cmcPlaceType=12`): `--prefix-text` / `--postfix-text` / `--another-name`

Use `reply` / `top-reply` for ordinary text comments. If the video was just uploaded and goods will be attached after review, the upload must use `--submit web --post-upload-goods`.

### Audience-facing goods copy

- Treat `--prefix-text`, `--postfix-text`, and `reply` text as copy for viewers, not an API summary or customer-service notice. Keep it brief, conversational, and easy to act on: mention one verified hook, then invite the viewer to open the product link.
- For one product's goods-card copy, aim for **about 15 Unicode characters** in total, counting Chinese characters, letters, digits, and punctuation equally. This is a guide, not a hard cap: keep wording natural, light, and direct; avoid overly polite customer-service phrasing or awkward compression. If both `--prefix-text` and `--postfix-text` are used, count them together as a rough guide. Include a verified promotion hook or a clear invitation to open the product link; include both when they fit naturally. Follow an explicit hard character limit when the user provides one. Vary the click invitation to fit the product and promotion; do not reuse one fixed CTA across every item. Because the goods copy appears immediately before the link, refer to it as “商品链接” or simply “链接”; reserve “评论区” for video narration or the video description.
- When verified coupon data exists, highlight the coupon and invite viewers to open the product link in wording that fits the sentence; do not list redemption dates or every threshold unless the user asks or a condition must be stated to avoid a misleading claim. For a verified prize/treasure-box promotion, lively wording such as “欧气宝箱出没中” or “去商品链接碰碰运气～” is appropriate; never promise that everyone will win.
- Do not proactively mention an activity's start date or time in audience-facing goods copy. If it has not started, do not say that the benefit is already active; state the verified benefit neutrally and invite viewers to check the product link for details.
- Do not claim universal coupon eligibility, a guaranteed final price, guaranteed prizes, unsupported scarcity, or benefits that do not apply to the attached SKU. If eligibility or stock is uncertain, invite viewers to check the offer rather than presenting it as guaranteed.

Examples (include only benefits actually returned for the attached item):

```text
前80名尾款有优惠哦，点商品链接看看～
优惠券也有，商品链接里瞧瞧～
欧气宝箱出没中，去商品链接碰碰运气～
```

For multiple products, use one comment blue-link via `createCmcTask`, with all products in the same `detailInfos` array: `fromType=3`, `blueLinkStyle=0`, and every `cmcPlaceType=12`; maximum 20 products. These values select the comment resource placement and never depend on the product. Each detail includes its own `itemId`, `title`, `anotherName`, `prefixText`, and `postfixText`, without `imageUrl`, matching the official frontend. Display names are truncated to 32 UTF-16 units without splitting a Unicode character. The shared prefix appears once before the first link and the postfix once after the last link; products are separated by newlines. Keep `--place-type=12`; `--frame-title` is ignored for multiple products. Do not attach each product separately, or multiple comments may be created. `fromType=7` with `cmcPlaceType=1` means under-player placement (frontend maximum 5 products), not a comment. The single-product `batch/commit` flow still uses both under-player and comment placements.

```bash
biliup goods attach BVxxxx \
  --query 10000001 --query 10000002 \
  --expected-item-id 10000001 --expected-item-id 10000002 \
  --prefix-text '快来看看～' --execute
```

### Identify the product

`goods search` accepts a full `https://mall.bilibili.com/` product URL, a ticketing page `https://show.bilibili.com/platform/detail.html?id=<数字>`, or a numeric `itemId`. It returns richer public detail fields: Membership Shop brand/category/attributes/images, or ticketing city/venue/address/dates/price/merchant/images/description. It does not accept a product-name keyword. `goods attach --query` remains for mountable Membership Shop goods only. For a ticketing page, the `id` query parameter is the ticketing `itemId` (for example `...?id=1004629` → `1004629`).

Numeric `itemId` is converted to a Membership Shop URL and checked exactly. Do not fall back to title search or UP 主小店 search. If the user only has a product name, ask for an itemId, mall URL, or ticketing page that contains `id`.

Once `itemId` is known, always pass `--expected-item-id`. `vid` may be av or bv; the command resolves AID internally.

```bash
biliup goods search 12345678
biliup goods search 'https://mall.bilibili.com/detail.html?itemsId=12345678'

# 票务页 https://show.bilibili.com/platform/detail.html?id=1004629
biliup goods search 'https://show.bilibili.com/platform/detail.html?id=1004629'
```

Success output includes `itemId`, `goodsName`, `sourceType` (`5` for Membership Shop alliance), and `jumpUrl` (`mall.bilibili.com`). On identification failure, report the API output and ask the user to verify the URL or itemId.

### Read Membership Shop promotions

Use `biliup goods search <itemId>` when the user wants product activity or discount information and has a numeric Membership Shop itemId. The result includes `promotions` with direct activity prices, activity types (including 欧气宝箱), coupon activity, new-user coupon package data when returned, and SKU-level prices, stock, and activity tags. For URLs, the same fields are included when the URL resolves to a Membership Shop product.

Use the returned fields to verify status, dates, thresholds, account eligibility, SKU applicability, and stock. When the user asks for a complete promotion explanation, report relevant dates and coupon conditions accurately. For short audience-facing sales copy, distill the most appealing verified benefit; coupon usability dates and every threshold are usually unnecessary. Treat coupon availability and new-user packages as account-dependent; do not state a threshold coupon as a guaranteed final price. Check SKU-level stock and `canAddCart` before describing which variants are currently purchasable. If the richer mobile detail endpoint is unavailable, `goods search` falls back to the older public details endpoint, whose promotion fields may be empty.

### Review state before attach

After publish returns BV/AV, run `biliup show <vid>` and record `archive.state` / `archive.state_desc`, then dry-run. The verified in-review state `archive.state == -30` can be attached immediately; do **not** wait for review to pass. If product, placements, and copy are correct, run `--execute` directly. Poll every **3 minutes** only if the attach API explicitly refuses because of review state.

| `archive.state` | meaning | action |
|---|---|---|
| `0` | passed | attach (dry-run, then `--execute`) |
| `-30` | in review | verified attachable; dry-run, then `--execute` immediately; only if the API refuses, wait 180s and re-check |
| `-2` | rejected | stop attach; report `archive.reject_reason` |

For other non-`0` states, follow the dry-run and execute API response. If the API requires waiting, `sleep 180` between checks; do not poll faster.

```bash
biliup show BV1xxx
```

### `--frame-title` (under-player title)

For single-product attach, always pass `--frame-title`. If omitted, the CLI hard-truncates the display name to 12 characters. Multiple-product comments use each product display name and do not use this option.

- Count Unicode characters. Max **12**. Chinese, English, digits, spaces, and punctuation each count as 1.
- The CLI rejects more than 12 characters. Count before sending.
- If the user's title is longer, compress to 12 first, preview, and tell the user the short title used.

Content must identify the attached SKU:

- Keep **IP/character + category** (or the accessory's own category).
- Drop English brand prefixes, SKU codes, and long modifiers. Keep 礼盒 / 配件 / 特典 only when that is the current SKU.
- Accessory SKU → accessory wording; main SKU → not accessory wording.
- Do not invent selling points absent from the product name or the user's notes.

On dry-run, check `attach.cmcInfos`: for one product, confirm the `batch/commit` array has under-player and comment placements; for multiple products, confirm exactly one task with `fromType=3` and `blueLinkStyle=0`, all `detailInfos` entries using `cmcPlaceType=12`, distinct product IDs and names, prefix/postfix text, and no `imageUrl`.

### Attach workflow

1. `goods search` with mall URL or itemId; confirm identity. To add an item without attaching it to a video, use `goods cart --query <itemId>` to preview and add `--execute` to submit. No video ID or duplicate expected item ID is needed. Multiple items can be passed with repeated `--query` flags.
2. `biliup show <vid>` for review state; both passed (`0`) and verified in-review (`-30`) states may proceed to attach. Do not wait for `-30` to become `0`.
3. Write `--frame-title` ≤ 12 characters; confirm product, video, and copy with the user.
4. `goods attach` without `--execute` to preview; then `--execute`, including when `archive.state == -30`. Items already in the selection cart skip the add-to-cart step.
5. Require `code=0`, no nonzero `data.failCnt`, and each returned `resCode=0`; `code=0` alone does not mean goods mounting succeeded. `finalResult.jumpUrl` is the product URL for later forms. On failure, report the API output and re-read product/archive state; do not guess-retry.

```bash
biliup goods search 12345678

biliup show BV1xxx

biliup goods attach BV1xxx \
  --query 12345678 \
  --expected-item-id 12345678 \
  --frame-title '示例框下标题' \
  --another-name '示例展示名' \
  --postfix-text '示例后缀'

biliup goods attach BV1xxx \
  --query 12345678 \
  --expected-item-id 12345678 \
  --frame-title '示例框下标题' \
  --another-name '示例展示名' \
  --postfix-text '示例后缀' \
  --execute
```

### 申请测评团（goods apply-review）

使用会员购商品 `itemId` 和视频 BV 号申请测评团。默认仅预览，加 `--execute` 提交；Cookie 默认读取 `cookies.json`，可用 `-u` 指定。

```bash
biliup goods apply-review <itemId> <bvId>
biliup -u /absolute/path/cookies.json goods apply-review <itemId> <bvId> --execute
```

按接口结果报告申请状态。若返回 `81104119`，说明已投稿且正在审核，不重复提交。

### 拉取最新会员购商品并导出 xlsx（goods new-items）

按上架日期拉取会员购新品，导出包含 `上架日期`、`SPU`、`商品类型`、`商品名称`、`商品链接`、`商品缩略图`（内存处理并嵌入单元格，不生成临时图片文件）的 `.xlsx` 文件。

```bash
biliup -u /absolute/path/cookies.json goods new-items --date 2026-12-28 --cate 手办 --output /absolute/path/items.xlsx
```

支持 `--date`（`YYYY-MM-DD`/`MM-DD`/`M月D日`/`today`/`今天`/`yesterday`/`昨天`）、`--cate`（`0/全部`、`14/限时优惠`、`1/手办`、`7/盲盒`、`3/周边`、`9/模型`、`13/图书漫画`）、`--just-hyg-self`、`--page-size`（`1..=20`）、`--max-pages`、`--output`（`.xlsx`）。`商品类型` 直接对应 `--cate` 分类名（无额外详情请求）；缩略图通过无 Cookie、带域名白名单与大小限制的客户端在内存中处理，并按纯文本写入单元格防公式注入。

## Seasons / collections

`season list` and `season episodes` are read-only. `season create`, `season add`, `season edit`, `season remove`, and `season sort` are dry-run by default and require `--execute` for the write request. `season create` calls Bilibili's creator-center `season/add` endpoint with a title, description, uploaded cover URL, and price. Keep the IDs distinct:

- `season_id`: the collection ID from `season list`.
- `section_id`: the collection section ID from `season list`.
- `episode_id`: the collection-internal video ID from `season episodes`, not an aid or BV number.

```bash
biliup season list -u /absolute/path/cookies.json
biliup season create --title "示例合集" --desc "示例简介" \
  --cover "https://example.com/cover.jpg" --execute
biliup season episodes --section-id <section_id>
biliup season add --section-id <section_id> --vid BV1xxx --execute
biliup season edit --section-id <section_id> --episode-id <episode_id> \
  --title "新的合集内标题" --execute
biliup season remove --episode-id <episode_id> --execute
biliup season sort --season-id <season_id> --section-id <section_id> \
  --episode-id <episode_id_1> --episode-id <episode_id_2> --execute
```

After `season create` succeeds, use `season list` to obtain the new collection's section ID, then use `season add` to add videos. For `season edit`, the CLI first reads the target section and preserves the full episode object while replacing only `title`. For `season sort`, pass every episode in the target section in its desired order. The CLI does not automatically add newly uploaded videos to a collection. Never print or paste cookie contents, CSRF tokens, account IDs, or real video IDs into logs, tests, or reports.

## Server

```bash
biliup server --auth
biliup server --bind 0.0.0.0 --port 19159 --auth
biliup server --config config.toml
nohup biliup server --auth &
```

## Commands

```text
login
renew
upload
append
show
comments
reply
top-reply
goods
season
dump-flv
download
server
list
```
