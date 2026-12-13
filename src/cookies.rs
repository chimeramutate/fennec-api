//! A cookie jar, as a browser keeps one: what answers set with
//! `Set-Cookie`, sent back with later requests to the same site.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    /// Lowercase, without a leading dot.
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    /// Unix seconds; none for one that lasts as long as the jar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
    #[serde(default)]
    pub secure: bool,
    /// Set without a Domain: only for that exact host.
    #[serde(default)]
    pub host_only: bool,
}

/// The scheme is https, the host in lowercase, and the path of `url`.
pub fn parts(url: &str) -> Option<(bool, String, String)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit('@').next()?;
    // An IPv6 address keeps its brackets; a port goes.
    let host = if host.starts_with('[') { host.split(']').next().map(|h| format!("{h}]"))? } else { host.split(':').next()?.to_owned() };
    let path = rest[end..].split(['?', '#']).next().filter(|p| p.starts_with('/')).unwrap_or("/");
    (!host.is_empty()).then(|| (scheme.eq_ignore_ascii_case("https"), host.to_ascii_lowercase(), path.to_owned()))
}

fn domain_match(host: &str, c: &Cookie) -> bool {
    host == c.domain || (!c.host_only && host.ends_with(&format!(".{}", c.domain)))
}

fn path_match(path: &str, cookie: &str) -> bool {
    path == cookie || (path.starts_with(cookie) && (cookie.ends_with('/') || path[cookie.len()..].starts_with('/')))
}

/// Keeps the cookies `headers` set for `url`, replacing those of the same
/// name, domain and path, and drops the ones they expire. True when the jar changed.
pub fn take(jar: &mut Vec<Cookie>, url: &str, headers: &[(String, String)], now: u64) -> bool {
    let Some((_, host, path)) = parts(url) else { return false };
    let before = jar.clone();
    for (_, line) in headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie")) {
        let mut fields = line.split(';');
        let Some((name, value)) = fields.next().and_then(|f| f.split_once('=')) else { continue };
        let default_path = path.rsplit_once('/').map_or("/", |(p, _)| if p.is_empty() { "/" } else { p });
        let mut c = Cookie { domain: host.clone(), path: default_path.to_owned(), name: name.trim().into(), value: value.trim().into(), expires: None, secure: false, host_only: true };
        let mut max_age = None;
        for f in fields {
            let (k, v) = f.split_once('=').map_or((f.trim(), ""), |(k, v)| (k.trim(), v.trim()));
            match k.to_ascii_lowercase().as_str() {
                "domain" if !v.is_empty() => {
                    c.domain = v.trim_start_matches('.').to_ascii_lowercase();
                    c.host_only = false;
                }
                "path" if v.starts_with('/') => c.path = v.to_owned(),
                "secure" => c.secure = true,
                "max-age" => max_age = v.parse::<i64>().ok(),
                "expires" => c.expires = c.expires.or(date(v)),
                _ => {}
            }
        }
        if let Some(age) = max_age {
            c.expires = Some(if age <= 0 { 0 } else { now + age as u64 });
        }
        // A site may set cookies for itself and the domains above it, not for others.
        if !domain_match(&host, &c) || c.name.is_empty() {
            continue;
        }
        jar.retain(|o| !(o.name == c.name && o.domain == c.domain && o.path == c.path));
        if c.expires.is_none_or(|e| e > now) {
            jar.push(c);
        }
    }
    jar.retain(|c| c.expires.is_none_or(|e| e > now));
    *jar != before
}

/// The `Cookie` header the jar sends with a request to `url`, if any.
pub fn header(jar: &[Cookie], url: &str, now: u64) -> Option<String> {
    let (https, host, path) = parts(url)?;
    let mut sent: Vec<&Cookie> = jar.iter().filter(|c| domain_match(&host, c) && path_match(&path, &c.path) && (https || !c.secure) && c.expires.is_none_or(|e| e > now)).collect();
    // The longer paths first, as browsers send them.
    sent.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
    (!sent.is_empty()).then(|| sent.iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; "))
}

/// The cookies the jar would send to `url`'s host, whatever the path.
pub fn for_host<'a>(jar: &'a [Cookie], url: &str) -> Vec<(usize, &'a Cookie)> {
    let Some((_, host, _)) = parts(url) else { return vec![] };
    jar.iter().enumerate().filter(|(_, c)| domain_match(&host, c)).collect()
}

