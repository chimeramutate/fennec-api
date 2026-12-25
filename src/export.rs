//! A collection in the formats other API clients read: Insomnia's v4
//! export, Bruno's collection JSON and an OpenAPI 3 description.

use serde_json::{json, Map, Value};

use crate::model::{self, Auth, BodyMode, Collection, Kind, Request};

/// The formats Share offers: label, file suffix and what the file leaves out.
pub const FORMATS: [(&str, &str, &str); 4] = [
    ("Postman", "postman_collection.json", "Postman collection v2.1. Insomnia, Bruno, Hoppscotch, Thunder Client and Apidog import it too."),
    ("Insomnia", "insomnia.json", "Insomnia export v4. Scripts stay out: Insomnia's use another API."),
    ("Bruno", "bruno.json", "Bruno collection. Scripts stay out: Bruno's use another API."),
    ("OpenAPI", "openapi.json", "OpenAPI 3.0: paths, parameters, bodies and saved examples. Auth goes in as its kind only, without values; scripts stay out."),
];

/// The file for `format`, one of `FORMATS`' labels: its name and content.
pub fn file(c: &Collection, format: &str) -> (String, String) {
    let (label, suffix, _) = FORMATS.iter().find(|f| f.0 == format).unwrap_or(&FORMATS[0]);
    let base: String = c.name.chars().map(|ch| if ch.is_alphanumeric() || matches!(ch, '-' | '_' | ' ') { ch } else { '_' }).collect();
    let name = format!("{}.{suffix}", if base.trim().is_empty() { "collection" } else { base.trim() });
    let content = match *label {
        "Insomnia" => insomnia(c),
        "Bruno" => bruno(c),
        "OpenAPI" => openapi(c),
        _ => crate::postman::export(c),
    };
    (name, content)
}

/// The auth a request goes with: its own, or the collection's for Inherit.
fn auth_of<'a>(c: &'a Collection, r: &'a Request) -> &'a Auth {
    if r.auth == Auth::Inherit { &c.auth } else { &r.auth }
}

/// Every folder path the requests sit in, parents before children.
fn folders(c: &Collection) -> Vec<Vec<String>> {
    let mut all: Vec<Vec<String>> = c.requests.iter().flat_map(|r| (1..=r.folder.len()).map(|n| r.folder[..n].to_vec())).collect();
    all.sort_by_key(|f| f.len());
    let mut seen = Vec::new();
    all.retain(|f| if seen.contains(f) { false } else { seen.push(f.clone()); true });
    all
}

/// `s` with each `{{name}}` replaced by what `to` makes of the name.
fn retag(s: &str, to: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find("{{") {
        let Some(end) = rest[at + 2..].find("}}") else { break };
        out.push_str(&rest[..at]);
        out.push_str(&to(rest[at + 2..at + 2 + end].trim()));
        rest = &rest[at + 2 + end + 2..];
    }
    out + rest
}

/// The GraphQL query and variables as the JSON a POST carries.
fn graphql(r: &Request) -> Value {
    json!({ "query": r.query, "variables": serde_json::from_str::<Value>(&r.variables).unwrap_or_else(|_| json!({})) })
}

