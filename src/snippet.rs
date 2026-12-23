//! A request as code to send it, in the languages Postman's Code snippet
//! offers most: the method, url, headers and body as they would go out.

use crate::model::{Payload, file_name};

pub const LANGS: [&str; 12] = [
    "cURL",
    "HTTP",
    "JavaScript - Fetch",
    "Node.js - Axios",
    "Python - Requests",
    "Go - Native",
    "Java - OkHttp",
    "C# - HttpClient",
    "PHP - cURL",
    "Ruby - Net::HTTP",
    "Swift - URLSession",
    "Rust - reqwest",
];

/// `text` as a double-quoted literal in JavaScript, Python, Go, Java and C#.
fn q(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// `text` as a double-quoted literal in Swift and Rust, whose escapes are `\u{…}`.
fn braced(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

/// `text` between single quotes: a shell's, where nothing is escaped, or PHP's.
fn shell(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn php(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// How a language writes JSON data as its own literal.
struct Lit {
    null: &'static str,
    yes: &'static str,
    no: &'static str,
    /// Between a key and its value.
    sep: &'static str,
    step: usize,
    quote: fn(&str) -> String,
}

const JS: Lit = Lit { null: "null", yes: "true", no: "false", sep: ": ", step: 2, quote: q };
const PY: Lit = Lit { null: "None", yes: "True", no: "False", sep: ": ", step: 4, quote: q };
const RB: Lit = Lit { null: "nil", yes: "true", no: "false", sep: " => ", step: 2, quote: rb };

/// Ruby's double quotes run `#{…}`: a `#` is escaped.
fn rb(text: &str) -> String {
    q(text).replace('#', "\\#")
}

/// `v` as `l` writes it, nested by `depth` steps, one key or item a line.
fn lit(v: &serde_json::Value, l: &Lit, depth: usize) -> String {
    use serde_json::Value;
    let pad = |d: usize| " ".repeat(d * l.step);
    let block = |open: &str, close: &str, items: Vec<String>| match items.is_empty() {
        true => format!("{open}{close}"),
        false => format!("{open}\n{}\n{}{close}", items.iter().map(|i| format!("{}{i}", pad(depth + 1))).collect::<Vec<_>>().join(",\n"), pad(depth)),
    };
    match v {
        Value::Null => l.null.to_owned(),
        Value::Bool(b) => if *b { l.yes } else { l.no }.to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(t) => (l.quote)(t),
        Value::Array(a) => block("[", "]", a.iter().map(|x| lit(x, l, depth + 1)).collect()),
        Value::Object(o) => block("{", "}", o.iter().map(|(k, x)| format!("{}{}{}", (l.quote)(k), l.sep, lit(x, l, depth + 1))).collect()),
    }
}

/// A body that is a JSON object or array: its spaces carry nothing, so it can be
/// laid out as each language reads best.
fn json(body: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(body).ok().filter(|v| v.is_object() || v.is_array())
}

/// JSON indented by two, each line after the first moved right by `pad`.
fn indented(v: &serde_json::Value, pad: &str) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default().replace('\n', &format!("\n{pad}"))
}

/// The scheme, host and the rest of a url.
fn parts(url: &str) -> (&str, &str, String) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("http", url));
    let (host, path) = rest.split_once(['/', '?']).map_or((rest, String::new()), |(h, _)| (h, rest[h.len()..].to_owned()));
    (scheme, host, if path.starts_with('/') { path } else { format!("/{path}") })
}

fn title(method: &str) -> String {
    let lower = method.to_lowercase();
    let mut c = lower.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// The request in `lang`, one of `LANGS`. A form-data or file body is
/// written out in cURL, HTTP, JavaScript and Python; the others say so.
pub fn code(lang: &str, method: &str, url: &str, headers: &[(String, String)], body: &str, payload: Option<&Payload>) -> String {
    if let Some(p) = payload {
        return with_payload(lang, method, url, headers, p).unwrap_or_else(|| {
            let mark = if lang.starts_with("Ruby") { "#" } else { "//" };
            format!("{mark} The form-data or file body is in the cURL, HTTP, JavaScript - Fetch and Python - Requests snippets.\n{}", code(lang, method, url, headers, "", None))
        });
    }
    let content_type = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.as_str());
    let has_body = !body.is_empty();
    let data = json(body);
    let lines = |f: &dyn Fn(&str, &str) -> String| headers.iter().map(|(n, v)| f(n, v)).collect::<Vec<_>>();
    match lang {
        "HTTP" => {
            let (_, host, path) = parts(url);
            let mut out = format!("{method} {path} HTTP/1.1\nHost: {host}\n");
            for (n, v) in headers {
                out += &format!("{n}: {v}\n");
            }
            if has_body {
                out += &format!("Content-Length: {}\n\n{body}", body.len());
            }
            out
        }
        "JavaScript - Fetch" => {
            let mut out = String::new();
            if !headers.is_empty() {
                out += "const myHeaders = new Headers();\n";
                out += &lines(&|n, v| format!("myHeaders.append({}, {});\n", q(n), q(v))).concat();
                out += "\n";
            }
            if has_body {
                let raw = data.as_ref().map_or_else(|| q(body), |v| format!("JSON.stringify({})", lit(v, &JS, 0)));
                out += &format!("const raw = {raw};\n\n");
            }
            out += &format!("const requestOptions = {{\n  method: {},\n", q(method));
            if !headers.is_empty() {
                out += "  headers: myHeaders,\n";
            }
            if has_body {
                out += "  body: raw,\n";
            }
            out += "  redirect: \"follow\"\n};\n\n";
            out + &format!("fetch({}, requestOptions)\n  .then((response) => response.text())\n  .then((result) => console.log(result))\n  .catch((error) => console.error(error));", q(url))
        }
        "Node.js - Axios" => {
            let mut out = String::from("const axios = require(\"axios\");\n");
            if has_body {
                let raw = data.as_ref().map_or_else(|| q(body), |v| format!("JSON.stringify({})", lit(v, &JS, 0)));
                out += &format!("let data = {raw};\n");
            }
            out += &format!("\nlet config = {{\n  method: {},\n  maxBodyLength: Infinity,\n  url: {},\n", q(&method.to_lowercase()), q(url));
            if !headers.is_empty() {
                out += &format!("  headers: {{\n{}\n  }},\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
            }
            if has_body {
                out += "  data: data,\n";
            }
            out + "};\n\naxios.request(config)\n  .then((response) => {\n    console.log(JSON.stringify(response.data));\n  })\n  .catch((error) => {\n    console.log(error);\n  });"
        }
        "Python - Requests" => {
            let payload = match (&data, has_body) {
                (Some(v), _) => format!("json.dumps({})", lit(v, &PY, 0)),
                (None, true) => q(body),
                (None, false) => "{}".into(),
            };
            let mut out = format!("import requests\n{}\nurl = {}\n\npayload = {payload}\nheaders = {{", if data.is_some() { "import json\n" } else { "" }, q(url));
            if !headers.is_empty() {
                out += &format!("\n{}\n", lines(&|n, v| format!("  {}: {}", q(n), q(v))).join(",\n"));
            }
            out + &format!("}}\n\nresponse = requests.request({}, url, headers=headers, data=payload)\n\nprint(response.text)", q(method))
        }
        "Go - Native" => {
            let imports = if has_body { "  \"fmt\"\n  \"io\"\n  \"net/http\"\n  \"strings\"\n" } else { "  \"fmt\"\n  \"io\"\n  \"net/http\"\n" };
            let mut out = format!("package main\n\nimport (\n{imports})\n\nfunc main() {{\n  url := {}\n  method := {}\n\n", q(url), q(method));
            if has_body {
                let raw = data.as_ref().filter(|_| !body.contains('`')).map_or_else(|| q(body), |v| format!("`{}`", indented(v, "  ")));
                out += &format!("  payload := strings.NewReader({raw})\n\n");
            }
            out += &format!("  client := &http.Client{{}}\n  req, err := http.NewRequest(method, url, {})\n  if err != nil {{\n    fmt.Println(err)\n    return\n  }}\n", if has_body { "payload" } else { "nil" });
            out += &lines(&|n, v| format!("  req.Header.Add({}, {})\n", q(n), q(v))).concat();
            out + "\n  res, err := client.Do(req)\n  if err != nil {\n    fmt.Println(err)\n    return\n  }\n  defer res.Body.Close()\n\n  body, err := io.ReadAll(res.Body)\n  if err != nil {\n    fmt.Println(err)\n    return\n  }\n  fmt.Println(string(body))\n}"
        }
        "Java - OkHttp" => {
            let mut out = String::from("OkHttpClient client = new OkHttpClient().newBuilder()\n  .build();\n");
            // OkHttp wants a body on POST, PUT and PATCH, even an empty one.
            let needs = has_body || matches!(method, "POST" | "PUT" | "PATCH");
            if needs {
                // A text block keeps JSON as it reads; its backslashes are escapes.
                let raw = data.as_ref().map_or_else(|| q(body), |v| format!("\"\"\"\n  {}\"\"\"", indented(v, "  ").replace('\\', "\\\\")));
                out += &format!("MediaType mediaType = MediaType.parse({});\nRequestBody body = RequestBody.create(mediaType, {raw});\n", q(content_type.unwrap_or("text/plain")));
            }
            out += &format!("Request request = new Request.Builder()\n  .url({})\n  .method({}, {})\n", q(url), q(method), if needs { "body" } else { "null" });
            out += &lines(&|n, v| format!("  .addHeader({}, {})\n", q(n), q(v))).concat();
            out + "  .build();\nResponse response = client.newCall(request).execute();"
        }
        "C# - HttpClient" => {
            let mut out = format!("var client = new HttpClient();\nvar request = new HttpRequestMessage(new HttpMethod({}), {});\n", q(method), q(url));
            // The content type belongs to the content, not to the request's headers.
            out += &headers.iter().filter(|(n, _)| !n.eq_ignore_ascii_case("content-type")).map(|(n, v)| format!("request.Headers.Add({}, {});\n", q(n), q(v))).collect::<String>();
            if has_body {
                // A raw string literal: nothing in it is an escape, and the closing quotes set its margin.
                let raw = data.as_ref().map_or_else(|| q(body), |v| format!("\"\"\"\n    {}\n    \"\"\"", indented(v, "    ")));
                out += &format!("var content = new StringContent({raw}, null, {});\nrequest.Content = content;\n", q(content_type.unwrap_or("text/plain")));
            }
            out + "var response = await client.SendAsync(request);\nresponse.EnsureSuccessStatusCode();\nConsole.WriteLine(await response.Content.ReadAsStringAsync());"
        }
        "PHP - cURL" => {
            let mut out = format!(
                "<?php\n\n$curl = curl_init();\n\ncurl_setopt_array($curl, array(\n  CURLOPT_URL => {},\n  CURLOPT_RETURNTRANSFER => true,\n  CURLOPT_ENCODING => '',\n  CURLOPT_MAXREDIRS => 10,\n  CURLOPT_TIMEOUT => 0,\n  CURLOPT_FOLLOWLOCATION => true,\n  CURLOPT_HTTP_VERSION => CURL_HTTP_VERSION_1_1,\n  CURLOPT_CUSTOMREQUEST => {},\n",
                php(url),
                php(method)
            );
            if has_body {
                let raw = data.as_ref().map_or_else(|| php(body), |v| php(&indented(v, "  ")));
                out += &format!("  CURLOPT_POSTFIELDS => {raw},\n");
            }
            if !headers.is_empty() {
                out += &format!("  CURLOPT_HTTPHEADER => array(\n{}\n  ),\n", lines(&|n, v| format!("    {}", php(&format!("{n}: {v}")))).join(",\n"));
            }
            out + "));\n\n$response = curl_exec($curl);\n\ncurl_close($curl);\necho $response;"
        }
        "Ruby - Net::HTTP" => {
            let secure = url.starts_with("https://");
            let mut out = format!("require \"uri\"\n{}require \"net/http\"\n\nurl = URI({})\n\nhttp = Net::HTTP.new(url.host, url.port)\n", if data.is_some() { "require \"json\"\n" } else { "" }, rb(url));
            if secure {
                out += "http.use_ssl = true\n";
            }
            out += &format!("\nrequest = Net::HTTP::{}.new(url)\n", title(method));
            out += &lines(&|n, v| format!("request[{}] = {}\n", rb(n), rb(v))).concat();
            if has_body {
                let raw = data.as_ref().map_or_else(|| rb(body), |v| format!("JSON.dump({})", lit(v, &RB, 0)));
                out += &format!("request.body = {raw}\n");
            }
            out + "\nresponse = http.request(request)\nputs response.read_body"
        }
        "Swift - URLSession" => {
            let mut out = String::new();
            if has_body {
                // A multi-line string: its backslashes are escapes.
                let raw = data.as_ref().map_or_else(|| braced(body), |v| format!("\"\"\"\n{}\n\"\"\"", indented(v, "").replace('\\', "\\\\")));
                out += &format!("let parameters = {raw}\nlet postData = parameters.data(using: .utf8)\n\n");
            }
            out += &format!("var request = URLRequest(url: URL(string: {})!, timeoutInterval: Double.infinity)\n", braced(url));
            out += &lines(&|n, v| format!("request.addValue({}, forHTTPHeaderField: {})\n", braced(v), braced(n))).concat();
            out += &format!("\nrequest.httpMethod = {}\n", braced(method));
            if has_body {
                out += "request.httpBody = postData\n";
            }
            out + "\nlet task = URLSession.shared.dataTask(with: request) { data, response, error in\n  guard let data = data else {\n    print(String(describing: error))\n    return\n  }\n  print(String(data: data, encoding: .utf8)!)\n}\n\ntask.resume()"
        }
        "Rust - reqwest" => {
            let mut out = format!("fn main() -> Result<(), Box<dyn std::error::Error>> {{\n    let client = reqwest::blocking::Client::new();\n    let response = client\n        .request(reqwest::Method::{method}, {})\n", braced(url));
            out += &lines(&|n, v| format!("        .header({}, {})\n", braced(n), braced(v))).concat();
            if has_body {
                let raw = data.as_ref().map_or_else(
                    || braced(body),
                    |v| {
                        let text = indented(v, "        ");
                        // As many #s as keep the text from closing the raw string early.
                        let hashes = "#".repeat((1..).find(|n| !text.contains(&format!("\"{}", "#".repeat(*n)))).unwrap_or(1));
                        format!("r{hashes}\"{text}\"{hashes}")
                    },
                );
                out += &format!("        .body({raw})\n");
            }
            out + "        .send()?;\n    println!(\"{}\", response.text()?);\n    Ok(())\n}"
        }
        _ => {
            let mut out = format!("curl --location{} {}", if method == "GET" { String::new() } else { format!(" --request {method}") }, shell(url));
            for (n, v) in headers {
                out += &format!(" \\\n--header {}", shell(&format!("{n}: {v}")));
            }
            if has_body {
                out += &format!(" \\\n--data {}", shell(body));
            }
            out
        }
    }
}

/// A form-data or file body in the languages that write one out simply.
/// Files go by name only: their folders name the user.
fn with_payload(lang: &str, method: &str, url: &str, headers: &[(String, String)], payload: &Payload) -> Option<String> {
    let lines = |f: &dyn Fn(&str, &str) -> String| headers.iter().map(|(n, v)| f(n, v)).collect::<Vec<_>>();
    let empty = Vec::new();
    let (parts, file) = match payload {
        Payload::Parts(parts) => (parts, None),
        Payload::File(path) => (&empty, Some(file_name(path))),
    };
    Some(match lang {
        "cURL" => {
            let mut out = format!("curl --location{} {}", if method == "GET" { String::new() } else { format!(" --request {method}") }, shell(url));
            for (n, v) in headers {
                out += &format!(" \\\n--header {}", shell(&format!("{n}: {v}")));
            }
            for (n, v, is_file) in parts {
                let value = if *is_file { format!("{n}=@\"{}\"", file_name(v)) } else { format!("{n}={v}") };
                out += &format!(" \\\n--form {}", shell(&value));
            }
            if let Some(f) = file {
                out += &format!(" \\\n--data-binary {}", shell(&format!("@{f}")));
            }
            out
        }
        "HTTP" => {
            let (_, host, path) = self::parts(url);
            let mut out = format!("{method} {path} HTTP/1.1\nHost: {host}\n");
            for (n, v) in headers {
                out += &format!("{n}: {v}\n");
            }
            match file {
                Some(f) => out += &format!("Content-Type: application/octet-stream\n\n(the bytes of {f})"),
                None => {
                    let b = "----PortixBoundary";
                    out += &format!("Content-Type: multipart/form-data; boundary={b}\n");
                    for (n, v, is_file) in parts {
                        out += &if *is_file { format!("\n--{b}\nContent-Disposition: form-data; name=\"{n}\"; filename=\"{}\"\nContent-Type: application/octet-stream\n\n(the bytes of {0})", file_name(v)) } else { format!("\n--{b}\nContent-Disposition: form-data; name=\"{n}\"\n\n{v}") };
                    }
                    out += &format!("\n--{b}--\n");
                }
            }
            out
        }
        "JavaScript - Fetch" => {
            let mut out = String::new();
            if !headers.is_empty() {
                out += "const myHeaders = new Headers();\n";
                out += &lines(&|n, v| format!("myHeaders.append({}, {});\n", q(n), q(v))).concat();
                out += "\n";
            }
            match file {
                Some(f) => out += &format!("// {f}, from an <input type=\"file\">\nconst body = fileInput.files[0];\n\n"),
                None => {
                    out += "const body = new FormData();\n";
                    for (n, v, is_file) in parts {
                        out += &if *is_file { format!("body.append({}, fileInput.files[0], {});\n", q(n), q(file_name(v))) } else { format!("body.append({}, {});\n", q(n), q(v)) };
                    }
                    out += "\n";
                }
            }
            out += &format!("const requestOptions = {{\n  method: {},\n", q(method));
            if !headers.is_empty() {
                out += "  headers: myHeaders,\n";
            }
            out += "  body: body,\n  redirect: \"follow\"\n};\n\n";
            out + &format!("fetch({}, requestOptions)\n  .then((response) => response.text())\n  .then((result) => console.log(result))\n  .catch((error) => console.error(error));", q(url))
        }
        "Python - Requests" => {
            let mut out = format!("import requests\n\nurl = {}\n\n", q(url));
            let call = match file {
                Some(f) => {
                    out += &format!("payload = open({}, \"rb\")\n", q(f));
                    "data=payload"
                }
                None => {
                    let texts: Vec<String> = parts.iter().filter(|p| !p.2).map(|(n, v, _)| format!("  {}: {}", q(n), q(v))).collect();
                    let files: Vec<String> = parts.iter().filter(|p| p.2).map(|(n, v, _)| format!("  ({}, ({}, open({1}, \"rb\"), \"application/octet-stream\"))", q(n), q(file_name(v)))).collect();
                    out += &format!("payload = {{\n{}\n}}\nfiles = [\n{}\n]\n", texts.join(",\n"), files.join(",\n"));
                    "data=payload, files=files"
                }
            };
            out += "headers = {";
            if !headers.is_empty() {
                out += &format!("\n{}\n", lines(&|n, v| format!("  {}: {}", q(n), q(v))).join(",\n"));
            }
            out + &format!("}}\n\nresponse = requests.request({}, url, headers=headers, {call})\n\nprint(response.text)", q(method))
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(n: &str, v: &str) -> (String, String) {
        (n.into(), v.into())
    }

    #[test]
    fn curl_quotes_for_the_shell() {
        let headers = [h("Content-Type", "application/json")];
        assert_eq!(
            code("cURL", "POST", "https://api.test/u?a=1", &headers, "{\"n\":\"it's\"}", None),
            "curl --location --request POST 'https://api.test/u?a=1' \\\n--header 'Content-Type: application/json' \\\n--data '{\"n\":\"it'\\''s\"}'"
        );
        assert_eq!(code("cURL", "GET", "http://x", &[], "", None), "curl --location 'http://x'");
    }

    #[test]
    fn http_names_the_host_and_path() {
        assert_eq!(code("HTTP", "GET", "https://api.test:8080/u?a=1", &[h("A", "b")], "", None), "GET /u?a=1 HTTP/1.1\nHost: api.test:8080\nA: b\n");
        assert!(code("HTTP", "GET", "https://api.test", &[], "", None).starts_with("GET / HTTP/1.1\nHost: api.test\n"));
    }

    #[test]
    fn each_language_carries_the_parts_escaped_its_way() {
        let headers = [h("Content-Type", "application/json"), h("Authorization", "Bearer t")];
        let body = "{\"a\":\"x\\ty#{z}$w\"}";
        for lang in LANGS {
            let c = code(lang, "POST", "https://api.test/u", &headers, body, None);
            assert!(c.contains("api.test"), "{lang}: {c}");
            assert!(c.contains("Bearer t"), "{lang}: {c}");
        }
        let go = code("Go - Native", "GET", "https://x", &[], "", None);
        assert!(go.contains("http.NewRequest(method, url, nil)") && !go.contains("strings"), "{go}");
        assert!(code("Ruby - Net::HTTP", "POST", "https://x", &[], body, None).contains("\\#{z}"));
        assert!(code("Swift - URLSession", "POST", "https://x", &[], "a\u{1}b", None).contains("\"a\\u{1}b\""));
        assert!(code("PHP - cURL", "POST", "https://x", &[], "it's", None).contains("'it\\'s'"));
        let cs = code("C# - HttpClient", "POST", "https://x", &headers, body, None);
        assert!(!cs.contains("Headers.Add(\"Content-Type\"") && cs.contains("\"application/json\")"), "{cs}");
        assert!(code("Java - OkHttp", "POST", "https://x", &[], "", None).contains(".method(\"POST\", body)"));
    }

    #[test]
    fn a_json_body_reads_as_each_language_writes_data() {
        let headers = [h("Content-Type", "application/json")];
        let body = r#"{"s":"a\\b \"q\" #{x}","ok":true,"none":null,"tags":["x"],"e":{}}"#;
        let c = |lang| code(lang, "POST", "https://x", &headers, body, None);
        assert!(c("JavaScript - Fetch").contains("const raw = JSON.stringify({\n  \"s\": \"a\\\\b \\\"q\\\" #{x}\",\n  \"ok\": true,"), "{}", c("JavaScript - Fetch"));
        let py = c("Python - Requests");
        assert!(py.starts_with("import requests\nimport json\n") && py.contains("    \"ok\": True,\n    \"none\": None,") && py.contains("\"e\": {}\n})"), "{py}");
        let ruby = c("Ruby - Net::HTTP");
        assert!(ruby.contains("require \"json\"") && ruby.contains("\"none\" => nil") && ruby.contains("\\#{x}"), "{ruby}");
        assert!(c("Go - Native").contains("strings.NewReader(`{\n    \"s\""), "{}", c("Go - Native"));
        assert!(c("Java - OkHttp").contains("create(mediaType, \"\"\"\n  {\n    \"s\": \"a\\\\\\\\b"), "{}", c("Java - OkHttp"));
        assert!(c("C# - HttpClient").contains("StringContent(\"\"\"\n    {\n      \"s\": \"a\\\\b"), "{}", c("C# - HttpClient"));
        assert!(c("Swift - URLSession").contains("let parameters = \"\"\"\n{\n  \"s\": \"a\\\\\\\\b"), "{}", c("Swift - URLSession"));
        assert!(c("Rust - reqwest").contains(".body(r#\"{\n          \"s\""), "{}", c("Rust - reqwest"));
        // A raw string that would close early takes another #.
        assert!(code("Rust - reqwest", "POST", "https://x", &[], r##"{"a":"\"#"}"##, None).contains("r##\"{"));
        // Exactly as typed in cURL and HTTP, and a body that is not JSON stays a plain string.
        assert!(c("cURL").contains(&format!("--data '{}'", body.replace('\'', "'\\''"))));
        assert!(code("JavaScript - Fetch", "POST", "https://x", &[], "a=1", None).contains("const raw = \"a=1\";"));
    }

    #[test]
    fn form_data_and_files_go_by_name() {
        let parts = Payload::Parts(vec![("note".into(), "hi".into(), false), ("doc".into(), "/Users/x/a.pdf".into(), true)]);
        let curl = code("cURL", "POST", "https://x/up", &[], "", Some(&parts));
        assert!(curl.contains("--form 'note=hi'") && curl.contains("--form 'doc=@\"a.pdf\"'") && !curl.contains("/Users"), "{curl}");
        let py = code("Python - Requests", "POST", "https://x/up", &[], "", Some(&parts));
        assert!(py.contains("open(\"a.pdf\", \"rb\")") && py.contains("files=files"), "{py}");
        assert!(code("JavaScript - Fetch", "POST", "https://x", &[], "", Some(&parts)).contains("body.append(\"doc\", fileInput.files[0], \"a.pdf\")"));
        assert!(code("HTTP", "POST", "https://x", &[], "", Some(&Payload::File("/a/b.bin".into()))).ends_with("(the bytes of b.bin)"));
        assert!(code("cURL", "POST", "https://x", &[], "", Some(&Payload::File("/a/b.bin".into()))).contains("--data-binary '@b.bin'"));
        assert!(code("Go - Native", "POST", "https://x", &[], "", Some(&parts)).starts_with("// The form-data"));
    }
}

