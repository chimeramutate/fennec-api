//! Collections from other API clients: Insomnia (export v4, and v5 in
//! YAML), Bruno's collection JSON, and OpenAPI 3 or Swagger 2 descriptions,
//! in JSON or YAML. Postman's own files go to `postman`.

use serde_json::{Map, Value, json};

use crate::model::{Auth, BodyMode, Collection, Example, Kind, Kv, OAuth2, RAW, Request};

/// The collection in `text`, whichever format it is in, and what was left out.
pub fn any(text: &str) -> Result<(Collection, Vec<String>), String> {
    let v = parse(text).ok_or("This is not a JSON or YAML file.")?;
    let v = v.get("collection").filter(|c| c.get("info").is_some()).unwrap_or(&v);
    let mut left_out = Vec::new();
    let c = if v.get("info").and_then(|i| i.get("schema")).is_some() && v.get("openapi").is_none() {
        return crate::postman::import(&v.to_string());
    } else if v["_type"] == "export" {
        insomnia_v4(v, &mut left_out)
    } else if v["type"].as_str().is_some_and(|t| t.starts_with("collection.insomnia.rest")) {
        insomnia_v5(v, &mut left_out)
    } else if v.get("brunoConfig").is_some() || (v["version"] == "1" && v["items"].is_array()) {
        bruno(v, &mut left_out)
    } else if v.get("openapi").is_some() || v.get("swagger").is_some() {
        openapi(v, &mut left_out)
    } else {
        return Err("This is not a Postman, Insomnia, Bruno or OpenAPI file.".into());
    };
    left_out.sort();
    left_out.dedup();
    Ok((c, left_out))
}

/// JSON, or YAML with its keys made text (a status code such as `200:` is a number in YAML).
fn parse(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        return Some(v);
    }
    fn conv(y: serde_yaml::Value) -> Value {
        match y {
            serde_yaml::Value::Null => Value::Null,
            serde_yaml::Value::Bool(b) => Value::Bool(b),
            serde_yaml::Value::Number(n) => serde_json::to_value(n).unwrap_or(Value::Null),
            serde_yaml::Value::String(s) => Value::String(s),
            serde_yaml::Value::Sequence(s) => Value::Array(s.into_iter().map(conv).collect()),
            serde_yaml::Value::Mapping(m) => Value::Object(
                m.into_iter()
                    .map(|(k, v)| {
                        let key = match conv(k) {
                            Value::String(s) => s,
                            other => other.to_string(),
                        };
                        (key, conv(v))
                    })
                    .collect(),
            ),
            serde_yaml::Value::Tagged(t) => conv(t.value),
        }
    }
    let y: serde_yaml::Value = serde_yaml::from_str(text).ok()?;
    matches!(y, serde_yaml::Value::Mapping(_)).then(|| conv(y))
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map_or(&[], Vec::as_slice)
}

/// Text as it is, other JSON as pretty text.
fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => serde_json::to_string_pretty(v).unwrap_or_default(),
    }
}

/// A body's mode from its content type.
fn mode_of(mime: &str, body: &str) -> BodyMode {
    let mime = mime.split(';').next().unwrap_or_default().trim();
    match RAW.iter().find(|r| r.3 == mime) {
        Some(r) => r.0,
        None if mime.ends_with("+json") || serde_json::from_str::<Value>(body).is_ok_and(|v| v.is_object() || v.is_array()) => BodyMode::Json,
        None if mime.ends_with("xml") => BodyMode::Xml,
        None => BodyMode::Text,
    }
}

// Insomnia

/// Insomnia's `{{ _.name }}` and its tags for generated values, as `{{name}}` and `{{$guid}}`.
fn untag(t: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    loop {
        let next = [rest.find("{{"), rest.find("{%")].into_iter().flatten().min();
        let Some(at) = next else { break };
        let close = if rest[at..].starts_with("{{") { "}}" } else { "%}" };
        let Some(end) = rest[at + 2..].find(close) else { break };
        let inner = rest[at + 2..at + 2 + end].trim();
        out.push_str(&rest[..at]);
        out.push_str(&if close == "}}" {
            format!("{{{{{}}}}}", inner.strip_prefix("_.").unwrap_or(inner))
        } else if inner.starts_with("uuid") {
            "{{$guid}}".into()
        } else if inner.starts_with("now") && inner.contains("unix") {
            "{{$timestamp}}".into()
        } else if inner.starts_with("now") {
            "{{$isoTimestamp}}".into()
        } else {
            rest[at..at + 2 + end + 2].to_owned()
        });
        rest = &rest[at + 2 + end + 2..];
    }
    out + rest
}

