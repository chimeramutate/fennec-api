//! A request as code to send it, in the languages Postman's Code snippet
//! offers most: the method, url, headers and body as they would go out.

use crate::model::{Payload, file_name};

pub const LANGS: [&str; 34] = [
    "C - libcurl",
    "C# - HttpClient",
    "C# - RestSharp",
    "cURL",
    "Dart - dio",
    "Dart - http",
    "Go - Native",
    "HTTP",
    "Java - OkHttp",
    "Java - Unirest",
    "JavaScript - Fetch",
    "JavaScript - jQuery",
    "JavaScript - XHR",
    "Kotlin - OkHttp",
    "Node.js - Axios",
    "Node.js - Native",
    "Node.js - Request",
    "Node.js - Unirest",
    "Objective-C - NSURLSession",
    "OCaml - Cohttp",
    "PHP - cURL",
    "PHP - Guzzle",
    "PHP - HTTP_Request2",
    "PHP - pecl_http",
    "PowerShell - RestMethod",
    "Python - http.client",
    "Python - Requests",
    "R - httr",
    "R - RCurl",
    "Ruby - Net::HTTP",
    "Rust - reqwest",
    "Shell - Httpie",
    "Shell - wget",
    "Swift - URLSession",
];

/// The language picked until the user picks another.
pub const DEFAULT: &str = "cURL";

/// A language's name without its library: "JavaScript" for "JavaScript - Fetch".
pub fn group(lang: &str) -> &str {
    lang.split(" - ").next().unwrap_or(lang)
}

/// The library alone, or the whole name for a language with none.
pub fn variant(lang: &str) -> &str {
    lang.split_once(" - ").map_or(lang, |(_, v)| v)
}

/// `text` as a comment in `lang`.
fn note(lang: &str, text: &str) -> String {
    match group(lang) {
        "Python" | "Ruby" | "R" | "Shell" | "PowerShell" | "grpcurl" => format!("# {text}"),
        "OCaml" => format!("(* {text} *)"),
        _ => format!("// {text}"),
    }
}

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

/// `text` as a double-quoted literal in Dart and Kotlin, where `$` starts a template.
fn dq(text: &str) -> String {
    q(text).replace('$', "\\$")
}

