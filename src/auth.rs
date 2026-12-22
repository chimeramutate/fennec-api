//! Auths that need more than a fixed header: Digest answers the server's
//! challenge, AWS Signature v4 signs the request as it goes, and OAuth 2.0
//! gets a token first.

use hmac::{Hmac, Mac};
use md5::Md5;
use sha2::{Digest, Sha256};

use crate::model::{OAuth2, encode};

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn sha256(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("any key length");
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

/// The `name="value"` pairs of a `WWW-Authenticate: Digest …` challenge.
fn params(challenge: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = challenge.trim();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once('=') else { break };
        let name = name.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let after = after.trim_start();
        let (value, next) = match after.strip_prefix('"') {
            Some(q) => q.split_once('"').unwrap_or((q, "")),
            None => after.split_once(',').unwrap_or((after, "")),
        };
        out.push((name, value.trim().to_owned()));
        rest = next.trim_start().trim_start_matches(',');
    }
    out
}

/// The `Authorization` header answering a Digest challenge, or none when the
/// challenge is not Digest or asks for an algorithm other than MD5 or SHA-256.
pub fn digest(challenge: &str, method: &str, uri: &str, user: &str, pass: &str, cnonce: &str) -> Option<String> {
    let rest = challenge.trim().strip_prefix("Digest ").or_else(|| challenge.trim().strip_prefix("digest "))?;
    let p = params(rest);
    let get = |k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let (realm, nonce) = (get("realm").unwrap_or_default(), get("nonce")?);
    let algorithm = get("algorithm").unwrap_or("MD5");
    let h = |s: String| -> Option<String> {
        match algorithm.to_ascii_uppercase().as_str() {
            "MD5" => Some(hex(&Md5::digest(s.as_bytes()))),
            "SHA-256" => Some(sha256(s.as_bytes())),
            _ => None,
        }
    };
    let ha1 = h(format!("{user}:{realm}:{pass}"))?;
    let ha2 = h(format!("{method}:{uri}"))?;
    let qop = get("qop").map(|q| q.split(',').map(str::trim).any(|q| q == "auth"));
    let nc = "00000001";
    let response = match qop {
        Some(true) => h(format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"))?,
        // Only auth-int offered: not something a body we do not hold can do.
        Some(false) => return None,
        None => h(format!("{ha1}:{nonce}:{ha2}"))?,
    };
    let mut out = format!("Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", algorithm={algorithm}, response=\"{response}\"");
    if qop == Some(true) {
        out += &format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\"");
    }
    if let Some(opaque) = get("opaque") {
        out += &format!(", opaque=\"{opaque}\"");
    }
    Some(out)
}