fn insomnia_rows(rows: &[Value], name: &str) -> Vec<Kv> {
    rows.iter().filter(|r| !s(r, name).is_empty()).map(|r| Kv { on: r["disabled"] != true, ..Kv::new(&untag(s(r, name)), &untag(s(r, "value"))) }).collect()
}

fn insomnia_auth(a: &Value, left_out: &mut Vec<String>) -> Auth {
    let t = |k: &str| untag(s(a, k));
    if a["disabled"] == true {
        return Auth::Inherit;
    }
    match s(a, "type") {
        "" => Auth::Inherit,
        "none" => Auth::None,
        "bearer" => Auth::Bearer { token: t("token") },
        "basic" => Auth::Basic { username: t("username"), password: t("password") },
        "digest" => Auth::Digest { username: t("username"), password: t("password") },
        "apikey" if s(a, "addTo") != "queryParams" && s(a, "addTo") != "cookie" => Auth::ApiKey { key: t("key"), value: t("value") },
        "iam" => Auth::Aws { access_key: t("accessKeyId"), secret_key: t("secretAccessKey"), region: t("region"), service: t("service"), session_token: t("sessionToken") },
        "oauth2" if matches!(s(a, "grantType"), "client_credentials" | "password") => Auth::OAuth2(Box::new(OAuth2 {
            grant: s(a, "grantType").into(),
            token_url: t("accessTokenUrl"),
            client_id: t("clientId"),
            client_secret: t("clientSecret"),
            scope: t("scope"),
            username: t("username"),
            password: t("password"),
            in_body: a["credentialsInBody"] == true,
            ..OAuth2::default()
        })),
        other => {
            left_out.push(format!("{other} auth"));
            Auth::Inherit
        }
    }
}

/// An Insomnia request, in v4's or v5's shape (they share these fields).
fn insomnia_request(r: &Value, folder: &[String], left_out: &mut Vec<String>) -> Request {
    let body = &r["body"];
    let mime = s(body, "mimeType");
    let mut req = Request { folder: folder.to_vec(), ..Request::new(s(r, "name")) };
    if mime == "application/graphql" {
        req = Request { folder: folder.to_vec(), ..Request::new_graphql(s(r, "name")) };
        let g: Value = serde_json::from_str(s(body, "text")).unwrap_or_default();
        req.query = untag(s(&g, "query"));
        req.variables = if g["variables"].is_null() { "{}".into() } else { untag(&text(&g["variables"])) };
    } else {
        req.method = s(r, "method").to_ascii_uppercase();
        match mime {
            "" => {}
            "application/x-www-form-urlencoded" => (req.body_mode, req.form) = (BodyMode::Form, insomnia_rows(arr(body, "params"), "name")),
            "multipart/form-data" => {
                req.body_mode = BodyMode::Multipart;
                let (files, fields): (Vec<&Value>, Vec<&Value>) = arr(body, "params").iter().partition(|p| p["type"] == "file");
                req.form_data = insomnia_rows(&fields.into_iter().cloned().collect::<Vec<_>>(), "name");
                req.files = files.iter().map(|f| Kv { on: f["disabled"] != true, ..Kv::new(s(f, "name"), s(f, "fileName")) }).collect();
            }
            "application/octet-stream" if body.get("fileName").is_some() => (req.body_mode, req.file) = (BodyMode::File, s(body, "fileName").into()),
            m => {
                req.body = untag(s(body, "text"));
                req.body_mode = mode_of(m, &req.body);
            }
        }
    }
    if req.method.is_empty() {
        req.method = "GET".into();
    }
    req.url = untag(s(r, "url"));
    let params = insomnia_rows(arr(r, "parameters"), "name");
    if !params.is_empty() {
        let mut all = req.params();
        all.extend(params);
        req.set_params(all);
    }
    req.headers = insomnia_rows(arr(r, "headers"), "name");
    req.auth = insomnia_auth(&r["authentication"], left_out);
    let scripts = [s(r, "preRequestScript"), s(r, "afterResponseScript")];
    if scripts.iter().any(|x| !x.trim().is_empty()) || r["scripts"].is_object() {
        left_out.push("scripts".into());
    }
    req
}

