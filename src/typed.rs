//! Typed queries: rows as your own structs instead of [`Json`].
//!
//! Implement [`Table`] (or generate it with [`crate::codegen`]), then:
//!
//! ```ignore
//! let todos: Vec<Todo> = client.table::<Todo>().eq("done", "false").order("id", true).execute()?;
//! let added: Vec<Todo> = client.table::<Todo>().insert(&[new_todo])?;
//! ```

use crate::client::Client;
use crate::error::Result;
use crate::json::{FromJson, Json, ToJson};
use crate::postgrest::QueryBuilder;
use std::marker::PhantomData;

/// A table or view whose rows are `Self`.
pub trait Table: FromJson + ToJson {
    /// The table's name in the database.
    const NAME: &'static str;
    /// What an insert takes: like `Self`, with columns that have defaults
    /// (such as identity keys) optional. Use `Self` if there are none.
    type Insert: ToJson;
}

/// A query whose rows are `T`. Filters and modifiers are those of
/// [`QueryBuilder`]; use [`TypedQuery::with`] for any that isn't here.
#[derive(Debug, Clone)]
pub struct TypedQuery<T: Table> {
    query: QueryBuilder,
    rows: PhantomData<T>,
}

fn json_list<T: ToJson>(rows: &[T]) -> Json {
    let mut list = Json::array();
    for row in rows.iter() {
        list = list.push(row.to_json());
    }
    list
}

impl<T: Table> TypedQuery<T> {
    pub(crate) fn new(client: &Client) -> TypedQuery<T> {
        TypedQuery {
            query: client.from(T::NAME),
            rows: PhantomData,
        }
    }

    /// Changes the underlying query, as `.with(|q| q.text_search("body", "cat"))`.
    pub fn with<F: FnOnce(QueryBuilder) -> QueryBuilder>(self, change: F) -> TypedQuery<T> {
        TypedQuery {
            query: change(self.query),
            rows: PhantomData,
        }
    }

    pub fn select(self, columns: &str) -> TypedQuery<T> {
        self.with(|query| query.select(columns))
    }

    pub fn filter(self, column: &str, operator: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.filter(column, operator, value))
    }

    pub fn eq(self, column: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.eq(column, value))
    }

    pub fn neq(self, column: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.neq(column, value))
    }

    pub fn gt(self, column: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.gt(column, value))
    }

    pub fn gte(self, column: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.gte(column, value))
    }

    pub fn lt(self, column: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.lt(column, value))
    }

    pub fn lte(self, column: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.lte(column, value))
    }

    /// `IS`, for `"null"`, `"true"`, `"false"` or `"unknown"`.
    pub fn is(self, column: &str, value: &str) -> TypedQuery<T> {
        self.with(|query| query.is(column, value))
    }

    pub fn in_list(self, column: &str, values: &[&str]) -> TypedQuery<T> {
        self.with(|query| query.in_list(column, values))
    }

    pub fn ilike(self, column: &str, pattern: &str) -> TypedQuery<T> {
        self.with(|query| query.ilike(column, pattern))
    }

    pub fn order(self, column: &str, ascending: bool) -> TypedQuery<T> {
        self.with(|query| query.order(column, ascending))
    }

    pub fn limit(self, count: u64) -> TypedQuery<T> {
        self.with(|query| query.limit(count))
    }

    pub fn range(self, from: u64, to: u64) -> TypedQuery<T> {
        self.with(|query| query.range(from, to))
    }

    /// The matching rows.
    pub fn execute(&self) -> Result<Vec<T>> {
        self.query.execute_as::<Vec<T>>()
    }

    /// The rows and the total count of matches, for paging.
    pub fn execute_page(&self) -> Result<(Vec<T>, Option<u64>)> {
        let (rows, count) = self.query.clone().count_exact().execute_with_count()?;
        Ok((Vec::<T>::from_json(&rows)?, count))
    }

    /// Exactly one row, or an error.
    pub fn single(&self) -> Result<T> {
        self.query.clone().single().execute_as::<T>()
    }

    /// One row or none.
    pub fn maybe_single(&self) -> Result<Option<T>> {
        self.query.clone().maybe_single().execute_as::<Option<T>>()
    }

    /// Inserts rows (one request), returning them as stored.
    pub fn insert(&self, rows: &[T::Insert]) -> Result<Vec<T>> {
        self.query
            .clone()
            .insert(json_list(rows))
            .default_to_null(false)
            .execute_as::<Vec<T>>()
    }

    /// Inserts or updates rows by primary key, or by `on_conflict` columns.
    pub fn upsert(&self, rows: &[T::Insert], on_conflict: Option<&str>) -> Result<Vec<T>> {
        let query = match on_conflict {
            Some(columns) => self
                .query
                .clone()
                .upsert_on_conflict(json_list(rows), columns),
            None => self.query.clone().upsert(json_list(rows)),
        };
        query.default_to_null(false).execute_as::<Vec<T>>()
    }

    /// Sets `values` on the filtered rows, returning them.
    pub fn update(&self, values: Json) -> Result<Vec<T>> {
        self.query.clone().update(values).execute_as::<Vec<T>>()
    }

    /// Deletes the filtered rows, returning them.
    pub fn delete(&self) -> Result<Vec<T>> {
        self.query.clone().delete().execute_as::<Vec<T>>()
    }
}
