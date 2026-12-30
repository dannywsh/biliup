use biliup::uploader::bilibili::{ArchiveEdit, Studio, Vid};
use biliup::uploader::util::SubmitOption;
use clap::{Parser, Subcommand};

use crate::UploadLine;
use std::path::PathBuf;

/// 扩展路径中的 ~ 为用户主目录
pub fn expand_path(path: PathBuf) -> PathBuf {
    if let Some(path_str) = path.to_str() {
        let expanded = shellexpand::tilde(path_str);
        return PathBuf::from(expanded.as_ref());
    }
    path
}

#[derive(Parser)]
#[command(author, version, about)]
pub struct Cli {
    // /// Turn debugging information on
    // #[clap(short, long, parse(from_occurrences))]
    // debug: usize,
    #[clap(subcommand)]
    pub command: Commands,

    /// 配置代理
    #[arg(short, long, default_value = None)]
    pub proxy: Option<String>,

    /// 登录信息文件
    #[arg(short, long, default_value = "cookies.json")]
    pub user_cookie: PathBuf,

    /// 日志过滤规则，如 debug；不指定时读取环境变量 RUST_LOG，默认为 info
    #[arg(long)]
    pub rust_log: Option<String>,
}

#[derive(Subcommand)]
pub enum Commands {
    /// 登录B站并保存登录信息
    Login,
    /// 手动验证并刷新登录信息
    Renew,
    /// 上传视频
    Upload {
        /// 提交接口
        #[arg(long)]
        submit: Option<SubmitOption>,

        // Optional name to operate on
        // name: Option<String>,
        /// 需要上传的视频路径,若指定配置文件投稿不需要此参数
        #[arg()]
        video_path: Vec<PathBuf>,

        /// Sets a custom config file
        #[arg(short, long, value_name = "FILE")]
        config: Option<PathBuf>,

        /// 选择上传线路
        #[arg(short, long, value_enum)]
        line: Option<UploadLine>,

        /// 单视频文件最大并发数
        #[arg(long, default_value = "3")]
        limit: usize,

        /// 上传分片大小，支持 K/M/G 后缀；不填时使用服务端返回值
        #[arg(long, value_parser = human_size_usize)]
        chunk_size: Option<usize>,

        #[command(flatten)]
        studio: Studio,
        // #[arg(required = false, last = true, default_value = "client")]
        // submit: Option<String>,
    },
    /// 是否要对某稿件追加视频
    Append {
        /// 提交接口
        #[arg(long)]
        submit: Option<SubmitOption>,

        // Optional name to operate on
        // name: Option<String>,
        /// vid为稿件 av 或 bv 号
        #[arg(short, long)]
        vid: Vid,
        /// 需要上传的视频路径,若指定配置文件投稿不需要此参数
        #[arg()]
        video_path: Vec<PathBuf>,

        /// 选择上传线路
        #[arg(short, long, value_enum)]
        line: Option<UploadLine>,

        /// 单视频文件最大并发数
        #[arg(long, default_value = "3")]
        limit: usize,

        /// 上传分片大小，支持 K/M/G 后缀；不填时使用服务端返回值
        #[arg(long, value_parser = human_size_usize)]
        chunk_size: Option<usize>,

        #[command(flatten)]
        studio: Studio,
    },
    /// 打印视频详情
    Show {
        /// vid为稿件 av 或 bv 号
        // #[clap()]
        vid: Vid,
    },
    /// 编辑已有稿件，只修改显式指定的字段
    Edit {
        /// vid为稿件 av 或 bv 号
        vid: Vid,

        #[command(flatten)]
        changes: ArchiveEdit,

        /// 把定时稿件排到定时队列末尾，即比其余定时稿件中最晚的一个再晚一天
        #[arg(
            long,
            conflicts_with = "dtime",
            required_unless_present = "ArchiveEdit"
        )]
        to_end: bool,
    },
    /// 查看视频评论
    Comments {
        /// vid为稿件 av 或 bv 号
        vid: Vid,

        /// 排序方式，0为按时间，2为按热度
        #[arg(long, default_value = "0")]
        sort: u8,

        /// 页码
        #[arg(long, default_value = "1")]
        pn: u32,

        /// 每页条数
        #[arg(long, default_value = "20")]
        ps: u32,
    },
    /// 回复视频评论，默认只打印将要回复的内容
    Reply {
        /// vid为稿件 av 或 bv 号
        vid: Vid,

        /// 评论 rpid
        rpid: u64,

        /// 回复内容
        message: String,

        /// 实际发送回复
        #[arg(long)]
        execute: bool,
    },
    /// 置顶或取消置顶视频评论，默认只打印将要执行的操作
    TopReply {
        /// vid为稿件 av 或 bv 号
        vid: Vid,

        /// 评论 rpid
        rpid: u64,

        /// 取消置顶；默认置顶
        #[arg(long)]
        unpin: bool,

        /// 实际发送置顶请求
        #[arg(long)]
        execute: bool,
    },
    /// 管理新版合集（SEASON）
    Season {
        #[command(subcommand)]
        command: SeasonCommands,
    },
    /// 搜索商品，或挂载到已发布视频
    #[cfg(feature = "goods")]
    Goods {
        #[command(subcommand)]
        command: GoodsCommands,
    },
    /// 输出flv元数据
    DumpFlv {
        #[arg()]
        file_name: PathBuf,
    },
    /// 下载视频
    Download {
        url: String,

        /// Output filename template. e.p. "./video/%Y-%m-%dT%H_%M_%S{title}"
        #[arg(short, long, default_value = "{title}")]
        output: String,

        /// 按照大小分割视频
        #[arg(long, value_parser = human_size)]
        split_size: Option<u64>,

        /// 按照时间分割视频
        #[arg(long)]
        split_time: Option<humantime::Duration>,
    },
    /// 列出所有已上传的视频
    List {
        /// 只包含进行中的视频
        #[arg(long)]
        is_pubing: bool,

        /// 只包含已通过的视频
        #[arg(long)]
        pubed: bool,

        /// 只包含未通过的视频
        #[arg(long)]
        not_pubed: bool,

        /// 从第几页开始获取
        #[arg(short, long, default_value = "1")]
        from_page: u32,

        /// 最大获取页数
        #[arg(short, long)]
        max_pages: Option<u32>,
    },
}

