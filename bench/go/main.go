// The same benchmark as examples/bench, with supabase-go.
// SUPABASE_URL=... SUPABASE_KEY=... go run . 200
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"sort"
	"strconv"
	"time"

	"github.com/supabase-community/supabase-go"
)

func report(op string, samples []float64) {
	sort.Float64s(samples)
	n := len(samples)
	sum := 0.0
	for _, s := range samples {
		sum += s
	}
	p95 := n * 95 / 100
	if p95 > n-1 {
		p95 = n - 1
	}
	fmt.Printf("{\"sdk\":\"supabase-go\",\"op\":\"%s\",\"n\":%d,\"mean_ms\":%.3f,\"p50_ms\":%.3f,\"p95_ms\":%.3f}\n",
		op, n, sum/float64(n), samples[n/2], samples[p95])
}

func timeIt(runs int, operation func() error) []float64 {
	for i := 0; i < 5; i++ {
		must(operation())
	}
	samples := make([]float64, 0, runs)
	for i := 0; i < runs; i++ {
		started := time.Now()
		must(operation())
		samples = append(samples, float64(time.Since(started).Microseconds())/1000.0)
	}
	return samples
}

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(1)
	}
}

func main() {
	runs := 200
	if len(os.Args) > 1 {
		if n, err := strconv.Atoi(os.Args[1]); err == nil {
			runs = n
		}
	}
	client, err := supabase.NewClient(os.Getenv("SUPABASE_URL"), os.Getenv("SUPABASE_KEY"), &supabase.ClientOptions{})
	must(err)
	tag := fmt.Sprintf("bench-go-%d", os.Getpid())

	report("insert", timeIt(runs, func() error {
		_, _, err := client.From("notes").Insert(map[string]any{"body": tag, "score": 1}, false, "", "minimal", "").Execute()
		return err
	}))
	report("select", timeIt(runs, func() error {
		_, _, err := client.From("notes").Select("id,body,score", "", false).Eq("body", tag).Limit(10, "").Execute()
		return err
	}))
	report("rpc", timeIt(runs, func() error {
		result := client.Rpc("add_numbers", "", map[string]int{"a": 1, "b": 2})
		if result == "" {
			return fmt.Errorf("empty rpc result")
		}
		return nil
	}))

	rows := make([]map[string]any, 1000)
	for i := range rows {
		rows[i] = map[string]any{"id": i, "body": "some text with \"quotes\" and unicode é", "score": i * 3}
	}
	source, _ := json.Marshal(rows)
	report("parse_1000_rows", timeIt(runs, func() error {
		var parsed []map[string]any
		return json.Unmarshal(source, &parsed)
	}))

	_, _, err = client.From("notes").Delete("minimal", "").Eq("body", tag).Execute()
	must(err)
}
