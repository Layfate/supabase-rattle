//! Rattle types from a database schema, read from PostgREST's OpenAPI
//! description (`GET /rest/v1/` with a secret key).
//!
//! ```sh
//! SUPABASE_URL=... SUPABASE_KEY=sb_secret_... bazel run //examples/gen_types > src/db.rs
//! ```
//!
//! Each table or view becomes a struct with [`crate::FromJson`],
//! [`crate::ToJson`] and [`crate::Table`], and a constant per column name,
//! so queries are typed:
//!
//! ```ignore
//! let open: Vec<Todos> = client.table::<Todos>().eq(Todos::DONE, "false").execute()?;
//! ```
//!
//! A column PostgREST doesn't list as required (nullable, or with a
//! default) becomes an `Option`, left out of inserts when `None` so the
//! database fills it in.

use crate::client::Client;
use crate::error::{Error, Result};
use crate::http::Method;
use crate::json::Json;

/// Fetches the OpenAPI description. Needs a secret (or service-role) key.
pub fn fetch_openapi(client: &Client, schema: Option<&str>) -> Result<Json> {
    let mut request = client
        .request(Method::Get, "/rest/v1/")
        .header("Accept", "application/openapi+json");
    if let Some(schema) = schema {
        request.set_header("Accept-Profile", schema);
    }
    client.execute(request)?.error_for_status()?.json()
}

const KEYWORDS: [&str; 51] = [
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "macro",
    "override", "priv", "typeof", "unsized", "virtual", "yield", "try",
];

/// A field name for a column: snake case, safe as a Rattle identifier.
pub fn field_name(column: &str) -> String {
    let mut out = String::new();
    let mut last_was_underscore = false;
    for (index, character) in column.chars().enumerate() {
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            if character.is_ascii_uppercase() && index > 0 && !last_was_underscore {
                out.push('_');
            }
            out.push(lower);
            last_was_underscore = false;
        } else if !last_was_underscore && !out.is_empty() {
            out.push('_');
            last_was_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("column");
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    if KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// A type name for a table: `todo_items` → `TodoItems`.
pub fn type_name(table: &str) -> String {
    let mut out = String::new();
    let mut upper = true;
    for character in table.chars() {
        if character.is_ascii_alphanumeric() {
            if upper {
                out.push(character.to_ascii_uppercase());
            } else {
                out.push(character);
            }
            upper = false;
        } else {
            upper = true;
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'T');
    }
    if out.as_str() == "Self" {
        out.push('_');
    }
    out
}

/// The Rattle type for a column's OpenAPI property.
fn column_type(property: &Json) -> String {
    let kind = property.str_field("type").unwrap_or_default();
    let format = property.str_field("format").unwrap_or_default();
    match kind.as_str() {
        "integer" => match format.as_str() {
            "integer" | "smallint" => "i32".to_string(),
            _ => "i64".to_string(),
        },
        "number" => "f64".to_string(),
        "boolean" => "bool".to_string(),
        "string" => match format.as_str() {
            "json" | "jsonb" => "Json".to_string(),
            _ => "String".to_string(),
        },
        "array" => match property.get("items") {
            Some(items) => format!("Vec<{}>", column_type(items)),
            None => "Vec<Json>".to_string(),
        },
        _ => "Json".to_string(),
    }
}

fn constant_name(field: &str) -> String {
    let trimmed = field.trim_end_matches('_').trim_start_matches('_');
    let mut name = trimmed.to_ascii_uppercase();
    if name.is_empty() || name.as_bytes()[0].is_ascii_digit() {
        name.insert(0, 'C');
    }
    if name.as_str() == "NAME" {
        name.push_str("_COLUMN");
    }
    name
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(character),
        }
    }
    out
}

type Column = (String, String, String, bool, bool);

