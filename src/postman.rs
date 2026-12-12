//! Postman collections (format v2.0 and v2.1) in and out.
//!
//! What this extension has no place for is left out on import and said so:
//! scripts, file uploads, and auth other than Bearer, Basic and API key,
//! which become headers.

use serde_json::{Value, json};

use crate::model::{self, Collection, Request};

const SCHEMA: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";

/// A collection from a Postman file, and what was left out of it.
pub fn import(text: &str) -> Result<(Collection, Vec<String>), String> {
    let v: Value = serde_json::from_str(text).map_err(|_| "This is not a JSON file.".to_owned())?;
    // An export from Postman's API wraps it: {"collection": {...}}.
    let v = v.get("collection").filter(|c| c.get("info").is_some()).unwrap_or(&v);
    let info = v.get("info").ok_or("This is not a Postman collection: it has no info.")?;
    if !info.get("schema").and_then(Value::as_str).is_some_and(|s| s.contains("getpostman.com/json/collection/v2")) {
        return Err("This is not a Postman collection in format v2.0 or v2.1.".into());
    }
    let mut c = Collection { name: str_of(info, "name").unwrap_or("Imported").to_owned(), ..Default::default() };
    c.variables = list(v, "variable").iter().filter(|x| !x["disabled"].as_bool().unwrap_or(false)).filter_map(|x| Some((str_of(x, "key")?.to_owned(), text_of(&x["value"])))).collect();
    let mut left_out = Vec::new();
    let auth = auth_header(v.get("auth"), &mut left_out);
    if v.get("event").and_then(Value::as_array).is_some_and(|e| !e.is_empty()) {
        left_out.push("the collection's scripts".into());
    }
    items(list(v, "item"), &[], auth.as_ref(), &mut c.requests, &mut left_out);
    left_out.dedup();
    Ok((c, left_out))
}

fn items(found: &[Value], folder: &[String], auth: Option<&(String, String)>, out: &mut Vec<Request>, left_out: &mut Vec<String>) {
    for item in found {
        let name = str_of(item, "name").unwrap_or("Untitled").to_owned();
        if item.get("event").and_then(Value::as_array).is_some_and(|e| !e.is_empty()) {
            left_out.push("scripts".into());
        }
        let Some(r) = item.get("request") else {
            // A folder: its own auth, if any, for what is in it.
            let own = item.get("auth").map(|a| auth_header(Some(a), left_out));
            let auth = own.as_ref().map_or(auth, Option::as_ref);
            let inner: Vec<String> = folder.iter().cloned().chain([name]).collect();
            items(list(item, "item"), &inner, auth, out, left_out);
            continue;
        };
        out.push(request(name, folder, r, auth, left_out));
    }
}

fn request(name: String, folder: &[String], r: &Value, auth: Option<&(String, String)>, left_out: &mut Vec<String>) -> Request {
    let mut req = Request { folder: folder.to_vec(), ..Request::new(&name) };
    // In v2 a request may be just its url.
    if let Some(url) = r.as_str() {
        req.url = url.to_owned();
        return req;
    }
    req.method = str_of(r, "method").unwrap_or("GET").to_ascii_uppercase();
    req.url = match &r["url"] {
        Value::String(s) => s.clone(),
        u => str_of(u, "raw").map(str::to_owned).unwrap_or_else(|| url_parts(u)),
    };
    let mut headers: Vec<(String, String, bool)> =
        list(r, "header").iter().filter_map(|h| Some((str_of(h, "key")?.to_owned(), text_of(&h["value"]), !h["disabled"].as_bool().unwrap_or(false)))).collect();
    // A request's own auth wins over its folder's; "noauth" means none at all.
    let own = r.get("auth").map(|a| auth_header(Some(a), left_out));
    let auth = own.as_ref().map_or(auth.cloned(), Clone::clone);
    if let Some((n, v)) = auth.filter(|(n, _)| !headers.iter().any(|(h, _, _)| h.eq_ignore_ascii_case(n))) {
        headers.push((n, v, true));
    }
    let body = &r["body"];
    match str_of(body, "mode") {
        Some("raw") => req.body = text_of(&body["raw"]),
        Some("urlencoded") => {
            req.body = list(body, "urlencoded")
                .iter()
                .filter(|p| !p["disabled"].as_bool().unwrap_or(false))
                .filter_map(|p| Some(format!("{}={}", encode(str_of(p, "key")?), encode(&text_of(&p["value"])))))
                .collect::<Vec<_>>()
                .join("&");
            if !headers.iter().any(|(h, _, _)| h.eq_ignore_ascii_case("content-type")) {
                headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into(), true));
            }
        }
        Some("graphql") => req.body = json!({ "query": body["graphql"]["query"], "variables": serde_json::from_str::<Value>(body["graphql"]["variables"].as_str().unwrap_or("{}")).unwrap_or(json!({})) }).to_string(),
        Some("formdata") => left_out.push("form-data bodies".into()),
        Some("file") => left_out.push("file bodies".into()),
        _ => {}
    }
    req.headers = model::header_text(&headers);
    req
}

