//! A cURL command as a request, as Postman's paste of one into the address does.

use crate::model::{Auth, BodyMode, Kv, Request, encode};

/// The words of a shell command line, as bash reads them: single and double
/// quotes, `$'…'` with its escapes (Chrome's "Copy as cURL"), backslashes, and
/// a backslash at the end of a line joining the next.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => out.extend(word.take()),
            '\\' => match chars.next() {
                Some('\n') => {}
                Some('\r') if chars.peek() == Some(&'\n') => drop(chars.next()),
                Some(n) => word.get_or_insert_default().push(n),
                None => {}
            },
            '\'' => {
                let w = word.get_or_insert_default();
                for n in chars.by_ref() {
                    if n == '\'' {
                        break;
                    }
                    w.push(n);
                }
            }
            '"' => {
                let w = word.get_or_insert_default();
                while let Some(n) = chars.next() {
                    match n {
                        '"' => break,
                        '\\' if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => w.push(chars.next().unwrap_or_default()),
                        '\\' if chars.peek() == Some(&'\n') => drop(chars.next()),
                        n => w.push(n),
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                let w = word.get_or_insert_default();
                while let Some(n) = chars.next() {
                    match n {
                        '\'' => break,
                        '\\' => match chars.next() {
                            Some('n') => w.push('\n'),
                            Some('t') => w.push('\t'),
                            Some('r') => w.push('\r'),
                            Some(e) => w.push(e),
                            None => {}
                        },
                        n => w.push(n),
                    }
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// `%XX` and `+` of a form value back to what they stand for.
pub(crate) fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match (char::from(b[i + 1]).to_digit(16), char::from(b[i + 2]).to_digit(16)) {
                (Some(h), Some(l)) => {
                    out.push((h * 16 + l) as u8);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Options that take a value and do not change the request: their value is skipped.
const SKIPPED: [&str; 22] = [
    "-o", "--output", "-m", "--max-time", "--connect-timeout", "-x", "--proxy", "--cacert", "--capath", "--cert", "-E", "--key", "-w", "--write-out", "--retry", "-T", "--upload-file", "-c", "--cookie-jar", "-r", "--range", "--resolve",
];

/// The request `text` describes, if it is a cURL command, and what of it
/// Portix leaves out, said for a notice.
pub fn parse(text: &str) -> Option<(Request, Vec<String>)> {
    let words = words(text.trim());
    if words.first().map(String::as_str) != Some("curl") {
        return None;
    }
    let mut r = Request::new("");
    let (mut method, mut url, mut data, mut get, mut head) = (None::<String>, None::<String>, Vec::<String>::new(), false, false);
    let mut left_out = Vec::new();
    let mut rest = words[1..].iter();
    while let Some(w) = rest.next() {
        // `--name=value` and `-Xvalue` carry their value in the same word.
        let (flag, inline) = match w.split_once('=') {
            Some((f, v)) if w.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ if w.len() > 2 && w.starts_with('-') && !w.starts_with("--") => (w[..2].to_owned(), Some(w[2..].to_owned())),
            _ => (w.clone(), None),
        };
        let mut value = || inline.clone().or_else(|| rest.next().cloned()).unwrap_or_default();
        match flag.as_str() {
            "-X" | "--request" => method = Some(value().to_ascii_uppercase()),
            "-H" | "--header" => {
                let h = value();
                if let Some((k, v)) = h.split_once(':') {
                    r.headers.push(Kv::new(k.trim(), v.trim()));
                }
            }
            // `@file` sends a file: binary, chosen again before it is sent.
            "--data-binary" | "-d" | "--data" => match value() {
                v if v.len() > 1 && v.starts_with('@') && flag != "--data-raw" => r.file = v[1..].to_owned(),
                v => data.push(v),
            },
            "--data-raw" | "--data-ascii" => data.push(value()),
            "--data-urlencode" => {
                let v = value();
                data.push(match v.split_once('=') {
                    Some((k, v)) => format!("{k}={}", encode(v)),
                    None => encode(&v),
                });
            }
            "--json" => {
                data.push(value());
                for (k, v) in [("Content-Type", "application/json"), ("Accept", "application/json")] {
                    if !r.headers.iter().any(|h| h.key.eq_ignore_ascii_case(k)) {
                        r.headers.push(Kv::new(k, v));
                    }
                }
            }
            "-u" | "--user" => {
                let v = value();
                let (username, password) = v.split_once(':').unwrap_or((&v, ""));
                r.auth = Auth::Basic { username: username.into(), password: password.into() };
            }
            "-A" | "--user-agent" => r.headers.push(Kv::new("User-Agent", &value())),
            "-e" | "--referer" => r.headers.push(Kv::new("Referer", &value())),
            "-b" | "--cookie" => r.headers.push(Kv::new("Cookie", &value())),
            "--url" => url = Some(value()),
            "-G" | "--get" => get = true,
            "-I" | "--head" => head = true,
            "-F" | "--form" | "--form-string" => {
                let v = value();
                let (k, v) = v.split_once('=').unwrap_or((&v, ""));
                // `name=@path;type=…` (or `<path`, its text) is a file; --form-string is always text.
                match v.strip_prefix(['@', '<']).filter(|_| flag != "--form-string") {
                    Some(path) => r.files.push(Kv::new(k, path.split(';').next().unwrap_or(path).trim_matches('"'))),
                    None => r.form_data.push(Kv::new(k, v)),
                }
            }
            f if SKIPPED.contains(&f) => drop(value()),
            f if f.starts_with('-') => {}
            _ => drop(url.get_or_insert_with(|| w.clone())),
        }
    }
    let mut url = url?;
    let data = data.join("&");
    if get && !data.is_empty() {
        url = format!("{url}{}{data}", if url.contains('?') { '&' } else { '?' });
    }
    r.url = url;
    let form_data = !r.form_data.is_empty() || !r.files.is_empty();
    if form_data {
        r.body_mode = BodyMode::Multipart;
    } else if !r.file.is_empty() {
        r.body_mode = BodyMode::File;
    }
    let sends = form_data || !r.file.is_empty() || (!data.is_empty() && !get);
    r.method = method.unwrap_or_else(|| (if head { "HEAD" } else if sends { "POST" } else { "GET" }).to_owned());
    if !data.is_empty() && !get && r.body_mode == BodyMode::None {
        let kind = r.headers.iter().find(|h| h.key.eq_ignore_ascii_case("content-type")).map(|h| h.value.to_ascii_lowercase());
        let looks_json = data.trim_start().starts_with(['{', '[']);
        r.body_mode = match kind.as_deref() {
            Some(k) if k.contains("json") => BodyMode::Json,
            Some(k) if k.contains("xml") => BodyMode::Xml,
            Some(k) if k.contains("html") => BodyMode::Html,
            Some(k) if k.contains("javascript") => BodyMode::Javascript,
            Some(k) if k.contains("x-www-form-urlencoded") => BodyMode::Form,
            None if looks_json => BodyMode::Json,
            None if data.contains('=') => BodyMode::Form,
            _ => BodyMode::Text,
        };
        if r.body_mode == BodyMode::Form {
            r.form = data.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').map_or_else(|| Kv::new(&decode(p), ""), |(k, v)| Kv::new(&decode(k), &decode(v)))).collect();
        } else {
            r.body = data;
        }
    }
    left_out.dedup();
    Some((r, left_out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_copy_as_curl_reads_whole() {
        let text = "curl 'https://api.example.com/users?page=2' \\\n  -H 'accept: application/json' \\\n  -H $'x-note: it\\'s' \\\n  --data-raw '{\"name\":\"Ann\"}' \\\n  --compressed";
        let (r, left_out) = parse(text).unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "https://api.example.com/users?page=2");
        assert_eq!(r.headers.iter().map(|h| (h.key.as_str(), h.value.as_str())).collect::<Vec<_>>(), [("accept", "application/json"), ("x-note", "it's")]);
        assert_eq!(r.body_mode, BodyMode::Json);
        assert_eq!(r.body, "{\"name\":\"Ann\"}");
        assert!(left_out.is_empty());
    }

    #[test]
    fn method_user_form_and_get_data() {
        let (r, _) = parse("curl -XPUT --user ann:s3cret \"http://x/a\" -d 'a=1+2&b=%26'").unwrap();
        assert_eq!(r.method, "PUT");
        assert_eq!(r.auth, Auth::Basic { username: "ann".into(), password: "s3cret".into() });
        assert_eq!(r.body_mode, BodyMode::Form);
        assert_eq!(r.form.iter().map(|p| (p.key.as_str(), p.value.as_str())).collect::<Vec<_>>(), [("a", "1 2"), ("b", "&")]);
        let (r, _) = parse("curl -G http://x/s --data-urlencode 'q=a b' -o out.json").unwrap();
        assert_eq!((r.method.as_str(), r.url.as_str()), ("GET", "http://x/s?q=a+b"));
    }

    #[test]
    fn not_curl_or_no_address_is_none_and_form_data_and_files_come_in() {
        assert!(parse("https://x/a").is_none());
        assert!(parse("curl -H 'a: b'").is_none());
        let (r, left_out) = parse("curl http://x -F a=1 -F 'f=@\"/tmp/x.png\";type=image/png' --form-string 'b=@not'").unwrap();
        assert!(left_out.is_empty());
        assert_eq!((r.method.as_str(), r.body_mode), ("POST", BodyMode::Multipart));
        assert_eq!((r.form_data, r.files), (vec![Kv::new("a", "1"), Kv::new("b", "@not")], vec![Kv::new("f", "/tmp/x.png")]));
        let (r, _) = parse("curl http://x --data-binary @/tmp/b.bin").unwrap();
        assert_eq!((r.method.as_str(), r.body_mode, r.file.as_str()), ("POST", BodyMode::File, "/tmp/b.bin"));
    }
}
