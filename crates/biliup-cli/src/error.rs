//! 命令行错误类型定义。

use error_stack::Report;
use thiserror::Error;

/// CLI 应用程序错误类型。
#[derive(Error, Debug)]
pub enum AppError {
    /// 未分类错误。
    #[error("Unknown Error")]
    Unknown,

    /// 自定义错误消息。
    #[error("{0}")]
    Custom(String),
}

/// CLI 应用程序结果类型别名。
pub type AppResult<T> = Result<T, Report<AppError>>;
