//! biliup 纯 CLI 库入口。

pub mod cli;
pub mod downloader;
pub mod entry;
pub mod error;
#[cfg(feature = "goods")]
pub mod new_items_export;
pub mod upload_lock;
pub mod uploader;

use clap::ValueEnum;
use tracing_subscriber::{EnvFilter, Registry, reload};

/// 运行时日志过滤热更新句柄类型。
pub type LogHandle = reload::Handle<EnvFilter, Registry>;

/// 支持的视频上传线路。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum UploadLine {
    Bldsa,
    Cnbldsa,
    Andsa,
    Atdsa,
    Bda2,
    Cnbd,
    Anbd,
    Atbd,
    Tx,
    Cntx,
    Antx,
    Attx,
    Txa,
    Alia,
    Estx,
    Akbd,
}