fn variables(data: &Value) -> Vec<Kv> {
    data.as_object().map_or_else(Vec::new, |m| m.iter().map(|(k, v)| Kv::new(k, &untag(&text(v)))).collect())
}

fn insomnia_v4(v: &Value, left_out: &mut Vec<String>) -> Collection {
    let res = arr(v, "resources");
    let workspace = res.iter().find(|r| r["_type"] == "workspace");
    let ws = workspace.map(|w| s(w, "_id")).unwrap_or_default();
    let mut c = Collection { name: workspace.map_or("Imported", |w| s(w, "name")).to_owned(), ..Default::default() };
    // The base environment, which hangs from the workspace, holds the shared variables.
    if let Some(env) = res.iter().find(|r| r["_type"] == "environment" && (s(r, "parentId") == ws || s(r, "parentId").is_empty())) {
        c.variables = variables(&env["data"]);
    }
    let path = |id: &str| {
        let (mut out, mut id) = (Vec::new(), id.to_owned());
        // At most as deep as there are folders, so a loop in the file cannot hang it.
        for _ in 0..res.len() {
            let Some(g) = res.iter().find(|r| r["_type"] == "request_group" && s(r, "_id") == id) else { break };
            out.insert(0, s(g, "name").to_owned());
            id = s(g, "parentId").to_owned();
        }
        out
    };
    for r in res {
        match r["_type"].as_str() {
            Some("request") => {
                let req = insomnia_request(r, &path(s(r, "parentId")), left_out);
                c.requests.push(req);
            }
            Some("grpc_request") => left_out.push("gRPC requests".into()),
            Some("websocket_request") => left_out.push("WebSocket requests".into()),
            _ => {}
        }
    }
    c
}

fn insomnia_v5(v: &Value, left_out: &mut Vec<String>) -> Collection {
    fn walk(items: &[Value], folder: &[String], c: &mut Collection, left_out: &mut Vec<String>) {
        for it in items {
            if let Some(children) = it["children"].as_array() {
                let inner: Vec<String> = folder.iter().cloned().chain([s(it, "name").to_owned()]).collect();
                walk(children, &inner, c, left_out);
            } else if it.get("url").is_some() {
                c.requests.push(insomnia_request(it, folder, left_out));
            }
        }
    }
    let mut c = Collection { name: v["name"].as_str().unwrap_or("Imported").to_owned(), ..Default::default() };
    c.variables = variables(&v["environments"]["data"]);
    walk(arr(v, "collection"), &[], &mut c, left_out);
    c
}

// Bruno

fn bruno_rows(rows: &[Value]) -> Vec<Kv> {
    rows.iter().filter(|r| !s(r, "name").is_empty()).map(|r| Kv { on: r["enabled"] != false, ..Kv::new(s(r, "name"), &text(&r["value"])) }).collect()
}

fn bruno_auth(a: &Value, left_out: &mut Vec<String>) -> Auth {
    let mode = s(a, "mode");
    let x = &a[mode];
    let t = |k: &str| s(x, k).to_owned();
    match mode {
        "" | "inherit" => Auth::Inherit,
        "none" => Auth::None,
        "bearer" => Auth::Bearer { token: t("token") },
        "basic" => Auth::Basic { username: t("username"), password: t("password") },
        "digest" => Auth::Digest { username: t("username"), password: t("password") },
        "apikey" if s(x, "placement") != "queryparams" => Auth::ApiKey { key: t("key"), value: t("value") },
        "awsv4" => Auth::Aws { access_key: t("accessKeyId"), secret_key: t("secretAccessKey"), region: t("region"), service: t("service"), session_token: t("sessionToken") },
        "oauth2" if matches!(s(x, "grantType"), "client_credentials" | "password") => Auth::OAuth2(Box::new(OAuth2 {
            grant: t("grantType"),
            token_url: t("accessTokenUrl"),
            client_id: t("clientId"),
            client_secret: t("clientSecret"),
            scope: t("scope"),
            username: t("username"),
            password: t("password"),
            ..OAuth2::default()
        })),
        other => {
            left_out.push(format!("{other} auth"));
            Auth::Inherit
        }
    }
}