/// `20150830T123600Z` for a Unix time, in UTC.
pub fn amz_date(unix: u64) -> String {
    let (days, secs) = (unix / 86_400, unix % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

/// AWS's encoding: every byte but the unreserved ones, a space as %20.
fn aws_encode(s: &str) -> String {
    encode(s).replace('+', "%20")
}

/// What an AWS request is signed with.
pub struct AwsKey<'a> {
    pub access: &'a str,
    pub secret: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    pub token: &'a str,
}

/// Signs a request with AWS Signature v4 at `date` (as `amz_date` gives it):
/// adds X-Amz-Date, X-Amz-Security-Token with a session token, and for S3
/// X-Amz-Content-Sha256, then Authorization. `body` is none for a body Portix
/// builds (form-data, a file), which S3 takes unsigned.
pub fn aws_sign(method: &str, url: &str, headers: &mut Vec<(String, String)>, body: Option<&str>, key: &AwsKey, date: &str) {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let (host, path_query) = rest.find(['/', '?']).map_or((rest, ""), |at| (&rest[..at], &rest[at..]));
    let (path, query) = path_query.split_once('?').unwrap_or((path_query, ""));
    let path = if path.is_empty() { "/" } else { path };
    let canonical_path: String = path.split('/').map(|s| aws_encode(&crate::curl::decode(s))).collect::<Vec<_>>().join("/");
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once('=').unwrap_or((p, "")))
        .map(|(k, v)| (aws_encode(&crate::curl::decode(k)), aws_encode(&crate::curl::decode(v))))
        .collect();
    pairs.sort();
    let canonical_query = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    let payload = body.map_or_else(|| "UNSIGNED-PAYLOAD".to_owned(), |b| sha256(b.as_bytes()));
    headers.retain(|(n, _)| !["authorization", "x-amz-date", "x-amz-security-token", "x-amz-content-sha256"].contains(&n.to_ascii_lowercase().as_str()));
    headers.push(("X-Amz-Date".into(), date.into()));
    if !key.token.is_empty() {
        headers.push(("X-Amz-Security-Token".into(), key.token.into()));
    }
    if key.service == "s3" {
        headers.push(("X-Amz-Content-Sha256".into(), payload.clone()));
    }
    let mut signed: Vec<(String, String)> = headers.iter().map(|(n, v)| (n.to_ascii_lowercase(), v.split_whitespace().collect::<Vec<_>>().join(" "))).collect();
    if !signed.iter().any(|(n, _)| n == "host") {
        signed.push(("host".into(), host.to_owned()));
    }
    signed.sort();
    let canonical_headers: String = signed.iter().map(|(n, v)| format!("{n}:{v}\n")).collect();
    let signed_names = signed.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!("{method}\n{canonical_path}\n{canonical_query}\n{canonical_headers}\n{signed_names}\n{payload}");
    let day = &date[..8.min(date.len())];
    let scope = format!("{day}/{}/{}/aws4_request", key.region, key.service);
    let to_sign = format!("AWS4-HMAC-SHA256\n{date}\n{scope}\n{}", sha256(canonical.as_bytes()));
    let k = [day, key.region, key.service, "aws4_request"].iter().fold(format!("AWS4{}", key.secret).into_bytes(), |k, part| hmac(&k, part));
    let signature = hex(&hmac(&k, &to_sign));
    headers.push(("Authorization".into(), format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_names}, Signature={signature}", key.access)));
}

/// The headers and form body that ask `o`'s token URL for a token: with its
/// refresh token when `refresh`, else by its grant. The client goes in a
/// Basic header unless `in_body`.
pub fn token_request(o: &OAuth2, refresh: bool) -> (Vec<(String, String)>, String) {
    let mut form: Vec<(&str, &str)> = if refresh {
        vec![("grant_type", "refresh_token"), ("refresh_token", &o.refresh_token)]
    } else if o.grant == "password" {
        vec![("grant_type", "password"), ("username", &o.username), ("password", &o.password)]
    } else {
        vec![("grant_type", "client_credentials")]
    };
    if !o.scope.is_empty() {
        form.push(("scope", &o.scope));
    }
    let mut headers = vec![("Content-Type".to_owned(), "application/x-www-form-urlencoded".to_owned()), ("Accept".to_owned(), "application/json".to_owned())];
    if o.in_body {
        form.push(("client_id", &o.client_id));
        if !o.client_secret.is_empty() {
            form.push(("client_secret", &o.client_secret));
        }
    } else {
        headers.push(("Authorization".into(), format!("Basic {}", crate::model::base64(format!("{}:{}", encode(&o.client_id), encode(&o.client_secret)).as_bytes()))));
    }
    (headers, form.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&"))
}

/// The token in a token endpoint's answer: access, refresh (kept when the
/// answer has none) and when it runs out (0 for never said). An error
/// answer's `error_description` or `error` is the Err.
pub fn token_answer(o: &mut OAuth2, status: u16, body: &str, now: u64) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| format!("The token URL answered {status} without JSON."))?;
    let said = |k: &str| v[k].as_str().map(str::to_owned);
    match said("access_token").filter(|_| status < 400) {
        Some(access) => {
            o.access_token = access;
            if let Some(r) = said("refresh_token") {
                o.refresh_token = r;
            }
            o.expires_at = v["expires_in"].as_u64().or_else(|| v["expires_in"].as_str().and_then(|s| s.parse().ok())).map_or(0, |s| now + s);
            Ok(())
        }
        None => Err(format!("No token: {}.", said("error_description").or_else(|| said("error")).unwrap_or_else(|| format!("the answer was {status}")))),
    }
}

