# 商品挂载资源位

依据 2026-12-22 核对的 Bilibili 官方前端业务脚本（初版为 2026-10-08）。挂载类型由用户选择的资源位决定，商品只提供 ID 和展示文本，不能用某个商品的一次请求推断所有商品的类型。

| 资源位 | `fromType` | `cmcPlaceType` | 前端数量上限 |
| --- | --- | --- | --- |
| 评论蓝链 | 3 | 12 | 每条评论 20 个商品 |
| 视频框下 | 7 | 1 | 5 个商品，新增时扣除已有数量 |

官方内容管理脚本直接定义 `COMMENT=3`、`UNDER_VIDEO=7` 的任务来源，以及 `COMMENT=12`、`UNDER_VIDEO=1` 的展示位。资源位编辑组件根据 `types` 中的 `CommentLinks` 或 `UnderVideo` 构造对应任务；新增评论组件直接使用评论常量。这些字段不是商品接口返回后透传的值。

## biliup 多商品评论

`goods attach` 传多个商品时，通过 `createCmcTask` 提交一个评论任务：

```json
{
  "cmcInfos": [{
    "avId": "123456789",
    "fromType": 3,
    "blueLinkStyle": 0,
    "masTaskId": 0,
    "detailInfos": [{
      "cmcPlaceType": 12,
      "title": "示例商品",
      "itemId": "10000001",
      "anotherName": "示例商品",
      "prefixText": "",
      "postfixText": ""
    }]
  }],
  "requestFrom": 109
}
```

示例全部为合成数据。每件商品对应一个详情，展示名来自 `--another-name` 或商品名称，不采用视频框下的短标题。文本按前端默认规则截取为最多 32 个 UTF-16 单元，且不拆分 Unicode 字符。共享前文案只放在第一件商品之前，共享后文案只放在最后一件商品之后，商品之间换行。

与 2026-10-08 版前端（`manage-DChbySzk.js`）相比，2026-12-22 版（`manage-BxSSe2ok.js`）对评论蓝链任务有两处变化：

1. `cmcInfos[]` 固定传入 `blueLinkStyle: 0`（原为按 `blue_link_style_black` 条件传入）。
2. `detailInfos[]` 不再传递 `imageUrl`（`goods-plugin-pc`、`comment-edit-next` 与 `manage-BxSSe2ok.js` 均已剥离或省略该字段）。

多商品的 `--place-type` 必须为 12；`--frame-title` 仅用于单商品视频框下展示位。所有商品和请求体在选品车写入前完成预检。单商品使用原有 `batch/commit` 请求，同时提交框下和评论展示位。

## 业务失败

外层 `code=0` 只能说明请求被接口处理。多商品创建任务还需要检查 `data.failCnt`：线上成功响应可能返回 `failCnt: null` 或 `0`，均视为成功；非零或非法值以及 `data.failTips` 均视为业务失败。若返回商品级 `resCode`，也必须为零。biliup 对这些失败返回错误并保留接口响应，不自动重试，避免重复创建评论。选品车接口业务失败时停止后续挂载。

## 官方源码入口

创作中心 `mutual_up` 路由的 [chunk 188](https://s1.hdslb.com/bfs/static/studio/creativecenter-platform-next/static/js/async/js/creativecenter-v3.188.087b8a68.js) 嵌入 `cm.bilibili.com/quests/#/task`。带货页面入口加载内容管理业务脚本：

- [manage-BxSSe2ok.js](https://s1.hdslb.com/bfs/static/cm/quests/assets/manage-BxSSe2ok.js)：类型常量、资源位选择、请求构造与 `failCnt` 处理。
- [sycpb.cpm.tavern-platform-DzOj7O9i.js](https://s1.hdslb.com/bfs/static/cm/quests/assets/sycpb.cpm.tavern-platform-DzOj7O9i.js)：`createCmcTask` 接口包装。
- [index-BcQ91gtE.js](https://s1.hdslb.com/bfs/static/cm/quests/assets/index-BcQ91gtE.js)：将旧接口路径映射至 `mall.bilibili.com/mall-cbp/web/task/op/createCmcTask`。

上述文件名带构建哈希，后续前端发布可能更换文件名。业务脚本本次 SHA-256 为 `d1bb312aef992f9279a6c8bfbd3d97790e8492015713d53ca423adad00bb0bc2`。
