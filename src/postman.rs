//! Postman collections (format v2.0 and v2.1) in and out.
//!
//! What this extension has no place for is left out on import and said so:
//! file uploads and auth other than Bearer, Basic and API key.

use serde_json::{Value, json};

use crate::model::{Auth, BodyMode, Collection, Environment, Example, Folder, Kind, Kv, OAuth2, RAW, Request};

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
    let mut left_out = Vec::new();
    let mut c = Collection { name: str_of(info, "name").unwrap_or("Imported").to_owned(), ..Default::default() };
    c.variables = list(v, "variable").iter().filter_map(|x| kv(x, "key")).collect();
    c.auth = match auth(v.get("auth"), &mut left_out) {
        Auth::Inherit => Auth::None,
        a => a,
    };
    (c.pre_script, c.post_script) = (script(v, "prerequest"), script(v, "test"));
    items(list(v, "item"), &[], None, &mut c, &mut left_out);
    left_out.dedup();
    Ok((c, left_out))
}

/// The environment in a Postman environment file, or None when it is not one.
pub fn environment(text: &str) -> Option<Environment> {
    let v: Value = serde_json::from_str(text).ok()?;
    // An export from Postman's API wraps it: {"environment": {...}}.
    let v = v.get("environment").unwrap_or(&v);
    if v.get("info").is_some() || !v["values"].is_array() || !(v["_postman_variable_scope"] == "environment" || v.get("name").is_some()) {
        return None;
    }
    let variables = list(v, "values")
        .iter()
        .filter_map(|x| {
            let mut kv = kv(x, "key")?;
            kv.on = x["enabled"].as_bool().unwrap_or(true);
            Some(kv)
        })
        .collect();
    Some(Environment { name: str_of(v, "name").unwrap_or("Imported").to_owned(), variables })
}

fn items(found: &[Value], folder: &[String], folder_auth: Option<&Auth>, c: &mut Collection, left_out: &mut Vec<String>) {
    for item in found {
        let name = str_of(item, "name").unwrap_or("Untitled").to_owned();
        let Some(r) = item.get("request") else {
            // A folder: its own auth, if it has one, for what is in it.
            let own = item.get("auth").map(|a| auth(Some(a), left_out)).filter(|a| *a != Auth::Inherit);
            let inner: Vec<String> = folder.iter().cloned().chain([name]).collect();
            let (pre_script, post_script) = (script(item, "prerequest"), script(item, "test"));
            if !pre_script.is_empty() || !post_script.is_empty() {
                c.folders.push(Folder { path: inner.clone(), pre_script, post_script });
            }
            items(list(item, "item"), &inner, own.as_ref().or(folder_auth), c, left_out);
            continue;
        };
        let mut req = request(name, folder, r, left_out);
        (req.pre_script, req.post_script) = (script(item, "prerequest"), script(item, "test"));
        // Its saved responses, each with the request that got it (the request itself when that is missing).
        req.examples = list(item, "response")
            .iter()
            .map(|x| {
                let sent = x.get("originalRequest").map_or_else(|| req.clone(), |o| request(String::new(), folder, o, &mut Vec::new()));
                Example {
                    name: str_of(x, "name").unwrap_or("Example").to_owned(),
                    method: sent.method,
                    url: sent.url,
                    headers: sent.headers,
                    body: sent.body,
                    status: x["code"].as_u64().and_then(|c| u16::try_from(c).ok()).unwrap_or(200),
                    response_headers: list(x, "header").iter().filter_map(|h| kv(h, "key")).collect(),
                    response: text_of(&x["body"]),
                }
            })
            .collect();
        if let (Auth::Inherit, Some(a)) = (&req.auth, folder_auth) {
            req.auth = a.clone();
        }
        c.requests.push(req);
    }
}