/// The header an auth stands for: Bearer, Basic or an API key in a header.
/// None for no auth; others are left out and said so.
fn auth_header(auth: Option<&Value>, left_out: &mut Vec<String>) -> Option<(String, String)> {
    let auth = auth?;
    let kind = str_of(auth, "type")?;
    // v2.1 keeps each value as [{key, value}], v2.0 as {key: value}.
    let get = |key: &str| -> String {
        match &auth[kind] {
            Value::Array(list) => list.iter().find(|x| str_of(x, "key") == Some(key)).map(|x| text_of(&x["value"])).unwrap_or_default(),
            o => text_of(&o[key]),
        }
    };
    match kind {
        "noauth" => None,
        "bearer" => Some(("Authorization".into(), format!("Bearer {}", get("token")))),
        "basic" => Some(("Authorization".into(), format!("Basic {}", model::base64(format!("{}:{}", get("username"), get("password")).as_bytes())))),
        "apikey" if get("in") != "query" => Some((get("key"), get("value"))),
        other => {
            left_out.push(format!("{other} auth"));
            None
        }
    }
}

/// A url Postman kept only in parts.
fn url_parts(u: &Value) -> String {
    let join = |key: &str, sep: &str| match &u[key] {
        Value::Array(a) => a.iter().map(text_of).collect::<Vec<_>>().join(sep),
        v => text_of(v),
    };
    let mut url = format!("{}{}", str_of(u, "protocol").map(|p| format!("{p}://")).unwrap_or_default(), join("host", "."));
    if let Some(port) = u.get("port") {
        url += &format!(":{}", text_of(port));
    }
    let path = join("path", "/");
    if !path.is_empty() {
        url += &format!("/{path}");
    }
    let query: Vec<String> = list(u, "query").iter().filter(|q| !q["disabled"].as_bool().unwrap_or(false)).filter_map(|q| Some(format!("{}={}", str_of(q, "key")?, text_of(&q["value"])))).collect();
    if !query.is_empty() {
        url += &format!("?{}", query.join("&"));
    }
    url
}

/// A collection as a Postman v2.1 file, its folders rebuilt.
pub fn export(c: &Collection) -> String {
    let mut root: Vec<Value> = Vec::new();
    for r in &c.requests {
        let mut level = &mut root;
        for f in &r.folder {
            let at = match level.iter().position(|v| v.get("request").is_none() && str_of(v, "name") == Some(f)) {
                Some(at) => at,
                None => {
                    level.push(json!({ "name": f, "item": [] }));
                    level.len() - 1
                }
            };
            level = level[at]["item"].as_array_mut().expect("a folder holds items");
        }
        let header: Vec<Value> = model::headers(&r.headers).into_iter().map(|(k, v, sent)| if sent { json!({ "key": k, "value": v }) } else { json!({ "key": k, "value": v, "disabled": true }) }).collect();
        let mut request = json!({ "method": r.method, "header": header, "url": { "raw": r.url } });
        if !r.body.is_empty() {
            let language = if serde_json::from_str::<Value>(&r.body).is_ok() { "json" } else { "text" };
            request["body"] = json!({ "mode": "raw", "raw": r.body, "options": { "raw": { "language": language } } });
        }
        level.push(json!({ "name": r.name, "request": request }));
    }
    let variable: Vec<Value> = c.variables.iter().map(|(k, v)| json!({ "key": k, "value": v })).collect();
    let file = json!({ "info": { "name": c.name, "schema": SCHEMA }, "item": root, "variable": variable });
    serde_json::to_string_pretty(&file).unwrap_or_default()
}

