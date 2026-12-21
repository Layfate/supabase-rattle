//! Typed queries with types generated from the schema in `supabase/`:
//! `src/db.rs` comes from `gen_types openapi.json`.
//!
//! ```sh
//! SUPABASE_URL=http://127.0.0.1:54321 SUPABASE_KEY=sb_secret_... bazel run //examples/typed
//! ```

mod db;

use db::{Notes, NotesInsert};
use std::process::ExitCode;
use supabase::{Client, Json};

fn run() -> supabase::Result<()> {
    let client = Client::from_env()?;
    let notes = client.table::<Notes>();

    // `id` and `score` have defaults, so an insert may leave them out.
    let added = notes.insert(&[
        NotesInsert {
            id: None,
            body: "typed hello".to_string(),
            score: Some(7),
            meta: Some(Json::object().set("from", "example")),
        },
        NotesInsert {
            id: None,
            body: "typed default score".to_string(),
            score: None,
            meta: None,
        },
    ])?;
    println!("added {:?}", added);

    let (page, total) = notes
        .clone()
        .gte(Notes::SCORE, "5")
        .order(Notes::ID, false)
        .range(0, 9)
        .execute_page()?;
    println!("{} of {:?} notes with score >= 5", page.len(), total);

    for note in added.iter() {
        notes
            .clone()
            .eq(Notes::ID, note.id.to_string().as_str())
            .delete()?;
    }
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