fn request(name: String, folder: &[String], r: &Value, left_out: &mut Vec<String>) -> Request {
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
    // Parameters turned off are not in the raw url; Postman keeps them in the query list.
    req.params_off = list(&r["url"], "query").iter().filter_map(|q| kv(q, "key")).filter(|q| !q.on).collect();
    req.headers = list(r, "header").iter().filter_map(|h| kv(h, "key")).collect();
    req.auth = auth(r.get("auth"), left_out);
    let body = &r["body"];
    match str_of(body, "mode") {
        Some("raw") => {
            req.body = text_of(&body["raw"]);
            let language = body["options"]["raw"]["language"].as_str();
            req.body_mode = match RAW.iter().find(|r| Some(r.2) == language) {
                Some(r) => r.0,
                None if serde_json::from_str::<Value>(&req.body).is_ok() => BodyMode::Json,
                None => BodyMode::Text,
            };
        }
        Some("urlencoded") => {
            req.body_mode = BodyMode::Form;
            req.form = list(body, "urlencoded").iter().filter_map(|p| kv(p, "key")).collect();
        }
        Some("graphql") => {
            req.kind = Kind::Graphql;
            req.method = "POST".into();
            req.query = text_of(&body["graphql"]["query"]);
            // A string in Postman's own files, an object in some others.
            req.variables = match &body["graphql"]["variables"] {
                Value::Null => "{}".into(),
                Value::String(v) => v.clone(),
                v => serde_json::to_string_pretty(v).unwrap_or_default(),
            };
        }
        // Files keep their paths; Portix asks for each to be chosen again before it sends it.
        Some("formdata") => {
            req.body_mode = BodyMode::Multipart;
            for p in list(body, "formdata") {
                let Some(mut field) = kv(p, "key") else { continue };
                if str_of(p, "type") == Some("file") {
                    field.value = src(&p["src"]);
                    req.files.push(field);
                } else {
                    req.form_data.push(field);
                }
            }
        }
        Some("file") => {
            req.body_mode = BodyMode::File;
            req.file = src(&body["file"]["src"]);
        }
        _ => {}
    }
    req
}

