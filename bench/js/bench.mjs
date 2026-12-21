// The same benchmark as examples/bench, with supabase-js.
// SUPABASE_URL=... SUPABASE_KEY=... node bench.mjs 200
import { createClient } from "@supabase/supabase-js";

const runs = Number(process.argv[2] ?? 200);
const client = createClient(process.env.SUPABASE_URL, process.env.SUPABASE_KEY, {
  auth: { persistSession: false, autoRefreshToken: false },
});
const tag = `bench-js-${process.pid}`;

function report(op, samples) {
  samples.sort((a, b) => a - b);
  const n = samples.length;
  const mean = samples.reduce((sum, x) => sum + x, 0) / n;
  const p50 = samples[Math.floor(n / 2)];
  const p95 = samples[Math.min(Math.floor((n * 95) / 100), n - 1)];
  console.log(JSON.stringify({ sdk: "supabase-js", op, n, mean_ms: +mean.toFixed(3), p50_ms: +p50.toFixed(3), p95_ms: +p95.toFixed(3) }));
}

async function time(operation) {
  for (let i = 0; i < 5; i++) await operation();
  const samples = [];
  for (let i = 0; i < runs; i++) {
    const started = performance.now();
    await operation();
    samples.push(performance.now() - started);
  }
  return samples;
}

function check({ error }) {
  if (error) throw new Error(error.message);
}

report("insert", await time(async () => check(await client.from("notes").insert({ body: tag, score: 1 }))));
report("select", await time(async () => check(await client.from("notes").select("id,body,score").eq("body", tag).limit(10))));
report("rpc", await time(async () => check(await client.rpc("add_numbers", { a: 1, b: 2 }))));

const rows = Array.from({ length: 1000 }, (_, id) => ({ id, body: 'some text with "quotes" and unicode é', score: id * 3 }));
const source = JSON.stringify(rows);
report("parse_1000_rows", await time(async () => JSON.parse(source)));

check(await client.from("notes").delete().eq("body", tag));
