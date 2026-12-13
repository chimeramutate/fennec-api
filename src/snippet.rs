//! A request as code to send it, in the languages Postman's Code snippet
//! offers most: the method, url, headers and body as they would go out.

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

/// The request in `lang`, one of `LANGS`.
pub fn code(lang: &str, method: &str, url: &str, headers: &[(String, String)], body: &str) -> String {
    let content_type = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.as_str());
    let has_body = !body.is_empty();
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
                out += &format!("const raw = {};\n\n", q(body));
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
                out += &format!("let data = {};\n", q(body));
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
            let mut out = format!("import requests\n\nurl = {}\n\npayload = {}\nheaders = {{", q(url), if has_body { q(body) } else { "{}".into() });
            if !headers.is_empty() {
                out += &format!("\n{}\n", lines(&|n, v| format!("  {}: {}", q(n), q(v))).join(",\n"));
            }
            out + &format!("}}\n\nresponse = requests.request({}, url, headers=headers, data=payload)\n\nprint(response.text)", q(method))
        }
        "Go - Native" => {
            let imports = if has_body { "  \"fmt\"\n  \"io\"\n  \"net/http\"\n  \"strings\"\n" } else { "  \"fmt\"\n  \"io\"\n  \"net/http\"\n" };
            let mut out = format!("package main\n\nimport (\n{imports})\n\nfunc main() {{\n  url := {}\n  method := {}\n\n", q(url), q(method));
            if has_body {
                out += &format!("  payload := strings.NewReader({})\n\n", q(body));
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
                out += &format!("MediaType mediaType = MediaType.parse({});\nRequestBody body = RequestBody.create(mediaType, {});\n", q(content_type.unwrap_or("text/plain")), q(body));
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
                out += &format!("var content = new StringContent({}, null, {});\nrequest.Content = content;\n", q(body), q(content_type.unwrap_or("text/plain")));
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
                out += &format!("  CURLOPT_POSTFIELDS => {},\n", php(body));
            }
            if !headers.is_empty() {
                out += &format!("  CURLOPT_HTTPHEADER => array(\n{}\n  ),\n", lines(&|n, v| format!("    {}", php(&format!("{n}: {v}")))).join(",\n"));
            }
            out + "));\n\n$response = curl_exec($curl);\n\ncurl_close($curl);\necho $response;"
        }
        "Ruby - Net::HTTP" => {
            // Ruby's double quotes run `#{…}`: a `#` is escaped.
            let rb = |t: &str| q(t).replace('#', "\\#");
            let secure = url.starts_with("https://");
            let mut out = format!("require \"uri\"\nrequire \"net/http\"\n\nurl = URI({})\n\nhttp = Net::HTTP.new(url.host, url.port)\n", rb(url));
            if secure {
                out += "http.use_ssl = true\n";
            }
            out += &format!("\nrequest = Net::HTTP::{}.new(url)\n", title(method));
            out += &lines(&|n, v| format!("request[{}] = {}\n", rb(n), rb(v))).concat();
            if has_body {
                out += &format!("request.body = {}\n", rb(body));
            }
            out + "\nresponse = http.request(request)\nputs response.read_body"
        }
        "Swift - URLSession" => {
            let mut out = String::new();
            if has_body {
                out += &format!("let parameters = {}\nlet postData = parameters.data(using: .utf8)\n\n", braced(body));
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
                out += &format!("        .body({})\n", braced(body));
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
            code("cURL", "POST", "https://api.test/u?a=1", &headers, "{\"n\":\"it's\"}"),
            "curl --location --request POST 'https://api.test/u?a=1' \\\n--header 'Content-Type: application/json' \\\n--data '{\"n\":\"it'\\''s\"}'"
        );
        assert_eq!(code("cURL", "GET", "http://x", &[], ""), "curl --location 'http://x'");
    }

    #[test]
    fn http_names_the_host_and_path() {
        assert_eq!(code("HTTP", "GET", "https://api.test:8080/u?a=1", &[h("A", "b")], ""), "GET /u?a=1 HTTP/1.1\nHost: api.test:8080\nA: b\n");
        assert!(code("HTTP", "GET", "https://api.test", &[], "").starts_with("GET / HTTP/1.1\nHost: api.test\n"));
    }

    #[test]
    fn each_language_carries_the_parts_escaped_its_way() {
        let headers = [h("Content-Type", "application/json"), h("Authorization", "Bearer t")];
        let body = "{\"a\":\"x\\ty#{z}$w\"}";
        for lang in LANGS {
            let c = code(lang, "POST", "https://api.test/u", &headers, body);
            assert!(c.contains("api.test"), "{lang}: {c}");
            assert!(c.contains("Bearer t"), "{lang}: {c}");
        }
        let go = code("Go - Native", "GET", "https://x", &[], "");
        assert!(go.contains("http.NewRequest(method, url, nil)") && !go.contains("strings"), "{go}");
        assert!(code("Ruby - Net::HTTP", "POST", "https://x", &[], body).contains("\\#{z}"));
        assert!(code("Swift - URLSession", "POST", "https://x", &[], "a\u{1}b").contains("\"a\\u{1}b\""));
        assert!(code("PHP - cURL", "POST", "https://x", &[], "it's").contains("'it\\'s'"));
        let cs = code("C# - HttpClient", "POST", "https://x", &headers, body);
        assert!(!cs.contains("Headers.Add(\"Content-Type\"") && cs.contains("\"application/json\")"), "{cs}");
        assert!(code("Java - OkHttp", "POST", "https://x", &[], "").contains(".method(\"POST\", body)"));
    }
}
