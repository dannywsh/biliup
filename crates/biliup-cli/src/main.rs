use biliup_cli::entry;
use biliup_cli::error::AppResult;

#[tokio::main]
async fn main() -> AppResult<()> {
    let cli = entry::parse(std::env::args_os()).unwrap_or_else(|e| e.exit());
    entry::run(cli).await
}
