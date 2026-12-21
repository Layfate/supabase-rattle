//! A small JSON value, parser and writer.
//!
//! Rattle has no procedural macros, so there is no serde: you build a [`Json`]
//! with [`Json::object`] and [`Json::set`], and read one with [`Json::get`] and
//! the `as_*` accessors.
//!
//! Numbers keep their text, so a Postgres `bigint` or `numeric` survives a
//! round trip exactly. Objects keep their keys in order.

use crate::error::{Error, Result};
use std::fmt;

/// How deeply arrays and objects may nest. A stack overflow kills a Rattle
/// process with no message, so the parser refuses deeper input instead.
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// The number's text, exactly as JSON writes it.
    Number(String),
    String(String),
    Array(Vec<Json>),
    /// Keys in their original order.
    Object(Vec<(String, Json)>),
}

impl Json {
    /// An empty object, to fill with [`Json::set`].
    pub fn object() -> Json {
        Json::Object(Vec::new())
    }

    /// An empty array, to fill with [`Json::push`].
    pub fn array() -> Json {
        Json::Array(Vec::new())
    }

    /// Sets `key` in an object, replacing any earlier value. On anything but
    /// an object it returns the value unchanged.
    pub fn set<V: Into<Json>>(self, key: &str, value: V) -> Json {
        match self {
            Json::Object(mut fields) => {
                let value = value.into();
                let mut found = false;
                for field in fields.iter_mut() {
                    if field.0.as_str() == key {
                        field.1 = value.clone();
                        found = true;
                    }
                }
                if !found {
                    fields.push((key.to_string(), value));
                }
                Json::Object(fields)
            }
            other => other,
        }
    }

    /// Appends to an array. On anything but an array it returns the value
    /// unchanged.
    pub fn push<V: Into<Json>>(self, value: V) -> Json {
        match self {
            Json::Array(mut items) => {
                items.push(value.into());
                Json::Array(items)
            }
            other => other,
        }
    }

    /// An object's field.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => {
                for field in fields.iter() {
                    if field.0.as_str() == key {
                        return Some(&field.1);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// An array's element.
    pub fn at(&self, index: usize) -> Option<&Json> {
        match self {
            Json::Array(items) => items.get(index),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The number as an `i64`, if it is an integer that fits.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Number(text) => text.as_str().parse::<i64>().ok(),
            _ => None,
        }
    }

    /// The number as a `u64`, if it is a non-negative integer that fits.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Number(text) => text.as_str().parse::<u64>().ok(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Number(text) => text.as_str().parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Vec<(String, Json)>> {
        match self {
            Json::Object(fields) => Some(fields),
            _ => None,
        }
    }

    /// A field's text, or `None` if it is missing or not a string.
    pub fn str_field(&self, key: &str) -> Option<String> {
        match self.get(key) {
            Some(value) => value.as_str().map(|text| text.to_string()),
            None => None,
        }
    }

    /// Parses JSON text.
    pub fn parse(text: &str) -> Result<Json> {
        Json::parse_bytes(text.as_bytes())
    }

    /// Parses JSON from bytes, which must be UTF-8.
    pub fn parse_bytes(bytes: &[u8]) -> Result<Json> {
        let mut parser = Parser { bytes, at: 0 };
        parser.skip_space();
        let value = parser.value(0)?;
        parser.skip_space();
        if parser.at != bytes.len() {
            return Err(parser.error("trailing characters"));
        }
        Ok(value)
    }

    /// The compact JSON text of the value. `Display` gives the same.
    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        write_value(self, &mut out);
        out
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.to_json_string();
        f.write_str(text.as_str())
    }
}

impl From<bool> for Json {
    fn from(value: bool) -> Json {
        Json::Bool(value)
    }
}

impl From<i32> for Json {
    fn from(value: i32) -> Json {
        Json::Number(value.to_string())
    }
}

impl From<i64> for Json {
    fn from(value: i64) -> Json {
        Json::Number(value.to_string())
    }
}

impl From<u32> for Json {
    fn from(value: u32) -> Json {
        Json::Number(value.to_string())
    }
}

impl From<u64> for Json {
    fn from(value: u64) -> Json {
        Json::Number(value.to_string())
    }
}

impl From<usize> for Json {
    fn from(value: usize) -> Json {
        Json::Number(value.to_string())
    }
}