pub fn insomnia(c: &Collection) -> String {
    // Insomnia's own form for a variable, and its tags for the generated ones.
    let tag = |s: &str| {
        retag(s, |n| match n {
            "$guid" | "$randomUUID" => "{% uuid 'v4' %}".into(),
            "$timestamp" => "{% now 'unix' %}".into(),
            "$isoTimestamp" => "{% now 'iso-8601' %}".into(),
            n if n.starts_with('$') => format!("{{{{{n}}}}}"),
            n => format!("{{{{ _.{n} }}}}"),
        })
    };
    let ws = "wrk_fennec";
    let data: Map<String, Value> = c.variables.iter().filter(|v| v.on && !v.key.is_empty()).map(|v| (v.key.clone(), Value::String(tag(&v.value)))).collect();
    let mut resources = vec![
        json!({ "_id": ws, "_type": "workspace", "parentId": null, "name": c.name, "scope": "collection" }),
        json!({ "_id": "env_fennec", "_type": "environment", "parentId": ws, "name": "Base Environment", "data": data }),
    ];
    let folders = folders(c);
    let id_of = |path: &[String]| if path.is_empty() { ws.to_owned() } else { format!("fld_{}", folders.iter().position(|f| f == path).unwrap_or(0)) };
    for f in &folders {
        resources.push(json!({ "_id": id_of(f), "_type": "request_group", "parentId": id_of(&f[..f.len() - 1]), "name": f.last() }));
    }
    for (i, r) in c.requests.iter().enumerate() {
        let kv = |rows: &[model::Kv]| rows.iter().filter(|h| !h.key.is_empty()).map(|h| json!({ "name": tag(&h.key), "value": tag(&h.value), "disabled": !h.on })).collect::<Vec<_>>();
        let authentication = match auth_of(c, r) {
            Auth::Bearer { token } => json!({ "type": "bearer", "token": tag(token) }),
            Auth::Basic { username, password } => json!({ "type": "basic", "username": tag(username), "password": tag(password) }),
            Auth::ApiKey { key, value } => json!({ "type": "apikey", "key": key, "value": tag(value), "addTo": "header" }),
            Auth::Digest { username, password } => json!({ "type": "digest", "username": tag(username), "password": tag(password) }),
            Auth::Aws { access_key, secret_key, region, service, session_token } => json!({ "type": "iam", "accessKeyId": tag(access_key), "secretAccessKey": tag(secret_key), "region": tag(region), "service": tag(service), "sessionToken": tag(session_token) }),
            Auth::OAuth2(o) => json!({ "type": "oauth2", "grantType": o.grant, "accessTokenUrl": tag(&o.token_url), "clientId": tag(&o.client_id), "clientSecret": tag(&o.client_secret), "scope": tag(&o.scope), "username": tag(&o.username), "password": tag(&o.password), "credentialsInBody": o.in_body }),
            Auth::Inherit | Auth::None => json!({}),
        };
        let (method, body) = if r.kind == Kind::Graphql {
            ("POST".to_owned(), json!({ "mimeType": "application/graphql", "text": tag(&graphql(r).to_string()) }))
        } else {
            let body = match r.body_mode {
                BodyMode::None => json!({}),
                BodyMode::Form => json!({ "mimeType": "application/x-www-form-urlencoded", "params": kv(&r.form) }),
                BodyMode::Multipart => {
                    let files = r.files.iter().filter(|f| !f.key.is_empty()).map(|f| json!({ "name": tag(&f.key), "type": "file", "fileName": f.value, "disabled": !f.on }));
                    json!({ "mimeType": "multipart/form-data", "params": kv(&r.form_data).into_iter().chain(files).collect::<Vec<_>>() })
                }
                BodyMode::File => json!({ "mimeType": "application/octet-stream", "fileName": r.file }),
                m => json!({ "mimeType": m.raw().map_or("text/plain", |x| x.3), "text": tag(&r.body) }),
            };
            (r.method.clone(), body)
        };
        resources.push(json!({
            "_id": format!("req_{i}"),
            "_type": "request",
            "parentId": id_of(&r.folder),
            "name": r.name,
            "method": method,
            "url": tag(&r.url),
            "parameters": kv(&r.params_off),
            "headers": kv(&r.headers),
            "authentication": authentication,
            "body": body,
        }));
    }
    let out = json!({ "_type": "export", "__export_format": 4, "__export_source": "fennec-api", "resources": resources });
    serde_json::to_string_pretty(&out).unwrap_or_default()
}

