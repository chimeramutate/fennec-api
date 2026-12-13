//! Postman scripts, run in Boa: the `pm` API is JavaScript in `prelude.js`,
//! and Rust and the script trade only JSON.

use base64::Engine as _;
use boa_engine::{Context, JsError, JsNativeError, JsResult, JsValue, NativeFunction, Source, js_string};
use hmac::{Hmac, Mac};
use sha2::Digest;
use serde::{Deserialize, Serialize};

use crate::model::{BodyMode, Collection, Kv, Request};

/// The request as a script sees and changes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    pub method: String,
    pub url: String,
    pub headers: Vec<Kv>,
    pub body: String,
}

/// The answer, for post-response scripts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Got {
    pub code: u16,
    pub millis: u32,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Test {
    pub name: String,
    pub passed: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub variables: Vec<Kv>,
    pub request: Sent,
    pub tests: Vec<Test>,
    pub console: Vec<String>,
    pub error: Option<String>,
}

/// Sends `pm.sendRequest`'s request: the answer, or why there is none.
pub type Send = fn(&Sent) -> Result<Got, String>;

/// What a script may know of where it runs, and how it sends.
#[derive(Clone)]
pub struct Ctx {
    /// The request's name, for `pm.info.requestName`.
    pub name: String,
    /// The environment in use, for `pm.environment.name`; empty for none.
    pub environment: String,
    pub send: Send,
    /// `{{$guid}}` and the like, one value each for the whole send, so a
    /// script signs the same value the request carries.
    pub dynamic: Vec<(String, String)>,
}

impl Ctx {
    pub fn new(name: &str, environment: &str, send: Send) -> Ctx {
        let dynamic = crate::model::DYNAMIC.iter().filter_map(|(k, _)| Some(((*k).to_owned(), crate::model::dynamic(k)?))).collect();
        Ctx { name: name.into(), environment: environment.into(), send, dynamic }
    }
}

impl Default for Ctx {
    fn default() -> Ctx {
        Ctx::new("", "", |_| Err("Sending is not available here.".into()))
    }
}

/// Runs `scripts` in order, in one sandbox, stopping at the first that
/// throws. What they recorded before that is kept; blank ones are skipped.
pub fn run(scripts: &[&str], variables: Vec<Kv>, request: Sent, response: Option<Got>, ctx: &Ctx) -> Outcome {
    let status = response.as_ref().map_or("", |r| crate::model::reason(r.code));
    let input = serde_json::json!({ "variables": variables, "request": request, "response": response, "status": status, "name": ctx.name, "environment": ctx.environment, "dynamic": ctx.dynamic.iter().map(|(k, v)| (k.clone(), serde_json::Value::from(v.as_str()))).collect::<serde_json::Map<String, serde_json::Value>>() });
    let mut cx = Context::default();
    // The parts the prelude cannot do in JavaScript: hashes, `{{$guid}}` and friends, and the network.
    let _ = cx.register_global_callable(js_string!("__crypto"), 3, NativeFunction::from_fn_ptr(crypto));
    let _ = cx.register_global_callable(js_string!("__dynamic"), 1, NativeFunction::from_fn_ptr(|_, args, cx| Ok(crate::model::dynamic(&arg(args, 0, cx)?).map_or(JsValue::undefined(), |v| js_string!(v).into()))));
    let send = ctx.send;
    let _ = cx.register_global_callable(
        js_string!("__send"),
        1,
        NativeFunction::from_copy_closure(move |_, args, cx| {
            let sent: Sent = serde_json::from_str(&arg(args, 0, cx)?).map_err(|e| JsNativeError::typ().with_message(e.to_string()))?;
            let out = match send(&sent) {
                Ok(got) => serde_json::json!({ "ok": got, "status": crate::model::reason(got.code) }),
                Err(e) => serde_json::json!({ "error": e }),
            };
            Ok(js_string!(out.to_string()).into())
        }),
    );
    // ponytail: the limit counts each loop on its own, so nested loops or a huge
    // allocation still run long; a host-side timeout is the upgrade path.
    cx.runtime_limits_mut().set_loop_iteration_limit(1_000_000);
    cx.runtime_limits_mut().set_recursion_limit(400);
    // JSON is a JavaScript literal, so the input goes in as source.
    let mut error = cx.eval(Source::from_bytes(&format!("var __in = {input};\n{}", include_str!("prelude.js")))).err().map(|e| message(e, &mut cx));
    for s in scripts.iter().filter(|s| !s.trim().is_empty()) {
        if error.is_some() {
            break;
        }
        // A block of its own, so two scripts may declare the same names.
        error = cx.eval(Source::from_bytes(&format!("{{\n{s}\n}}"))).err().map(|e| message(e, &mut cx));
    }
    #[derive(Deserialize)]
    struct Out {
        variables: Vec<Kv>,
        request: Sent,
        tests: Vec<Test>,
        console: Vec<String>,
    }
    let out = cx.eval(Source::from_bytes("JSON.stringify(__out())")).ok().and_then(|v| v.as_string().map(|s| s.to_std_string_escaped()));
    match out.and_then(|s| serde_json::from_str::<Out>(&s).ok()) {
        Some(o) => Outcome { variables: o.variables, request: o.request, tests: o.tests, console: o.console, error },
        None => Outcome { variables, request, error: error.or_else(|| Some("The script left the request or variables unreadable.".into())), ..Default::default() },
    }
}