/// A NaN or an infinity has no JSON form, so it becomes `null`.
impl From<f64> for Json {
    fn from(value: f64) -> Json {
        if value.is_finite() {
            Json::Number(format!("{}", value))
        } else {
            Json::Null
        }
    }
}

impl From<&str> for Json {
    fn from(value: &str) -> Json {
        Json::String(value.to_string())
    }
}

impl From<String> for Json {
    fn from(value: String) -> Json {
        Json::String(value)
    }
}

impl From<&String> for Json {
    fn from(value: &String) -> Json {
        Json::String(value.clone())
    }
}

impl From<Vec<Json>> for Json {
    fn from(value: Vec<Json>) -> Json {
        Json::Array(value)
    }
}

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(value: Option<T>) -> Json {
        match value {
            Some(inner) => inner.into(),
            None => Json::Null,
        }
    }
}

// ---------------------------------------------------------------- typed values

/// Turns a value into JSON. Rattle has no derive macros for this, so you write
/// the impl for your own types:
///
/// ```ignore
/// impl ToJson for Todo {
///     fn to_json(&self) -> Json {
///         Json::object().set("title", self.title.as_str()).set("done", self.done)
///     }
/// }
/// ```
pub trait ToJson {
    fn to_json(&self) -> Json;
}

/// Reads a value from JSON. [`Json::field`] does most of the work:
///
/// ```ignore
/// impl FromJson for Todo {
///     fn from_json(json: &Json) -> supabase::Result<Todo> {
///         Ok(Todo { id: json.field("id")?, title: json.field("title")?, done: json.field("done")? })
///     }
/// }
/// ```
pub trait FromJson: Sized {
    fn from_json(json: &Json) -> Result<Self>;
}

impl Json {
    /// An object's field, read as `T`. A missing field reads as `null`, so an
    /// `Option<T>` field may be left out.
    pub fn field<T: FromJson>(&self, key: &str) -> Result<T> {
        if self.as_object().is_none() {
            return Err(Error::Json(format!(
                "expected an object with \"{}\", got {}",
                key,
                self.kind()
            )));
        }
        let value = match self.get(key) {
            Some(value) => T::from_json(value),
            None => T::from_json(&Json::Null),
        };
        match value {
            Ok(value) => Ok(value),
            Err(Error::Json(why)) => Err(Error::Json(format!("field \"{}\": {}", key, why))),
            Err(other) => Err(other),
        }
    }

    /// The name of the value's kind, for error messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Json::Null => "null",
            Json::Bool(_) => "a boolean",
            Json::Number(_) => "a number",
            Json::String(_) => "a string",
            Json::Array(_) => "an array",
            Json::Object(_) => "an object",
        }
    }
}

fn expected(what: &str, got: &Json) -> Error {
    Error::Json(format!("expected {}, got {}", what, got.kind()))
}

impl ToJson for Json {
    fn to_json(&self) -> Json {
        self.clone()
    }
}

impl FromJson for Json {
    fn from_json(json: &Json) -> Result<Json> {
        Ok(json.clone())
    }
}

impl ToJson for String {
    fn to_json(&self) -> Json {
        Json::String(self.clone())
    }
}

impl FromJson for String {
    fn from_json(json: &Json) -> Result<String> {
        match json.as_str() {
            Some(text) => Ok(text.to_string()),
            None => Err(expected("a string", json)),
        }
    }
}

impl ToJson for bool {
    fn to_json(&self) -> Json {
        Json::Bool(*self)
    }
}

impl FromJson for bool {
    fn from_json(json: &Json) -> Result<bool> {
        match json.as_bool() {
            Some(value) => Ok(value),
            None => Err(expected("a boolean", json)),
        }
    }
}

impl ToJson for i64 {
    fn to_json(&self) -> Json {
        Json::Number(self.to_string())
    }
}

impl FromJson for i64 {
    fn from_json(json: &Json) -> Result<i64> {
        match json.as_i64() {
            Some(value) => Ok(value),
            None => Err(expected("an integer that fits in i64", json)),
        }
    }
}

impl ToJson for i32 {
    fn to_json(&self) -> Json {
        Json::Number(self.to_string())
    }
}

impl FromJson for i32 {
    fn from_json(json: &Json) -> Result<i32> {
        match json {
            Json::Number(text) => match text.as_str().parse::<i32>() {
                Ok(value) => Ok(value),
                Err(_) => Err(expected("an integer that fits in i32", json)),
            },
            _ => Err(expected("an integer", json)),
        }
    }
}