pub fn bruno(c: &Collection) -> String {
    let rows = |rows: &[model::Kv]| rows.iter().filter(|h| !h.key.is_empty()).map(|h| json!({ "name": h.key, "value": h.value, "enabled": h.on })).collect::<Vec<_>>();
    let auth = |a: &Auth| match a {
        Auth::Inherit => json!({ "mode": "inherit" }),
        Auth::None => json!({ "mode": "none" }),
        Auth::Bearer { token } => json!({ "mode": "bearer", "bearer": { "token": token } }),
        Auth::Basic { username, password } => json!({ "mode": "basic", "basic": { "username": username, "password": password } }),
        Auth::ApiKey { key, value } => json!({ "mode": "apikey", "apikey": { "key": key, "value": value, "placement": "header" } }),
        Auth::Digest { username, password } => json!({ "mode": "digest", "digest": { "username": username, "password": password } }),
        Auth::Aws { access_key, secret_key, region, service, session_token } => json!({ "mode": "awsv4", "awsv4": { "accessKeyId": access_key, "secretAccessKey": secret_key, "sessionToken": session_token, "service": service, "region": region, "profileName": "" } }),
        Auth::OAuth2(o) => json!({ "mode": "oauth2", "oauth2": { "grantType": o.grant, "accessTokenUrl": o.token_url, "clientId": o.client_id, "clientSecret": o.client_secret, "scope": o.scope, "username": o.username, "password": o.password } }),
    };
    let mut items: Vec<Value> = Vec::new();
    for (i, r) in c.requests.iter().enumerate() {
        let body = if r.kind == Kind::Graphql {
            json!({ "mode": "graphql", "graphql": { "query": r.query, "variables": r.variables } })
        } else {
            match r.body_mode {
                BodyMode::None => json!({ "mode": "none" }),
                BodyMode::Json => json!({ "mode": "json", "json": r.body }),
                BodyMode::Xml => json!({ "mode": "xml", "xml": r.body }),
                BodyMode::Form => json!({ "mode": "formUrlEncoded", "formUrlEncoded": rows(&r.form) }),
                BodyMode::Multipart => {
                    let text = r.form_data.iter().filter(|h| !h.key.is_empty()).map(|h| json!({ "name": h.key, "value": h.value, "type": "text", "enabled": h.on }));
                    let files = r.files.iter().filter(|h| !h.key.is_empty()).map(|h| json!({ "name": h.key, "value": [h.value], "type": "file", "enabled": h.on }));
                    json!({ "mode": "multipartForm", "multipartForm": text.chain(files).collect::<Vec<_>>() })
                }
                BodyMode::File => json!({ "mode": "file", "file": [{ "filePath": r.file, "contentType": "application/octet-stream", "selected": true }] }),
                _ => json!({ "mode": "text", "text": r.body }),
            }
        };
        let params: Vec<Value> = r.params().iter().filter(|p| !p.key.is_empty()).map(|p| json!({ "name": p.key, "value": p.value, "type": "query", "enabled": p.on })).collect();
        let item = json!({
            "type": if r.kind == Kind::Graphql { "graphql-request" } else { "http-request" },
            "name": r.name,
            "seq": i + 1,
            "request": {
                "url": r.url,
                "method": if r.kind == Kind::Graphql { "POST" } else { r.method.as_str() },
                "headers": rows(&r.headers),
                "params": params,
                "body": body,
                "auth": auth(&r.auth),
                "script": {},
                "vars": {},
                "assertions": [],
                "tests": "",
                "docs": "",
            },
        });
        // Down the request's folders, making each that is not there yet.
        let mut level = &mut items;
        for name in &r.folder {
            let at = match level.iter().position(|x| x["type"] == "folder" && x["name"] == name.as_str()) {
                Some(at) => at,
                None => {
                    level.push(json!({ "type": "folder", "name": name, "items": [] }));
                    level.len() - 1
                }
            };
            level = level[at]["items"].as_array_mut().expect("a folder has items");
        }
        level.push(item);
    }
    let out = json!({
        "name": c.name,
        "version": "1",
        "items": items,
        "environments": [],
        "root": { "request": { "auth": auth(&c.auth), "vars": { "req": rows(&c.variables) } } },
        "brunoConfig": { "version": "1", "name": c.name, "type": "collection", "ignore": ["node_modules", ".git"] },
    });
    serde_json::to_string_pretty(&out).unwrap_or_default()
}

