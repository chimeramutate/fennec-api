//! Collections of requests, as this extension keeps them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    pub name: String,
    /// `{{key}}` in a url, header, auth or body takes its value when sent.
    #[serde(default)]
    pub variables: Vec<Kv>,
    /// What a request with `Auth::Inherit` sends.
    #[serde(default)]
    pub auth: Auth,
    #[serde(default)]
    pub requests: Vec<Request>,
}

/// A key, a value, and whether it is sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kv {
    pub key: String,
    pub value: String,
    #[serde(default = "yes")]
    pub on: bool,
}

fn yes() -> bool {
    true
}

impl Kv {
    pub fn new(key: &str, value: &str) -> Kv {
        Kv { key: key.into(), value: value.into(), on: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Auth {
    /// The collection's.
    #[default]
    Inherit,
    None,
    Bearer { token: String },
    Basic { username: String, password: String },
    /// A header of its own name.
    ApiKey { key: String, value: String },
}

pub const AUTHS: [&str; 5] = ["Inherit from collection", "No auth", "Bearer token", "Basic auth", "API key"];

impl Auth {
    pub fn label(&self) -> &'static str {
        AUTHS[match self {
            Auth::Inherit => 0,
            Auth::None => 1,
            Auth::Bearer { .. } => 2,
            Auth::Basic { .. } => 3,
            Auth::ApiKey { .. } => 4,
        }]
    }

    pub fn from_label(label: &str) -> Auth {
        match label {
            "No auth" => Auth::None,
            "Bearer token" => Auth::Bearer { token: String::new() },
            "Basic auth" => Auth::Basic { username: String::new(), password: String::new() },
            "API key" => Auth::ApiKey { key: String::new(), value: String::new() },
            _ => Auth::Inherit,
        }
    }

    /// The header it sends, if any.
    pub fn header(&self) -> Option<(String, String)> {
        match self {
            Auth::Bearer { token } => Some(("Authorization".into(), format!("Bearer {token}"))),
            Auth::Basic { username, password } => Some(("Authorization".into(), format!("Basic {}", base64(format!("{username}:{password}").as_bytes())))),
            Auth::ApiKey { key, value } if !key.is_empty() => Some((key.clone(), value.clone())),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyMode {
    #[default]
    None,
    Json,
    Text,
    Form,
}

pub const BODIES: [&str; 4] = ["None", "JSON", "Text", "Form URL Encoded"];

impl BodyMode {
    pub fn label(&self) -> &'static str {
        BODIES[match self {
            BodyMode::None => 0,
            BodyMode::Json => 1,
            BodyMode::Text => 2,
            BodyMode::Form => 3,
        }]
    }

    pub fn from_label(label: &str) -> BodyMode {
        match label {
            "JSON" => BodyMode::Json,
            "Text" => BodyMode::Text,
            "Form URL Encoded" => BodyMode::Form,
            _ => BodyMode::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub name: String,
    /// The folders it sits in, outermost first, as in Postman.
    #[serde(default)]
    pub folder: Vec<String>,
    pub method: String,
    /// With its query: the parameters that are on.
    pub url: String,
    /// Query parameters turned off, kept out of the url.
    #[serde(default)]
    pub params_off: Vec<Kv>,
    #[serde(default)]
    pub headers: Vec<Kv>,
    #[serde(default)]
    pub auth: Auth,
    #[serde(default)]
    pub body_mode: BodyMode,
    /// For JSON and Text.
    #[serde(default)]
    pub body: String,
    /// For Form URL Encoded.
    #[serde(default)]
    pub form: Vec<Kv>,
}

impl Request {
    pub fn new(name: &str) -> Request {
        Request {
            name: name.into(),
            folder: Vec::new(),
            method: "GET".into(),
            url: String::new(),
            params_off: Vec::new(),
            headers: Vec::new(),
            auth: Auth::Inherit,
            body_mode: BodyMode::None,
            body: String::new(),
            form: Vec::new(),
        }
    }

    /// Its folders, then its name.
    pub fn path(&self) -> Vec<&str> {
        self.folder.iter().map(String::as_str).chain([self.name.as_str()]).collect()
    }

    /// The query parameters: those in the url, then those turned off.
    pub fn params(&self) -> Vec<Kv> {
        let query = self.url.split_once('?').map_or("", |(_, q)| q);
        let query = query.split('#').next().unwrap_or_default();
        query.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').map_or_else(|| Kv::new(p, ""), |(k, v)| Kv::new(k, v))).chain(self.params_off.iter().cloned()).collect()
    }

    /// Puts `params` back: those on into the url's query, the rest aside.
    pub fn set_params(&mut self, params: Vec<Kv>) {
        let (base, fragment) = match self.url.split_once('#') {
            Some((u, f)) => (u.to_owned(), format!("#{f}")),
            None => (self.url.clone(), String::new()),
        };
        let base = base.split_once('?').map_or(base.as_str(), |(b, _)| b).to_owned();
        let query: Vec<String> = params.iter().filter(|p| p.on).map(|p| if p.value.is_empty() { p.key.clone() } else { format!("{}={}", p.key, p.value) }).collect();
        self.url = if query.is_empty() { format!("{base}{fragment}") } else { format!("{base}?{}{fragment}", query.join("&")) };
        self.params_off = params.into_iter().filter(|p| !p.on).collect();
    }

    /// What goes on the wire, with `{{variables}}` of `c` filled in: the
    /// headers on, the auth header and a content type when the body has one
    /// and no header names it. `Err` names the variables with no value.
    pub fn wire(&self, c: &Collection) -> Result<(String, Vec<(String, String)>, String), String> {
        let auth = if self.auth == Auth::Inherit { &c.auth } else { &self.auth };
        let mut headers: Vec<(String, String)> = self.headers.iter().filter(|h| h.on && !h.key.is_empty()).map(|h| (h.key.clone(), h.value.clone())).collect();
        let has = |headers: &[(String, String)], name: &str| headers.iter().any(|(h, _)| h.eq_ignore_ascii_case(name));
        if let Some((n, v)) = auth.header().filter(|(n, _)| !has(&headers, n)) {
            headers.push((n, v));
        }
        let (body, kind) = match self.body_mode {
            BodyMode::None => (String::new(), None),
            BodyMode::Json => (self.body.clone(), Some("application/json")),
            BodyMode::Text => (self.body.clone(), Some("text/plain")),
            BodyMode::Form => (self.form.iter().filter(|p| p.on).map(|p| format!("{}={}", encode(&p.key), encode(&p.value))).collect::<Vec<_>>().join("&"), Some("application/x-www-form-urlencoded")),
        };
        if let Some(kind) = kind.filter(|_| !has(&headers, "content-type")) {
            headers.push(("Content-Type".into(), kind.into()));
        }
        let vars: Vec<(String, String)> = c.variables.iter().filter(|v| v.on).map(|v| (v.key.clone(), v.value.clone())).collect();
        let all = format!("{} {} {}", self.url, headers.iter().map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>().join(" "), body);
        let missing = unknown(&all, &vars);
        if !missing.is_empty() {
            return Err(format!("No value for {}. Add it to the collection's variables.", missing.iter().map(|k| format!("{{{{{k}}}}}")).collect::<Vec<_>>().join(", ")));
        }
        Ok((fill(&self.url, &vars), headers.into_iter().map(|(n, v)| (fill(&n, &vars), fill(&v, &vars))).collect(), fill(&body, &vars)))
    }
}

pub const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// `text` with each `{{key}}` of `variables` replaced; unknown ones stay.
pub fn fill(text: &str, variables: &[(String, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let Some(close) = rest[open + 2..].find("}}") else { break };
        let key = rest[open + 2..open + 2 + close].trim();
        out.push_str(&rest[..open]);
        match variables.iter().find(|(k, _)| k == key) {
            Some((_, value)) => out.push_str(value),
            None => out.push_str(&rest[open..open + 4 + close]),
        }
        rest = &rest[open + 4 + close..];
    }
    out.push_str(rest);
    out
}

/// The `{{keys}}` in `text` that `variables` has no value for.
pub fn unknown(text: &str, variables: &[(String, String)]) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let Some(close) = rest[open + 2..].find("}}") else { break };
        let key = rest[open + 2..open + 2 + close].trim().to_owned();
        if !variables.iter().any(|(k, _)| *k == key) && !found.contains(&key) {
            found.push(key);
        }
        rest = &rest[open + 4 + close..];
    }
    found
}

/// Percent-encoding for a form body.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// Standard base64, for a Basic authorization header.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// A body as people read it: JSON indented, anything else as it came.
pub fn pretty(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or_else(|| body.to_owned())
}

/// A size as people read it.
pub fn size(bytes: usize) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1 << 20 => format!("{:.1} KB", b as f64 / 1024.),
        b => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
    }
}

/// What a status code means, for the common ones.
pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_follow_the_url_and_off_ones_stay_aside() {
        let mut r = Request { url: "{{base}}/users?page=1&q=ann#top".into(), ..Request::new("r") };
        assert_eq!(r.params(), vec![Kv::new("page", "1"), Kv::new("q", "ann")]);
        r.set_params(vec![Kv::new("page", "2"), Kv { on: false, ..Kv::new("q", "ann") }, Kv::new("sort", "")]);
        assert_eq!(r.url, "{{base}}/users?page=2&sort#top");
        assert_eq!(r.params().last(), Some(&Kv { on: false, ..Kv::new("q", "ann") }));
        r.set_params(vec![]);
        assert_eq!(r.url, "{{base}}/users#top");
    }

    #[test]
    fn the_wire_fills_variables_adds_auth_and_a_content_type() {
        let c = Collection { variables: vec![Kv::new("base", "http://x.test"), Kv::new("t", "abc")], auth: Auth::Bearer { token: "{{t}}".into() }, ..Default::default() };
        let r = Request { method: "POST".into(), url: "{{base}}/u".into(), headers: vec![Kv::new("Accept", "*/*"), Kv { on: false, ..Kv::new("X-Off", "1") }], body_mode: BodyMode::Json, body: "{}".into(), ..Request::new("r") };
        let (url, headers, body) = r.wire(&c).unwrap();
        assert_eq!(url, "http://x.test/u");
        assert_eq!(headers, vec![("Accept".into(), "*/*".into()), ("Authorization".into(), "Bearer abc".into()), ("Content-Type".into(), "application/json".into())]);
        assert_eq!(body, "{}");

        let form = Request { body_mode: BodyMode::Form, form: vec![Kv::new("user", "a b"), Kv::new("pw", "x&y")], auth: Auth::None, ..Request::new("f") };
        let (_, headers, body) = form.wire(&c).unwrap();
        assert_eq!(body, "user=a+b&pw=x%26y");
        assert_eq!(headers, vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())], "no auth sends none");

        let missing = Request { url: "{{nope}}/x".into(), ..Request::new("m") };
        assert!(missing.wire(&c).unwrap_err().contains("{{nope}}"));
    }

    #[test]
    fn variables_fill_in_and_unknown_ones_stay() {
        let vars = vec![("host".to_owned(), "api.example.com".to_owned())];
        assert_eq!(fill("https://{{host}}/{{ id }}", &vars), "https://api.example.com/{{ id }}");
        assert_eq!(fill("{{open", &vars), "{{open");
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"a"), "YQ==");
    }
}
