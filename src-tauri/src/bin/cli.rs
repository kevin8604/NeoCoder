#[tokio::main]
async fn main() -> std::process::ExitCode {
    neocoder_headless::cli::entry().await
}