/// `text` as a C string literal: the escapes every compiler knows, other control characters in octal.
fn c_str(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() && (c as u32) < 0x80 => out.push_str(&format!("\\{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

/// JSON as adjacent C string literals, one a line, the lines after the first moved right by `pad`.
fn c_lines(v: &serde_json::Value, pad: &str) -> String {
    let text = serde_json::to_string_pretty(v).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let last = lines.len().saturating_sub(1);
    lines.iter().enumerate().map(|(i, l)| c_str(&if i < last { format!("{l}\n") } else { (*l).to_owned() })).collect::<Vec<_>>().join(&format!("\n{pad}"))
}

/// `text` as an OCaml string literal.
fn ocaml(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() && (c as u32) < 0x80 => out.push_str(&format!("\\{:03}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

/// `text` between PowerShell's single quotes, where only a quote is doubled.
fn ps(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// `text` between R's single quotes.
fn r_str(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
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
const DART: Lit = Lit { null: "null", yes: "true", no: "false", sep: ": ", step: 2, quote: dq };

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
            let said = note(lang, "The form-data or file body is in the cURL, HTTP, JavaScript - Fetch and Python - Requests snippets.");
            let rest = code(lang, method, url, headers, "", None);
            match rest.strip_prefix("<?php\n") {
                Some(rest) => format!("<?php\n{said}\n{rest}"),
                None => format!("{said}\n{rest}"),
            }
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
                out += &format!("\n{}\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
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
        "C - libcurl" => {
            let mut out = format!("CURL *curl;\nCURLcode res;\ncurl = curl_easy_init();\nif (curl) {{\n  curl_easy_setopt(curl, CURLOPT_CUSTOMREQUEST, {});\n  curl_easy_setopt(curl, CURLOPT_URL, {});\n  curl_easy_setopt(curl, CURLOPT_FOLLOWLOCATION, 1L);\n", c_str(method), c_str(url));
            if !headers.is_empty() {
                out += "  struct curl_slist *headers = NULL;\n";
                out += &lines(&|n, v| format!("  headers = curl_slist_append(headers, {});\n", c_str(&format!("{n}: {v}")))).concat();
                out += "  curl_easy_setopt(curl, CURLOPT_HTTPHEADER, headers);\n";
            }
            if has_body {
                let raw = data.as_ref().map_or_else(|| format!(" {}", c_str(body)), |v| format!("\n    {}", c_lines(v, "    ")));
                out += &format!("  const char *data ={raw};\n  curl_easy_setopt(curl, CURLOPT_POSTFIELDS, data);\n");
            }
            out += "  res = curl_easy_perform(curl);\n";
            if !headers.is_empty() {
                out += "  curl_slist_free_all(headers);\n";
            }
            out + "}\ncurl_easy_cleanup(curl);"
        }
        "C# - RestSharp" => {
            let (scheme, host, path) = parts(url);
            let mut out = format!("var options = new RestClientOptions({});\nvar client = new RestClient(options);\nvar request = new RestRequest({}, Method.{});\n", q(&format!("{scheme}://{host}")), q(&path), title(method));
            out += &headers.iter().filter(|(n, _)| !n.eq_ignore_ascii_case("content-type")).map(|(n, v)| format!("request.AddHeader({}, {});\n", q(n), q(v))).collect::<String>();
            if has_body {
                let raw = data.as_ref().map_or_else(|| q(body), |v| format!("\"\"\"\n    {}\n    \"\"\"", indented(v, "    ")));
                out += &format!("var body = {raw};\nrequest.AddStringBody(body, {});\n", q(content_type.unwrap_or("text/plain")));
            }
            out + "RestResponse response = await client.ExecuteAsync(request);\nConsole.WriteLine(response.Content);"
        }
        "Dart - dio" => {
            let mut out = String::new();
            if !headers.is_empty() {
                out += &format!("var headers = {{\n{}\n}};\n", lines(&|n, v| format!("  {}: {}", dq(n), dq(v))).join(",\n"));
            }
            if has_body {
                out += &format!("var data = {};\n", data.as_ref().map_or_else(|| dq(body), |v| format!("json.encode({})", lit(v, &DART, 0))));
            }
            out += &format!("var dio = Dio();\nvar response = await dio.request(\n  {},\n  options: Options(\n    method: {},\n", dq(url), dq(method));
            if !headers.is_empty() {
                out += "    headers: headers,\n";
            }
            out += "  ),\n";
            if has_body {
                out += "  data: data,\n";
            }
            out + ");\n\nif (response.statusCode == 200) {\n  print(json.encode(response.data));\n} else {\n  print(response.statusMessage);\n}"
        }
        "Dart - http" => {
            let mut out = String::new();
            if !headers.is_empty() {
                out += &format!("var headers = {{\n{}\n}};\n", lines(&|n, v| format!("  {}: {}", dq(n), dq(v))).join(",\n"));
            }
            out += &format!("var request = http.Request({}, Uri.parse({}));\n", dq(method), dq(url));
            if has_body {
                out += &format!("request.body = {};\n", data.as_ref().map_or_else(|| dq(body), |v| format!("json.encode({})", lit(v, &DART, 0))));
            }
            if !headers.is_empty() {
                out += "request.headers.addAll(headers);\n";
            }
            out + "\nhttp.StreamedResponse response = await request.send();\n\nif (response.statusCode == 200) {\n  print(await response.stream.bytesToString());\n} else {\n  print(response.reasonPhrase);\n}"
        }
        "Java - Unirest" => {
            let call = match method.to_lowercase().as_str() {
                m @ ("get" | "post" | "put" | "patch" | "delete" | "head" | "options") => format!("Unirest.{m}({})", q(url)),
                _ => format!("Unirest.request({}, {})", q(method), q(url)),
            };
            let mut out = format!("Unirest.setTimeouts(0, 0);\nHttpResponse<String> response = {call}\n");
            out += &lines(&|n, v| format!("  .header({}, {})\n", q(n), q(v))).concat();
            if has_body {
                out += &format!("  .body({})\n", data.as_ref().map_or_else(|| q(body), |v| format!("\"\"\"\n  {}\"\"\"", indented(v, "  ").replace('\\', "\\\\"))));
            }
            out + "  .asString();"
        }
        "JavaScript - jQuery" => {
            let mut out = format!("var settings = {{\n  \"url\": {},\n  \"method\": {},\n  \"timeout\": 0,\n", q(url), q(method));
            if !headers.is_empty() {
                out += &format!("  \"headers\": {{\n{}\n  }},\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
            }
            if has_body {
                out += &format!("  \"data\": {},\n", data.as_ref().map_or_else(|| q(body), |v| format!("JSON.stringify({})", lit(v, &JS, 1))));
            }
            out + "};\n\n$.ajax(settings).done(function (response) {\n  console.log(response);\n});"
        }
        "JavaScript - XHR" => {
            let mut out = String::new();
            if has_body {
                out += &format!("const data = {};\n\n", data.as_ref().map_or_else(|| q(body), |v| format!("JSON.stringify({})", lit(v, &JS, 0))));
            }
            out += &format!("const xhr = new XMLHttpRequest();\nxhr.withCredentials = true;\n\nxhr.addEventListener(\"readystatechange\", function () {{\n  if (this.readyState === 4) {{\n    console.log(this.responseText);\n  }}\n}});\n\nxhr.open({}, {});\n", q(method), q(url));
            out += &lines(&|n, v| format!("xhr.setRequestHeader({}, {});\n", q(n), q(v))).concat();
            out + if has_body { "\nxhr.send(data);" } else { "\nxhr.send();" }
        }
        "Kotlin - OkHttp" => {
            let mut out = String::from("val client = OkHttpClient()\n");
            let needs = has_body || matches!(method, "POST" | "PUT" | "PATCH");
            if needs {
                // A raw string reads JSON as it is, but still runs `$` templates.
                let raw = data.as_ref().map_or_else(|| dq(body), |v| format!("\"\"\"\n  {}\n\"\"\".trimIndent()", indented(v, "  ").replace('$', "${'$'}")));
                out += &format!("val mediaType = {}.toMediaType()\nval body = {raw}.toRequestBody(mediaType)\n", dq(content_type.unwrap_or("text/plain")));
            }
            out += &format!("val request = Request.Builder()\n  .url({})\n  .method({}, {})\n", dq(url), dq(method), if needs { "body" } else { "null" });
            out += &lines(&|n, v| format!("  .addHeader({}, {})\n", dq(n), dq(v))).concat();
            out + "  .build()\nval response = client.newCall(request).execute()"
        }
        "Node.js - Native" => {
            let (scheme, host, path) = parts(url);
            let (hostname, port) = match host.rsplit_once(':') {
                Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (h, Some(p)),
                _ => (host, None),
            };
            let module = if scheme == "https" { "https" } else { "http" };
            let mut out = format!("const {module} = require(\"{module}\");\n\nconst options = {{\n  method: {},\n  hostname: {},\n", q(method), q(hostname));
            if let Some(p) = port {
                out += &format!("  port: {p},\n");
            }
            out += &format!("  path: {},\n", q(&path));
            if !headers.is_empty() {
                out += &format!("  headers: {{\n{}\n  }},\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
            }
            out += &format!("}};\n\nconst req = {module}.request(options, (res) => {{\n  const chunks = [];\n  res.on(\"data\", (chunk) => chunks.push(chunk));\n  res.on(\"end\", () => console.log(Buffer.concat(chunks).toString()));\n  res.on(\"error\", (error) => console.error(error));\n}});\n\n");
            if has_body {
                out += &format!("const postData = {};\n\nreq.write(postData);\n", data.as_ref().map_or_else(|| q(body), |v| format!("JSON.stringify({})", lit(v, &JS, 0))));
            }
            out + "req.end();"
        }
        "Node.js - Request" => {
            let mut out = format!("const request = require(\"request\");\n\nconst options = {{\n  method: {},\n  url: {},\n", q(method), q(url));
            if !headers.is_empty() {
                out += &format!("  headers: {{\n{}\n  }},\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
            }
            if has_body {
                out += &format!("  body: {},\n", data.as_ref().map_or_else(|| q(body), |v| format!("JSON.stringify({})", lit(v, &JS, 1))));
            }
            out + "};\n\nrequest(options, function (error, response) {\n  if (error) throw new Error(error);\n  console.log(response.body);\n});"
        }
        "Node.js - Unirest" => {
            let mut out = format!("const unirest = require(\"unirest\");\n\nunirest({}, {})\n", q(method), q(url));
            if !headers.is_empty() {
                out += &format!("  .headers({{\n{}\n  }})\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
            }
            if has_body {
                out += &format!("  .send({})\n", data.as_ref().map_or_else(|| q(body), |v| format!("JSON.stringify({})", lit(v, &JS, 1))));
            }
            out + "  .end(function (res) {\n    if (res.error) throw new Error(res.error);\n    console.log(res.raw_body);\n  });"
        }
        "Objective-C - NSURLSession" => {
            let mut out = format!("#import <Foundation/Foundation.h>\n\ndispatch_semaphore_t sema = dispatch_semaphore_create(0);\n\nNSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:[NSURL URLWithString:@{}]\n  cachePolicy:NSURLRequestUseProtocolCachePolicy\n  timeoutInterval:10.0];\n", c_str(url));
            if !headers.is_empty() {
                out += &format!("NSDictionary *headers = @{{\n{}\n}};\n[request setAllHTTPHeaderFields:headers];\n", lines(&|n, v| format!("  @{}: @{}", c_str(n), c_str(v))).join(",\n"));
            }
            if has_body {
                // Adjacent literals join into one string.
                let raw = data.as_ref().map_or_else(|| format!("@{}", c_str(body)), |v| format!("@{}", c_lines(v, "  ")));
                out += &format!("NSString *body = {raw};\n[request setHTTPBody:[body dataUsingEncoding:NSUTF8StringEncoding]];\n");
            }
            out += &format!("[request setHTTPMethod:@{}];\n", c_str(method));
            out + "\nNSURLSession *session = [NSURLSession sharedSession];\nNSURLSessionDataTask *dataTask = [session dataTaskWithRequest:request\n  completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {\n    if (error) {\n      NSLog(@\"%@\", error);\n    } else {\n      NSLog(@\"%@\", [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding]);\n    }\n    dispatch_semaphore_signal(sema);\n  }];\n[dataTask resume];\ndispatch_semaphore_wait(sema, DISPATCH_TIME_FOREVER);"
        }
        "OCaml - Cohttp" => {
            let verb = match method {
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "TRACE" | "CONNECT" => format!("`{method}"),
                m => format!("(`Other {})", ocaml(m)),
            };
            let mut out = String::from("open Lwt\nopen Cohttp\nopen Cohttp_lwt_unix\n\n");
            if has_body {
                // A quoted string reads JSON as it is: nothing in it is an escape.
                let raw = data.as_ref().map(|v| serde_json::to_string_pretty(v).unwrap_or_default()).filter(|t| !t.contains("|}")).map_or_else(|| ocaml(body), |t| format!("{{|{t}|}}"));
                out += &format!("let post_data = {raw}\n\n");
            }
            out += &format!("let req_body =\n  let uri = Uri.of_string {} in\n  let headers = Header.of_list [\n{}\n  ] in\n", ocaml(url), lines(&|n, v| format!("    ({}, {});", ocaml(n), ocaml(v))).join("\n"));
            if has_body {
                out += "  let body = Cohttp_lwt.Body.of_string post_data in\n";
                out += &format!("  Client.call ~headers ~body {verb} uri >>= fun (_resp, body) ->\n");
            } else {
                out += &format!("  Client.call ~headers {verb} uri >>= fun (_resp, body) ->\n");
            }
            out + "  body |> Cohttp_lwt.Body.to_string >|= fun body -> body\n\nlet () =\n  let resp_body = Lwt_main.run req_body in\n  print_endline resp_body"
        }
        "PHP - Guzzle" => {
            let mut out = String::from("<?php\n\nuse GuzzleHttp\\Client;\nuse GuzzleHttp\\Psr7\\Request;\n\n$client = new Client();\n");
            out += &format!("$headers = [\n{}\n];\n", lines(&|n, v| format!("  {} => {}", php(n), php(v))).join(",\n"));
            if has_body {
                out += &format!("$body = {};\n", data.as_ref().map_or_else(|| php(body), |v| php(&indented(v, ""))));
            }
            out + &format!("$request = new Request({}, {}, $headers{});\n$res = $client->sendAsync($request)->wait();\necho $res->getBody();", php(method), php(url), if has_body { ", $body" } else { "" })
        }
        "PHP - HTTP_Request2" => {
            let constant = match method {
                "GET" | "POST" | "PUT" | "DELETE" | "HEAD" | "OPTIONS" | "TRACE" | "CONNECT" => format!("HTTP_Request2::METHOD_{method}"),
                m => php(m),
            };
            let mut out = format!("<?php\n\nrequire_once 'HTTP/Request2.php';\n\n$request = new HTTP_Request2();\n$request->setUrl({});\n$request->setMethod({constant});\n$request->setConfig(array(\n  'follow_redirects' => TRUE\n));\n", php(url));
            if !headers.is_empty() {
                out += &format!("$request->setHeader(array(\n{}\n));\n", lines(&|n, v| format!("  {} => {}", php(n), php(v))).join(",\n"));
            }
            if has_body {
                out += &format!("$request->setBody({});\n", data.as_ref().map_or_else(|| php(body), |v| php(&indented(v, ""))));
            }
            out + "try {\n  $response = $request->send();\n  if ($response->getStatus() == 200) {\n    echo $response->getBody();\n  } else {\n    echo 'Unexpected HTTP status: ' . $response->getStatus() . ' ' . $response->getReasonPhrase();\n  }\n} catch (HTTP_Request2_Exception $e) {\n  echo 'Error: ' . $e->getMessage();\n}"
        }
        "PHP - pecl_http" => {
            let mut out = format!("<?php\n\n$client = new http\\Client;\n$request = new http\\Client\\Request;\n$request->setRequestUrl({});\n$request->setRequestMethod({});\n", php(url), php(method));
            if has_body {
                out += &format!("$body = new http\\Message\\Body;\n$body->append({});\n$request->setBody($body);\n", data.as_ref().map_or_else(|| php(body), |v| php(&indented(v, ""))));
            }
            if !headers.is_empty() {
                out += &format!("$request->setHeaders(array(\n{}\n));\n", lines(&|n, v| format!("  {} => {}", php(n), php(v))).join(",\n"));
            }
            out + "$client->enqueue($request)->send();\n$response = $client->getResponse();\necho $response->getBody();"
        }
        "PowerShell - RestMethod" => {
            let mut out = String::new();
            if !headers.is_empty() {
                out += "$headers = New-Object \"System.Collections.Generic.Dictionary[[String],[String]]\"\n";
                out += &lines(&|n, v| format!("$headers.Add({}, {})\n", ps(n), ps(v))).concat();
                out += "\n";
            }
            if has_body {
                // A single-quoted here-string: nothing in it is expanded.
                let raw = data.as_ref().map_or_else(|| ps(body), |v| format!("@'\n{}\n'@", indented(v, "")));
                out += &format!("$body = {raw}\n\n");
            }
            out += &format!("$response = Invoke-RestMethod {} -Method {}", ps(url), ps(method));
            if !headers.is_empty() {
                out += " -Headers $headers";
            }
            if has_body {
                out += " -Body $body";
            }
            out + "\n$response | ConvertTo-Json"
        }
        "Python - http.client" => {
            let (scheme, host, path) = parts(url);
            let mut out = format!("import http.client\n{}\nconn = http.client.{}({})\n", if data.is_some() { "import json\n" } else { "" }, if scheme == "https" { "HTTPSConnection" } else { "HTTPConnection" }, q(host));
            out += &format!("payload = {}\n", match (&data, has_body) {
                (Some(v), _) => format!("json.dumps({})", lit(v, &PY, 0)),
                (None, true) => q(body),
                (None, false) => "\"\"".into(),
            });
            out += "headers = {";
            if !headers.is_empty() {
                out += &format!("\n{}\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
            }
            out + &format!("}}\nconn.request({}, {}, payload, headers)\nres = conn.getresponse()\ndata = res.read()\nprint(data.decode(\"utf-8\"))", q(method), q(&path))
        }
        "R - httr" => {
            let mut out = String::from("library(httr)\n\n");
            if !headers.is_empty() {
                out += &format!("headers = c(\n{}\n)\n\n", lines(&|n, v| format!("  {} = {}", r_str(n), r_str(v))).join(",\n"));
            }
            if has_body {
                out += &format!("body = {}\n\n", data.as_ref().map_or_else(|| r_str(body), |v| r_str(&indented(v, ""))));
            }
            out += &format!("res <- VERB({}, url = {}", r_str(method), r_str(url));
            if has_body {
                out += ", body = body";
            }
            if !headers.is_empty() {
                out += ", add_headers(headers)";
            }
            out + ")\n\ncat(content(res, 'text'))"
        }
        "R - RCurl" => {
            let mut out = String::from("library(RCurl)\n\n");
            if !headers.is_empty() {
                out += &format!("headers = c(\n{}\n)\n", lines(&|n, v| format!("  {} = {}", r_str(n), r_str(v))).join(",\n"));
            }
            if has_body {
                out += &format!("params = {}\n", data.as_ref().map_or_else(|| r_str(body), |v| r_str(&indented(v, ""))));
            }
            let mut opts = vec![format!("customrequest = {}", r_str(method))];
            if !headers.is_empty() {
                opts.push("httpheader = headers".into());
            }
            if has_body {
                opts.push("postfields = params".into());
            }
            opts.push("followlocation = TRUE".into());
            out + &format!("res <- getURL({}, .opts = list({}))\ncat(res)", r_str(url), opts.join(", "))
        }
        "Shell - Httpie" => {
            let mut out = String::new();
            if has_body {
                out += &format!("printf '%s' {} | ", shell(body));
            }
            out += &format!("http --follow --timeout 3600 {method} {}", shell(url));
            for (n, v) in headers {
                out += &format!(" \\\n  {}", shell(&format!("{n}:{v}")));
            }
            out
        }
        "Shell - wget" => {
            let mut out = format!("wget --quiet --output-document=- \\\n  --method {method} \\\n  --timeout=0");
            for (n, v) in headers {
                out += &format!(" \\\n  --header {}", shell(&format!("{n}: {v}")));
            }
            if has_body {
                out += &format!(" \\\n  --body-data {}", shell(body));
            }
            out + &format!(" \\\n  {}", shell(url))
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
                    let texts: Vec<String> = parts.iter().filter(|p| !p.2).map(|(n, v, _)| format!("    {}: {}", q(n), q(v))).collect();
                    let files: Vec<String> = parts.iter().filter(|p| p.2).map(|(n, v, _)| format!("    ({}, ({}, open({1}, \"rb\"), \"application/octet-stream\"))", q(n), q(file_name(v)))).collect();
                    out += &format!("payload = {{\n{}\n}}\nfiles = [\n{}\n]\n", texts.join(",\n"), files.join(",\n"));
                    "data=payload, files=files"
                }
            };
            out += "headers = {";
            if !headers.is_empty() {
                out += &format!("\n{}\n", lines(&|n, v| format!("    {}: {}", q(n), q(v))).join(",\n"));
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
    fn the_other_languages_escape_their_own_way() {
        let headers = [h("Content-Type", "application/json")];
        let body = r#"{"s":"a\\b \"q\" $x #{y}"}"#;
        let c = |lang| code(lang, "POST", "https://x:8443/p", &headers, body, None);
        // Dollars start a template in Dart and Kotlin.
        assert!(c("Dart - http").contains(r#""s": "a\\b \"q\" \$x #{y}""#), "{}", c("Dart - http"));
        assert!(c("Kotlin - OkHttp").contains("${'$'}x") && c("Kotlin - OkHttp").contains(".trimIndent()"));
        // Adjacent C literals, each line's newline kept.
        assert!(c("C - libcurl").contains("const char *data =\n    \"{\\n\"\n    \"  \\\"s\\\": "), "{}", c("C - libcurl"));
        assert!(c("Objective-C - NSURLSession").contains("NSString *body = @\"{\\n\"\n  \""));
        // Nothing is an escape in OCaml's quoted strings or PowerShell's single-quoted here-strings.
        assert!(c("OCaml - Cohttp").contains("let post_data = {|{\n  \"s\": \"a\\\\b"));
        assert!(c("PowerShell - RestMethod").contains("$body = @'\n{\n  \"s\": \"a\\\\b"));
        assert!(c("Node.js - Native").contains("hostname: \"x\",\n  port: 8443,\n  path: \"/p\","));
        assert!(c("Python - http.client").contains("HTTPSConnection(\"x:8443\")") && c("Python - http.client").contains("conn.request(\"POST\", \"/p\", payload, headers)"));
        assert!(c("C# - RestSharp").contains("new RestClientOptions(\"https://x:8443\")") && c("C# - RestSharp").contains("new RestRequest(\"/p\", Method.Post)"));
        assert!(c("Shell - wget").contains("--method POST") && c("Shell - Httpie").contains("| http --follow"));
        assert!(code("OCaml - Cohttp", "PURGE", "https://x", &[], "", None).contains("(`Other \"PURGE\")"));
        assert!(code("PHP - Guzzle", "POST", "https://x", &[], "", Some(&Payload::File("/a/b".into()))).starts_with("<?php\n// The form-data"));
        assert!(code("R - httr", "POST", "https://x", &[], "", Some(&Payload::File("/a/b".into()))).starts_with("# The form-data"));
    }

    #[test]
    fn grpc_reads_as_each_tool_calls_it() {
        let md = [h("authorization", "Bearer t")];
        let call = |cs: bool, ss: bool, body: &'static str| Call { target: "localhost:50051", tls: false, verify: true, rpc: "hello.v1.Greeter/SayHello", metadata: &md, body, proto: None, input: Some("HelloRequest".into()), client_streams: cs, server_streams: ss };
        let unary = call(false, false, r#"{"name":"a"}"#);
        assert_eq!(grpc("grpcurl", &unary), "grpcurl -plaintext \\\n  -H 'authorization: Bearer t' \\\n  -d '{\n  \"name\": \"a\"\n}' \\\n  localhost:50051 'hello.v1.Greeter/SayHello'");
        let go = grpc("Go - grpc-go", &unary);
        assert!(go.contains("pb.NewGreeterClient(conn)") && go.contains("res, err := client.SayHello(ctx, req0)") && !go.contains("\"io\""), "{go}");
        assert!(grpc("Node.js - grpc-js", &unary).contains("new proto.hello.v1.Greeter(\"localhost:50051\", grpc.credentials.createInsecure())"));
        let py = grpc("Python - grpcio", &unary);
        assert!(py.contains("import greeter_pb2_grpc") && py.contains("greeter_pb2.HelloRequest()") && py.contains("response = stub.SayHello(request, metadata=metadata)"), "{py}");
        // Several messages go as a stream, and a stream back is read to its end.
        let both = call(true, true, r#"[{"name":"a"},{"name":"b"}]"#);
        assert!(grpc("Go - grpc-go", &both).contains("stream.CloseSend()\n  for {"));
        assert!(grpc("Node.js - grpc-js", &both).contains("call.write({\n  \"name\": \"b\"\n});\ncall.end();"));
        assert!(grpc("Python - grpcio", &both).contains("for response in stub.SayHello(iter(requests), metadata=metadata):"));
        // Over TLS with a certificate of the server's own, grpcurl skips the check.
        let tls = Call { tls: true, verify: false, ..call(false, false, "{}") };
        assert!(grpc("grpcurl", &tls).starts_with("grpcurl -insecure"));
        assert!(grpc("grpcurl", &Call { rpc: "", ..call(false, false, "{}") }).starts_with("# Choose a method"));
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


/// The languages a gRPC call is written in: grpcurl, then a client in each of the
/// languages gRPC itself ships.
pub const GRPC_LANGS: [&str; 4] = ["grpcurl", "Go - grpc-go", "Node.js - grpc-js", "Python - grpcio"];

/// A gRPC call as the snippets need it.
pub struct Call<'a> {
    /// host:port, without a scheme.
    pub target: &'a str,
    pub tls: bool,
    /// Checks the server's certificate; off for one of its own.
    pub verify: bool,
    /// package.Service/Method.
    pub rpc: &'a str,
    pub metadata: &'a [(String, String)],
    /// The message as JSON; an array is several, for a method that takes a stream.
    pub body: &'a str,
    /// The .proto file the schema came from, when it came from one; none for reflection.
    pub proto: Option<&'a str>,
    /// The request message's name from its package, as `Outer.Inner`, when the schema is known.
    pub input: Option<String>,
    pub client_streams: bool,
    pub server_streams: bool,
}

impl Call<'_> {
    fn parts(&self) -> (&str, &str, &str) {
        let (service, method) = self.rpc.trim_start_matches('/').split_once('/').unwrap_or((self.rpc, ""));
        let (package, name) = service.rsplit_once('.').unwrap_or(("", service));
        (package, name, method)
    }

    /// The .proto file's name: its own, or one after the service.
    fn file(&self) -> String {
        match self.proto {
            Some(name) if name != "request.proto" => name.to_owned(),
            _ => format!("{}.proto", self.parts().1.to_lowercase()),
        }
    }

    fn input(&self) -> String {
        self.input.clone().unwrap_or_else(|| format!("{}Request", self.parts().2))
    }

    /// Each message to send, as JSON.
    fn messages(&self) -> Vec<serde_json::Value> {
        match serde_json::from_str::<serde_json::Value>(self.body) {
            Ok(serde_json::Value::Array(all)) => all,
            Ok(v) => vec![v],
            Err(_) => vec![serde_json::json!({})],
        }
    }
}

/// The gRPC call in `lang`, one of `GRPC_LANGS`.
pub fn grpc(lang: &str, c: &Call) -> String {
    let (package, service, method) = c.parts();
    if method.is_empty() {
        return note(lang, "Choose a method to call first.");
    }
    let file = c.file();
    let messages = c.messages();
    let streams = c.client_streams || messages.len() > 1;
    match lang {
        "Go - grpc-go" => {
            let go_name = c.input().replace('.', "_");
            let mut imports = vec!["\"context\"", "\"fmt\"", "\"log\""];
            if c.server_streams {
                imports.push("\"io\"");
            }
            if c.tls {
                imports.push("\"crypto/tls\"");
            }
            imports.sort_unstable();
            let mut libs = vec!["\"google.golang.org/grpc\""];
            libs.push(if c.tls { "\"google.golang.org/grpc/credentials\"" } else { "\"google.golang.org/grpc/credentials/insecure\"" });
            if !c.metadata.is_empty() {
                libs.push("\"google.golang.org/grpc/metadata\"");
            }
            libs.push("\"google.golang.org/protobuf/encoding/protojson\"");
            let mut out = format!(
                "package main\n\nimport (\n{}\n\n{}\n\n  // The Go package protoc generates from {file}.\n  pb \"example.com/your/module/{}\"\n)\n\nfunc main() {{\n",
                imports.iter().map(|i| format!("  {i}")).collect::<Vec<_>>().join("\n"),
                libs.iter().map(|i| format!("  {i}")).collect::<Vec<_>>().join("\n"),
                package.rsplit('.').next().filter(|p| !p.is_empty()).unwrap_or("pb"),
            );
            let creds = if c.tls { format!("credentials.NewTLS(&tls.Config{{{}}})", if c.verify { "" } else { "InsecureSkipVerify: true" }) } else { "insecure.NewCredentials()".into() };
            out += &format!("  conn, err := grpc.NewClient({}, grpc.WithTransportCredentials({creds}))\n  if err != nil {{\n    log.Fatal(err)\n  }}\n  defer conn.Close()\n\n  client := pb.New{service}Client(conn)\n", q(c.target));
            if c.metadata.is_empty() {
                out += "  ctx := context.Background()\n";
            } else {
                out += &format!("  ctx := metadata.AppendToOutgoingContext(context.Background(),\n{}\n  )\n", c.metadata.iter().map(|(n, v)| format!("    {}, {},", q(&n.to_lowercase()), q(v))).collect::<Vec<_>>().join("\n"));
            }
            let one = |i: usize, v: &serde_json::Value| {
                let raw = serde_json::to_string_pretty(v).unwrap_or_default();
                let raw = if raw.contains('`') { q(&raw) } else { format!("`{}`", raw.replace('\n', "\n  ")) };
                format!("\n  req{i} := &pb.{go_name}{{}}\n  if err := protojson.Unmarshal([]byte({raw}), req{i}); err != nil {{\n    log.Fatal(err)\n  }}\n")
            };
            let recv = "  for {\n    res, err := stream.Recv()\n    if err == io.EOF {\n      break\n    }\n    if err != nil {\n      log.Fatal(err)\n    }\n    fmt.Println(protojson.Format(res))\n  }\n";
            match (streams, c.server_streams) {
                (false, false) => out + &one(0, &messages[0]) + &format!("\n  res, err := client.{method}(ctx, req0)\n  if err != nil {{\n    log.Fatal(err)\n  }}\n  fmt.Println(protojson.Format(res))\n}}"),
                (false, true) => out + &one(0, &messages[0]) + &format!("\n  stream, err := client.{method}(ctx, req0)\n  if err != nil {{\n    log.Fatal(err)\n  }}\n{recv}}}"),
                (true, server) => {
                    out += &format!("\n  stream, err := client.{method}(ctx)\n  if err != nil {{\n    log.Fatal(err)\n  }}\n");
                    for (i, m) in messages.iter().enumerate() {
                        out += &one(i, m);
                        out += &format!("  if err := stream.Send(req{i}); err != nil {{\n    log.Fatal(err)\n  }}\n");
                    }
                    if server {
                        out + "\n  stream.CloseSend()\n" + recv + "}"
                    } else {
                        out + "\n  res, err := stream.CloseAndRecv()\n  if err != nil {\n    log.Fatal(err)\n  }\n  fmt.Println(protojson.Format(res))\n}"
                    }
                }
            }
        }
        "Node.js - grpc-js" => {
            let path = if package.is_empty() { service.to_owned() } else { format!("{package}.{service}") };
            let creds = if c.tls { "grpc.credentials.createSsl()" } else { "grpc.credentials.createInsecure()" };
            let mut out = format!(
                "const grpc = require(\"@grpc/grpc-js\");\nconst protoLoader = require(\"@grpc/proto-loader\");\n\n// {file}: {}\nconst definition = protoLoader.loadSync({}, {{ longs: String, enums: String, defaults: true, oneofs: true }});\nconst proto = grpc.loadPackageDefinition(definition);\n\nconst client = new proto.{path}({}, {creds});\n",
                if c.proto.is_some() { "the .proto from the Definition tab." } else { "the server's .proto; Portix read its schema by reflection." },
                q(&file),
                q(c.target)
            );
            out += "const metadata = new grpc.Metadata();\n";
            out += &c.metadata.iter().map(|(n, v)| format!("metadata.add({}, {});\n", q(&n.to_lowercase()), q(v))).collect::<String>();
            let print = "console.log(JSON.stringify(response, null, 2))";
            match (streams, c.server_streams) {
                (false, false) => out + &format!("\nclient.{method}({}, metadata, (error, response) => {{\n  if (error) throw error;\n  {print};\n}});", lit(&messages[0], &JS, 0)),
                (false, true) => out + &format!("\nconst call = client.{method}({}, metadata);\ncall.on(\"data\", (response) => {print});\ncall.on(\"error\", (error) => console.error(error));", lit(&messages[0], &JS, 0)),
                (true, server) => {
                    out += &if server { format!("\nconst call = client.{method}(metadata);\ncall.on(\"data\", (response) => {print});\ncall.on(\"error\", (error) => console.error(error));\n") } else { format!("\nconst call = client.{method}(metadata, (error, response) => {{\n  if (error) throw error;\n  {print};\n}});\n") };
                    out += &messages.iter().map(|m| format!("call.write({});\n", lit(m, &JS, 0))).collect::<String>();
                    out + "call.end();"
                }
            }
        }
        "Python - grpcio" => {
            // protoc names the modules after the file, its folders as packages.
            let stem = file.trim_end_matches(".proto");
            let (folder, module) = stem.rsplit_once('/').unwrap_or(("", stem));
            let import = |m: &str| if folder.is_empty() { format!("import {m}") } else { format!("from {} import {m}", folder.replace('/', ".")) };
            let channel = if c.tls { format!("grpc.secure_channel({}, grpc.ssl_channel_credentials())", q(c.target)) } else { format!("grpc.insecure_channel({})", q(c.target)) };
            let mut out = format!(
                "import grpc\nfrom google.protobuf import json_format\n\n# {module}_pb2 and {module}_pb2_grpc are made from {file}:\n#   python -m grpc_tools.protoc -I. --python_out=. --grpc_python_out=. {file}\n{}\n{}\n\nchannel = {channel}\nstub = {module}_pb2_grpc.{service}Stub(channel)\n",
                import(&format!("{module}_pb2")),
                import(&format!("{module}_pb2_grpc"))
            );
            if c.tls && !c.verify {
                out = out.replace(&format!("channel = {channel}"), &format!("# The server's own certificate: pass it as ssl_channel_credentials(root_certificates=...).\nchannel = {channel}"));
            }
            let make = |m: &serde_json::Value| format!("json_format.ParseDict({}, {module}_pb2.{}())", lit(m, &PY, 0), c.input());
            out += &format!("metadata = [\n{}]\n\n", c.metadata.iter().map(|(n, v)| format!("    ({}, {}),\n", q(&n.to_lowercase()), q(v))).collect::<String>());
            let sent = if streams {
                out += &format!("requests = [\n{}\n]\n", messages.iter().map(|m| format!("    {}", make(m).replace('\n', "\n    "))).collect::<Vec<_>>().join(",\n"));
                "iter(requests)"
            } else {
                out += &format!("request = {}\n", make(&messages[0]));
                "request"
            };
            if c.server_streams {
                out + &format!("\nfor response in stub.{method}({sent}, metadata=metadata):\n    print(json_format.MessageToJson(response))")
            } else {
                out + &format!("\nresponse = stub.{method}({sent}, metadata=metadata)\nprint(json_format.MessageToJson(response))")
            }
        }
        _ => {
            let mut out = String::new();
            if c.proto.is_some() {
                out += &format!("# {file}: the .proto from the Definition tab.\n");
            }
            out += "grpcurl";
            if !c.tls {
                out += " -plaintext";
            } else if !c.verify {
                out += " -insecure";
            }
            for (n, v) in c.metadata {
                out += &format!(" \\\n  -H {}", shell(&format!("{}: {v}", n.to_lowercase())));
            }
            let data = messages.iter().map(|m| serde_json::to_string_pretty(m).unwrap_or_default()).collect::<Vec<_>>().join("\n");
            out += &format!(" \\\n  -d {}", shell(&data));
            if c.proto.is_some() {
                out += &format!(" \\\n  -import-path . -proto {}", shell(&file));
            }
            out + &format!(" \\\n  {} {}", c.target, shell(&format!("{}{}{service}/{method}", package, if package.is_empty() { "" } else { "." })))
        }
    }
}