/// A file name for an export: the collection's name, safe on every system.
pub fn file_name(c: &Collection) -> String {
    let base: String = c.name.chars().map(|ch| if ch.is_alphanumeric() || matches!(ch, '-' | '_' | ' ') { ch } else { '_' }).collect();
    format!("{}.postman_collection.json", if base.trim().is_empty() { "collection" } else { base.trim() })
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A value as text: strings as they are, numbers and booleans written out.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

/// Percent-encoding for a form body.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{
      "info": { "name": "Shop", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json" },
      "auth": { "type": "bearer", "bearer": [{ "key": "token", "value": "{{token}}" }] },
      "variable": [{ "key": "base", "value": "https://api.shop.test" }, { "key": "token", "value": "abc" }],
      "item": [
        { "name": "Users", "item": [
          { "name": "List users", "request": { "method": "GET", "header": [{ "key": "Accept", "value": "application/json" }, { "key": "X-Debug", "value": "1", "disabled": true }], "url": { "raw": "{{base}}/users?page=1" } } },
          { "name": "Admin", "item": [
            { "name": "Create user", "event": [{ "listen": "test" }], "request": { "method": "post", "auth": { "type": "basic", "basic": [{ "key": "username", "value": "user" }, { "key": "password", "value": "pass" }] }, "header": [], "body": { "mode": "raw", "raw": "{\"name\":\"Ann\"}" }, "url": "{{base}}/users" } }
          ] }
        ] },
        { "name": "Login", "request": { "method": "POST", "auth": { "type": "noauth" }, "body": { "mode": "urlencoded", "urlencoded": [{ "key": "user", "value": "a b" }, { "key": "pw", "value": "x&y" }] }, "url": { "protocol": "https", "host": ["api", "shop", "test"], "path": ["login"] } } },
        { "name": "Upload", "request": { "method": "POST", "auth": { "type": "oauth2" }, "body": { "mode": "formdata", "formdata": [] }, "url": "{{base}}/files" } }
      ]
    }"#;

    #[test]
    fn imports_folders_auth_bodies_and_variables_and_says_what_it_left_out() {
        let (c, left_out) = import(FILE).unwrap();
        assert_eq!(c.name, "Shop");
        assert_eq!(c.variables, vec![("base".into(), "https://api.shop.test".into()), ("token".into(), "abc".into())]);
        let labels: Vec<String> = c.requests.iter().map(Request::label).collect();
        assert_eq!(labels, ["Users / List users", "Users / Admin / Create user", "Login", "Upload"]);

        let list = &c.requests[0];
        assert_eq!(list.url, "{{base}}/users?page=1");
        assert_eq!(list.headers, "Accept: application/json\n# X-Debug: 1\nAuthorization: Bearer {{token}}");

        let create = &c.requests[1];
        assert_eq!(create.method, "POST");
        assert_eq!(create.headers, "Authorization: Basic dXNlcjpwYXNz", "its own auth wins");
        assert_eq!(create.body, "{\"name\":\"Ann\"}");

        let login = &c.requests[2];
        assert_eq!(login.url, "https://api.shop.test/login");
        assert_eq!(login.body, "user=a+b&pw=x%26y");
        assert_eq!(login.headers, "Content-Type: application/x-www-form-urlencoded", "noauth sends no Authorization");

        assert!(left_out.contains(&"scripts".to_owned()));
        assert!(left_out.contains(&"oauth2 auth".to_owned()));
        assert!(left_out.contains(&"form-data bodies".to_owned()));
    }

    #[test]
    fn an_export_imports_back_the_same() {
        let (c, _) = import(FILE).unwrap();
        let (back, left_out) = import(&export(&c)).unwrap();
        assert_eq!(back, c);
        assert!(left_out.is_empty());
        let file: Value = serde_json::from_str(&export(&c)).unwrap();
        assert_eq!(file["info"]["schema"], SCHEMA);
        assert_eq!(file["item"][0]["name"], "Users", "folders are rebuilt");
        assert_eq!(file["item"][0]["item"][1]["item"][0]["name"], "Create user");
    }

    #[test]
    fn refuses_what_is_not_a_postman_collection() {
        assert!(import("not json").is_err());
        assert!(import(r#"{"info": {"name": "x"}}"#).is_err());
        assert!(import(r#"{"openapi": "3.0.0"}"#).is_err());
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name(&Collection { name: "Shop / v2".into(), ..Default::default() }), "Shop _ v2.postman_collection.json");
    }
}