/// A Postman auth: inherit when there is none, `noauth` for none.
fn auth(auth: Option<&Value>, left_out: &mut Vec<String>) -> Auth {
    let Some(auth) = auth.filter(|a| !a.is_null()) else { return Auth::Inherit };
    let Some(kind) = str_of(auth, "type") else { return Auth::Inherit };
    // v2.1 keeps each value as [{key, value}], v2.0 as {key: value}.
    let get = |key: &str| -> String {
        match &auth[kind] {
            Value::Array(list) => list.iter().find(|x| str_of(x, "key") == Some(key)).map(|x| text_of(&x["value"])).unwrap_or_default(),
            o => text_of(&o[key]),
        }
    };
    match kind {
        "noauth" => Auth::None,
        "bearer" => Auth::Bearer { token: get("token") },
        "basic" => Auth::Basic { username: get("username"), password: get("password") },
        "apikey" if get("in") != "query" => Auth::ApiKey { key: get("key"), value: get("value") },
        "digest" => Auth::Digest { username: get("username"), password: get("password") },
        "awsv4" => Auth::Aws { access_key: get("accessKey"), secret_key: get("secretKey"), region: get("region"), service: get("service"), session_token: get("sessionToken") },
        // Postman's grant when it names none is authorization code, which needs a browser.
        "oauth2" if matches!(get("grant_type").as_str(), "client_credentials" | "password_credentials") => Auth::OAuth2(Box::new(OAuth2 {
            grant: if get("grant_type") == "password_credentials" { "password".into() } else { "client_credentials".into() },
            token_url: get("accessTokenUrl"),
            client_id: get("clientId"),
            client_secret: get("clientSecret"),
            scope: get("scope"),
            username: get("username"),
            password: get("password"),
            in_body: get("client_authentication") == "body",
            access_token: get("accessToken"),
            ..OAuth2::default()
        })),
        "oauth2" => {
            left_out.push("OAuth 2.0 by authorization code or implicit grant".into());
            Auth::Inherit
        }
        other => {
            left_out.push(format!("{other} auth"));
            Auth::Inherit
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
    let query: Vec<String> = list(u, "query").iter().filter_map(|q| kv(q, "key")).filter(|q| q.on).map(|q| format!("{}={}", q.key, q.value)).collect();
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
        for (n, f) in r.folder.iter().enumerate() {
            let at = match level.iter().position(|v| v.get("request").is_none() && str_of(v, "name") == Some(f)) {
                Some(at) => at,
                None => {
                    let mut folder = json!({ "name": f, "item": [] });
                    if let Some(e) = c.folders.iter().find(|x| x.path == r.folder[..=n]).and_then(|x| events(&x.pre_script, &x.post_script)) {
                        folder["event"] = e;
                    }
                    level.push(folder);
                    level.len() - 1
                }
            };
            level = level[at]["item"].as_array_mut().expect("a folder holds items");
        }
        let query: Vec<Value> = r.params().iter().map(kv_json).collect();
        let mut request = json!({ "method": r.method, "header": r.headers.iter().map(kv_json).collect::<Vec<_>>(), "url": { "raw": r.url, "query": query } });
        if let Some(a) = auth_json(&r.auth) {
            request["auth"] = a;
        }
        match r.body_mode {
            _ if r.kind == Kind::Graphql => request["body"] = json!({ "mode": "graphql", "graphql": { "query": r.query, "variables": r.variables } }),
            BodyMode::None => {}
            m @ (BodyMode::Json | BodyMode::Text | BodyMode::Javascript | BodyMode::Html | BodyMode::Xml) => {
                let language = m.raw().map_or("text", |r| r.2);
                request["body"] = json!({ "mode": "raw", "raw": r.body, "options": { "raw": { "language": language } } });
            }
            BodyMode::Form => request["body"] = json!({ "mode": "urlencoded", "urlencoded": r.form.iter().map(kv_json).collect::<Vec<_>>() }),
            BodyMode::Multipart => {
                let file = |p: &Kv| {
                    let mut v = json!({ "key": p.key, "type": "file", "src": p.value });
                    if !p.on {
                        v["disabled"] = true.into();
                    }
                    v
                };
                let text = |p: &Kv| {
                    let mut v = kv_json(p);
                    v["type"] = "text".into();
                    v
                };
                request["body"] = json!({ "mode": "formdata", "formdata": r.form_data.iter().map(text).chain(r.files.iter().map(file)).collect::<Vec<_>>() });
            }
            BodyMode::File => request["body"] = json!({ "mode": "file", "file": { "src": r.file } }),
        }
        let mut item = json!({ "name": r.name, "request": request });
        if !r.examples.is_empty() {
            item["response"] = r
                .examples
                .iter()
                .map(|x| {
                    let mut sent = json!({ "method": x.method, "header": x.headers.iter().map(kv_json).collect::<Vec<_>>(), "url": { "raw": x.url } });
                    if !x.body.is_empty() {
                        sent["body"] = json!({ "mode": "raw", "raw": x.body });
                    }
                    json!({ "name": x.name, "originalRequest": sent, "status": crate::model::reason(x.status), "code": x.status, "header": x.response_headers.iter().map(kv_json).collect::<Vec<_>>(), "body": x.response })
                })
                .collect();
        }
        if let Some(e) = events(&r.pre_script, &r.post_script) {
            item["event"] = e;
        }
        level.push(item);
    }
    let mut file = json!({ "info": { "name": c.name, "schema": SCHEMA }, "item": root, "variable": c.variables.iter().map(kv_json).collect::<Vec<_>>() });
    if let Some(a) = auth_json(&c.auth) {
        file["auth"] = a;
    }
    if let Some(e) = events(&c.pre_script, &c.post_script) {
        file["event"] = e;
    }
    serde_json::to_string_pretty(&file).unwrap_or_default()
}

fn auth_json(a: &Auth) -> Option<Value> {
    let pairs = |kind: &str, list: &[(&str, &str)]| json!({ "type": kind, kind: list.iter().map(|(k, v)| json!({ "key": k, "value": v, "type": "string" })).collect::<Vec<_>>() });
    match a {
        Auth::Inherit => None,
        Auth::None => Some(json!({ "type": "noauth" })),
        Auth::Bearer { token } => Some(pairs("bearer", &[("token", token)])),
        Auth::Basic { username, password } => Some(pairs("basic", &[("username", username), ("password", password)])),
        Auth::ApiKey { key, value } => Some(pairs("apikey", &[("key", key), ("value", value), ("in", "header")])),
        Auth::Digest { username, password } => Some(pairs("digest", &[("username", username), ("password", password)])),
        Auth::Aws { access_key, secret_key, region, service, session_token } => Some(pairs("awsv4", &[("accessKey", access_key), ("secretKey", secret_key), ("region", region), ("service", service), ("sessionToken", session_token)])),
        Auth::OAuth2(o) => {
            let grant = if o.grant == "password" { "password_credentials" } else { "client_credentials" };
            let how = if o.in_body { "body" } else { "header" };
            Some(pairs("oauth2", &[("grant_type", grant), ("accessTokenUrl", &o.token_url), ("clientId", &o.client_id), ("clientSecret", &o.client_secret), ("scope", &o.scope), ("username", &o.username), ("password", &o.password), ("client_authentication", how), ("addTokenTo", "header")]))
        }
    }
}

fn kv_json(p: &Kv) -> Value {
    let mut v = json!({ "key": p.key, "value": p.value });
    if !p.on {
        v["disabled"] = true.into();
    }
    if p.secret {
        v["type"] = "secret".into();
    }
    v
}

/// A file name for an export: the collection's name, safe on every system.
pub fn file_name(c: &Collection) -> String {
    let base: String = c.name.chars().map(|ch| if ch.is_alphanumeric() || matches!(ch, '-' | '_' | ' ') { ch } else { '_' }).collect();
    format!("{}.postman_collection.json", if base.trim().is_empty() { "collection" } else { base.trim() })
}

/// The script `v` runs on `listen` (prerequest or test), its lines joined.
fn script(v: &Value, listen: &str) -> String {
    let Some(e) = list(v, "event").iter().find(|e| str_of(e, "listen") == Some(listen)) else { return String::new() };
    match &e["script"]["exec"] {
        Value::Array(lines) => lines.iter().map(text_of).collect::<Vec<_>>().join("\n"),
        exec => text_of(exec),
    }
}

/// Postman's events for these scripts, or None when both are empty.
fn events(pre: &str, post: &str) -> Option<Value> {
    let e: Vec<Value> = [("prerequest", pre), ("test", post)].iter().filter(|(_, s)| !s.is_empty()).map(|(listen, s)| json!({ "listen": listen, "script": { "type": "text/javascript", "exec": s.split('\n').collect::<Vec<_>>() } })).collect();
    (!e.is_empty()).then_some(Value::Array(e))
}

fn kv(v: &Value, key: &str) -> Option<Kv> {
    Some(Kv { key: str_of(v, key)?.to_owned(), value: text_of(&v["value"]), on: !v["disabled"].as_bool().unwrap_or(false), secret: v["type"] == "secret" })
}

/// A file's path as Postman keeps it: a string, or a list whose first is used.
fn src(v: &Value) -> String {
    match v {
        Value::Array(a) => a.first().and_then(Value::as_str).unwrap_or_default().to_owned(),
        v => v.as_str().unwrap_or_default().to_owned(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raw_body_keeps_its_language() {
        let r = Request { method: "POST".into(), body_mode: BodyMode::Xml, body: "<a/>".into(), ..Request::new("x") };
        let (back, _) = import(&export(&Collection { name: "c".into(), requests: vec![r], ..Default::default() })).unwrap();
        assert_eq!((back.requests[0].body_mode, back.requests[0].wire(&back).unwrap().headers.iter().any(|(k, v)| k == "Content-Type" && v == "application/xml")), (BodyMode::Xml, true));
    }

    const FILE: &str = r#"{
      "info": { "name": "Shop", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json" },
      "auth": { "type": "bearer", "bearer": [{ "key": "token", "value": "{{token}}" }] },
      "variable": [{ "key": "base", "value": "https://api.shop.test" }, { "key": "token", "value": "abc" }],
      "item": [
        { "name": "Users", "item": [
          { "name": "List users", "request": { "method": "GET", "header": [{ "key": "Accept", "value": "application/json" }, { "key": "X-Debug", "value": "1", "disabled": true }], "url": { "raw": "{{base}}/users?page=1", "query": [{ "key": "page", "value": "1" }, { "key": "q", "value": "ann", "disabled": true }] } } },
          { "name": "Admin", "auth": { "type": "apikey", "apikey": [{ "key": "key", "value": "X-Key" }, { "key": "value", "value": "k1" }] }, "item": [
            { "name": "Create user", "event": [{ "listen": "test" }], "request": { "method": "post", "header": [], "body": { "mode": "raw", "raw": "{\"name\":\"Ann\"}", "options": { "raw": { "language": "json" } } }, "url": "{{base}}/users" } },
            { "name": "Basic", "request": { "method": "GET", "auth": { "type": "basic", "basic": [{ "key": "username", "value": "u" }, { "key": "password", "value": "p" }] }, "url": "{{base}}/me" } }
          ] }
        ] },
        { "name": "Login", "request": { "method": "POST", "auth": { "type": "noauth" }, "body": { "mode": "urlencoded", "urlencoded": [{ "key": "user", "value": "a b" }] }, "url": { "protocol": "https", "host": ["api", "shop", "test"], "path": ["login"] } } },
        { "name": "Upload", "request": { "method": "POST", "auth": { "type": "oauth2" }, "body": { "mode": "formdata", "formdata": [{ "key": "note", "value": "hi", "type": "text" }, { "key": "doc", "type": "file", "src": ["/tmp/a.pdf"] }] }, "url": "{{base}}/files" } }
      ]
    }"#;

    #[test]
    fn imports_folders_auth_bodies_params_and_variables_and_says_what_it_left_out() {
        let (c, left_out) = import(FILE).unwrap();
        assert_eq!(c.name, "Shop");
        assert_eq!(c.auth, Auth::Bearer { token: "{{token}}".into() });
        assert_eq!(c.variables, vec![Kv::new("base", "https://api.shop.test"), Kv::new("token", "abc")]);
        let paths: Vec<String> = c.requests.iter().map(|r| r.path().join(" / ")).collect();
        assert_eq!(paths, ["Users / List users", "Users / Admin / Create user", "Users / Admin / Basic", "Login", "Upload"]);

        let list = &c.requests[0];
        assert_eq!(list.auth, Auth::Inherit);
        assert_eq!(list.headers[1], Kv { on: false, ..Kv::new("X-Debug", "1") });
        assert_eq!(list.params(), vec![Kv::new("page", "1"), Kv { on: false, ..Kv::new("q", "ann") }]);

        let create = &c.requests[1];
        assert_eq!((create.method.as_str(), &create.body_mode, create.body.as_str()), ("POST", &BodyMode::Json, "{\"name\":\"Ann\"}"));
        assert_eq!(create.auth, Auth::ApiKey { key: "X-Key".into(), value: "k1".into() }, "its folder's auth");
        assert_eq!(c.requests[2].auth, Auth::Basic { username: "u".into(), password: "p".into() }, "its own auth wins");

        let login = &c.requests[3];
        assert_eq!((login.url.as_str(), &login.auth), ("https://api.shop.test/login", &Auth::None));
        assert_eq!((&login.body_mode, &login.form), (&BodyMode::Form, &vec![Kv::new("user", "a b")]));

        assert!(!left_out.contains(&"scripts".to_owned()), "an event with no script is nothing to leave out");
        assert!(left_out.contains(&"OAuth 2.0 by authorization code or implicit grant".to_owned()));
        let upload = &c.requests[4];
        assert_eq!((upload.body_mode, &upload.form_data, &upload.files), (BodyMode::Multipart, &vec![Kv::new("note", "hi")], &vec![Kv::new("doc", "/tmp/a.pdf")]));
        let back = import(&export(&c)).unwrap().0;
        assert_eq!((&back.requests[4].form_data, &back.requests[4].files), (&upload.form_data, &upload.files), "form-data goes out and comes back");
    }

    #[test]
    fn an_export_imports_back_the_same() {
        let (c, _) = import(FILE).unwrap();
        let (back, left_out) = import(&export(&c)).unwrap();
        assert_eq!(back, c);
        assert!(left_out.is_empty());
        let file: Value = serde_json::from_str(&export(&c)).unwrap();
        assert_eq!(file["info"]["schema"], SCHEMA);
        assert_eq!(file["item"][0]["item"][1]["item"][0]["name"], "Create user", "folders are rebuilt");
    }

    #[test]
    fn graphql_imports_as_graphql_and_exports_back() {
        let text = r#"{"info":{"name":"G","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[{"name":"q","request":{"method":"POST","url":"http://x/graphql","body":{"mode":"graphql","graphql":{"query":"{ me { id } }","variables":"{\"a\":1}"}}}}]}"#;
        let (c, _) = import(text).unwrap();
        let r = &c.requests[0];
        assert_eq!((r.kind, r.query.as_str(), r.variables.as_str()), (Kind::Graphql, "{ me { id } }", "{\"a\":1}"));
        let (again, _) = import(&export(&c)).unwrap();
        assert_eq!(again.requests[0], *r);
    }

    #[test]
    fn scripts_import_and_export_back() {
        let text = r#"{"info":{"name":"S","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
          "event":[{"listen":"prerequest","script":{"type":"text/javascript","exec":["pm.environment.set('a', 1);"]}}],
          "item":[{"name":"r","event":[{"listen":"test","script":{"exec":["pm.test('ok', () => {});","// end"]}}],"request":{"method":"GET","url":"http://x"}}]}"#;
        let (c, left_out) = import(text).unwrap();
        assert_eq!(c.pre_script, "pm.environment.set('a', 1);");
        assert_eq!(c.requests[0].post_script, "pm.test('ok', () => {});\n// end");
        assert!(left_out.is_empty());
        let (back, _) = import(&export(&c)).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn folder_scripts_import_and_export_back() {
        let text = r#"{"info":{"name":"S","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
          "item":[{"name":"F","event":[{"listen":"prerequest","script":{"exec":["a"]}}],"item":[
            {"name":"G","event":[{"listen":"test","script":{"exec":["b"]}}],"item":[{"name":"r","request":{"method":"GET","url":"http://x"}}]}]}]}"#;
        let (c, left_out) = import(text).unwrap();
        assert!(left_out.is_empty());
        let f = |path: &[&str], pre: &str, post: &str| Folder { path: path.iter().map(|p| p.to_string()).collect(), pre_script: pre.into(), post_script: post.into() };
        assert_eq!(c.folders, vec![f(&["F"], "a", ""), f(&["F", "G"], "", "b")]);
        assert_eq!(import(&export(&c)).unwrap().0, c);
    }

    #[test]
    fn examples_import_and_export_back() {
        let text = r#"{"info":{"name":"E","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
          "item":[{"name":"update-deposit","request":{"method":"PUT","url":"{{base}}/retirement/monthly-deposit"},
            "response":[{"name":"example","originalRequest":{"method":"PUT","header":[{"key":"X","value":"1"}],"body":{"mode":"raw","raw":"{\"a\":1}"},"url":{"raw":"{{base}}/retirement/monthly-deposit"}},
              "status":"OK","code":200,"header":[{"key":"Content-Type","value":"application/json"}],"body":"{\"responseCode\":\"00\"}"}]}]}"#;
        let (c, left_out) = import(text).unwrap();
        assert!(left_out.is_empty());
        let x = &c.requests[0].examples[0];
        assert_eq!((x.name.as_str(), x.method.as_str(), x.url.as_str(), x.status), ("example", "PUT", "{{base}}/retirement/monthly-deposit", 200));
        assert_eq!((x.headers.clone(), x.body.as_str()), (vec![Kv::new("X", "1")], "{\"a\":1}"));
        assert_eq!((x.response_headers.clone(), x.response.as_str()), (vec![Kv::new("Content-Type", "application/json")], "{\"responseCode\":\"00\"}"));
        assert_eq!(import(&export(&c)).unwrap().0, c);
    }

    #[test]
    fn reads_a_postman_environment_and_nothing_else() {
        let text = r#"{"id":"1","name":"Dev","values":[{"key":"base","value":"http://x","enabled":true},{"key":"off","value":"1","enabled":false},{"key":"n","value":3}],"_postman_variable_scope":"environment"}"#;
        let e = environment(text).unwrap();
        assert_eq!(e.name, "Dev");
        assert_eq!(e.variables, vec![Kv::new("base", "http://x"), Kv { on: false, ..Kv::new("off", "1") }, Kv::new("n", "3")]);
        let secret = kv(&serde_json::json!({ "key": "token", "value": "t", "type": "secret" }), "key").unwrap();
        assert!(secret.secret);
        assert_eq!(kv_json(&secret)["type"], "secret");
        assert!(environment(r#"{"info":{"name":"c"},"item":[]}"#).is_none());
        assert!(environment("not json").is_none());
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
