//! Collections of requests, as this extension keeps them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    pub name: String,
    /// `{{key}}` in a url, header or body is replaced by its value when sent.
    #[serde(default)]
    pub variables: Vec<(String, String)>,
    #[serde(default)]
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub name: String,
    /// The folders it sits in, outermost first, as in Postman.
    #[serde(default)]
    pub folder: Vec<String>,
    pub method: String,
    pub url: String,
    /// One `Name: value` per line; a line starting with `#` is kept but not sent.
    #[serde(default)]
    pub headers: String,
    #[serde(default)]
    pub body: String,
}

impl Request {
    pub fn new(name: &str) -> Request {
        Request { name: name.into(), folder: Vec::new(), method: "GET".into(), url: String::new(), headers: String::new(), body: String::new() }
    }

    /// Where it shows in the list: its folders, then its name.
    pub fn label(&self) -> String {
        self.folder.iter().map(String::as_str).chain([self.name.as_str()]).collect::<Vec<_>>().join(" / ")
    }
}

pub const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// The header lines as (name, value, sent).
pub fn headers(text: &str) -> Vec<(String, String, bool)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (sent, line) = match line.strip_prefix('#') {
                Some(rest) => (false, rest.trim_start()),
                None => (true, line),
            };
            let (name, value) = line.split_once(':')?;
            let name = name.trim();
            (!name.is_empty()).then(|| (name.to_owned(), value.trim().to_owned(), sent))
        })
        .collect()
}

/// Header lines from (name, value, sent).
pub fn header_text(list: &[(String, String, bool)]) -> String {
    list.iter().map(|(n, v, sent)| format!("{}{n}: {v}", if *sent { "" } else { "# " })).collect::<Vec<_>>().join("\n")
}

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

/// Variables as `key = value` lines, to edit them as text.
pub fn variable_text(list: &[(String, String)]) -> String {
    list.iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join("\n")
}

pub fn variables(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())))
        .filter(|(k, _)| !k.is_empty())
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
    fn header_lines_round_trip_and_hash_turns_one_off() {
        let text = "Accept: application/json\n# X-Debug: 1\nbad line\nAuthorization: Bearer a:b";
        let list = headers(text);
        assert_eq!(list, vec![("Accept".into(), "application/json".into(), true), ("X-Debug".into(), "1".into(), false), ("Authorization".into(), "Bearer a:b".into(), true)]);
        assert_eq!(header_text(&list), "Accept: application/json\n# X-Debug: 1\nAuthorization: Bearer a:b");
    }

    #[test]
    fn variables_fill_in_and_unknown_ones_stay() {
        let vars = vec![("host".to_owned(), "api.example.com".to_owned()), ("id".to_owned(), "7".to_owned())];
        assert_eq!(fill("https://{{host}}/users/{{ id }}?t={{token}}", &vars), "https://api.example.com/users/7?t={{token}}");
        assert_eq!(unknown("{{host}} {{token}} {{token}}", &vars), vec!["token".to_owned()]);
        assert_eq!(fill("{{open", &vars), "{{open");
        assert_eq!(variables(&variable_text(&vars)), vars);
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"a"), "YQ==");
    }
}
