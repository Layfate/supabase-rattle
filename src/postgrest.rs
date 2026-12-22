//! Queries against PostgREST (`/rest/v1`), like supabase-go's `DB` field.
//!
//! ```ignore
//! let rows = client
//!     .from("todos")
//!     .select("id,title,done")
//!     .eq("done", "false")
//!     .order("id", true)
//!     .limit(10)
//!     .execute()?;
//! ```

use crate::client::Client;
use crate::error::{ApiError, Error, Result};
use crate::http::{Method, Request};
use crate::json::{FromJson, Json};
use crate::transport::CancelToken;
use crate::url::{encode_component, query_string};

#[derive(Debug, Clone)]
pub struct QueryBuilder {
    client: Client,
    /// The table, or `rpc/function`.
    path: String,
    method: Method,
    query: Vec<(String, String)>,
    body: Option<Json>,
    prefer: Vec<String>,
    schema: Option<String>,
    single: bool,
    maybe_single: bool,
    counted: bool,
    count_kind: &'static str,
    csv: bool,
    accept: Option<String>,
    cancel: Option<CancelToken>,
    /// Return no rows from a write.
    minimal: bool,
    strip_nulls: bool,
}

/// `columns` with the spaces outside double quotes left out, so a long
/// `select` can be written over several lines.
fn without_spaces(columns: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    for character in columns.chars() {
        if character == '"' {
            quoted = !quoted;
        }
        if quoted || !character.is_whitespace() {
            out.push(character);
        }
    }
    out
}

/// A function's argument as PostgREST reads it from a query string. `None`
/// for `null`, which leaves the argument out.
fn query_argument(value: &Json) -> Option<String> {
    match value {
        Json::Null => None,
        Json::String(text) => Some(text.clone()),
        Json::Array(items) => {
            let scalars = items
                .iter()
                .all(|item| !matches!(item, Json::Array(_) | Json::Object(_)));
            if !scalars {
                return Some(value.to_json_string());
            }
            let parts: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Json::String(text) => array_element(text.as_str()),
                    other => other.to_json_string(),
                })
                .collect();
            Some(format!("{{{}}}", parts.join(",")))
        }
        other => Some(other.to_json_string()),
    }
}

/// An element of a Postgres array literal, in quotes.
fn array_element(text: &str) -> String {
    let mut out = String::from("\"");
    for character in text.chars() {
        if character == '"' || character == '\\' {
            out.push('\\');
        }
        out.push(character);
    }
    out.push('"');
    out
}

/// `{"a*","b*"}`: a PostgREST list of patterns, quoted.
fn pattern_list(patterns: &[&str]) -> String {
    let quoted: Vec<String> = patterns
        .iter()
        .map(|pattern| array_element(*pattern))
        .collect();
    format!("{{{}}}", quoted.join(","))
}

impl QueryBuilder {
    pub(crate) fn table(client: Client, table: &str) -> QueryBuilder {
        QueryBuilder {
            client,
            path: encode_component(table),
            method: Method::Get,
            query: Vec::new(),
            body: None,
            prefer: Vec::new(),
            schema: None,
            single: false,
            maybe_single: false,
            counted: false,
            count_kind: "exact",
            csv: false,
            accept: None,
            cancel: None,
            minimal: false,
            strip_nulls: false,
        }
    }

    pub(crate) fn rpc(client: Client, function: &str, params: Json) -> QueryBuilder {
        let mut builder = QueryBuilder::table(client, function);
        builder.path = format!("rpc/{}", encode_component(function));
        builder.method = Method::Post;
        builder.body = Some(params);
        builder
    }

    /// A call that only reads, as a `GET` with its arguments in the URL.
    pub(crate) fn rpc_get(client: Client, function: &str, params: &Json) -> QueryBuilder {
        let mut builder = QueryBuilder::table(client, function);
        builder.path = format!("rpc/{}", encode_component(function));
        if let Some(pairs) = params.as_object() {
            for pair in pairs.iter() {
                if let Some(value) = query_argument(&pair.1) {
                    builder.query.push((pair.0.clone(), value));
                }
            }
        }
        builder
    }