fn bruno(v: &Value, left_out: &mut Vec<String>) -> Collection {
    fn walk(items: &[Value], folder: &[String], c: &mut Collection, left_out: &mut Vec<String>) {
        let mut items: Vec<&Value> = items.iter().collect();
        items.sort_by_key(|i| i["seq"].as_u64().unwrap_or(0));
        for it in items {
            let name = s(it, "name");
            match s(it, "type") {
                "folder" => {
                    let inner: Vec<String> = folder.iter().cloned().chain([name.to_owned()]).collect();
                    walk(arr(it, "items"), &inner, c, left_out);
                }
                t @ ("http-request" | "graphql-request") => {
                    let r = &it["request"];
                    let body = &r["body"];
                    let mut req = if t == "graphql-request" { Request::new_graphql(name) } else { Request::new(name) };
                    req.folder = folder.to_vec();
                    if t == "graphql-request" || s(body, "mode") == "graphql" {
                        req.kind = Kind::Graphql;
                        req.method = "POST".into();
                        req.query = s(&body["graphql"], "query").into();
                        let vars = s(&body["graphql"], "variables");
                        req.variables = if vars.trim().is_empty() { "{}".into() } else { vars.into() };
                    } else {
                        req.method = s(r, "method").to_ascii_uppercase();
                        match s(body, "mode") {
                            "json" => (req.body_mode, req.body) = (BodyMode::Json, s(body, "json").into()),
                            "xml" => (req.body_mode, req.body) = (BodyMode::Xml, s(body, "xml").into()),
                            "text" | "sparql" => (req.body_mode, req.body) = (BodyMode::Text, s(body, s(body, "mode")).into()),
                            "formUrlEncoded" => (req.body_mode, req.form) = (BodyMode::Form, bruno_rows(arr(body, "formUrlEncoded"))),
                            "multipartForm" => {
                                req.body_mode = BodyMode::Multipart;
                                let (files, fields): (Vec<Value>, Vec<Value>) = arr(body, "multipartForm").iter().cloned().partition(|p| p["type"] == "file");
                                req.form_data = bruno_rows(&fields);
                                req.files = files.iter().map(|f| Kv { on: f["enabled"] != false, ..Kv::new(s(f, "name"), arr(f, "value").first().and_then(Value::as_str).unwrap_or_default()) }).collect();
                            }
                            "file" => {
                                req.body_mode = BodyMode::File;
                                req.file = arr(body, "file").iter().find(|f| f["selected"] != false).map_or("", |f| s(f, "filePath")).into();
                            }
                            _ => {}
                        }
                    }
                    if req.method.is_empty() {
                        req.method = "GET".into();
                    }
                    req.url = s(r, "url").into();
                    // Query parameters are in the url already; those turned off are kept aside.
                    req.params_off = bruno_rows(arr(r, "params")).into_iter().zip(arr(r, "params")).filter(|(p, x)| !p.on && x["type"] != "path").map(|(p, _)| p).collect();
                    req.headers = bruno_rows(arr(r, "headers"));
                    req.auth = bruno_auth(&r["auth"], left_out);
                    let script = &r["script"];
                    if !s(script, "req").trim().is_empty() || !s(script, "res").trim().is_empty() || !s(r, "tests").trim().is_empty() {
                        left_out.push("scripts".into());
                    }
                    c.requests.push(req);
                }
                _ => {}
            }
        }
    }
    let name = v["name"].as_str().or_else(|| v["brunoConfig"]["name"].as_str()).unwrap_or("Imported");
    let mut c = Collection { name: name.to_owned(), ..Default::default() };
    let root = &v["root"]["request"];
    c.variables = bruno_rows(arr(&root["vars"], "req"));
    // The first environment's values, where the collection has none of its own.
    for e in arr(v, "environments").iter().take(1) {
        for kv in bruno_rows(arr(e, "variables")) {
            if !c.variables.iter().any(|x| x.key == kv.key) {
                c.variables.push(kv);
            }
        }
    }
    c.auth = match bruno_auth(&root["auth"], left_out) {
        Auth::Inherit => Auth::None,
        a => a,
    };
    walk(arr(v, "items"), &[], &mut c, left_out);
    c
}