/// An HTTP date (`Wed, 21 Oct 2015 07:28:00 GMT`, the older `21-Oct-15`
/// form, or asctime's) in Unix seconds.
fn date(text: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let mut month = None;
    let mut nums = Vec::new();
    for t in text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()) {
        if let Ok(n) = t.parse::<i64>() {
            nums.push(n);
        } else if let Some(m) = MONTHS.iter().position(|m| t.to_ascii_lowercase().starts_with(m)) {
            month = Some(m as i64 + 1);
        }
    }
    let month = month?;
    // asctime puts the year last: `Sun Nov  6 08:49:37 1994`.
    let [day, year, h, m, s] = match nums[..] {
        [d, h, m, s, y] if y > 59 => [d, y, h, m, s],
        [d, y, h, m, s] => [d, y, h, m, s],
        _ => return None,
    };
    let year = match year {
        0..=69 => year + 2000,
        70..=99 => year + 1900,
        y => y,
    };
    // Days since 1970 of a civil date (Howard Hinnant's algorithm).
    let (y, mo) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * mo + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + m * 60 + s).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(lines: &[&str]) -> Vec<(String, String)> {
        lines.iter().map(|l| ("Set-Cookie".to_owned(), (*l).to_owned())).collect()
    }

    #[test]
    fn dates_in_each_form() {
        assert_eq!(date("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(date("Wednesday, 21-Oct-15 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(date("Wed Oct 21 07:28:00 2015"), Some(1_445_412_480));
        assert_eq!(date("soon"), None);
    }

    #[test]
    fn set_then_sent_by_host_path_and_scheme() {
        let mut jar = Vec::new();
        assert!(take(&mut jar, "https://api.shop.com/v1/login", &set(&["sid=abc; Path=/; Secure; HttpOnly", "pref=dark; Domain=.shop.com; Path=/", "step=1"]), 100));
        // step has the path it was set from, /v1, and goes first, as the longer path.
        assert_eq!(header(&jar, "https://api.shop.com/v1/cart", 100).as_deref(), Some("step=1; sid=abc; pref=dark"));
        // Not over http, as sid is secure; step stays under /v1; pref goes to the whole domain.
        assert_eq!(header(&jar, "http://www.shop.com/", 100).as_deref(), Some("pref=dark"));
        assert_eq!(header(&jar, "https://evil.com/", 100), None);
        // A host-only cookie does not go to a subdomain.
        assert_eq!(header(&jar, "https://x.api.shop.com/v1/a", 100).as_deref(), Some("pref=dark"));
    }

    #[test]
    fn replaced_expired_and_foreign_ones() {
        let mut jar = Vec::new();
        take(&mut jar, "http://a.com/", &set(&["t=1; Max-Age=60", "x=1; Domain=b.com"]), 100);
        assert_eq!(jar.len(), 1);
        take(&mut jar, "http://a.com/", &set(&["t=2; Max-Age=60"]), 120);
        assert_eq!(header(&jar, "http://a.com/", 130).as_deref(), Some("t=2"));
        assert_eq!(header(&jar, "http://a.com/", 200), None);
        assert!(take(&mut jar, "http://a.com/", &set(&["t=; Max-Age=0"]), 130));
        assert!(jar.is_empty());
    }

    #[test]
    fn url_parts() {
        assert_eq!(parts("https://U:p@Api.X.com:8443/a/b?q=1"), Some((true, "api.x.com".into(), "/a/b".into())));
        assert_eq!(parts("http://h?x"), Some((false, "h".into(), "/".into())));
        assert_eq!(parts("{{base}}/x"), None);
    }
}