#[derive(Subcommand)]
pub enum SeasonCommands {
    /// 列出当前账号的合集
    List {
        /// 从第几页开始获取
        #[arg(long, default_value = "1")]
        pn: u32,

        /// 每页合集数量
        #[arg(long, default_value = "30")]
        ps: u32,
    },
    /// 创建新版合集，默认只预览请求
    Create {
        /// 合集标题
        #[arg(long)]
        title: String,

        /// 合集简介
        #[arg(long, default_value = "")]
        desc: String,

        /// 合集封面 URL
        #[arg(long)]
        cover: String,

        /// 合集价格，免费合集保持为 0
        #[arg(long, default_value = "0")]
        season_price: u32,

        /// 实际提交创建操作
        #[arg(long)]
        execute: bool,
    },
    /// 查看合集分区内的视频
    Episodes {
        /// 合集分区 ID
        #[arg(long)]
        section_id: u64,

        /// 可选排序方式，例如 desc
        #[arg(long)]
        sort: Option<String>,
    },
    /// 添加视频到合集，默认只预览请求
    Add {
        /// 合集分区 ID
        #[arg(long)]
        section_id: u64,

        /// 视频 AV/BV 号，可重复传入
        #[arg(long = "vid", required = true, num_args = 1..)]
        vids: Vec<Vid>,

        /// 实际提交添加操作
        #[arg(long)]
        execute: bool,
    },
    /// 修改合集内视频标题，默认只预览请求
    Edit {
        /// 合集分区 ID
        #[arg(long)]
        section_id: u64,

        /// 合集内部视频 episode ID，不是 aid 或 BV 号
        #[arg(long)]
        episode_id: u64,

        /// 修改后的合集内标题
        #[arg(long)]
        title: String,

        /// 实际提交标题修改操作
        #[arg(long)]
        execute: bool,
    },
    /// 从合集移除视频，默认只预览请求
    Remove {
        /// 合集内部视频 episode ID，不是 aid 或 BV 号
        #[arg(long)]
        episode_id: u64,

        /// 实际提交移除操作
        #[arg(long)]
        execute: bool,
    },
    /// 重新排序合集分区，默认只预览请求
    Sort {
        /// 合集 ID
        #[arg(long)]
        season_id: u64,

        /// 合集分区 ID
        #[arg(long)]
        section_id: u64,

        /// 合集分区标题
        #[arg(long, default_value = "正片")]
        section_title: String,

        /// 按目标顺序传入全部 episode ID，可重复传入
        #[arg(long = "episode-id", required = true, num_args = 1..)]
        episode_ids: Vec<u64>,

        /// 实际提交排序操作
        #[arg(long)]
        execute: bool,
    },
}

