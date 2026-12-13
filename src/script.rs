//! Postman scripts, run in Boa: the `pm` API is JavaScript in `prelude.js`,
//! and Rust and the script trade only JSON.

use boa_engine::{Context, JsError, Source};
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

/// Runs `scripts` in order, in one sandbox, stopping at the first that
/// throws. What they recorded before that is kept; blank ones are skipped.
pub fn run(scripts: &[&str], variables: Vec<Kv>, request: Sent, response: Option<Got>) -> Outcome {
    let status = response.as_ref().map_or("", |r| crate::model::reason(r.code));
    let input = serde_json::json!({ "variables": variables, "request": request, "response": response, "status": status });
    let mut cx = Context::default();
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
pub fn prepare(c: &Collection, r: &Request) -> Result<(Collection, Request, Outcome), (String, Vec<String>)> {
    let sent = Sent { method: r.method.clone(), url: r.url.clone(), headers: r.headers.clone(), body: r.body.clone() };
    let o = run(&[&c.pre_script, &r.pre_script], c.variables.clone(), sent, None);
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
    let r = Request { method: s.method, url: s.url, headers: s.headers, body: s.body, body_mode, ..r.clone() };
    Ok((Collection { variables: o.variables.clone(), ..c.clone() }, r, o))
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
        let (c2, r2, _) = prepare(&c, &r).unwrap();
        let (url, headers, _) = r2.wire(&c2).unwrap();
        assert_eq!(url, "http://x/u/7");
        assert!(headers.contains(&("X-Id".into(), "7".into())));
    }

    #[test]
    fn a_body_set_by_script_is_sent_even_when_the_body_was_none() {
        let r = Request { pre_script: "pm.request.body.update({a: 1})".into(), ..Request::new("r") };
        let (c2, r2, _) = prepare(&Collection::default(), &r).unwrap();
        let (_, headers, body) = r2.wire(&c2).unwrap();
        assert_eq!(body, r#"{"a":1}"#);
        assert!(headers.contains(&("Content-Type".into(), "application/json".into())));
        let r = Request { pre_script: "pm.request.body.raw = 'hi'".into(), ..r };
        assert_eq!(prepare(&Collection::default(), &r).unwrap().1.body_mode, BodyMode::Text);
    }

    #[test]
    fn a_pre_request_error_stops_the_send() {
        let r = Request { pre_script: "boom()".into(), ..Request::new("r") };
        assert!(prepare(&Collection::default(), &r).unwrap_err().0.starts_with("Pre-request script failed:"));
        let r = Request { pre_script: "console.log('before'); null.x".into(), ..r };
        assert_eq!(prepare(&Collection::default(), &r).unwrap_err().1, ["before"]);
    }

    #[test]
    fn environment_set_persists() {
        let o = run(&["pm.environment.set('token', 'abc'); pm.collectionVariables.set('n', 2)"], vec![Kv::new("base", "http://x")], sent(), None);
        assert_eq!(o.variables, vec![Kv::new("base", "http://x"), Kv::new("token", "abc"), Kv::new("n", "2")]);
        assert_eq!(o.error, None);
    }

    #[test]
    fn variables_read_back() {
        let o = run(&["console.log(pm.variables.get('base'), pm.globals.has('nope'))"], vec![Kv::new("base", "http://x")], sent(), None);
        assert_eq!(o.console, vec!["http://x false"]);
    }

    #[test]
    fn tests_pass_and_fail_with_a_message() {
        let o = run(&["pm.test('ok', () => pm.response.to.have.status(200)); pm.test('bad', () => pm.expect(pm.response.json().n).to.equal(2))"], vec![], sent(), Some(got(r#"{"n":1}"#)));
        assert_eq!(o.tests[0], Test { name: "ok".into(), passed: true, message: String::new() });
        assert_eq!((o.tests[1].passed, o.tests[1].message.as_str()), (false, "expected 1 to equal 2"));
    }

    #[test]
    fn expect_chains_read_like_chai() {
        let script = "pm.test('a', () => pm.expect([1,2]).to.have.lengthOf(3)); pm.test('b', () => pm.expect('abc').to.include('z')); pm.test('c', () => pm.expect({a:1}).to.not.have.property('a')); pm.test('d', () => pm.expect(5).to.be.above(1).and.below(9))";
        let m: Vec<String> = run(&[script], vec![], sent(), None).tests.into_iter().map(|t| t.message).collect();
        assert_eq!(m, ["expected [1,2] to have length 3 but got 2", "expected 'abc' to include 'z'", "expected {\"a\":1} to not have property 'a'", ""]);
    }

    #[test]
    fn legacy_tests_record() {
        let o = run(&["tests['status is 200'] = responseCode.code === 200; tests['has a'] = responseBody.has('a')"], vec![], sent(), Some(got("abc")));
        assert_eq!(o.tests.iter().map(|t| t.passed).collect::<Vec<_>>(), [true, true]);
    }

    #[test]
    fn header_upsert_and_body_change_reach_the_request() {
        let o = run(&["pm.request.headers.upsert({key: 'X-Id', value: '7'}); pm.request.headers.remove('Accept'); pm.request.body.raw = 'hi'"], vec![], Sent { headers: vec![Kv::new("Accept", "*/*")], ..sent() }, None);
        assert_eq!((o.request.headers, o.request.body.as_str()), (vec![Kv::new("X-Id", "7")], "hi"));
    }

    #[test]
    fn infinite_loop_stops_with_an_error() {
        assert!(run(&["while (true) {}"], vec![], sent(), None).error.is_some());
    }

    #[test]
    fn the_first_error_stops_the_rest() {
        let o = run(&["pm.environment.set('a', 1); nope()", "pm.environment.set('b', 2)"], vec![], sent(), None);
        assert!(o.error.unwrap().contains("nope"));
        assert_eq!(o.variables, vec![Kv::new("a", "1")]);
    }

    #[test]
    fn thrown_strings_read_as_messages() {
        assert_eq!(run(&["pm.test('t', () => { throw 'boom' })"], vec![], sent(), None).tests[0].message, "boom");
        assert_eq!(run(&["throw 'x'"], vec![], sent(), None).error.as_deref(), Some("x"));
    }

    #[test]
    fn json_of_a_non_json_body_fails_the_test_not_the_run() {
        let o = run(&["pm.test('j', () => pm.response.json())"], vec![], sent(), Some(got("")));
        assert_eq!((o.tests[0].passed, o.error), (false, None));
    }

    #[test]
    fn send_request_is_not_supported() {
        assert!(run(&["pm.sendRequest('http://x', () => {})"], vec![], sent(), None).error.unwrap().contains("not supported in Portix yet"));
    }
}
