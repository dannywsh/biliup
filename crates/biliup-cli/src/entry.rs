//! 纯 CLI 入口：参数解析、日志初始化与子命令分发。

use std::ffi::OsString;
use std::sync::OnceLock;

use biliup::uploader::util::SubmitOption;
use clap::Parser;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, reload};

use crate::LogHandle;
#[cfg(feature = "goods")]
use crate::cli::GoodsCommands;
use crate::cli::{Cli, Commands, SeasonCommands, expand_path};
use crate::downloader::{download, generate_json};
use crate::error::AppResult;
#[cfg(feature = "goods")]
use crate::uploader::{
    goods_apply_review, goods_attach, goods_cart, goods_new_items, goods_search,
    goods_ticket_images,
};
use crate::uploader::{
    append, comments, edit, list, login, renew, reply, season_add, season_create, season_edit,
    season_episodes, season_list, season_remove, season_sort, show, top_reply, upload_by_command,
    upload_by_config,
};

pub const DEFAULT_LOG_FILTER: &str = "info";

static LOG_HANDLE: OnceLock<LogHandle> = OnceLock::new();

/// 解析命令行参数（包含 `argv[0]`）。
///
/// 输入：命令行参数迭代器。
/// 返回：解析后的 [`Cli`] 或 `clap::Error`。
pub fn parse<I, T>(args: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    Cli::try_parse_from(args)
}

/// 确定日志过滤规则：显式 `--rust-log` > 环境变量 `RUST_LOG` > 默认 `info`。
///
/// 输入：CLI 参数值与环境变量值。
/// 返回：最终过滤表达式字符串。
pub fn log_filter_directives(cli_value: Option<&str>, env_value: Option<&str>) -> String {
    cli_value
        .or(env_value.filter(|value| !value.trim().is_empty()))
        .unwrap_or(DEFAULT_LOG_FILTER)
        .to_owned()
}

/// 初始化控制台日志订阅器（同一进程内重复调用时仅热更新过滤规则）。
///
/// 输入：`filter` 为 `EnvFilter` 表达式。
/// 返回：用于热更新过滤规则的 [`LogHandle`]。
pub fn init_tracing_with(filter: &str) -> LogHandle {
    if let Some(handle) = LOG_HANDLE.get() {
        let _ = handle.modify(|current| *current = EnvFilter::new(filter));
        return handle.clone();
    }

    let (filter_layer, handle) = reload::Layer::new(EnvFilter::new(filter));
    let installed = tracing_subscriber::registry()
        .with(filter_layer)
        .with(tracing_subscriber::fmt::layer().without_time())
        .try_init()
        .is_ok();
    if installed {
        let _ = LOG_HANDLE.set(handle.clone());
    }
    handle
}

/// 初始化日志并执行 `cli` 指定的子命令。
///
/// 输入：已解析的 [`Cli`]。
/// 返回：命令执行结果。
pub async fn run(cli: Cli) -> AppResult<()> {
    let env = std::env::var("RUST_LOG").ok();
    let filter = log_filter_directives(cli.rust_log.as_deref(), env.as_deref());
    let _log_handle = init_tracing_with(&filter);
    dispatch(cli).await
}