/// A url's server and path, `{{name}}` and `:name` in the path made `{name}`,
/// and the names of those path parameters.
fn split_url(url: &str) -> (String, String, Vec<String>) {
    let url = url.trim().split(['?', '#']).next().unwrap_or_default();
    let (server, path) = if let Some(rest) = url.strip_prefix("{{").and_then(|r| r.split_once("}}")) {
        (format!("{{{}}}", rest.0.trim()), rest.1.to_owned())
    } else if let Some((scheme, rest)) = url.split_once("://") {
        let (host, path) = rest.split_once('/').map_or((rest, String::new()), |(h, p)| (h, format!("/{p}")));
        (format!("{scheme}://{host}"), path)
    } else {
        (String::new(), url.to_owned())
    };
    let mut names = Vec::new();
    let path: Vec<String> = path
        .split('/')
        .map(|seg| {
            let name = seg.strip_prefix(':').map(str::to_owned).or_else(|| seg.strip_prefix("{{").and_then(|s| s.strip_suffix("}}")).map(|s| s.trim().to_owned()));
            match name {
                Some(n) if !n.is_empty() => {
                    names.push(n.clone());
                    format!("{{{n}}}")
                }
                _ => seg.to_owned(),
            }
        })
        .collect();
    let path = path.join("/");
    (server, if path.starts_with('/') { path } else { format!("/{path}") }, names)
}

