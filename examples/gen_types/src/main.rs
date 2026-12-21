//! Prints Rattle types for a project's tables and views.
//!
//! ```sh
//! # From a live project (needs a secret key):
//! SUPABASE_URL=http://127.0.0.1:54321 SUPABASE_KEY=sb_secret_... bazel run //examples/gen_types > db.rs
//! # From a saved OpenAPI file:
//! bazel run //examples/gen_types -- openapi.json > db.rs
//! ```
//!
//! `SUPABASE_SCHEMA` picks a schema other than `public`.

use std::process::ExitCode;
use supabase::{Client, Json, codegen};

fn main() -> ExitCode {
    let openapi = match std::env::args().nth(1) {
        Some(path) => match std::fs::read(path.as_str()) {
            Ok(bytes) => Json::parse_bytes(bytes.as_slice()),
            Err(error) => {
                eprintln!("can't read {}: {}", path, error);
                return ExitCode::FAILURE;
            }
        },
        None => {
            let schema = std::env::var("SUPABASE_SCHEMA").ok();
            Client::from_env().and_then(|client| codegen::fetch_openapi(&client, schema.as_deref()))
        }
    };
    let source = openapi.and_then(|openapi| codegen::generate(&openapi));
    match source {
        Ok(source) => {
            print!("{}", source);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {}", error);
            ExitCode::FAILURE
        }
    }
}