/// A struct with `FromJson` and `ToJson`. Optional fields that are `None`
/// are left out of the JSON, so the database's default applies.
fn emit_struct(out: &mut String, name: &str, columns: &[Column], insert: bool) {
    out.push_str("#[derive(Debug, Clone, PartialEq)]\n");
    out.push_str(format!("pub struct {} {{\n", name).as_str());
    for column in columns.iter() {
        let optional = if insert { column.4 } else { column.3 };
        if optional {
            out.push_str(format!("    pub {}: Option<{}>,\n", column.1, column.2).as_str());
        } else {
            out.push_str(format!("    pub {}: {},\n", column.1, column.2).as_str());
        }
    }
    out.push_str("}\n\n");

    out.push_str(format!("impl FromJson for {} {{\n", name).as_str());
    out.push_str(format!("    fn from_json(json: &Json) -> Result<{}> {{\n", name).as_str());
    out.push_str(format!("        Ok({} {{\n", name).as_str());
    for column in columns.iter() {
        out.push_str(
            format!(
                "            {}: json.field(\"{}\")?,\n",
                column.1,
                escape(column.0.as_str())
            )
            .as_str(),
        );
    }
    out.push_str("        })\n    }\n}\n\n");

    out.push_str(format!("impl ToJson for {} {{\n", name).as_str());
    out.push_str("    fn to_json(&self) -> Json {\n");
    out.push_str("        let mut json = Json::object();\n");
    for column in columns.iter() {
        let key = escape(column.0.as_str());
        let optional = if insert { column.4 } else { column.3 };
        if optional {
            out.push_str(
                format!(
                    "        if let Some(value) = &self.{} {{\n            json = json.set(\"{}\", value.to_json());\n        }}\n",
                    column.1, key
                )
                .as_str(),
            );
        } else {
            out.push_str(
                format!(
                    "        json = json.set(\"{}\", self.{}.to_json());\n",
                    key, column.1
                )
                .as_str(),
            );
        }
    }
    out.push_str("        json\n    }\n}\n");
}

