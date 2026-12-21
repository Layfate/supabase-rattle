//! A tour of supabase-rattle against a local Supabase.
//!
//! 1. Run `supabase start`, then create the table in the SQL editor:
//!
//!    ```sql
//!    create table todos (id bigint generated always as identity primary key,
//!                        title text not null, done boolean not null default false);
//!    ```
//!
//! 2. Run it with your service_role key:
//!
//!    ```sh
//!    SUPABASE_URL=http://localhost:54321 SUPABASE_KEY=... bazel run //examples/todos
//!    ```

use std::process::ExitCode;
use supabase::{Client, Json};

fn run() -> supabase::Result<()> {
    let url =
        std::env::var("SUPABASE_URL").unwrap_or_else(|_| "http://localhost:54321".to_string());
    let key = match std::env::var("SUPABASE_KEY") {
        Ok(key) => key,
        Err(_) => {
            println!("Set SUPABASE_KEY to your project's service_role or anon key.");
            return Ok(());
        }
    };
    let client = Client::new(url.as_str(), key.as_str())?;

    let added = client
        .from("todos")
        .insert(
            Json::array()
                .push(Json::object().set("title", "Try Rattle"))
                .push(Json::object().set("title", "Prove the JSON parser")),
        )
        .select("id,title")
        .execute()?;
    println!("added: {}", added);

    let first_id = match added.at(0).and_then(|row| row.get("id")) {
        Some(id) => id.to_json_string(),
        None => return Ok(()),
    };
    client
        .from("todos")
        .update(Json::object().set("done", true))
        .eq("id", first_id.as_str())
        .execute()?;

    let (open, total) = client
        .from("todos")
        .select("id,title,done")
        .eq("done", "false")
        .order("id", true)
        .count_exact()
        .execute_with_count()?;
    println!("open todos: {}", open);
    println!("total open: {:?}", total);

    let removed = client.from("todos").delete().eq("done", "true").execute()?;
    println!("removed: {}", removed);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            println!("error: {}", error);
            ExitCode::FAILURE
        }
    }
}