// OpenAPI

/// `v` with a local `$ref` followed, a few steps at most.
fn deref<'a>(doc: &'a Value, mut v: &'a Value) -> &'a Value {
    for _ in 0..8 {
        let Some(r) = v["$ref"].as_str().and_then(|r| r.strip_prefix('#')) else { break };
        v = doc.pointer(r).unwrap_or(&Value::Null);
    }
    v
}

/// An example value built from a schema: its example, else a skeleton of its type.
fn sample(doc: &Value, schema: &Value, depth: u8) -> Value {
    let schema = deref(doc, schema);
    if let Some(e) = schema.get("example").or_else(|| schema.get("default")) {
        return e.clone();
    }
    if depth > 6 {
        return Value::Null;
    }
    if let Some(first) = ["allOf", "oneOf", "anyOf"].iter().find_map(|k| schema[k].as_array()) {
        let mut out = Map::new();
        for part in first {
            match sample(doc, part, depth + 1) {
                Value::Object(m) => out.extend(m),
                other if out.is_empty() => return other,
                _ => {}
            }
        }
        return Value::Object(out);
    }
    if let Some(e) = schema["enum"].as_array().and_then(|e| e.first()) {
        return e.clone();
    }
    match schema["type"].as_str() {
        Some("array") => json!([sample(doc, &schema["items"], depth + 1)]),
        Some("string") => json!(match s(schema, "format") {
            "date-time" => "2024-01-01T00:00:00Z",
            "date" => "2024-01-01",
            "uuid" => "00000000-0000-0000-0000-000000000000",
            "email" => "name@example.com",
            _ => "",
        }),
        Some("integer" | "number") => json!(0),
        Some("boolean") => json!(false),
        _ if schema["properties"].is_object() || schema["type"] == "object" => {
            Value::Object(schema["properties"].as_object().map_or_else(Map::new, |p| p.iter().map(|(k, v)| (k.clone(), sample(doc, v, depth + 1))).collect()))
        }
        _ => Value::Null,
    }
}

/// A parameter's value as text: its example, else its schema's.
fn param_value(doc: &Value, p: &Value) -> String {
    let v = p.get("example").cloned().unwrap_or_else(|| sample(doc, if p["schema"].is_null() { p } else { &p["schema"] }, 0));
    match v {
        Value::Null => String::new(),
        Value::String(s) => s,
        v => v.to_string(),
    }
}