/// JSON text as a value, other text as a string.
fn example(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

pub fn openapi(c: &Collection) -> String {
    let mut servers: Vec<Value> = Vec::new();
    let mut paths = Map::new();
    let mut schemes = Map::new();
    for r in &c.requests {
        let (server, path, names) = split_url(&r.url);
        if !server.is_empty() && !servers.iter().any(|s| s["url"] == server.as_str()) {
            // A `{base}` server takes the variable's value as its default.
            let mut s = json!({ "url": server });
            if let Some(name) = server.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                let value = c.variables.iter().find(|v| v.key == name).map_or(String::new(), |v| v.value.clone());
                s["variables"] = json!({ name: { "default": value } });
            }
            servers.push(s);
        }
        let method = if r.kind == Kind::Graphql { "post".to_owned() } else { r.method.to_lowercase() };
        let entry = paths.entry(path).or_insert_with(|| json!({}));
        // Two requests on one path and method: the first describes it.
        if entry.get(&method).is_some() {
            continue;
        }
        let mut parameters: Vec<Value> = names.iter().map(|n| json!({ "name": n, "in": "path", "required": true, "schema": { "type": "string" } })).collect();
        parameters.extend(r.params().iter().filter(|p| !p.key.is_empty()).map(|p| json!({ "name": p.key, "in": "query", "schema": { "type": "string" }, "example": p.value })));
        parameters.extend(r.headers.iter().filter(|h| h.on && !h.key.is_empty() && !h.key.eq_ignore_ascii_case("content-type")).map(|h| json!({ "name": h.key, "in": "header", "schema": { "type": "string" }, "example": h.value })));
        let mut op = json!({ "summary": r.name, "parameters": parameters });
        if !r.folder.is_empty() {
            op["tags"] = json!([r.folder.join(" / ")]);
        }
        let body = if r.kind == Kind::Graphql {
            Some(("application/json", graphql(r)))
        } else {
            match r.body_mode {
                BodyMode::None => None,
                BodyMode::Form => {
                    let form: Map<String, Value> = r.form.iter().filter(|f| f.on && !f.key.is_empty()).map(|f| (f.key.clone(), Value::String(f.value.clone()))).collect();
                    Some(("application/x-www-form-urlencoded", Value::Object(form)))
                }
                // A schema, as an example cannot hold a file.
                BodyMode::Multipart => {
                    let text = r.form_data.iter().filter(|f| f.on && !f.key.is_empty()).map(|f| (f.key.clone(), json!({ "type": "string", "example": f.value })));
                    let files = r.files.iter().filter(|f| f.on && !f.key.is_empty()).map(|f| (f.key.clone(), json!({ "type": "string", "format": "binary" })));
                    op["requestBody"] = json!({ "content": { "multipart/form-data": { "schema": { "type": "object", "properties": Value::Object(text.chain(files).collect()) } } } });
                    None
                }
                BodyMode::File => {
                    op["requestBody"] = json!({ "content": { "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } } });
                    None
                }
                m => (!r.body.trim().is_empty()).then(|| (m.raw().map_or("text/plain", |x| x.3), example(&r.body))),
            }
        };
        if let Some((mime, ex)) = body {
            op["requestBody"] = json!({ "content": { mime: { "example": ex } } });
        }
        let mut responses = Map::new();
        for x in &r.examples {
            let mime = x.response_headers.iter().find(|h| h.key.eq_ignore_ascii_case("content-type")).map_or("application/json", |h| h.value.split(';').next().unwrap_or_default().trim());
            let reason = model::reason(x.status);
            responses.entry(x.status.to_string()).or_insert_with(|| json!({ "description": if reason.is_empty() { x.name.as_str() } else { reason }, "content": { mime: { "example": example(&x.response) } } }));
        }
        if responses.is_empty() {
            responses.insert("200".into(), json!({ "description": "OK" }));
        }
        op["responses"] = Value::Object(responses);
        let scheme = match auth_of(c, r) {
            Auth::Bearer { .. } => Some(("bearerAuth".to_owned(), json!({ "type": "http", "scheme": "bearer" }))),
            Auth::Basic { .. } => Some(("basicAuth".to_owned(), json!({ "type": "http", "scheme": "basic" }))),
            Auth::ApiKey { key, .. } => Some((format!("apiKey_{key}"), json!({ "type": "apiKey", "in": "header", "name": key }))),
            Auth::Digest { .. } => Some(("digestAuth".to_owned(), json!({ "type": "http", "scheme": "digest" }))),
            Auth::Aws { .. } => Some(("awsSigV4".to_owned(), json!({ "type": "apiKey", "in": "header", "name": "Authorization", "description": "AWS Signature v4" }))),
            Auth::OAuth2(o) => {
                let flow = if o.grant == "password" { "password" } else { "clientCredentials" };
                Some(("oauth2".to_owned(), json!({ "type": "oauth2", "flows": { flow: { "tokenUrl": o.token_url, "scopes": {} } } })))
            }
            Auth::Inherit | Auth::None => None,
        };
        if let Some((name, s)) = scheme {
            op["security"] = json!([{ name.clone(): [] }]);
            schemes.insert(name, s);
        }
        entry[method] = op;
    }
    let mut out = json!({ "openapi": "3.0.3", "info": { "title": c.name, "version": "1.0.0" }, "paths": paths });
    if !servers.is_empty() {
        out["servers"] = Value::Array(servers);
    }
    if !schemes.is_empty() {
        out["components"] = json!({ "securitySchemes": schemes });
    }
    serde_json::to_string_pretty(&out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Example, Kv};

    fn shop() -> Collection {
        let mut get = Request::new("Get user");
        get.folder = vec!["Users".into(), "Admin".into()];
        get.url = "{{base}}/users/{{id}}?full=1".into();
        get.headers = vec![Kv::new("X-Trace", "{{$guid}}")];
        get.examples = vec![Example { name: "Found".into(), method: "GET".into(), url: get.url.clone(), headers: vec![], body: String::new(), status: 200, response_headers: vec![Kv::new("Content-Type", "application/json; charset=utf-8")], response: "{\"id\":1}".into() }];
        let mut post = Request::new("Make user");
        post.method = "POST".into();
        post.url = "https://api.test/users".into();
        post.body_mode = BodyMode::Json;
        post.body = "{\"name\":\"{{who}}\"}".into();
        post.auth = Auth::Basic { username: "u".into(), password: "p".into() };
        Collection { name: "Shop".into(), variables: vec![Kv::new("base", "https://api.test")], auth: Auth::Bearer { token: "{{token}}".into() }, requests: vec![get, post], ..Default::default() }
    }

    #[test]
    fn insomnia_has_folders_requests_and_its_variable_form() {
        let v: Value = serde_json::from_str(&insomnia(&shop())).unwrap();
        assert_eq!(v["__export_format"], 4);
        let res = v["resources"].as_array().unwrap();
        let by_type = |t: &str| res.iter().filter(|r| r["_type"] == t).collect::<Vec<_>>();
        assert_eq!(by_type("request_group").len(), 2);
        let get = res.iter().find(|r| r["name"] == "Get user").unwrap();
        assert_eq!(get["url"], "{{ _.base }}/users/{{ _.id }}?full=1");
        assert_eq!(get["headers"][0]["value"], "{% uuid 'v4' %}");
        // Inherit takes the collection's bearer.
        assert_eq!(get["authentication"], json!({ "type": "bearer", "token": "{{ _.token }}" }));
        let admin = res.iter().find(|r| r["name"] == "Admin").unwrap();
        assert_eq!(get["parentId"], admin["_id"]);
        assert_eq!(by_type("environment")[0]["data"]["base"], "https://api.test");
    }

    #[test]
    fn bruno_nests_folders_and_keeps_auth_modes() {
        let v: Value = serde_json::from_str(&bruno(&shop())).unwrap();
        let users = &v["items"][0];
        assert_eq!((users["type"].as_str(), users["name"].as_str()), (Some("folder"), Some("Users")));
        let get = &users["items"][0]["items"][0];
        assert_eq!(get["request"]["auth"]["mode"], "inherit");
        assert_eq!(get["request"]["params"][0], json!({ "name": "full", "value": "1", "type": "query", "enabled": true }));
        let post = &v["items"][1];
        assert_eq!(post["request"]["body"], json!({ "mode": "json", "json": "{\"name\":\"{{who}}\"}" }));
        assert_eq!(v["root"]["request"]["auth"]["bearer"]["token"], "{{token}}");
        assert_eq!(v["root"]["request"]["vars"]["req"][0]["name"], "base");
    }

    #[test]
    fn openapi_describes_paths_without_secrets() {
        let text = openapi(&shop());
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["servers"][0], json!({ "url": "{base}", "variables": { "base": { "default": "https://api.test" } } }));
        assert_eq!(v["servers"][1]["url"], "https://api.test");
        let get = &v["paths"]["/users/{id}"]["get"];
        assert_eq!(get["parameters"][0], json!({ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }));
        assert_eq!(get["tags"], json!(["Users / Admin"]));
        assert_eq!(get["responses"]["200"]["content"]["application/json"]["example"], json!({ "id": 1 }));
        assert_eq!(get["security"], json!([{ "bearerAuth": [] }]));
        assert_eq!(v["paths"]["/users"]["post"]["requestBody"]["content"]["application/json"]["example"], json!({ "name": "{{who}}" }));
        assert!(!text.contains("\"p\"") && !text.contains("{{token}}"), "no secret values: {text}");
    }

    #[test]
    fn file_names_follow_the_format() {
        assert_eq!(file(&shop(), "Bruno").0, "Shop.bruno.json");
        assert_eq!(file(&shop(), "Postman").0, "Shop.postman_collection.json");
    }
}