/// Rattle source for every table and view in an OpenAPI description.
pub fn generate(openapi: &Json) -> Result<String> {
    let definitions = match openapi
        .get("definitions")
        .and_then(|definitions| definitions.as_object())
    {
        Some(definitions) => definitions,
        None => {
            return Err(Error::Json(
                "the OpenAPI description has no \"definitions\"".to_string(),
            ));
        }
    };
    let mut out = String::new();
    out.push_str("// Generated by supabase-rattle from PostgREST's OpenAPI description.\n");
    out.push_str("// Don't edit it; generate it again when the schema changes.\n\n");
    out.push_str("#![allow(dead_code)]\n\n");
    out.push_str("use supabase::{FromJson, Json, Result, Table, ToJson};\n");
    // Names taken so far: `todo_items` and `TodoItems` would both be
    // `TodoItems`, and a table `todos_insert` would clash with `TodosInsert`.
    let mut types: Vec<String> = [
        "FromJson", "Json", "Result", "Table", "ToJson", "Option", "String", "Vec", "Some", "None",
        "Ok", "Err",
    ]
    .iter()
    .map(|name| name.to_string())
    .collect();
    for definition in definitions.iter() {
        let table = definition.0.as_str();
        let schema = &definition.1;
        let required: Vec<String> = match schema
            .get("required")
            .and_then(|required| required.as_array())
        {
            Some(list) => list
                .iter()
                .filter_map(|item| item.as_str().map(|text| text.to_string()))
                .collect(),
            None => Vec::new(),
        };
        let properties = match schema
            .get("properties")
            .and_then(|properties| properties.as_object())
        {
            Some(properties) => properties.clone(),
            None => Vec::new(),
        };
        let mut name = type_name(table);
        while types.contains(&name) || types.contains(&format!("{}Insert", name)) {
            name.push('_');
        }
        types.push(name.clone());
        types.push(format!("{}Insert", name));
        // (column, field, type, optional in rows, optional in inserts)
        let mut columns: Vec<(String, String, String, bool, bool)> = Vec::new();
        let mut used: Vec<String> = Vec::new();
        for property in properties.iter() {
            let mut field = field_name(property.0.as_str());
            while used.contains(&field) {
                field.push('_');
            }
            used.push(field.clone());
            let optional = !required.contains(&property.0);
            // A default (or an identity key, which PostgREST marks <pk/>)
            // means an insert may leave the column out.
            let has_default = property.1.get("default").is_some()
                || property
                    .1
                    .str_field("description")
                    .map(|text| text.contains("<pk/>"))
                    .unwrap_or(false);
            columns.push((
                property.0.clone(),
                field,
                column_type(&property.1),
                optional,
                optional || has_default,
            ));
        }

        out.push('\n');
        if let Some(description) = schema.str_field("description") {
            for line in description.lines() {
                out.push_str(format!("/// {}\n", line).as_str());
            }
        }
        emit_struct(&mut out, name.as_str(), &columns, false);
        out.push('\n');
        out.push_str(
            format!(
                "/// A new row for `{}`: columns with defaults may be left out.\n",
                escape(table)
            )
            .as_str(),
        );
        emit_struct(&mut out, format!("{}Insert", name).as_str(), &columns, true);

        out.push_str(format!("\nimpl {} {{\n", name).as_str());
        let mut constants: Vec<String> = Vec::new();
        for column in columns.iter() {
            let mut constant = constant_name(column.1.as_str());
            while constants.contains(&constant) {
                constant.push('_');
            }
            constants.push(constant.clone());
            out.push_str(
                format!(
                    "    pub const {}: &'static str = \"{}\";\n",
                    constant,
                    escape(column.0.as_str())
                )
                .as_str(),
            );
        }
        out.push_str("}\n\n");

        out.push_str(format!("impl Table for {} {{\n", name).as_str());
        out.push_str(format!("    const NAME: &'static str = \"{}\";\n", escape(table)).as_str());
        out.push_str(format!("    type Insert = {}Insert;\n", name).as_str());
        out.push_str("}\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_things_safely() {
        assert_eq!(field_name("createdAt"), "created_at");
        assert_eq!(field_name("type"), "type_");
        assert_eq!(field_name("2fa code"), "_2fa_code");
        assert_eq!(field_name("é"), "column");
        assert_eq!(type_name("todo_items"), "TodoItems");
        assert_eq!(type_name("1st"), "T1st");
        assert_eq!(constant_name("type_"), "TYPE");
        assert_eq!(constant_name("name"), "NAME_COLUMN");
    }

    #[test]
    fn keeps_names_apart() {
        let table = Json::parse(
            "{\"properties\":{\"a\":{\"type\":\"boolean\"},\"A\":{\"type\":\"boolean\"},\
             \"name\":{\"type\":\"string\"},\"name_column\":{\"type\":\"string\"}}}",
        )
        .unwrap();
        let mut definitions = Json::object();
        for name in ["todo_items", "TodoItems", "todo_items_insert", "json"] {
            definitions = definitions.set(name, table.clone());
        }
        let source = generate(&Json::object().set("definitions", definitions)).unwrap();
        for start in ["pub struct ", "    pub const "] {
            let mut scope = "";
            let mut names: Vec<(&str, &str)> = Vec::new();
            for line in source.lines() {
                if line.starts_with("impl ") {
                    scope = line;
                }
                if let Some(rest) = line.strip_prefix(start) {
                    let end = rest.find([' ', ':']).unwrap();
                    let name = if start.starts_with("pub") {
                        ("", &rest[..end])
                    } else {
                        (scope, &rest[..end])
                    };
                    assert!(!names.contains(&name), "{:?} twice in:\n{}", name, source);
                    names.push(name);
                }
            }
            assert!(names.len() >= 8, "{:?}", names);
        }
        assert!(!source.contains("pub struct Json "));
        assert!(source.contains("const NAME: &'static str = \"todo_items_insert\";"));
    }

    #[test]
    fn generates_a_table() {
        let openapi = Json::parse(
            "{\"definitions\":{\"todos\":{\"description\":\"Things to do\",\"required\":[\"title\",\"done\"],\
             \"properties\":{\"id\":{\"type\":\"integer\",\"format\":\"bigint\"},\
             \"title\":{\"type\":\"string\",\"format\":\"text\"},\"done\":{\"type\":\"boolean\"},\
             \"tags\":{\"type\":\"array\",\"items\":{\"type\":\"string\"}},\
             \"meta\":{\"type\":\"string\",\"format\":\"jsonb\"},\"score\":{\"type\":\"number\"},\
             \"rank\":{\"type\":\"integer\",\"format\":\"integer\"}},\"type\":\"object\"}}}",
        )
        .unwrap();
        let source = generate(&openapi).unwrap();
        assert!(source.contains(
            "/// Things to do\n#[derive(Debug, Clone, PartialEq)]\npub struct Todos {\n"
        ));
        assert!(source.contains("    pub id: Option<i64>,\n"));
        assert!(source.contains("    pub title: String,\n"));
        assert!(source.contains("    pub done: bool,\n"));
        assert!(source.contains("    pub tags: Option<Vec<String>>,\n"));
        assert!(source.contains("    pub meta: Option<Json>,\n"));
        assert!(source.contains("    pub score: Option<f64>,\n"));
        assert!(source.contains("    pub rank: Option<i32>,\n"));
        assert!(source.contains("    pub const TITLE: &'static str = \"title\";\n"));
        assert!(source.contains("    const NAME: &'static str = \"todos\";\n"));
        assert!(source.contains("            done: json.field(\"done\")?,\n"));
        assert!(source.contains("    type Insert = TodosInsert;\n"));
        assert!(source.contains("pub struct TodosInsert {\n"));
    }
}