impl ToJson for u64 {
    fn to_json(&self) -> Json {
        Json::Number(self.to_string())
    }
}

impl FromJson for u64 {
    fn from_json(json: &Json) -> Result<u64> {
        match json.as_u64() {
            Some(value) => Ok(value),
            None => Err(expected("a non-negative integer", json)),
        }
    }
}

impl ToJson for f64 {
    fn to_json(&self) -> Json {
        Json::from(*self)
    }
}

impl FromJson for f64 {
    fn from_json(json: &Json) -> Result<f64> {
        match json.as_f64() {
            Some(value) => Ok(value),
            None => Err(expected("a number", json)),
        }
    }
}

impl<T: ToJson> ToJson for Option<T> {
    fn to_json(&self) -> Json {
        match self {
            Some(value) => value.to_json(),
            None => Json::Null,
        }
    }
}

/// `null` reads as `None`.
impl<T: FromJson> FromJson for Option<T> {
    fn from_json(json: &Json) -> Result<Option<T>> {
        if json.is_null() {
            Ok(None)
        } else {
            Ok(Some(T::from_json(json)?))
        }
    }
}

impl<T: ToJson> ToJson for Vec<T> {
    fn to_json(&self) -> Json {
        let mut items = Vec::new();
        for item in self.iter() {
            items.push(item.to_json());
        }
        Json::Array(items)
    }
}

