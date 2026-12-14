//! A GraphQL server's schema, from its introspection answer: the fields a
//! query, mutation or subscription can start with, and a query to begin from.

use serde_json::Value;

/// What a server is asked for its schema: the root types and every object's fields.
pub const INTROSPECTION: &str = "query IntrospectionQuery { __schema { queryType { name } mutationType { name } subscriptionType { name } types { name kind fields(includeDeprecated: true) { name args { name type { ...T } } type { ...T } } } } }
fragment T on __Type { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } }";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field {
    pub name: String,
    /// Each argument's name and type, as `Int!`.
    pub args: Vec<(String, String)>,
    /// As `[User!]!`.
    pub ty: String,
    /// The named type under the lists and non-nulls, as `User`.
    pub base: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Schema {
    /// (kind, name, fields): OBJECT, INTERFACE, SCALAR, ENUM and so on.
    pub types: Vec<(String, String, Vec<Field>)>,
    /// The root types' names: query, mutation, subscription.
    pub roots: [Option<String>; 3],
}

/// `[User!]!` from a type reference, and the `User` under it.
fn type_ref(t: &Value) -> (String, String) {
    match t["kind"].as_str() {
        Some("NON_NULL") => {
            let (s, b) = type_ref(&t["ofType"]);
            (format!("{s}!"), b)
        }
        Some("LIST") => {
            let (s, b) = type_ref(&t["ofType"]);
            (format!("[{s}]"), b)
        }
        _ => {
            let n = t["name"].as_str().unwrap_or_default().to_owned();
            (n.clone(), n)
        }
    }
}

/// The schema in an introspection answer's body.
pub fn parse(body: &str) -> Result<Schema, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "The server did not answer with JSON.".to_owned())?;
    let s = &v["data"]["__schema"];
    if !s.is_object() {
        let said = v["errors"][0]["message"].as_str().map_or(String::new(), |m| format!(": {m}"));
        return Err(format!("The server did not give its schema{said}. It may have introspection turned off."));
    }
    let root = |k: &str| s[k]["name"].as_str().map(str::to_owned);
    let types = s["types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| !t["name"].as_str().unwrap_or("__").starts_with("__"))
        .map(|t| {
            let fields = t["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| {
                    let (ty, base) = type_ref(&f["type"]);
                    let args = f["args"].as_array().into_iter().flatten().map(|a| (a["name"].as_str().unwrap_or_default().to_owned(), type_ref(&a["type"]).0)).collect();
                    Field { name: f["name"].as_str().unwrap_or_default().to_owned(), args, ty, base }
                })
                .collect();
            (t["kind"].as_str().unwrap_or_default().to_owned(), t["name"].as_str().unwrap_or_default().to_owned(), fields)
        })
        .collect();
    Ok(Schema { types, roots: [root("queryType"), root("mutationType"), root("subscriptionType")] })
}

impl Schema {
    pub fn fields(&self, ty: &str) -> &[Field] {
        self.types.iter().find(|t| t.1 == ty).map_or(&[], |t| t.2.as_slice())
    }

    fn has_fields(&self, ty: &str) -> bool {
        !self.fields(ty).is_empty()
    }

    /// An operation that asks for `field` of root `op` (0 query, 1 mutation,
    /// 2 subscription), its arguments as variables, and the fields of what it
    /// gives two levels down, objects without scalars left out.
    pub fn skeleton(&self, op: usize, field: &str) -> Option<String> {
        let root = self.roots[op].as_deref()?;
        let f = self.fields(root).iter().find(|f| f.name == field)?;
        let word = ["query", "mutation", "subscription"][op];
        let vars: Vec<String> = f.args.iter().map(|(n, t)| format!("${n}: {t}")).collect();
        let args: Vec<String> = f.args.iter().map(|(n, _)| format!("{n}: ${n}")).collect();
        let head = if vars.is_empty() { format!("{word} {}", upper(field)) } else { format!("{word} {}({})", upper(field), vars.join(", ")) };
        let call = if args.is_empty() { field.to_owned() } else { format!("{field}({})", args.join(", ")) };
        Some(format!("{head} {{\n  {call}{}\n}}", self.selection(&f.base, 2, 1)))
    }

    fn selection(&self, ty: &str, depth: usize, indent: usize) -> String {
        if !self.has_fields(ty) {
            return String::new();
        }
        let pad = "  ".repeat(indent + 1);
        let lines: Vec<String> = self
            .fields(ty)
            .iter()
            .filter(|f| f.args.iter().all(|(_, t)| !t.ends_with('!')))
            .filter_map(|f| match self.has_fields(&f.base) {
                false => Some(format!("{pad}{}", f.name)),
                true if depth > 1 => {
                    let inner = self.selection(&f.base, depth - 1, indent + 1);
                    (!inner.is_empty()).then(|| format!("{pad}{}{inner}", f.name))
                }
                true => None,
            })
            .collect();
        if lines.is_empty() {
            // Only objects under it: name one so the query is still whole.
            return " { __typename }".into();
        }
        format!(" {{\n{}\n{}}}", lines.join("\n"), "  ".repeat(indent))
    }
}

fn upper(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: &str, name: Option<&str>, of: Value) -> Value {
        serde_json::json!({ "kind": kind, "name": name, "ofType": of })
    }

    fn answer() -> String {
        let id = t("NON_NULL", None, t("SCALAR", Some("ID"), Value::Null));
        let user = t("OBJECT", Some("User"), Value::Null);
        serde_json::json!({ "data": { "__schema": {
            "queryType": { "name": "Query" }, "mutationType": null, "subscriptionType": null,
            "types": [
                { "kind": "OBJECT", "name": "Query", "fields": [
                    { "name": "user", "args": [{ "name": "id", "type": id }], "type": user },
                    { "name": "users", "args": [], "type": t("NON_NULL", None, t("LIST", None, t("NON_NULL", None, user.clone()))) } ] },
                { "kind": "OBJECT", "name": "User", "fields": [
                    { "name": "id", "args": [], "type": id },
                    { "name": "name", "args": [], "type": t("SCALAR", Some("String"), Value::Null) },
                    { "name": "friends", "args": [], "type": t("LIST", None, user.clone()) } ] },
                { "kind": "OBJECT", "name": "__Type", "fields": [] },
                { "kind": "SCALAR", "name": "ID", "fields": null } ] } } }).to_string()
    }

    #[test]
    fn reads_roots_types_and_fields() {
        let s = parse(&answer()).unwrap();
        assert_eq!(s.roots, [Some("Query".into()), None, None]);
        assert_eq!(s.types.len(), 3, "no __ types");
        let users = &s.fields("Query")[1];
        assert_eq!((users.ty.as_str(), users.base.as_str()), ("[User!]!", "User"));
        assert_eq!(s.fields("Query")[0].args, [("id".to_owned(), "ID!".to_owned())]);
    }

    #[test]
    fn a_skeleton_asks_for_scalars_two_levels_down() {
        let s = parse(&answer()).unwrap();
        assert_eq!(s.skeleton(0, "user").unwrap(), "query User($id: ID!) {\n  user(id: $id) {\n    id\n    name\n    friends {\n      id\n      name\n    }\n  }\n}");
        assert!(s.skeleton(1, "user").is_none());
    }

    #[test]
    fn a_server_without_introspection_says_so() {
        let e = parse(r#"{"errors":[{"message":"introspection is disabled"}]}"#).unwrap_err();
        assert!(e.contains("introspection is disabled"), "{e}");
        assert!(parse("<html>").is_err());
    }
}