/// Runs the collection's and the request's pre-request scripts and gives back
/// both as the scripts left them, ready for `Request::wire`, with the outcome.
/// On failure: why, and what the scripts logged before it.
pub fn prepare(c: &Collection, r: &Request, ctx: &Ctx) -> Result<(Collection, Request, Outcome), (String, Vec<String>)> {
    let sent = Sent { method: r.method.clone(), url: r.url.clone(), headers: r.headers.clone(), body: r.body.clone() };
    let o = run(&c.scripts(r, false), c.variables.clone(), sent, None, ctx);
    if let Some(e) = &o.error {
        return Err((format!("Pre-request script failed: {e}"), o.console));
    }
    let s = o.request.clone();
    // Like Postman, a body the script sets turns a body of None into raw: JSON when it parses, else text.
    let body_mode = match r.body_mode {
        BodyMode::None if !s.body.is_empty() && s.body != r.body => {
            if serde_json::from_str::<serde_json::Value>(&s.body).is_ok() { BodyMode::Json } else { BodyMode::Text }
        }
        m => m,
    };
    // The send's `{{$guid}}` and the like, as the scripts saw them.
    let fill = |t: &str| crate::model::fill(t, &ctx.dynamic);
    let headers = s.headers.into_iter().map(|h| Kv { key: fill(&h.key), value: fill(&h.value), ..h }).collect();
    let r = Request { method: s.method, url: fill(&s.url), headers, body: fill(&s.body), body_mode, ..r.clone() };
    Ok((Collection { variables: o.variables.clone(), ..c.clone() }, r, o))
}

fn arg(args: &[JsValue], i: usize, cx: &mut Context) -> JsResult<String> {
    Ok(args.get(i).cloned().unwrap_or_default().to_string(cx)?.to_std_string_escaped())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> JsResult<Vec<u8>> {
    let bad = || JsNativeError::typ().with_message("not hex");
    (0..text.len()).step_by(2).map(|i| text.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok()).ok_or_else(bad)).collect::<Result<_, _>>().map_err(Into::into)
}