#[cfg(feature = "goods")]
#[derive(Subcommand)]
pub enum GoodsCommands {
    /// 申请会员购测评团，默认预览请求
    ApplyReview {
        /// 正整数会员购商品 itemId
        item_id: String,
        /// 以 BV1 开头的 12 位视频号
        bv_id: String,
        /// 实际提交申请
        #[arg(long)]
        execute: bool,
    },
    /// 按商品链接或 itemId 精确查询商品；会员购结果包含活动、优惠券和 SKU 促销信息
    Search {
        /// 商品链接或纯数字 itemId；会员购商品可直接输入 itemId 查询促销
        query: String,
    },
    /// 获取票务项目详情长图及相关图片素材并下载到本地（无需登录）
    TicketImages {
        /// 票务链接（show.bilibili.com）或纯数字项目 ID
        query: String,

        /// 输出目录路径；默认 ./ticket_images_<项目ID>
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// 仅提取/下载详情长图（performance_desc.list 与 description 中的图片）
        #[arg(long)]
        detail_only: bool,

        /// 仅打印素材 URL 清单，不下载到本地
        #[arg(long)]
        list_only: bool,
    },
    /// 按上架日期拉取会员购最新商品并导出为 xlsx（含缩略图）
    NewItems {
        /// 目标上架日期，支持 YYYY-MM-DD、MM-DD、M月D日、today/今天、yesterday/昨天；默认服务端当天
        #[arg(long)]
        date: Option<String>,

        /// 分类 ID 或名称（0/全部、14/限时优惠、1/手办、7/盲盒、3/周边、9/模型、13/图书漫画）
        #[arg(long, default_value = "0")]
        cate: String,

        /// 仅拉取会员购自营商品
        #[arg(long)]
        just_hyg_self: bool,

        /// 单页请求条数，范围 1..=20
        #[arg(long, default_value = "20")]
        page_size: u32,

        /// 每个分类的最大扫描页数（默认 `--cate 0` 时按五个子分类分别生效）
        #[arg(long)]
        max_pages: Option<u32>,

        /// 输出 xlsx 文件路径；默认 new_items_<日期>_<分类>.xlsx
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// 预览或加入商品到选品车，默认只打印将要提交的内容
    Cart {
        /// 商品链接或纯数字 itemId；可重复传入或一次传入多个值
        #[arg(short, long, num_args = 1..)]
        query: Vec<String>,

        /// 搜索结果下标，默认 0
        #[arg(long, default_value = "0")]
        index: usize,

        /// 实际加入选品车
        #[arg(long)]
        execute: bool,
    },
    /// 预览或执行商品挂载，默认只打印将要提交的内容
    Attach {
        /// vid为稿件 av 或 bv 号
        vid: Vid,

        /// 商品链接或纯数字 itemId；可重复传入或一次传入多个值
        #[arg(short, long, num_args = 1..)]
        query: Vec<String>,

        /// 搜索结果下标，默认 0
        #[arg(long, default_value = "0")]
        index: usize,

        /// 单商品评论展示位，默认 12；多商品评论蓝链必须使用默认值 12
        #[arg(long, default_value = "12")]
        place_type: u32,

        /// 商品前文案；多商品时仅放在第一项前
        #[arg(long, default_value = "")]
        prefix_text: String,

        /// 商品后文案；多商品时仅放在最后一项后
        #[arg(long, default_value = "")]
        postfix_text: String,

        /// 展示别名，默认使用商品原名
        #[arg(long, default_value = "")]
        another_name: String,

        /// 单商品视频框下标题，最多 12 个字符；默认从展示名截取，多商品不使用
        #[arg(long, default_value = "")]
        frame_title: String,

        /// 可选的商品 ID 白名单；传一个值时应用于全部商品，多个值按商品顺序对应
        #[arg(long, num_args = 1..)]
        expected_item_id: Vec<String>,

        /// 实际写入选品车并挂载视频
        #[arg(long)]
        execute: bool,
    },
}

fn human_size(s: &str) -> Result<u64, String> {
    let ret = match s.as_bytes() {
        [init @ .., b'K'] => parse_u8(init)? * 1000.0,
        [init @ .., b'M'] => parse_u8(init)? * 1000.0 * 1000.0,
        [init @ .., b'G'] => parse_u8(init)? * 1000.0 * 1000.0 * 1000.0,
        init => parse_u8(init)?,
    };
    if !ret.is_finite() || ret < 1.0 || ret >= u64::MAX as f64 {
        return Err(format!(
            "{s} must be a positive size below {} bytes",
            u64::MAX
        ));
    }
    Ok(ret as u64)
}

fn human_size_usize(s: &str) -> Result<usize, String> {
    let bytes = human_size(s)?;
    usize::try_from(bytes).map_err(|_| format!("{s} exceeds the platform size limit"))
}

fn parse_u8(string: &[u8]) -> Result<f64, String> {
    let string = String::from_utf8_lossy(string);
    string
        .parse()
        .map_err(|e| format!("{string} is not ascii digit. {:?}", e))
}

#[cfg(test)]
mod tests {
    use super::{Cli, Commands};
    use clap::Parser;
    use std::path::Path;

