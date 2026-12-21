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
use crate::error::{Error, Result};
use crate::http::{Method, Request};
use crate::json::Json;
use crate::url::{encode_component, query_string};

#[derive(Debug, Clone, PartialEq)]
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
    counted: bool,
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
            counted: false,
        }
    }

    pub(crate) fn rpc(client: Client, function: &str, params: Json) -> QueryBuilder {
        let mut builder = QueryBuilder::table(client, function);
        builder.path = format!("rpc/{}", encode_component(function));
        builder.method = Method::Post;
        builder.body = Some(params);
        builder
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
    pub fn select(mut self, columns: &str) -> QueryBuilder {
        self.set_query("select", columns.to_string());
        self
    }

    /// Inserts one row (an object) or several (an array of objects). The new
    /// rows are returned.
    pub fn insert(mut self, rows: Json) -> QueryBuilder {
        self.method = Method::Post;
        self.body = Some(rows);
        self.prefer.push("return=representation".to_string());
        self
    }

    /// Inserts, or updates rows whose primary key already exists.
    pub fn upsert(mut self, rows: Json) -> QueryBuilder {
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

    /// Array or JSON column contains these values, as `contains("tags", "{a,b}")`.
    pub fn contains(self, column: &str, value: &str) -> QueryBuilder {
        self.filter(column, "cs", value)
    }

    /// Full-text search with `websearch_to_tsquery`.
    pub fn text_search(self, column: &str, query: &str) -> QueryBuilder {
        self.filter(column, "wfts", query)
    }

    // ------------------------------------------------------------ modifiers

    /// Sorts by a column. Calling it again adds a tiebreaker.
    pub fn order(mut self, column: &str, ascending: bool) -> QueryBuilder {
        let term = format!("{}.{}", column, if ascending { "asc" } else { "desc" });
        let mut merged = false;
        for pair in self.query.iter_mut() {
            if pair.0.as_str() == "order" {
                pair.1.push(',');
                pair.1.push_str(term.as_str());
                merged = true;
            }
        }
        if !merged {
            self.query.push(("order".to_string(), term));
        }
        self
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

    /// Asks PostgREST to count every matching row, for
    /// [`QueryBuilder::execute_with_count`].
    pub fn count_exact(mut self) -> QueryBuilder {
        self.counted = true;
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
        if self.counted {
            prefer.push("count=exact".to_string());
        }
        if !prefer.is_empty() {
            request.set_header("Prefer", prefer.join(",").as_str());
        }
        if self.single {
            request.set_header("Accept", "application/vnd.pgrst.object+json");
        }
        if let Some(schema) = &self.schema {
            let header = if self.method == Method::Get || self.method == Method::Head {
                "Accept-Profile"
            } else {
                "Content-Profile"
            };
            request.set_header(header, schema.as_str());
        }
        match &self.body {
            Some(body) => request.json(body),
            None => request,
        }
    }

    /// Runs the query and returns the rows (or the row, after `single`).
    pub fn execute(&self) -> Result<Json> {
        let response = self.build().send()?.error_for_status()?;
        response.json()
    }

    /// Runs the query and also returns the total count, after `count_exact`.
    pub fn execute_with_count(&self) -> Result<(Json, Option<u64>)> {
        let response = self.build().send()?.error_for_status()?;
        let count = match response.header("Content-Range") {
            Some(range) => parse_count(range)?,
            None => None,
        };
        Ok((response.json()?, count))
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