/// `__crypto(op, a, b)`: bytes travel as hex. `utf8` and `b64dec` make bytes,
/// `utf8dec` and `b64` read them, a hash name hashes `a`, and `hmac-` a hash
/// name signs `a` with the key `b`.
fn crypto(_: &JsValue, args: &[JsValue], cx: &mut Context) -> JsResult<JsValue> {
    fn hmac<M: Mac + hmac::digest::KeyInit>(data: &[u8], key: &[u8]) -> Vec<u8> {
        let mut m = <M as hmac::digest::KeyInit>::new_from_slice(key).expect("HMAC takes a key of any length");
        m.update(data);
        m.finalize().into_bytes().to_vec()
    }
    let (op, a, b) = (arg(args, 0, cx)?, arg(args, 1, cx)?, arg(args, 2, cx)?);
    let out = match op.as_str() {
        "utf8" => hex(a.as_bytes()),
        "utf8dec" => String::from_utf8_lossy(&unhex(&a)?).into_owned(),
        "b64" => base64::engine::general_purpose::STANDARD.encode(unhex(&a)?),
        "b64dec" => hex(&base64::engine::general_purpose::STANDARD.decode(a.trim()).map_err(|e| JsNativeError::typ().with_message(format!("not Base64: {e}")))?),
        "md5" => hex(&md5::Md5::digest(unhex(&a)?)),
        "sha1" => hex(&sha1::Sha1::digest(unhex(&a)?)),
        "sha224" => hex(&sha2::Sha224::digest(unhex(&a)?)),
        "sha256" => hex(&sha2::Sha256::digest(unhex(&a)?)),
        "sha384" => hex(&sha2::Sha384::digest(unhex(&a)?)),
        "sha512" => hex(&sha2::Sha512::digest(unhex(&a)?)),
        hm if hm.starts_with("hmac-") => {
            let (data, key) = (unhex(&a)?, unhex(&b)?);
            hex(&match &hm[5..] {
                "md5" => hmac::<Hmac<md5::Md5>>(&data, &key),
                "sha1" => hmac::<Hmac<sha1::Sha1>>(&data, &key),
                "sha224" => hmac::<Hmac<sha2::Sha224>>(&data, &key),
                "sha256" => hmac::<Hmac<sha2::Sha256>>(&data, &key),
                "sha384" => hmac::<Hmac<sha2::Sha384>>(&data, &key),
                "sha512" => hmac::<Hmac<sha2::Sha512>>(&data, &key),
                other => return Err(JsNativeError::typ().with_message(format!("no hash {other}")).into()),
            })
        }
        other => return Err(JsNativeError::typ().with_message(format!("no crypto op {other}")).into()),
    };
    Ok(js_string!(out).into())
}