    #[test]
    fn edit_requires_changes_and_only_conflicts_on_schedule_choices() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["biliup", "edit", "av123"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        for args in [
            &[][..],
            &["--to-end", "--dtime", "2000000000", "--title", "标题"],
            &["--no-reprint", "2"],
        ] {
            assert!(parse(args).is_err(), "accepted {args:?}");
        }
        for args in [
            &["--to-end"][..],
            &["--dtime", "2000000000"],
            &["--desc", ""],
            &["--title", "标题", "--to-end"],
            &["--title", "标题", "--dtime", "2000000000"],
        ] {
            assert!(parse(args).is_ok(), "rejected {args:?}");
        }
        let cli = parse(&["--title", "新标题", "--hires", "0"]).unwrap();
        let Commands::Edit {
            changes, to_end, ..
        } = cli.command
        else {
            panic!()
        };
        assert_eq!(changes.title.as_deref(), Some("新标题"));
        assert_eq!(changes.lossless_music, Some(0));
        assert!(changes.desc.is_none() && changes.dtime.is_none() && !to_end);
    }

    #[test]
    fn download_rejects_sizes_that_would_silently_become_zero_or_overflow() {
        for size in [
            "NaN",
            "inf",
            "-1",
            "0",
            "0.5",
            "1e100",
            "18446744073709551616",
        ] {
            assert!(
                Cli::try_parse_from([
                    "biliup",
                    "download",
                    "https://example.invalid/live.flv",
                    "--split-size",
                    size,
                ])
                .is_err(),
                "accepted size {size}"
            );
        }
        assert_eq!(super::human_size("1.5M").unwrap(), 1_500_000);
    }

    #[test]
    fn upload_chunk_size_parses() {
        let cli =
            Cli::try_parse_from(["biliup", "upload", "video.mp4", "--chunk-size", "100M"]).unwrap();

        assert!(matches!(
            cli.command,
            Commands::Upload {
                chunk_size: Some(100_000_000),
                ..
            }
        ));
    }

    #[test]
    fn preserves_an_explicit_cookie_file() {
        let cli = Cli::try_parse_from([
            "biliup",
            "--user-cookie",
            "/tmp/private-account.json",
            "renew",
        ])
        .unwrap();

        assert_eq!(cli.user_cookie, Path::new("/tmp/private-account.json"));
    }

    #[test]
    fn top_reply_defaults_to_dry_run_pin() {
        let cli = Cli::try_parse_from(["biliup", "top-reply", "BV1test", "1"]).unwrap();

        assert!(matches!(
            cli.command,
            Commands::TopReply {
                rpid: 1,
                unpin: false,
                execute: false,
                ..
            }
        ));
    }

    #[test]
    fn top_reply_accepts_execute_and_unpin() {
        let cli = Cli::try_parse_from([
            "biliup",
            "top-reply",
            "BV1test",
            "1",
            "--unpin",
            "--execute",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Commands::TopReply {
                rpid: 1,
                unpin: true,
                execute: true,
                ..
            }
        ));
    }

    #[test]
    fn season_add_accepts_repeated_vids_and_defaults_to_dry_run() {
        let cli = Cli::try_parse_from([
            "biliup",
            "season",
            "add",
            "--section-id",
            "42",
            "--vid",
            "BV1test",
            "--vid",
            "av123",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Commands::Season {
                command: super::SeasonCommands::Add {
                    section_id: 42,
                    ref vids,
                    execute: false,
                }
            } if vids == &vec![
                biliup::uploader::bilibili::Vid::Bvid("BV1test".into()),
                biliup::uploader::bilibili::Vid::Aid(123),
            ]
        ));
    }

    #[test]
    fn season_create_requires_title_and_cover_and_defaults_to_dry_run() {
        let cli = Cli::try_parse_from([
            "biliup",
            "season",
            "create",
            "--title",
            "示例合集",
            "--cover",
            "https://example.com/cover.jpg",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Commands::Season {
                command:
                    super::SeasonCommands::Create {
                        ref title,
                        ref desc,
                        ref cover,
                        season_price: 0,
                        execute: false,
                    }
            } if title == "示例合集"
                && desc.is_empty()
                && cover == "https://example.com/cover.jpg"
        ));
    }