fn openapi(doc: &Value, left_out: &mut Vec<String>) -> Collection {
    let title = doc["info"]["title"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("Imported");
    let mut c = Collection { name: title.to_owned(), ..Default::default() };
    // The first server, as the base URL; its {variables} with their defaults.
    let base = if doc.get("swagger").is_some() {
        let host = s(doc, "host");
        let scheme = arr(doc, "schemes").first().and_then(Value::as_str).unwrap_or("https");
        if host.is_empty() { s(doc, "basePath").to_owned() } else { format!("{scheme}://{host}{}", s(doc, "basePath")) }
    } else {
        let server = arr(doc, "servers").first().cloned().unwrap_or_default();
        for (k, v) in server["variables"].as_object().into_iter().flatten() {
            c.variables.push(Kv::new(k, &text(&v["default"])));
        }
        let url = s(&server, "url");
        url.replace('{', "{{").replace('}', "}}")
    };
    c.variables.insert(0, Kv::new("baseUrl", base.trim_end_matches('/')));
    // The first security scheme the whole API asks for.
    let schemes = if doc.get("swagger").is_some() { &doc["securityDefinitions"] } else { &doc["components"]["securitySchemes"] };
    let scheme_auth = |name: &str, left_out: &mut Vec<String>| {
        let sc = deref(doc, &schemes[name]);
        match (s(sc, "type"), s(sc, "scheme").to_ascii_lowercase().as_str()) {
            ("http", "bearer") => Some(Auth::Bearer { token: "{{token}}".into() }),
            ("http", "basic") | ("basic", _) => Some(Auth::Basic { username: "{{username}}".into(), password: "{{password}}".into() }),
            ("http", "digest") => Some(Auth::Digest { username: "{{username}}".into(), password: "{{password}}".into() }),
            ("apiKey", _) if s(sc, "in") == "header" => Some(Auth::ApiKey { key: s(sc, "name").into(), value: "{{apiKey}}".into() }),
            ("oauth2", _) => {
                let flows = &sc["flows"];
                let (grant, flow) = if flows["clientCredentials"].is_object() { ("client_credentials", &flows["clientCredentials"]) } else if flows["password"].is_object() { ("password", &flows["password"]) } else { ("client_credentials", &Value::Null) };
                if flow.is_null() && s(sc, "flow") != "application" && s(sc, "flow") != "password" {
                    left_out.push("OAuth 2.0 flows other than client credentials and password".into());
                    return None;
                }
                let url = if flow.is_null() { s(sc, "tokenUrl") } else { s(flow, "tokenUrl") };
                Some(Auth::OAuth2(Box::new(OAuth2 { grant: grant.into(), token_url: url.into(), client_id: "{{clientId}}".into(), client_secret: "{{clientSecret}}".into(), ..OAuth2::default() })))
            }
            (t, _) if !t.is_empty() => {
                left_out.push(format!("{t} security"));
                None
            }
            _ => None,
        }
    };
    let first = |sec: &Value| arr_of(sec).first().and_then(|r| r.as_object()).and_then(|m| m.keys().next().cloned());
    if let Some(name) = first(&doc["security"]) {
        c.auth = scheme_auth(&name, left_out).unwrap_or(Auth::None);
    } else {
        c.auth = Auth::None;
    }
    for (path, item) in doc["paths"].as_object().into_iter().flatten() {
        let item = deref(doc, item);
        let shared = arr(item, "parameters");
        for method in ["get", "post", "put", "patch", "delete", "head", "options"] {
            let Some(op) = item.get(method) else { continue };
            let name = op["summary"].as_str().or(op["operationId"].as_str()).map_or_else(|| format!("{} {path}", method.to_uppercase()), str::to_owned);
            let mut req = Request::new(name.trim());
            req.method = method.to_uppercase();
            req.folder = arr(op, "tags").first().and_then(Value::as_str).map(|t| vec![t.to_owned()]).unwrap_or_default();
            // {id} in the path as {{id}}, a variable to fill.
            req.url = format!("{{{{baseUrl}}}}{}", path.replace('{', "{{").replace('}', "}}"));
            let params: Vec<&Value> = shared.iter().chain(arr(op, "parameters")).map(|p| deref(doc, p)).collect();
            let mut query = Vec::new();
            let mut form = Vec::new();
            for p in &params {
                let (n, value) = (s(p, "name"), param_value(doc, p));
                let kv = Kv { on: p["required"] == true || !value.is_empty(), ..Kv::new(n, &value) };
                match s(p, "in") {
                    "query" => query.push(kv),
                    "header" => req.headers.push(kv),
                    "path" if !value.is_empty() && !c.variables.iter().any(|v| v.key == n) => c.variables.push(Kv::new(n, &value)),
                    "body" => {
                        req.body_mode = BodyMode::Json;
                        req.body = serde_json::to_string_pretty(&sample(doc, &p["schema"], 0)).unwrap_or_default();
                    }
                    "formData" => form.push(kv),
                    _ => {}
                }
            }
            if !form.is_empty() {
                (req.body_mode, req.form) = (BodyMode::Form, form);
            }
            req.set_params(query);
            let body = deref(doc, &op["requestBody"]);
            if let Some((mime, media)) = body["content"].as_object().and_then(|m| m.iter().next()) {
                let example = media.get("example").cloned().or_else(|| media["examples"].as_object().and_then(|e| e.values().next()).map(|e| deref(doc, e)["value"].clone())).unwrap_or_else(|| sample(doc, &media["schema"], 0));
                match mime.as_str() {
                    "application/x-www-form-urlencoded" | "multipart/form-data" => {
                        let rows: Vec<Kv> = example.as_object().into_iter().flatten().map(|(k, v)| Kv::new(k, &text(v))).collect();
                        if mime == "multipart/form-data" { (req.body_mode, req.form_data) = (BodyMode::Multipart, rows) } else { (req.body_mode, req.form) = (BodyMode::Form, rows) }
                    }
                    "application/octet-stream" => req.body_mode = BodyMode::File,
                    m => {
                        req.body = text(&example);
                        req.body_mode = mode_of(m, &req.body);
                        if !req.headers.iter().any(|h| h.key.eq_ignore_ascii_case("content-type")) && req.body_mode.raw().is_none_or(|r| r.3 != m) {
                            req.headers.push(Kv::new("Content-Type", m));
                        }
                    }
                }
            }
            if let Some(name) = first(&op["security"]) {
                req.auth = scheme_auth(&name, left_out).unwrap_or(Auth::Inherit);
            } else if op["security"].as_array().is_some_and(Vec::is_empty) {
                req.auth = Auth::None;
            }
            // Responses with an example, as saved examples.
            for (code, resp) in op["responses"].as_object().into_iter().flatten() {
                let resp = deref(doc, resp);
                let Some((mime, media)) = resp["content"].as_object().and_then(|m| m.iter().next()) else { continue };
                let ex = media.get("example").cloned().or_else(|| media["examples"].as_object().and_then(|e| e.values().next()).map(|e| deref(doc, e)["value"].clone()));
                let Some(ex) = ex else { continue };
                req.examples.push(Example {
                    name: resp["description"].as_str().filter(|d| !d.is_empty()).unwrap_or(code).to_owned(),
                    method: req.method.clone(),
                    url: req.url.clone(),
                    headers: req.headers.clone(),
                    body: req.body.clone(),
                    status: code.parse().unwrap_or(200),
                    response_headers: vec![Kv::new("Content-Type", mime)],
                    response: text(&ex),
                });
            }
            c.requests.push(req);
        }
    }
    c
}

fn arr_of(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insomnia_v4_comes_in_with_folders_and_variables() {
        let text = r#"{"_type":"export","__export_format":4,"resources":[
            {"_id":"wrk_1","_type":"workspace","name":"Shop"},
            {"_id":"env_1","_type":"environment","parentId":"wrk_1","data":{"base":"https://api.test"}},
            {"_id":"fld_1","_type":"request_group","parentId":"wrk_1","name":"Users"},
            {"_id":"fld_2","_type":"request_group","parentId":"fld_1","name":"Admin"},
            {"_id":"req_1","_type":"request","parentId":"fld_2","name":"Get","method":"get","url":"{{ _.base }}/users/{% uuid 'v4' %}",
             "headers":[{"name":"X-A","value":"1","disabled":true}],"parameters":[{"name":"full","value":"1"}],
             "authentication":{"type":"bearer","token":"{{ _.token }}"},"body":{"mimeType":"application/json","text":"{\"a\":1}"}},
            {"_id":"ws_1","_type":"websocket_request","parentId":"wrk_1","name":"Live"}]}"#;
        let (c, left) = any(text).unwrap();
        assert_eq!(c.name, "Shop");
        assert_eq!(c.variables, vec![Kv::new("base", "https://api.test")]);
        let r = &c.requests[0];
        assert_eq!(r.folder, ["Users", "Admin"]);
        assert_eq!((r.method.as_str(), r.url.as_str()), ("GET", "{{base}}/users/{{$guid}}?full=1"));
        assert!(!r.headers[0].on);
        assert_eq!(r.auth, Auth::Bearer { token: "{{token}}".into() });
        assert_eq!((r.body_mode, r.body.as_str()), (BodyMode::Json, "{\"a\":1}"));
        assert_eq!(left, ["WebSocket requests"]);
    }

    #[test]
    fn insomnia_v5_yaml_comes_in() {
        let text = "type: collection.insomnia.rest/5.0\nname: Shop\ncollection:\n  - name: Users\n    children:\n      - url: \"{{ _.base }}/users\"\n        name: List\n        method: GET\nenvironments:\n  name: Base Environment\n  data:\n    base: https://api.test\n";
        let (c, _) = any(text).unwrap();
        assert_eq!((c.name.as_str(), c.requests[0].folder.as_slice(), c.requests[0].url.as_str()), ("Shop", ["Users".to_owned()].as_slice(), "{{base}}/users"));
        assert_eq!(c.variables[0].key, "base");
    }

    #[test]
    fn bruno_comes_back_as_it_was_shared() {
        let mut get = Request::new("Get");
        get.folder = vec!["Users".into()];
        get.url = "{{base}}/users?full=1".into();
        get.params_off = vec![Kv { on: false, ..Kv::new("page", "2") }];
        get.headers = vec![Kv::new("X-A", "1")];
        let mut post = Request::new("Make");
        post.method = "POST".into();
        post.body_mode = BodyMode::Json;
        post.body = "{}".into();
        post.auth = Auth::Basic { username: "u".into(), password: "p".into() };
        let shop = Collection { name: "Shop".into(), variables: vec![Kv::new("base", "https://api.test")], auth: Auth::Bearer { token: "t".into() }, requests: vec![get.clone(), post.clone()], ..Default::default() };
        let (c, left) = any(&crate::export::bruno(&shop)).unwrap();
        assert!(left.is_empty(), "{left:?}");
        assert_eq!((c.name.as_str(), &c.variables, &c.auth), ("Shop", &shop.variables, &shop.auth));
        assert_eq!(c.requests[0], get);
        assert_eq!(c.requests[1], post);
    }

    #[test]
    fn openapi_yaml_makes_requests_with_bodies_and_examples() {
        let text = r##"openapi: 3.0.3
info: {title: Pets}
servers: [{url: "https://{env}.pets.test/v1", variables: {env: {default: api}}}]
security: [{bearer: []}]
components:
  securitySchemes: {bearer: {type: http, scheme: bearer}}
  schemas:
    Pet: {type: object, properties: {name: {type: string, example: Rex}, age: {type: integer}}}
paths:
  /pets/{id}:
    parameters: [{name: id, in: path, required: true, schema: {type: string, example: "7"}}]
    get:
      summary: Get pet
      tags: [Pets]
      parameters: [{name: full, in: query, schema: {type: boolean}}]
      responses:
        200: {description: Found, content: {application/json: {example: {name: Rex}}}}
  /pets:
    post:
      operationId: makePet
      security: []
      requestBody: {content: {application/json: {schema: {$ref: "#/components/schemas/Pet"}}}}
      responses: {201: {description: Made}}
"##;
        let (c, left) = any(text).unwrap();
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(c.name, "Pets");
        assert_eq!(c.variables[..3], [Kv::new("baseUrl", "https://{{env}}.pets.test/v1"), Kv::new("env", "api"), Kv::new("id", "7")]);
        assert_eq!(c.auth, Auth::Bearer { token: "{{token}}".into() });
        let get = c.requests.iter().find(|r| r.name == "Get pet").unwrap();
        assert_eq!((get.url.as_str(), get.folder.as_slice()), ("{{baseUrl}}/pets/{{id}}?full=false", ["Pets".to_owned()].as_slice()));
        assert_eq!((get.examples[0].status, get.examples[0].response.as_str()), (200, "{\n  \"name\": \"Rex\"\n}"));
        let post = c.requests.iter().find(|r| r.name == "makePet").unwrap();
        assert_eq!((post.method.as_str(), post.body_mode, post.auth.clone()), ("POST", BodyMode::Json, Auth::None));
        assert_eq!(serde_json::from_str::<Value>(&post.body).unwrap(), json!({ "name": "Rex", "age": 0 }));
    }

    #[test]
    fn swagger_2_and_postman_and_other_files() {
        let text = r#"{"swagger":"2.0","info":{"title":"Old"},"host":"old.test","basePath":"/api","schemes":["http"],
            "paths":{"/x":{"post":{"parameters":[{"name":"body","in":"body","schema":{"type":"object","properties":{"a":{"type":"string","example":"b"}}}}]}}}}"#;
        let (c, _) = any(text).unwrap();
        assert_eq!(c.variables[0], Kv::new("baseUrl", "http://old.test/api"));
        assert_eq!((c.requests[0].name.as_str(), c.requests[0].body_mode), ("POST /x", BodyMode::Json));
        let postman = r#"{"info":{"name":"P","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[]}"#;
        assert_eq!(any(postman).unwrap().0.name, "P");
        assert!(any("[1,2]").is_err());
        assert!(any("not: [a file").is_err());
    }
}