/// What a thrown value says: an error's name and message, a string as it is.
fn message(e: JsError, cx: &mut Context) -> String {
    match e.as_opaque() {
        Some(v) => v.to_string(cx).map(|s| s.to_std_string_escaped()).unwrap_or_else(|_| e.to_string()),
        None => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent() -> Sent {
        Sent { method: "GET".into(), url: "http://x/u".into(), ..Default::default() }
    }

    fn got(body: &str) -> Got {
        Got { code: 200, millis: 12, headers: vec![("Content-Type".into(), "application/json".into())], body: body.into() }
    }

    #[test]
    fn pre_script_variables_fill_the_wire() {
        let c = Collection { variables: vec![Kv::new("base", "http://x")], pre_script: "pm.environment.set('id', 7)".into(), ..Default::default() };
        let r = Request { url: "{{base}}/u/{{id}}".into(), pre_script: "pm.request.headers.upsert({key:'X-Id', value: pm.variables.get('id')})".into(), ..Request::new("r") };
        let (c2, r2, _) = prepare(&c, &r, &Ctx::default()).unwrap();
        let crate::model::Wire { url, headers, .. } = r2.wire(&c2).unwrap();
        assert_eq!(url, "http://x/u/7");
        assert!(headers.contains(&("X-Id".into(), "7".into())));
    }

    #[test]
    fn a_body_set_by_script_is_sent_even_when_the_body_was_none() {
        let r = Request { pre_script: "pm.request.body.update({a: 1})".into(), ..Request::new("r") };
        let (c2, r2, _) = prepare(&Collection::default(), &r, &Ctx::default()).unwrap();
        let crate::model::Wire { headers, body, .. } = r2.wire(&c2).unwrap();
        assert_eq!(body, r#"{"a":1}"#);
        assert!(headers.contains(&("Content-Type".into(), "application/json".into())));
        let r = Request { pre_script: "pm.request.body.raw = 'hi'".into(), ..r };
        assert_eq!(prepare(&Collection::default(), &r, &Ctx::default()).unwrap().1.body_mode, BodyMode::Text);
    }

    #[test]
    fn a_pre_request_error_stops_the_send() {
        let r = Request { pre_script: "boom()".into(), ..Request::new("r") };
        assert!(prepare(&Collection::default(), &r, &Ctx::default()).unwrap_err().0.starts_with("Pre-request script failed:"));
        let r = Request { pre_script: "console.log('before'); null.x".into(), ..r };
        assert_eq!(prepare(&Collection::default(), &r, &Ctx::default()).unwrap_err().1, ["before"]);
    }

    #[test]
    fn environment_set_persists() {
        let o = run(&["pm.environment.set('token', 'abc'); pm.collectionVariables.set('n', 2)"], vec![Kv::new("base", "http://x")], sent(), None, &Ctx::default());
        assert_eq!(o.variables, vec![Kv::new("base", "http://x"), Kv::new("token", "abc"), Kv::new("n", "2")]);
        assert_eq!(o.error, None);
    }

    #[test]
    fn variables_read_back() {
        let o = run(&["console.log(pm.variables.get('base'), pm.globals.has('nope'))"], vec![Kv::new("base", "http://x")], sent(), None, &Ctx::default());
        assert_eq!(o.console, vec!["http://x false"]);
    }

    #[test]
    fn tests_pass_and_fail_with_a_message() {
        let o = run(&["pm.test('ok', () => pm.response.to.have.status(200)); pm.test('bad', () => pm.expect(pm.response.json().n).to.equal(2))"], vec![], sent(), Some(got(r#"{"n":1}"#)), &Ctx::default());
        assert_eq!(o.tests[0], Test { name: "ok".into(), passed: true, message: String::new() });
        assert_eq!((o.tests[1].passed, o.tests[1].message.as_str()), (false, "expected 1 to equal 2"));
    }

    #[test]
    fn expect_chains_read_like_chai() {
        let script = "pm.test('a', () => pm.expect([1,2]).to.have.lengthOf(3)); pm.test('b', () => pm.expect('abc').to.include('z')); pm.test('c', () => pm.expect({a:1}).to.not.have.property('a')); pm.test('d', () => pm.expect(5).to.be.above(1).and.below(9))";
        let m: Vec<String> = run(&[script], vec![], sent(), None, &Ctx::default()).tests.into_iter().map(|t| t.message).collect();
        assert_eq!(m, ["expected [1,2] to have length 3 but got 2", "expected 'abc' to include 'z'", "expected {\"a\":1} to not have property 'a'", ""]);
    }

    #[test]
    fn legacy_tests_record() {
        let o = run(&["tests['status is 200'] = responseCode.code === 200; tests['has a'] = responseBody.has('a')"], vec![], sent(), Some(got("abc")), &Ctx::default());
        assert_eq!(o.tests.iter().map(|t| t.passed).collect::<Vec<_>>(), [true, true]);
    }

    #[test]
    fn header_upsert_and_body_change_reach_the_request() {
        let o = run(&["pm.request.headers.upsert({key: 'X-Id', value: '7'}); pm.request.headers.remove('Accept'); pm.request.body.raw = 'hi'"], vec![], Sent { headers: vec![Kv::new("Accept", "*/*")], ..sent() }, None, &Ctx::default());
        assert_eq!((o.request.headers, o.request.body.as_str()), (vec![Kv::new("X-Id", "7")], "hi"));
    }

    #[test]
    fn infinite_loop_stops_with_an_error() {
        assert!(run(&["while (true) {}"], vec![], sent(), None, &Ctx::default()).error.is_some());
    }

    #[test]
    fn the_first_error_stops_the_rest() {
        let o = run(&["pm.environment.set('a', 1); nope()", "pm.environment.set('b', 2)"], vec![], sent(), None, &Ctx::default());
        assert!(o.error.unwrap().contains("nope"));
        assert_eq!(o.variables, vec![Kv::new("a", "1")]);
    }

    #[test]
    fn thrown_strings_read_as_messages() {
        assert_eq!(run(&["pm.test('t', () => { throw 'boom' })"], vec![], sent(), None, &Ctx::default()).tests[0].message, "boom");
        assert_eq!(run(&["throw 'x'"], vec![], sent(), None, &Ctx::default()).error.as_deref(), Some("x"));
    }

    #[test]
    fn json_of_a_non_json_body_fails_the_test_not_the_run() {
        let o = run(&["pm.test('j', () => pm.response.json())"], vec![], sent(), Some(got("")), &Ctx::default());
        assert_eq!((o.tests[0].passed, o.error), (false, None));
    }

    #[test]
    fn crypto_js_hashes_and_encodes_as_openssl_does() {
        let script = r#"
            const h = CryptoJS.HmacSHA256("hello", "secret");
            console.log(h.toString(), h.toString(CryptoJS.enc.Base64), CryptoJS.enc.Base64.stringify(h));
            console.log(CryptoJS.MD5("héllo").toString(), CryptoJS.SHA512("abc").toString(), CryptoJS.HmacSHA1("abc", "key").toString());
            console.log(CryptoJS.SHA256(CryptoJS.enc.Utf8.parse("hello")).toString() === CryptoJS.SHA256("hello").toString());
            console.log(btoa("hi:there"), atob("aGk6dGhlcmU="), CryptoJS.enc.Utf8.stringify(CryptoJS.enc.Base64.parse("aMOpbGxv")));
            console.log(require("crypto-js") === CryptoJS, require("uuid").v4().length);
        "#;
        let o = run(&[script], vec![], sent(), None, &Ctx::default());
        assert_eq!(o.error, None);
        assert_eq!(o.console, [
            "88aab3ede8d3adf94d26ab90d3bafd4a2083070c3bcce9c014ee04a443847c0b iKqz7ejTrflNJquQ07r9SiCDBww7zOnAFO4EpEOEfAs= iKqz7ejTrflNJquQ07r9SiCDBww7zOnAFO4EpEOEfAs=",
            "be50e8478cf24ff3595bc7307fb91b50 ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f 4fd0b215276ef12f2b3e4c8ecac2811498b656fc",
            "true",
            "aGk6dGhlcmU= hi:there héllo",
            "true 36",
        ]);
        assert!(run(&["require('lodash')"], vec![], sent(), None, &Ctx::default()).error.unwrap().contains("crypto-js, uuid, atob and btoa are"));
    }

    #[test]
    fn a_signing_script_from_postman_runs_unchanged() {
        let script = r#"
            const secretKey = pm.variables.get("secretKey") || '';
            let rawPayload = "";
            if (pm.request.method === "GET") {
                rawPayload = pm.request.url.getQueryString() || "";
            } else {
                rawPayload = (pm.request.body && pm.request.body.mode) ? pm.request.body.toString() : "";
            }
            const stringToSign = pm.variables.replaceIn(rawPayload);
            const signature = CryptoJS.HmacSHA256(stringToSign, secretKey).toString();
            pm.request.headers.upsert({ key: 'Signature', value: signature });
        "#;
        let vars = vec![Kv::new("secretKey", "k"), Kv::new("c", "2")];
        let get = run(&[script], vars.clone(), Sent { url: "http://x/a?b=1&c={{c}}#top".into(), ..sent() }, None, &Ctx::default());
        assert_eq!(get.error, None);
        assert_eq!(get.request.headers, [Kv::new("Signature", "324f0dd5f549f903b76ad071380c2accf64d347ce4ffc8ada5c56cc3d0d5236f")]);
        let post = run(&[script], vars, Sent { method: "POST".into(), body: r#"{"a":1}"#.into(), ..sent() }, None, &Ctx::default());
        assert_eq!(post.request.headers, [Kv::new("Signature", "c3a92ff9e274cdcce27a58c15a78ec6dcbbdbd0038a87e7a11baef2028fd8bff")]);
    }

    #[test]
    fn the_url_reads_in_parts_and_its_query_changes() {
        let script = r#"
            const u = pm.request.url;
            console.log(u.getHost(), u.getPath(), u.getQueryString(), u.protocol, u.path.join(','), u.query.get('b'), u.query.has('z'));
            pm.request.url.query.upsert({ key: 'b', value: 9 });
            pm.request.url.query.add({ key: 'n', value: '{{$randomInt}}' });
            pm.request.url.query.remove('c');
        "#;
        let o = run(&[script], vec![], Sent { url: "https://api.test/v1/users?b=1&c=2#f".into(), ..sent() }, None, &Ctx::default());
        assert_eq!(o.console, ["api.test /v1/users b=1&c=2 https v1,users 1 false"]);
        assert_eq!(o.request.url, "https://api.test/v1/users?b=9&n={{$randomInt}}#f");
        let no_scheme = run(&["console.log(pm.request.url.getHost(), pm.request.url.getPath())"], vec![], Sent { url: "{{base}}/users".into(), ..sent() }, None, &Ctx::default());
        assert_eq!(no_scheme.console, ["{{base}} /users"]);
    }

    #[test]
    fn send_request_calls_back_with_the_answer_and_says_why_not() {
        fn send(s: &Sent) -> Result<Got, String> {
            match s.url.as_str() {
                "http://x/token" => Ok(Got { code: 201, millis: 3, headers: vec![("Set-Cookie".into(), "sid=abc; Path=/".into())], body: format!(r#"{{"token":"t-{}","auth":"{}"}}"#, s.method, s.headers[0].value) }),
                _ => Err("Could not connect to that address.".into()),
            }
        }
        let ctx = Ctx::new("Login", "Dev", send);
        let script = r#"
            pm.sendRequest({ url: '{{base}}/token', method: 'post', header: { Authorization: 'Bearer {{key}}' }, body: { mode: 'raw', raw: '{}' } }, (err, res) => {
                pm.environment.set('token', res.json().token);
                console.log(err, res.code, res.status, res.json().auth, res.cookies.get('sid'));
            });
            pm.sendRequest('http://nowhere', (err, res) => console.log(err.message, res));
            console.log(pm.info.requestName, pm.environment.name);
        "#;
        let o = run(&[script], vec![Kv::new("base", "http://x"), Kv::new("key", "k1")], sent(), None, &ctx);
        assert_eq!(o.error, None);
        assert_eq!(o.console, ["null 201 Created Bearer k1 abc", "Could not connect to that address. undefined", "Login Dev"]);
        assert_eq!(o.variables.last(), Some(&Kv::new("token", "t-POST")));
    }

    #[test]
    fn a_dynamic_variable_has_one_value_for_the_script_and_the_request() {
        let r = Request { url: "http://x/?id={{$randomInt}}".into(), pre_script: "pm.request.headers.add({key: 'Seen', value: pm.variables.replaceIn('{{$randomInt}}')})".into(), ..Request::new("r") };
        let (_, r2, _) = prepare(&Collection::default(), &r, &Ctx::default()).unwrap();
        let seen = &r2.headers[0].value;
        assert!(!seen.contains("{{"), "{seen}");
        assert_eq!(r2.url, format!("http://x/?id={seen}"));
    }

    #[test]
    fn dynamic_variables_fill_in_scripts_and_response_cookies_read() {
        let o = run(&["console.log(/^\\d+$/.test(pm.variables.replaceIn('{{$timestamp}}')), pm.variables.replaceIn('{{$nope}}'))"], vec![], sent(), None, &Ctx::default());
        assert_eq!(o.console, ["true {{$nope}}"]);
        let got = Got { headers: vec![("set-cookie".into(), "a=1; HttpOnly".into()), ("Set-Cookie".into(), "b=2".into())], ..got("") };
        let o = run(&["console.log(pm.cookies.get('a'), pm.response.cookies.toObject(), pm.response.headers.toObject()['set-cookie'])"], vec![], sent(), Some(got), &Ctx::default());
        assert_eq!(o.console, [r#"1 {"a":"1","b":"2"} a=1; HttpOnly"#]);
    }
}