    /// For several rows, names every column any of them has, as PostgREST
    /// needs when the rows' keys differ. Missing keys become `null`, or the
    /// column default with [`QueryBuilder::default_to_null`]`(false)`.
    fn set_columns(&mut self, rows: &Json) {
        let items = match rows {
            Json::Array(items) if items.len() > 1 => items,
            _ => return,
        };
        let mut names: Vec<String> = Vec::new();
        for item in items.iter() {
            if let Some(pairs) = item.as_object() {
                for pair in pairs.iter() {
                    if !names.contains(&pair.0) {
                        names.push(pair.0.clone());
                    }
                }
            }
        }
        if names.is_empty() {
            return;
        }
        let quoted: Vec<String> = names.iter().map(|name| format!("\"{}\"", name)).collect();
        self.set_query("columns", quoted.join(","));
    }

    fn set_query(&mut self, key: &str, value: String) {
        self.query.retain(|pair| pair.0.as_str() != key);
        self.query.push((key.to_string(), value));
    }

    fn add_query(mut self, key: &str, value: String) -> QueryBuilder {
        self.query.push((key.to_string(), value));
        self
    }

    // ------------------------------------------------------------ verbs

    /// Which columns to return, as `"*"` or `"id,title,author(name)"`. After an
    /// insert, update, upsert or delete it picks the columns of the returned rows.
    /// Spaces and line breaks are left out, but for those in double quotes.
    pub fn select(mut self, columns: &str) -> QueryBuilder {
        self.set_query("select", without_spaces(columns));
        self
    }

    /// Inserts one row (an object) or several (an array of objects). The new
    /// rows are returned.
    pub fn insert(mut self, rows: Json) -> QueryBuilder {
        self.set_columns(&rows);
        self.method = Method::Post;
        self.body = Some(rows);
        self.prefer.push("return=representation".to_string());
        self
    }

    /// Inserts, or updates rows whose primary key already exists.
    pub fn upsert(mut self, rows: Json) -> QueryBuilder {
        self.set_columns(&rows);
        self.method = Method::Post;
        self.body = Some(rows);
        self.prefer.push("return=representation".to_string());
        self.prefer.push("resolution=merge-duplicates".to_string());
        self
    }

    /// Like [`QueryBuilder::upsert`], matching on other unique columns, as `"email"`.
    pub fn upsert_on_conflict(mut self, rows: Json, columns: &str) -> QueryBuilder {
        self.set_query("on_conflict", columns.to_string());
        self.upsert(rows)
    }

    /// After [`QueryBuilder::upsert`]: leaves rows that already exist as they
    /// are, instead of updating them. Only the inserted rows are returned.
    pub fn ignore_duplicates(mut self) -> QueryBuilder {
        self.prefer.retain(|each| !each.starts_with("resolution="));
        self.prefer.push("resolution=ignore-duplicates".to_string());
        self
    }

    /// Updates the rows that the filters select. Add a filter, or every row changes.
    pub fn update(mut self, values: Json) -> QueryBuilder {
        self.method = Method::Patch;
        self.body = Some(values);
        self.prefer.push("return=representation".to_string());
        self
    }

    /// Deletes the rows that the filters select, and returns them. Add a filter,
    /// or every row goes.
    pub fn delete(mut self) -> QueryBuilder {
        self.method = Method::Delete;
        self.body = None;
        self.prefer.push("return=representation".to_string());
        self
    }

    // ------------------------------------------------------------ filters

    /// Any PostgREST filter, as `filter("age", "gte", "18")`.
    pub fn filter(self, column: &str, operator: &str, value: &str) -> QueryBuilder {
        self.add_query(column, format!("{}.{}", operator, value))
    }

