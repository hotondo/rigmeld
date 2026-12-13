#[tokio::main]
async fn main() -> miette::Result<()> {
    rigmeld_cli::run().await
}