impl OAuth2 {
    /// A token that will still be good for the next half minute.
    pub fn fresh(&self, now: u64) -> bool {
        !self.access_token.is_empty() && (self.expires_at == 0 || self.expires_at > now + 30)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_answers_rfc_2617s_example() {
        let challenge = r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#;
        let h = digest(challenge, "GET", "/dir/index.html", "Mufasa", "Circle Of Life", "0a4f113b").unwrap();
        assert!(h.contains("response=\"6629fae49393a05397450978507c4ef1\""), "{h}");
        assert!(h.contains("opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"") && h.contains("qop=auth, nc=00000001, cnonce=\"0a4f113b\""), "{h}");
        assert!(digest("Basic realm=\"x\"", "GET", "/", "a", "b", "c").is_none());
        assert!(digest(r#"Digest realm="r", nonce="n", algorithm=SHA-512-256"#, "GET", "/", "a", "b", "c").is_none());
    }

    #[test]
    fn aws_signs_the_test_suites_get_vanilla() {
        assert_eq!(amz_date(1_440_938_160), "20150830T123600Z");
        let mut headers = vec![];
        let key = AwsKey { access: "AKIDEXAMPLE", secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", region: "us-east-1", service: "service", token: "" };
        aws_sign("GET", "https://example.amazonaws.com/", &mut headers, Some(""), &key, "20150830T123600Z");
        let auth = &headers.iter().find(|(n, _)| n == "Authorization").unwrap().1;
        assert_eq!(auth, "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31");
        aws_sign("GET", "https://example.amazonaws.com/?Param2=value2&Param1=value1", &mut headers, Some(""), &key, "20150830T123600Z");
        assert!(headers.iter().filter(|(n, _)| n == "Authorization").count() == 1);
        assert!(headers.last().unwrap().1.ends_with("Signature=b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500"), "get-vanilla-query-order-key-case: {:?}", headers.last());
    }

    #[test]
    fn oauth_asks_by_grant_and_reads_the_answer() {
        let mut o = OAuth2 { grant: "client_credentials".into(), client_id: "app".into(), client_secret: "s e".into(), scope: "read".into(), ..OAuth2::default() };
        let (headers, body) = token_request(&o, false);
        assert_eq!(body, "grant_type=client_credentials&scope=read");
        assert!(headers.iter().any(|(n, v)| n == "Authorization" && v == &format!("Basic {}", crate::model::base64(b"app:s+e"))));
        o.in_body = true;
        assert_eq!(token_request(&o, false).1, "grant_type=client_credentials&scope=read&client_id=app&client_secret=s+e");
        token_answer(&mut o, 200, r#"{"access_token":"t1","expires_in":3600,"refresh_token":"r1"}"#, 1000).unwrap();
        assert_eq!((o.access_token.as_str(), o.refresh_token.as_str(), o.expires_at), ("t1", "r1", 4600));
        assert!(o.fresh(4000) && !o.fresh(4590));
        assert_eq!(token_request(&o, true).1, "grant_type=refresh_token&refresh_token=r1&scope=read&client_id=app&client_secret=s+e");
        assert_eq!(token_answer(&mut o, 400, r#"{"error":"invalid_client","error_description":"Bad secret"}"#, 0).unwrap_err(), "No token: Bad secret.");
        assert_eq!(o.access_token, "t1", "a failed answer keeps the old token");
    }
}
