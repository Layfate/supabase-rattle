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
use supabase::{Client, FromJson, Json, ToJson};

/// A row of `todos`. Rattle has no derive macros for JSON, so the two
/// conversions are written out.
#[derive(Debug)]
struct Todo {
    id: Option<i64>,
    title: String,
    done: bool,
}

impl Todo {
    fn new(title: &str) -> Todo {
        Todo {
            id: None,
            title: title.to_string(),
            done: false,
        }
    }
}

impl FromJson for Todo {
    fn from_json(json: &Json) -> supabase::Result<Todo> {
        Ok(Todo {
            id: json.field("id")?,
            title: json.field("title")?,
            done: json.field("done")?,
        })
    }
}

impl ToJson for Todo {
    fn to_json(&self) -> Json {
        // Leave `id` out, so the database makes one.
        Json::object()
            .set("title", self.title.as_str())
            .set("done", self.done)
    }
}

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

    let new_todos = vec![Todo::new("Try Rattle"), Todo::new("Prove the JSON parser")];
    let added: Vec<Todo> = client
        .from("todos")
        .insert(new_todos.to_json())
        .select("id,title,done")
        .execute_as()?;
    println!("added: {:?}", added);

    if let Some(id) = added.first().and_then(|todo| todo.id) {
        client
            .from("todos")
            .update(Json::object().set("done", true))
            .eq("id", id.to_string().as_str())
            .returning_minimal()
            .execute()?;
    }

    let open: Vec<Todo> = client
        .from("todos")
        .select("id,title,done")
        .eq("done", "false")
        .order("id", true)
        .execute_as()?;
    for todo in open.iter() {
        println!("open: #{:?} {}", todo.id, todo.title);
    }

    let (_, total) = client
        .from("todos")
        .count_exact()
        .head()
        .execute_with_count()?;
    println!("rows in todos: {:?}", total);

    let removed: Vec<Todo> = client
        .from("todos")
        .delete()
        .eq("done", "true")
        .execute_as()?;
    println!("removed {} done todo(s)", removed.len());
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
