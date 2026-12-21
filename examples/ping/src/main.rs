//! Checks that a Supabase project, or a TLS bridge in front of one, answers.
//!
//! ```sh
//! SUPABASE_URL=https://abc.supabase.co SUPABASE_KEY=sb_publishable_... \
//!   SUPABASE_TLS_BRIDGE=127.0.0.1:8443 bazel run //examples/ping
//! ```
//!
//! An optional argument is the path to ask for; the default is Auth's health
//! check.

use std::process::ExitCode;
use supabase::Client;
use supabase::http::Method;

fn main() -> ExitCode {
    let client = match Client::from_env() {
        Ok(client) => client,
        Err(error) => {
            println!("error: {}", error);
            return ExitCode::FAILURE;
        }
    };
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/auth/v1/health".to_string());
    let started = std::time::Instant::now();
    match client.execute(client.request(Method::Get, path.as_str())) {
        Ok(response) => {
            println!(
                "{} {} {} in {} ms ({} bytes)",
                client.url(),
                response.status,
                response.reason,
                started.elapsed().as_millis(),
                response.body.len()
            );
            if response.is_success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            println!("error: {}", error);
            ExitCode::FAILURE
        }
    }
}