    #[test]
    fn season_sort_accepts_all_episode_ids_and_execute() {
        let cli = Cli::try_parse_from([
            "biliup",
            "season",
            "sort",
            "--season-id",
            "7",
            "--section-id",
            "8",
            "--episode-id",
            "11",
            "--episode-id",
            "12",
            "--execute",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Commands::Season {
                command: super::SeasonCommands::Sort {
                    season_id: 7,
                    section_id: 8,
                    ref episode_ids,
                    execute: true,
                    ..
                }
            } if episode_ids == &vec![11, 12]
        ));
    }

    #[test]
    fn season_edit_requires_section_episode_title_and_defaults_to_dry_run() {
        let cli = Cli::try_parse_from([
            "biliup",
            "season",
            "edit",
            "--section-id",
            "8",
            "--episode-id",
            "11",
            "--title",
            "示例合集标题",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Commands::Season {
                command: super::SeasonCommands::Edit {
                    section_id: 8,
                    episode_id: 11,
                    ref title,
                    execute: false,
                }
            } if title == "示例合集标题"
        ));
    }

    #[cfg(feature = "goods")]
    #[test]
    fn goods_search_parses_query() {
        let cli = Cli::try_parse_from(["biliup", "goods", "search", "示例商品"]).unwrap();

        assert!(matches!(
            cli.command,
            Commands::Goods {
                command: super::GoodsCommands::Search { ref query },
            } if query == "示例商品"
        ));
    }

    #[cfg(feature = "goods")]
    #[test]
    fn goods_attach_defaults_to_dry_run() {
        let cli = Cli::try_parse_from([
            "biliup",
            "goods",
            "attach",
            "BV1test",
            "--query",
            "示例商品",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Commands::Goods {
                command: super::GoodsCommands::Attach {
                    execute: false,
                    index: 0,
                    place_type: 12,
                    expected_item_id: ref expected_item_ids,
                    ..
                }
            } if expected_item_ids.is_empty()
        ));
    }

    #[cfg(feature = "goods")]
    #[test]
    fn goods_attach_accepts_execute_and_item_guard() {
        let cli = Cli::try_parse_from([
            "biliup",
            "goods",
            "attach",
            "BV1test",
            "--query",
            "示例商品",
            "--expected-item-id",
            "12345678",
            "--another-name",
            "示例展示名",
            "--postfix-text",
            "示例后缀",
            "--frame-title",
            "示例框下标题",
            "--execute",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Commands::Goods {
                command: super::GoodsCommands::Attach {
                    execute: true,
                    ref expected_item_id,
                    ref another_name,
                    ref postfix_text,
                    ref frame_title,
                    ..
                }
            } if expected_item_id == &["12345678".to_string()]
                && another_name == "示例展示名"
                && postfix_text == "示例后缀"
                && frame_title == "示例框下标题"
        ));
    }
}

#[cfg(all(test, feature = "goods"))]
mod review_command_tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn review_application_requires_explicit_execute() {
        for execute in [false, true] {
            let mut args = vec!["biliup", "goods", "apply-review", "1", "BV1TEST00000"];
            if execute {
                args.push("--execute");
            }
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(matches!(cli.command, Commands::Goods {
                command: GoodsCommands::ApplyReview { execute: actual, .. }
            } if actual == execute));
        }
        assert!(Cli::try_parse_from(["biliup", "goods", "apply-review", "1"]).is_err());
    }

    #[test]
    fn new_items_command_parses_defaults_and_options() {
        let cli = Cli::try_parse_from(["biliup", "goods", "new-items"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Goods {
                command: GoodsCommands::NewItems {
                    date: None,
                    ref cate,
                    just_hyg_self: false,
                    page_size: 20,
                    max_pages: None,
                    output: None,
                }
            } if cate == "0"
        ));

        let cli = Cli::try_parse_from([
            "biliup",
            "goods",
            "new-items",
            "--date",
            "2026-12-28",
            "--cate",
            "手办",
            "--just-hyg-self",
            "--page-size",
            "10",
            "--max-pages",
            "5",
            "--output",
            "out.xlsx",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Commands::Goods {
                command: GoodsCommands::NewItems {
                    ref date,
                    ref cate,
                    just_hyg_self: true,
                    page_size: 10,
                    max_pages: Some(5),
                    ref output,
                }
            } if date.as_deref() == Some("2026-12-28")
                && cate == "手办"
                && output.as_deref() == Some(std::path::Path::new("out.xlsx"))
        ));
    }
}
