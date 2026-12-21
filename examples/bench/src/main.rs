//! A reproducible benchmark: the same operations, in the same order, as
//! `bench/js` (supabase-js) and `bench/go` (supabase-go), against the local
//! stack in `supabase/`. Prints one JSON line per operation.
//!
//! ```sh
//! SUPABASE_URL=http://127.0.0.1:54321 SUPABASE_KEY=sb_secret_... bazel run -c opt //examples/bench -- 200
//! ```

use std::process::ExitCode;
use std::time::Instant;
use supabase::{Client, Json};

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let count = samples.len();
    let mean = samples.iter().sum::<f64>() / count as f64;
    let p50 = samples[count / 2];
    let p95 = samples[(count * 95 / 100).min(count - 1)];
    println!(
        "{{\"sdk\":\"supabase-rattle\",\"op\":\"{}\",\"n\":{},\"mean_ms\":{:.3},\"p50_ms\":{:.3},\"p95_ms\":{:.3}}}",
        name, count, mean, p50, p95
    );
}

fn time<F: FnMut() -> supabase::Result<()>>(
    runs: usize,
    mut operation: F,
) -> supabase::Result<Vec<f64>> {
    // Warm up the connection pool first.
    for _ in 0..5 {
        operation()?;
    }
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let started = Instant::now();
        operation()?;
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(samples)
}

fn run(runs: usize) -> supabase::Result<()> {
    let client = Client::from_env()?;
    let tag = format!("bench-{}", std::process::id());

    let insert = time(runs, || {
        client
            .from("notes")
            .insert(Json::object().set("body", tag.as_str()).set("score", 1))
            .returning_minimal()
            .execute()
            .map(|_| ())
    })?;
    report("insert", insert);

    let select = time(runs, || {
        client
            .from("notes")
            .select("id,body,score")
            .eq("body", tag.as_str())
            .limit(10)
            .execute()
            .map(|_| ())
    })?;
    report("select", select);

    let rpc = time(runs, || {
        client
            .rpc("add_numbers", Json::object().set("a", 1).set("b", 2))
            .execute()
            .map(|_| ())
    })?;
    report("rpc", rpc);

    let parse_source = {
        let mut rows = Json::array();
        for index in 0..1000 {
            rows = rows.push(
                Json::object()
                    .set("id", index)
                    .set("body", "some text with \"quotes\" and unicode é")
                    .set("score", index * 3),
            );
        }
        rows.to_json_string()
    };
    let parse = time(runs, || Json::parse(parse_source.as_str()).map(|_| ()))?;
    report("parse_1000_rows", parse);

    client
        .from("notes")
        .delete()
        .eq("body", tag.as_str())
        .returning_minimal()
        .execute()?;
    Ok(())
}

fn main() -> ExitCode {
    let runs = std::env::args()
        .nth(1)
        .and_then(|text| text.parse::<usize>().ok())
        .unwrap_or(200);
    match run(runs.max(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {}", error);
            ExitCode::FAILURE
        }
    }
}