    pub fn eq(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "eq", value)
    }

    /// An `eq` for each pair, as `match_columns(&[("city", "Oslo"), ("active", "true")])`.
    pub fn match_columns(mut self, pairs: &[(&str, &str)]) -> QueryBuilder {
        for pair in pairs.iter() {
            self = self.eq(pair.0, pair.1);
        }
        self
    }

    pub fn neq(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "neq", value)
    }

    pub fn gt(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "gt", value)
    }

    pub fn gte(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "gte", value)
    }

    pub fn lt(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "lt", value)
    }

    pub fn lte(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "lte", value)
    }

    /// SQL `LIKE`; `%` is the wildcard, as `like("title", "%milk%")`.
    pub fn like(self, column: &str, pattern: &str) -> QueryBuilder {
        self.filter(column, "like", pattern)
    }

    /// Case-insensitive `LIKE`.
    pub fn ilike(self, column: &str, pattern: &str) -> QueryBuilder {
        self.filter(column, "ilike", pattern)
    }

    /// `IS`, for `"null"`, `"true"`, `"false"` or `"unknown"`.
    pub fn is(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "is", value)
    }

    /// `IN (...)`. Values with commas, parentheses, quotes or spaces are quoted.
    pub fn in_list(self, column: &str, values: &[&str]) -> QueryBuilder {
        let mut list = String::from("(");
        let mut first = true;
        for value in values.iter() {
            if !first {
                list.push(',');
            }
            first = false;
            list.push_str(quote_list_value(*value).as_str());
        }
        list.push(')');
        self.filter(column, "in", list.as_str())
    }

    /// Negates a filter, as `not("status", "eq", "done")`.
    pub fn not(self, column: &str, operator: &str, value: &str) -> QueryBuilder {
        self.add_query(column, format!("not.{}.{}", operator, value))
    }

    /// Any of several filters, in PostgREST's syntax, as `or("age.lt.18,age.gt.65")`.
    pub fn or(self, filters: &str) -> QueryBuilder {
        self.add_query("or", format!("({})", filters))
    }

    /// Like [`QueryBuilder::or`], on the columns of an embedded table.
    pub fn or_foreign(self, table: &str, filters: &str) -> QueryBuilder {
        let key = format!("{}.or", table);
        self.add_query(key.as_str(), format!("({})", filters))
    }

    /// Array or JSON column contains these values, as `contains("tags", "{a,b}")`.
    pub fn contains(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "cs", value)
    }

    /// Array or range column is contained by these values, as `contained_by("tags", "{a,b,c}")`.
    pub fn contained_by(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "cd", value)
    }

    /// Array or range column shares an element with these, as `overlaps("tags", "{a,b}")`.
    pub fn overlaps(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "ov", value)
    }

    /// Full-text search with `websearch_to_tsquery`.
    pub fn text_search(self, column: &str, query: &str) -> QueryBuilder {
        self.filter(column, "wfts", query)
    }

    /// `column` matches any of the patterns (`like(any)`).
    pub fn like_any_of(self, column: &str, patterns: &[&str]) -> QueryBuilder {
        let list = pattern_list(patterns);
        self.filter(column, "like(any)", list.as_str())
    }

    /// `column` matches all of the patterns (`like(all)`).
    pub fn like_all_of(self, column: &str, patterns: &[&str]) -> QueryBuilder {
        let list = pattern_list(patterns);
        self.filter(column, "like(all)", list.as_str())
    }

    pub fn ilike_any_of(self, column: &str, patterns: &[&str]) -> QueryBuilder {
        let list = pattern_list(patterns);
        self.filter(column, "ilike(any)", list.as_str())
    }

    pub fn ilike_all_of(self, column: &str, patterns: &[&str]) -> QueryBuilder {
        let list = pattern_list(patterns);
        self.filter(column, "ilike(all)", list.as_str())
    }

    /// `column` matches a POSIX regular expression (`~`).
    pub fn matches_regex(self, column: &str, pattern: &str) -> QueryBuilder {
        self.filter(column, "match", pattern)
    }

    /// Like [`QueryBuilder::matches_regex`], in any case (`~*`).
    pub fn matches_regex_any_case(self, column: &str, pattern: &str) -> QueryBuilder {
        self.filter(column, "imatch", pattern)
    }

    /// `IS DISTINCT FROM`: like `neq`, but `null` counts as a value.
    pub fn is_distinct(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "isdistinct", value)
    }

    /// A range column is strictly left of `range`, as `"[1,10)"`.
    pub fn range_lt(self, column: &str, range: &str) -> QueryBuilder {
        self.filter(column, "sl", range)
    }

    /// A range column is strictly right of `range`.
    pub fn range_gt(self, column: &str, range: &str) -> QueryBuilder {
        self.filter(column, "sr", range)
    }

    /// A range column doesn't extend left of `range`.
    pub fn range_gte(self, column: &str, range: &str) -> QueryBuilder {
        self.filter(column, "nxl", range)
    }

    /// A range column doesn't extend right of `range`.
    pub fn range_lte(self, column: &str, range: &str) -> QueryBuilder {
        self.filter(column, "nxr", range)
    }

    pub fn range_adjacent(self, column: &str, range: &str) -> QueryBuilder {
        self.filter(column, "adj", range)
    }

    /// Full-text search with a chosen parser: `kind` is `"fts"` (to_tsquery),
    /// `"plfts"` (plain), `"phfts"` (phrase) or `"wfts"` (websearch), and
    /// `config` a text search configuration such as `"english"`.
    pub fn text_search_with(
        self,
        column: &str,
        query: &str,
        kind: &str,
        config: Option<&str>,
    ) -> QueryBuilder {
        let operator = match config {
            Some(config) => format!("{}({})", kind, config),
            None => kind.to_string(),
        };
        self.filter(column, operator.as_str(), query)
    }

    // ------------------------------------------------------------ modifiers

    /// Sorts by a column with nulls first or last.
    pub fn order_nulls(self, column: &str, ascending: bool, nulls_first: bool) -> QueryBuilder {
        let term = format!(
            "{}.{}.{}",
            column,
            if ascending { "asc" } else { "desc" },
            if nulls_first {
                "nullsfirst"
            } else {
                "nullslast"
            }
        );
        self.order_term("order", term)
    }

    /// Sorts the rows of an embedded table, as with
    /// `select("title, comments(body)")` and
    /// `order_foreign("comments", "created_at", false)`.
    pub fn order_foreign(self, table: &str, column: &str, ascending: bool) -> QueryBuilder {
        let key = format!("{}.order", table);
        let term = format!("{}.{}", column, if ascending { "asc" } else { "desc" });
        self.order_term(key.as_str(), term)
    }

    /// Limits the rows of an embedded table.
    pub fn limit_foreign(mut self, table: &str, count: u64) -> QueryBuilder {
        let key = format!("{}.limit", table);
        self.set_query(key.as_str(), count.to_string());
        self
    }

    fn order_term(mut self, key: &str, term: String) -> QueryBuilder {
        for pair in self.query.iter_mut() {
            if pair.0.as_str() == key {
                pair.1.push(',');
                pair.1.push_str(term.as_str());
                return self;
            }
        }
        self.query.push((key.to_string(), term));
        self
    }

    /// Sorts by a column. Calling it again adds a tiebreaker.
    pub fn order(self, column: &str, ascending: bool) -> QueryBuilder {
        let term = format!("{}.{}", column, if ascending { "asc" } else { "desc" });
        self.order_term("order", term)
    }

    pub fn limit(mut self, count: u64) -> QueryBuilder {
        self.set_query("limit", count.to_string());
        self
    }

    pub fn offset(mut self, count: u64) -> QueryBuilder {
        self.set_query("offset", count.to_string());
        self
    }

    /// Rows `from` to `to`, both included and counted from 0.
    pub fn range(self, from: u64, to: u64) -> QueryBuilder {
        let count = if to >= from {
            (to - from).saturating_add(1)
        } else {
            0
        };
        self.offset(from).limit(count)
    }

    /// Expects exactly one row, and returns it as an object, not an array.
    /// PostgREST answers 406 if there are none or several.
    pub fn single(mut self) -> QueryBuilder {
        self.single = true;
        self
    }

    /// Expects at most one row: returns it as an object, or `null` if there is
    /// none. Several rows are an error.
    pub fn maybe_single(mut self) -> QueryBuilder {
        self.maybe_single = true;
        self
    }

    /// Sends a `HEAD` request, so no rows come back. With
    /// [`QueryBuilder::count_exact`], it counts rows cheaply:
    /// `client.from("todos").count_exact().head().execute_with_count()?.1`.
    pub fn head(mut self) -> QueryBuilder {
        self.method = Method::Head;
        self.body = None;
        self
    }

    /// For an insert, update, upsert or delete: return nothing instead of the
    /// changed rows. That is faster, and needs no `SELECT` permission.
    pub fn returning_minimal(mut self) -> QueryBuilder {
        self.minimal = true;
        self
    }

    /// Leaves columns that are `null` out of the returned rows, for smaller
    /// responses. Not with [`QueryBuilder::csv`].
    pub fn strip_nulls(mut self) -> QueryBuilder {
        self.strip_nulls = true;
        self
    }

    /// Makes an update or a delete fail, and change nothing, if it would
    /// change more than `rows` rows. Needs PostgREST 13.
    pub fn max_affected(mut self, rows: u64) -> QueryBuilder {
        self.prefer
            .retain(|each| each != "handling=strict" && !each.starts_with("max-affected="));
        self.prefer.push("handling=strict".to_string());
        self.prefer.push(format!("max-affected={}", rows));
        self
    }

    /// Asks for the rows as CSV, for [`QueryBuilder::execute_text`].
    pub fn csv(mut self) -> QueryBuilder {
        self.csv = true;
        self
    }

    /// Asks PostgREST to count every matching row, for
    /// [`QueryBuilder::execute_with_count`].
    pub fn count_exact(mut self) -> QueryBuilder {
        self.counted = true;
        self.count_kind = "exact";
        self
    }

    /// A fast count from Postgres' statistics, which may be off.
    pub fn count_planned(mut self) -> QueryBuilder {
        self.counted = true;
        self.count_kind = "planned";
        self
    }

    /// Exact for small results, planned past PostgREST's `db-max-rows`.
    pub fn count_estimated(mut self) -> QueryBuilder {
        self.counted = true;
        self.count_kind = "estimated";
        self
    }

    /// In a bulk insert or upsert, fill missing keys with column defaults
    /// instead of `null`.
    pub fn default_to_null(mut self, on: bool) -> QueryBuilder {
        self.prefer.retain(|each| !each.starts_with("missing="));
        if !on {
            self.prefer.push("missing=default".to_string());
        }
        self
    }

    /// Runs the write and then rolls it back, to try it out. The server must
    /// allow it (`db-tx-end = commit-allow-override`).
    pub fn rollback(mut self) -> QueryBuilder {
        self.prefer.push("tx=rollback".to_string());
        self
    }

    /// Asks for the query plan instead of the rows. The server must enable
    /// `db-plan-enabled`.
    pub fn explain(mut self, analyze: bool) -> QueryBuilder {
        let mut accept = "application/vnd.pgrst.plan+json".to_string();
        if analyze {
            accept.push_str("; options=analyze");
        }
        self.accept = Some(accept);
        self
    }

    /// Lets another thread stop the query with [`CancelToken::cancel`].
    pub fn cancel_with(mut self, token: &CancelToken) -> QueryBuilder {
        self.cancel = Some(token.clone());
        self
    }

    /// Uses another exposed schema than `public`.
    pub fn schema(mut self, name: &str) -> QueryBuilder {
        self.schema = Some(name.to_string());
        self
    }

    // ------------------------------------------------------------ running

    /// The HTTP request that `execute` would send.
    pub fn build(&self) -> Request {
        let mut path = format!("/rest/v1/{}", self.path);
        if !self.query.is_empty() {
            path.push('?');
            path.push_str(query_string(&self.query).as_str());
        }
        let mut request = self.client.request(self.method, path.as_str());

        let mut prefer = self.prefer.clone();
        if self.minimal {
            for each in prefer.iter_mut() {
                if each.as_str() == "return=representation" {
                    *each = "return=minimal".to_string();
                }
            }
        }
        if self.counted {
            prefer.push(format!("count={}", self.count_kind));
        }
        if !prefer.is_empty() {
            request.set_header("Prefer", prefer.join(",").as_str());
        }
        if let Some(accept) = &self.accept {
            request.set_header("Accept", accept.as_str());
        } else if self.single && self.strip_nulls {
            request.set_header("Accept", "application/vnd.pgrst.object+json;nulls=stripped");
        } else if self.single {
            request.set_header("Accept", "application/vnd.pgrst.object+json");
        } else if self.csv {
            request.set_header("Accept", "text/csv");
        } else if self.strip_nulls {
            request.set_header("Accept", "application/vnd.pgrst.array+json;nulls=stripped");
        }
        let schema = match &self.schema {
            Some(schema) => Some(schema.clone()),
            None => self.client.options().schema.clone(),
        };
        if let Some(schema) = &schema {
            let header = if self.method == Method::Get || self.method == Method::Head {
                "Accept-Profile"
            } else {
                "Content-Profile"
            };
            request.set_header(header, schema.as_str());
        }
        request.cancel = self.cancel.clone();
        match &self.body {
            Some(body) => request.json(body),
            None => request,
        }
    }

    /// Runs the query and returns the rows (or the row, after `single` or
    /// `maybe_single`).
    pub fn execute(&self) -> Result<Json> {
        let response = self.client.execute(self.build())?.error_for_status()?;
        self.shape(response.json()?)
    }

    /// Runs the query and reads the result as `T`, such as `Vec<Todo>`, or
    /// `Todo` after `single`, or `Option<Todo>` after `maybe_single`.
    pub fn execute_as<T: FromJson>(&self) -> Result<T> {
        T::from_json(&self.execute()?)
    }

    /// Runs the query and also returns the total count, after `count_exact`.
    pub fn execute_with_count(&self) -> Result<(Json, Option<u64>)> {
        let response = self.client.execute(self.build())?.error_for_status()?;
        let count = match response.header("Content-Range") {
            Some(range) => parse_count(range)?,
            None => None,
        };
        Ok((self.shape(response.json()?)?, count))
    }

    /// Runs the query and returns the body as text, as after `csv`.
    pub fn execute_text(&self) -> Result<String> {
        self.client
            .execute(self.build())?
            .error_for_status()?
            .text()
    }

    /// Applies `maybe_single` to the rows that came back.
    fn shape(&self, rows: Json) -> Result<Json> {
        if !self.maybe_single {
            return Ok(rows);
        }
        match rows {
            Json::Array(mut items) => {
                if items.len() > 1 {
                    // The same error that PostgREST gives for `single`.
                    return Err(Error::Api(Box::new(ApiError {
                        status: 406,
                        code: Some("PGRST116".to_string()),
                        message: format!("expected at most one row, got {}", items.len()),
                        details: None,
                        hint: None,
                        body: String::new(),
                    })));
                }
                Ok(items.pop().unwrap_or(Json::Null))
            }
            other => Ok(other),
        }
    }
}