/// 分发并执行已解析的 CLI 子命令。
///
/// 输入：已解析的 [`Cli`]。
/// 返回：命令执行结果。
pub async fn dispatch(cli: Cli) -> AppResult<()> {
    let user_cookie = expand_path(cli.user_cookie);
    let proxy = cli.proxy.as_deref();

    match cli.command {
        Commands::Login => login(user_cookie, proxy).await?,
        Commands::Renew => renew(user_cookie, proxy).await?,
        Commands::Upload {
            video_path,
            config: None,
            line,
            limit,
            chunk_size,
            studio,
            submit,
        } => {
            let video_path: Vec<_> = video_path.into_iter().map(expand_path).collect();
            upload_by_command(
                studio,
                user_cookie,
                video_path,
                line,
                limit,
                chunk_size,
                submit.unwrap_or(SubmitOption::App),
                proxy,
            )
            .await?
        }
        Commands::Upload {
            video_path: _,
            config: Some(config),
            chunk_size,
            submit,
            ..
        } => upload_by_config(expand_path(config), user_cookie, chunk_size, submit, proxy).await?,
        Commands::Append {
            video_path,
            vid,
            line,
            limit,
            chunk_size,
            studio: _,
            submit,
        } => {
            let video_path: Vec<_> = video_path.into_iter().map(expand_path).collect();
            append(
                user_cookie,
                vid,
                video_path,
                line,
                limit,
                chunk_size,
                submit.unwrap_or(SubmitOption::App),
                proxy,
            )
            .await?
        }
        Commands::Show { vid } => show(user_cookie, vid, proxy).await?,
        Commands::Edit {
            vid,
            changes,
            to_end,
        } => edit(user_cookie, vid, changes, to_end, proxy).await?,
        Commands::Comments { vid, sort, pn, ps } => {
            comments(user_cookie, vid, sort, pn, ps, proxy).await?
        }
        Commands::Reply {
            vid,
            rpid,
            message,
            execute,
        } => reply(user_cookie, vid, rpid, message, execute, proxy).await?,
        Commands::DumpFlv { file_name } => generate_json(expand_path(file_name))?,
        Commands::Download {
            url,
            output,
            split_size,
            split_time,
        } => download(&url, output, split_size, split_time).await?,
        Commands::TopReply {
            vid,
            rpid,
            unpin,
            execute,
        } => top_reply(user_cookie, vid, rpid, unpin, execute, proxy).await?,
        Commands::Season {
            command: SeasonCommands::List { pn, ps },
        } => season_list(user_cookie, pn, ps, proxy).await?,
        Commands::Season {
            command:
                SeasonCommands::Create {
                    title,
                    desc,
                    cover,
                    season_price,
                    execute,
                },
        } => {
            season_create(
                user_cookie,
                title,
                desc,
                cover,
                season_price,
                execute,
                proxy,
            )
            .await?
        }
        Commands::Season {
            command: SeasonCommands::Episodes { section_id, sort },
        } => season_episodes(user_cookie, section_id, sort, proxy).await?,
        Commands::Season {
            command:
                SeasonCommands::Add {
                    section_id,
                    vids,
                    execute,
                },
        } => season_add(user_cookie, section_id, vids, execute, proxy).await?,
        Commands::Season {
            command:
                SeasonCommands::Edit {
                    section_id,
                    episode_id,
                    title,
                    execute,
                },
        } => {
            season_edit(
                user_cookie,
                section_id,
                episode_id,
                title,
                execute,
                proxy,
            )
            .await?
        }
        Commands::Season {
            command:
                SeasonCommands::Remove {
                    episode_id,
                    execute,
                },
        } => season_remove(user_cookie, episode_id, execute, proxy).await?,
        Commands::Season {
            command:
                SeasonCommands::Sort {
                    season_id,
                    section_id,
                    section_title,
                    episode_ids,
                    execute,
                },
        } => {
            season_sort(
                user_cookie,
                season_id,
                section_id,
                section_title,
                episode_ids,
                execute,
                proxy,
            )
            .await?
        }
        #[cfg(feature = "goods")]
        Commands::Goods {
            command:
                GoodsCommands::ApplyReview {
                    item_id,
                    bv_id,
                    execute,
                },
        } => goods_apply_review(user_cookie, item_id, bv_id, execute, proxy).await?,
        #[cfg(feature = "goods")]
        Commands::Goods {
            command: GoodsCommands::Search { query },
        } => goods_search(user_cookie, query, proxy).await?,
        #[cfg(feature = "goods")]
        Commands::Goods {
            command:
                GoodsCommands::TicketImages {
                    query,
                    output,
                    detail_only,
                    list_only,
                },
        } => goods_ticket_images(query, output.map(expand_path), detail_only, list_only, proxy).await?,
        #[cfg(feature = "goods")]
        Commands::Goods {
            command:
                GoodsCommands::NewItems {
                    date,
                    cate,
                    just_hyg_self,
                    page_size,
                    max_pages,
                    output,
                },
        } => {
            goods_new_items(
                user_cookie,
                date,
                cate,
                just_hyg_self,
                page_size,
                max_pages,
                output.map(expand_path),
                proxy,
            )
            .await?
        }
        #[cfg(feature = "goods")]
        Commands::Goods {
            command:
                GoodsCommands::Cart {
                    query,
                    index,
                    execute,
                },
        } => goods_cart(user_cookie, query, index, execute, proxy).await?,
        #[cfg(feature = "goods")]
        Commands::Goods {
            command:
                GoodsCommands::Attach {
                    vid,
                    query,
                    index,
                    place_type,
                    prefix_text,
                    postfix_text,
                    another_name,
                    frame_title,
                    expected_item_id,
                    execute,
                },
        } => {
            goods_attach(
                user_cookie,
                vid,
                query,
                index,
                place_type,
                prefix_text,
                postfix_text,
                another_name,
                frame_title,
                expected_item_id,
                execute,
                proxy,
            )
            .await?
        }
        Commands::List {
            is_pubing,
            pubed,
            not_pubed,
            from_page,
            max_pages,
        } => {
            list(
                user_cookie,
                is_pubing,
                pubed,
                not_pubed,
                proxy,
                from_page,
                max_pages,
            )
            .await?
        }
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_and_version_are_errors_with_zero_exit_code() {
        for flag in ["--help", "--version"] {
            let err = parse(["biliup", flag]).err().unwrap();
            assert_eq!(err.exit_code(), 0, "{flag}");
        }
        let err = parse(["biliup", "--bad-flag"]).err().unwrap();
        assert_ne!(err.exit_code(), 0);
    }

    #[test]
    fn explicit_rust_log_overrides_env() {
        let cli = parse(["biliup", "--rust-log", "debug", "renew"]).unwrap();
        assert_eq!(cli.rust_log.as_deref(), Some("debug"));
        assert_eq!(
            log_filter_directives(cli.rust_log.as_deref(), Some("warn")),
            "debug"
        );
    }

    #[test]
    fn env_rust_log_applies_without_flag() {
        assert_eq!(log_filter_directives(None, Some("warn")), "warn");
        assert_eq!(log_filter_directives(None, Some(" ")), DEFAULT_LOG_FILTER);
        assert_eq!(log_filter_directives(None, None), DEFAULT_LOG_FILTER);
    }
}