impl<T: FromJson> FromJson for Vec<T> {
    fn from_json(json: &Json) -> Result<Vec<T>> {
        let items = match json.as_array() {
            Some(items) => items,
            None => return Err(expected("an array", json)),
        };
        let mut out = Vec::new();
        let mut index = 0;
        for item in items.iter() {
            match T::from_json(item) {
                Ok(value) => out.push(value),
                Err(Error::Json(why)) => {
                    return Err(Error::Json(format!("item {}: {}", index, why)));
                }
                Err(other) => return Err(other),
            }
            index += 1;
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- writing

fn write_value(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number(text) => out.push_str(text.as_str()),
        Json::String(text) => write_string(text.as_str(), out),
        Json::Array(items) => {
            out.push('[');
            let mut first = true;
            for item in items.iter() {
                if !first {
                    out.push(',');
                }
                first = false;
                write_value(item, out);
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push('{');
            let mut first = true;
            for field in fields.iter() {
                if !first {
                    out.push(',');
                }
                first = false;
                write_string(field.0.as_str(), out);
                out.push(':');
                write_value(&field.1, out);
            }
            out.push('}');
        }
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Writes `text` as a JSON string literal.
pub fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let code = c as u32;
                out.push_str("\\u00");
                out.push(HEX[((code >> 4) & 0xf) as usize] as char);
                out.push(HEX[(code & 0xf) as usize] as char);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ---------------------------------------------------------------- parsing

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Parser<'a> {
    fn error(&self, what: &str) -> Error {
        Error::Json(format!("{} at byte {}", what, self.at))
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while let Some(byte) = self.peek() {
            if byte == b' ' || byte == b'\n' || byte == b'\r' || byte == b'\t' {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn expect_word(&mut self, word: &[u8], value: Json) -> Result<Json> {
        let end = self.at + word.len();
        if end <= self.bytes.len() && &self.bytes[self.at..end] == word {
            self.at = end;
            Ok(value)
        } else {
            Err(self.error("unexpected character"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json> {
        match self.peek() {
            None => Err(self.error("unexpected end of input")),
            Some(b'n') => self.expect_word(b"null", Json::Null),
            Some(b't') => self.expect_word(b"true", Json::Bool(true)),
            Some(b'f') => self.expect_word(b"false", Json::Bool(false)),
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => self.number(),
            Some(_) => Err(self.error("unexpected character")),
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json> {
        if depth >= MAX_DEPTH {
            return Err(self.error("nesting too deep"));
        }
        self.at += 1; // [
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_space();
            items.push(self.value(depth + 1)?);
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json> {
        if depth >= MAX_DEPTH {
            return Err(self.error("nesting too deep"));
        }
        self.at += 1; // {
        let mut fields = Vec::new();
        self.skip_space();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Json::Object(fields));
        }
        loop {
            self.skip_space();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a key"));
            }
            let key = self.string()?;
            self.skip_space();
            if self.peek() != Some(b':') {
                return Err(self.error("expected ':'"));
            }
            self.at += 1;
            self.skip_space();
            let value = self.value(depth + 1)?;
            fields.push((key, value));
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Object(fields));
                }
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_digit() {
                self.at += 1;
            } else {
                break;
            }
        }
        self.at - start
    }

    /// Checks the JSON number grammar and keeps the text.
    fn number(&mut self) -> Result<Json> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(byte) if byte.is_ascii_digit() => {
                self.digits();
            }
            _ => return Err(self.error("expected a digit")),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return Err(self.error("expected a digit after '.'"));
            }
        }
        if self.peek() == Some(b'e') || self.peek() == Some(b'E') {
            self.at += 1;
            if self.peek() == Some(b'+') || self.peek() == Some(b'-') {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(self.error("expected a digit in the exponent"));
            }
        }
        let text = bytes_to_string(&self.bytes[start..self.at])?;
        Ok(Json::Number(text))
    }

    fn hex4(&mut self) -> Result<u32> {
        let mut code: u32 = 0;
        let mut count = 0;
        while count < 4 {
            let digit = match self.peek() {
                Some(byte) if byte.is_ascii_digit() => (byte - b'0') as u32,
                Some(byte) if (b'a'..=b'f').contains(&byte) => (byte - b'a' + 10) as u32,
                Some(byte) if (b'A'..=b'F').contains(&byte) => (byte - b'A' + 10) as u32,
                _ => return Err(self.error("expected 4 hex digits after \\u")),
            };
            code = code * 16 + digit;
            self.at += 1;
            count += 1;
        }
        Ok(code)
    }

    fn string(&mut self) -> Result<String> {
        self.at += 1; // "
        let mut out: Vec<u8> = Vec::new();
        loop {
            let byte = match self.peek() {
                Some(byte) => byte,
                None => return Err(self.error("unterminated string")),
            };
            self.at += 1;
            match byte {
                b'"' => return bytes_to_string(out.as_slice()),
                b'\\' => {
                    let escape = match self.peek() {
                        Some(escape) => escape,
                        None => return Err(self.error("unterminated escape")),
                    };
                    self.at += 1;
                    match escape {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let c = self.unicode_escape()?;
                            let mut buffer = [0u8; 4];
                            let encoded = c.encode_utf8(&mut buffer);
                            out.extend_from_slice(encoded.as_bytes());
                        }
                        _ => return Err(self.error("unknown escape")),
                    }
                }
                byte if byte < 0x20 => return Err(self.error("control character in string")),
                byte => out.push(byte),
            }
        }
    }

    /// After `\u`: one code unit, or a surrogate pair.
    fn unicode_escape(&mut self) -> Result<char> {
        let first = self.hex4()?;
        let code = if (0xD800..0xDC00).contains(&first) {
            if self.peek() != Some(b'\\') || self.bytes.get(self.at + 1).copied() != Some(b'u') {
                return Err(self.error("unpaired surrogate"));
            }
            self.at += 2;
            let second = self.hex4()?;
            if !(0xDC00..0xE000).contains(&second) {
                return Err(self.error("unpaired surrogate"));
            }
            0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
        } else if (0xDC00..0xE000).contains(&first) {
            return Err(self.error("unpaired surrogate"));
        } else {
            first
        };
        match char::from_u32(code) {
            Some(c) => Ok(c),
            None => Err(self.error("invalid code point")),
        }
    }
}

fn bytes_to_string(bytes: &[u8]) -> Result<String> {
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) => Ok(text),
        Err(_) => Err(Error::Json("invalid UTF-8".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::{FromJson, Json, ToJson};

    #[test]
    fn parses_scalars() {
        assert_eq!(Json::parse("null").unwrap(), Json::Null);
        assert_eq!(Json::parse(" true ").unwrap(), Json::Bool(true));
        assert_eq!(
            Json::parse("-12.5e3").unwrap(),
            Json::Number("-12.5e3".to_string())
        );
        assert_eq!(
            Json::parse("\"hi\"").unwrap(),
            Json::String("hi".to_string())
        );
    }

    #[test]
    fn keeps_big_integers_exact() {
        let value = Json::parse("{\"id\": 9007199254740993}").unwrap();
        assert_eq!(value.get("id").unwrap().as_i64(), Some(9007199254740993));
        assert_eq!(value.to_json_string(), "{\"id\":9007199254740993}");
    }

    #[test]
    fn parses_nested_values() {
        let value = Json::parse("[{\"a\": [1, 2, {\"b\": null}]}, false]").unwrap();
        let inner = value.at(0).unwrap().get("a").unwrap();
        assert_eq!(inner.at(1).unwrap().as_i64(), Some(2));
        assert!(inner.at(2).unwrap().get("b").unwrap().is_null());
        assert_eq!(value.at(1).unwrap().as_bool(), Some(false));
    }

    #[test]
    fn decodes_escapes_and_surrogates() {
        let value = Json::parse("\"a\\n\\\"b\\u00e9\\ud83d\\ude00\"").unwrap();
        assert_eq!(value.as_str(), Some("a\n\"b\u{e9}\u{1F600}"));
    }

    #[test]
    fn round_trips_escapes() {
        let original = Json::String("tab\there \"quoted\" \\ \u{1} \u{1F600}".to_string());
        let text = original.to_json_string();
        assert_eq!(text, "\"tab\\there \\\"quoted\\\" \\\\ \\u0001 \u{1F600}\"");
        assert_eq!(Json::parse(text.as_str()).unwrap(), original);
    }

    #[test]
    fn refuses_bad_input() {
        let bad = [
            "",
            "nul",
            "[1,]",
            "{\"a\" 1}",
            "01",
            "1.",
            "-",
            "\"open",
            "[1] 2",
            "{\"a\":1,}",
            "\"\\ud800\"",
            "\"\\x\"",
            "\"a\u{1}\"",
        ];
        for text in bad {
            assert!(Json::parse(text).is_err(), "accepted {:?}", text);
        }
    }

    #[test]
    fn refuses_deep_nesting() {
        let mut text = String::new();
        for _ in 0..200 {
            text.push('[');
        }
        assert!(Json::parse(text.as_str()).is_err());
    }

    #[test]
    fn builds_objects() {
        let row = Json::object()
            .set("title", "Buy milk")
            .set("done", false)
            .set("priority", 2)
            .set("title", "Buy oat milk")
            .set("tags", Json::array().push("home").push("food"))
            .set("note", None::<String>);
        assert_eq!(
            row.to_json_string(),
            "{\"title\":\"Buy oat milk\",\"done\":false,\"priority\":2,\"tags\":[\"home\",\"food\"],\"note\":null}"
        );
    }

    #[derive(Debug, PartialEq)]
    struct Todo {
        id: i64,
        title: String,
        note: Option<String>,
    }

    impl FromJson for Todo {
        fn from_json(json: &Json) -> crate::Result<Todo> {
            Ok(Todo {
                id: json.field("id")?,
                title: json.field("title")?,
                note: json.field("note")?,
            })
        }
    }

    impl ToJson for Todo {
        fn to_json(&self) -> Json {
            Json::object()
                .set("id", self.id)
                .set("title", self.title.as_str())
                .set("note", self.note.to_json())
        }
    }

    #[test]
    fn reads_and_writes_typed_rows() {
        let rows =
            Json::parse("[{\"id\":1,\"title\":\"a\"},{\"id\":2,\"title\":\"b\",\"note\":\"n\"}]")
                .unwrap();
        let todos: Vec<Todo> = Vec::from_json(&rows).unwrap();
        assert_eq!(todos[1].note.as_deref(), Some("n"));
        assert_eq!(todos[0].note, None);
        assert_eq!(
            todos.to_json().to_json_string(),
            "[{\"id\":1,\"title\":\"a\",\"note\":null},{\"id\":2,\"title\":\"b\",\"note\":\"n\"}]"
        );
    }

    #[test]
    fn explains_bad_typed_rows() {
        let rows =
            Json::parse("[{\"id\":1,\"title\":\"a\"},{\"id\":\"x\",\"title\":\"b\"}]").unwrap();
        let error = Vec::<Todo>::from_json(&rows).unwrap_err();
        assert_eq!(
            error,
            crate::Error::Json(
                "item 1: field \"id\": expected an integer that fits in i64, got a string"
                    .to_string()
            )
        );
        assert!(Todo::from_json(&Json::Null).is_err());
    }

    #[test]
    fn non_finite_floats_become_null() {
        assert_eq!(Json::from(f64::NAN), Json::Null);
        assert_eq!(Json::from(1.5f64).to_json_string(), "1.5");
    }
}