/// The total in a `Content-Range` such as `0-9/42` or `*/0`. `*` means unknown.
fn parse_count(range: &str) -> Result<Option<u64>> {
    match range.rfind('/') {
        Some(slash) => {
            let total = &range[slash + 1..];
            if total == "*" {
                Ok(None)
            } else {
                match total.parse::<u64>() {
                    Ok(total) => Ok(Some(total)),
                    Err(_) => Err(Error::Protocol(format!("a bad Content-Range: {}", range))),
                }
            }
        }
        None => Err(Error::Protocol(format!("a bad Content-Range: {}", range))),
    }
}

/// Quotes a value for an `in.(...)` list if PostgREST would misread it.
fn quote_list_value(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value.chars().any(|c| {
            c == ','
                || c == '('
                || c == ')'
                || c == '"'
                || c == '\\'
                || c == ' '
                || c == '.'
                || c == ':'
        });
    if !needs_quotes {
        return value.to_string();
    }
    let mut out = String::from("\"");
    for c in value.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> Client {
        Client::new("http://localhost:54321", "anon").unwrap()
    }

    #[test]
    fn builds_advanced_operations() {
        let request = client()
            .from("posts")
            .select("title,comments(body)")
            .like_any_of("title", &["a%", "b\"c%"])
            .is_distinct("status", "null")
            .range_lt("during", "[1,5)")
            .text_search_with("body", "cat & dog", "plfts", Some("english"))
            .order_nulls("rank", false, true)
            .order_foreign("comments", "created_at", false)
            .limit_foreign("comments", 3)
            .count_planned()
            .build();
        assert_eq!(
            request.url,
            "http://localhost:54321/rest/v1/posts?select=title%2Ccomments%28body%29\
             &title=like%28any%29.%7B%22a%25%22%2C%22b%5C%22c%25%22%7D\
             &status=isdistinct.null&during=sl.%5B1%2C5%29\
             &body=plfts%28english%29.cat%20%26%20dog&order=rank.desc.nullsfirst\
             &comments.order=created_at.desc&comments.limit=3"
        );
        assert_eq!(request.header_value("Prefer"), Some("count=planned"));

        let request = client()
            .from("posts")
            .insert(
                Json::array()
                    .push(Json::object().set("a", 1))
                    .push(Json::object().set("a", 2).set("b", 3)),
            )
            .default_to_null(false)
            .rollback()
            .build();
        assert_eq!(
            request.header_value("Prefer"),
            Some("return=representation,missing=default,tx=rollback")
        );
        assert_eq!(
            request.url,
            "http://localhost:54321/rest/v1/posts?columns=%22a%22%2C%22b%22"
        );

        let request = client().from("posts").select("*").explain(true).build();
        assert_eq!(
            request.header_value("Accept"),
            Some("application/vnd.pgrst.plan+json; options=analyze")
        );
    }

    #[test]
    fn builds_the_newer_operations() {
        // Spaces go, but not the ones in a quoted name.
        let request = client()
            .from("posts")
            .select("id,\n  title,  author:users(\"full name\")")
            .or_foreign("author", "age.lt.18,age.gt.65")
            .ilike_all_of("title", &["%a%", "%b%"])
            .matches_regex("slug", "^a+$")
            .matches_regex_any_case("slug", "z$")
            .strip_nulls()
            .build();
        assert_eq!(
            request.url,
            format!(
                "http://localhost:54321/rest/v1/posts?{}",
                query_string(
                    &[
                        ("select", "id,title,author:users(\"full name\")"),
                        ("author.or", "(age.lt.18,age.gt.65)"),
                        ("title", "ilike(all).{\"%a%\",\"%b%\"}"),
                        ("slug", "match.^a+$"),
                        ("slug", "imatch.z$"),
                    ]
                    .map(|pair| (pair.0.to_string(), pair.1.to_string()))
                )
            )
        );
        assert_eq!(
            request.header_value("Accept"),
            Some("application/vnd.pgrst.array+json;nulls=stripped")
        );

        let row = Json::object().set("id", 1);
        let request = client()
            .from("posts")
            .upsert(row.clone())
            .ignore_duplicates()
            .build();
        assert_eq!(
            request.header_value("Prefer"),
            Some("return=representation,resolution=ignore-duplicates")
        );
        // In either order.
        let request = client()
            .from("posts")
            .returning_minimal()
            .insert(row)
            .build();
        assert_eq!(request.header_value("Prefer"), Some("return=minimal"));
        let request = client()
            .from("posts")
            .delete()
            .eq("id", "1")
            .max_affected(5)
            .max_affected(1)
            .build();
        assert_eq!(
            request.header_value("Prefer"),
            Some("return=representation,handling=strict,max-affected=1")
        );
    }

    #[test]
    fn calls_read_only_functions_with_get() {
        let request = client()
            .rpc_get(
                "search",
                &Json::object()
                    .set("term", "a b")
                    .set("limit", 5)
                    .set("skip", Json::Null)
                    .set("tags", Json::array().push("x\"y").push("line\nbreak"))
                    .set("ids", Json::array().push(1).push(2))
                    .set("options", Json::object().set("deep", true)),
            )
            .build();
        assert_eq!(request.method, Method::Get);
        assert!(request.body.is_empty());
        assert_eq!(
            request.url,
            format!(
                "http://localhost:54321/rest/v1/rpc/search?{}",
                query_string(
                    &[
                        ("term", "a b"),
                        ("limit", "5"),
                        ("tags", "{\"x\\\"y\",\"line\nbreak\"}"),
                        ("ids", "{1,2}"),
                        ("options", "{\"deep\":true}"),
                    ]
                    .map(|pair| (pair.0.to_string(), pair.1.to_string()))
                )
            )
        );
    }

    #[test]
    fn builds_a_select() {
        let request = client()
            .from("todos")
            .select("id,title")
            .eq("done", "false")
            .gte("priority", "2")
            .order("priority", false)
            .order("id", true)
            .limit(10)
            .build();
        assert_eq!(request.method, Method::Get);
        assert_eq!(
            request.url,
            "http://localhost:54321/rest/v1/todos?select=id%2Ctitle&done=eq.false&priority=gte.2&order=priority.desc%2Cid.asc&limit=10"
        );
        assert_eq!(request.header_value("Prefer"), None);
        assert!(request.body.is_empty());
    }

    #[test]
    fn builds_an_insert_that_returns_columns() {
        let request = client()
            .from("todos")
            .insert(Json::object().set("title", "Buy milk"))
            .select("id")
            .build();
        assert_eq!(request.method, Method::Post);
        assert_eq!(
            request.url,
            "http://localhost:54321/rest/v1/todos?select=id"
        );
        assert_eq!(
            request.header_value("Prefer"),
            Some("return=representation")
        );
        assert_eq!(
            request.header_value("Content-Type"),
            Some("application/json")
        );
        assert_eq!(request.body, b"{\"title\":\"Buy milk\"}".to_vec());
    }

    #[test]
    fn builds_upsert_update_and_delete() {
        let upsert = client()
            .from("users")
            .upsert_on_conflict(Json::object().set("email", "a@b.c"), "email")
            .build();
        assert_eq!(
            upsert.url,
            "http://localhost:54321/rest/v1/users?on_conflict=email"
        );
        assert_eq!(
            upsert.header_value("Prefer"),
            Some("return=representation,resolution=merge-duplicates")
        );

        let update = client()
            .from("todos")
            .update(Json::object().set("done", true))
            .eq("id", "7")
            .build();
        assert_eq!(update.method, Method::Patch);
        assert_eq!(update.url, "http://localhost:54321/rest/v1/todos?id=eq.7");

        let delete = client()
            .from("todos")
            .delete()
            .in_list("id", &["1", "2"])
            .build();
        assert_eq!(delete.method, Method::Delete);
        assert_eq!(
            delete.url,
            "http://localhost:54321/rest/v1/todos?id=in.%281%2C2%29"
        );
    }

    #[test]
    fn builds_rpc_single_count_and_schema() {
        let request = client()
            .rpc("add_numbers", Json::object().set("a", 1).set("b", 2))
            .schema("api")
            .build();
        assert_eq!(request.method, Method::Post);
        assert_eq!(
            request.url,
            "http://localhost:54321/rest/v1/rpc/add_numbers"
        );
        assert_eq!(request.header_value("Content-Profile"), Some("api"));
        assert_eq!(request.body, b"{\"a\":1,\"b\":2}".to_vec());

        let request = client()
            .from("todos")
            .select("*")
            .eq("id", "1")
            .single()
            .count_exact()
            .build();
        assert_eq!(
            request.header_value("Accept"),
            Some("application/vnd.pgrst.object+json")
        );
        assert_eq!(request.header_value("Prefer"), Some("count=exact"));
    }

    #[test]
    fn builds_other_filters() {
        let request = client()
            .from("people")
            .not("status", "eq", "gone")
            .or("age.lt.18,age.gt.65")
            .ilike("name", "%ann%")
            .is("deleted_at", "null")
            .range(20, 29)
            .build();
        assert_eq!(
            request.url,
            "http://localhost:54321/rest/v1/people?status=not.eq.gone&or=%28age.lt.18%2Cage.gt.65%29&name=ilike.%25ann%25&deleted_at=is.null&offset=20&limit=10"
        );
    }

    #[test]
    fn builds_newer_modifiers() {
        let client = Client::with_options(
            "http://localhost:54321",
            "anon",
            crate::ClientOptions::default().schema("api"),
        )
        .unwrap();
        let request = client
            .from("todos")
            .match_columns(&[("city", "Oslo"), ("active", "true")])
            .overlaps("tags", "{a,b}")
            .contained_by("tags", "{a,b,c}")
            .count_exact()
            .head()
            .build();
        assert_eq!(request.method, Method::Head);
        assert_eq!(
            request.url,
            "http://localhost:54321/rest/v1/todos?city=eq.Oslo&active=eq.true&tags=ov.%7Ba%2Cb%7D&tags=cd.%7Ba%2Cb%2Cc%7D"
        );
        assert_eq!(request.header_value("Accept-Profile"), Some("api"));

        let request = client
            .from("todos")
            .insert(Json::object())
            .returning_minimal()
            .build();
        assert_eq!(request.header_value("Prefer"), Some("return=minimal"));
        assert_eq!(request.header_value("Content-Profile"), Some("api"));

        let request = client.from("todos").select("*").csv().build();
        assert_eq!(request.header_value("Accept"), Some("text/csv"));
    }

    #[test]
    fn shapes_maybe_single() {
        let query = client().from("todos").maybe_single();
        assert_eq!(query.shape(Json::array()).unwrap(), Json::Null);
        let one = Json::array().push(Json::object().set("id", 1));
        assert_eq!(query.shape(one).unwrap(), Json::object().set("id", 1));
        let two = Json::array().push(Json::Null).push(Json::Null);
        assert!(query.shape(two).is_err());
    }

    #[test]
    fn quotes_list_values() {
        assert_eq!(quote_list_value("plain"), "plain");
        assert_eq!(quote_list_value("a,b"), "\"a,b\"");
        assert_eq!(quote_list_value("say \"hi\""), "\"say \\\"hi\\\"\"");
    }

    #[test]
    fn parses_counts() {
        assert_eq!(parse_count("0-9/42").unwrap(), Some(42));
        assert_eq!(parse_count("*/0").unwrap(), Some(0));
        assert_eq!(parse_count("0-9/*").unwrap(), None);
        assert!(parse_count("nonsense").is_err());
    }
}
