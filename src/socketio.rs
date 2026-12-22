//! Socket.IO (v4, Engine.IO 4) over a WebSocket: its address, its handshake and pings, and its events.

/// The WebSocket address for a Socket.IO server's, and the namespace it names.
///
/// `http://host:3000/admin?token=x` connects to namespace `/admin` through
/// `ws://host:3000/socket.io/?token=x&EIO=4&transport=websocket`. An address whose path
/// already has `/socket.io` in it keeps that path, for the default namespace.
// ponytail: a server on another path than /socket.io/ is reached by typing that path; no setting for it.
pub fn address(url: &str) -> (String, String) {
    let url = url.trim();
    let (scheme, rest) = match url.split_once("://") {
        Some(("https" | "wss", rest)) => ("wss", rest),
        Some((_, rest)) => ("ws", rest),
        None => ("ws", url),
    };
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
    let path = path.trim_end_matches('/');
    let (engine, namespace) = if path.contains("socket.io") { (format!("/{path}/"), "/".to_owned()) } else { ("/socket.io/".to_owned(), if path.is_empty() { "/".to_owned() } else { format!("/{path}") }) };
    let query = if query.is_empty() { String::new() } else { format!("{query}&") };
    (format!("{scheme}://{host}{engine}?{query}EIO=4&transport=websocket"), namespace)
}

/// `/admin,` for a namespace other than the default, which goes without one.
fn prefix(namespace: &str) -> String {
    if namespace == "/" { String::new() } else { format!("{namespace},") }
}

/// An event to send, asking for an ack by `ack`: the body is its one argument, as JSON when it
/// reads as JSON, else as text; none when it is empty.
// ponytail: one argument; a JSON array is sent as one array, not spread into several.
pub fn emit(namespace: &str, ack: u32, event: &str, body: &str) -> String {
    let mut args = vec![serde_json::Value::String(event.to_owned())];
    if !body.trim().is_empty() {
        args.push(serde_json::from_str(body).unwrap_or_else(|_| serde_json::Value::String(body.to_owned())));
    }
    format!("42{}{ack}{}", prefix(namespace), serde_json::Value::Array(args))
}

/// What a message from the server comes to.
#[derive(Debug, PartialEq)]
pub enum Read {
    /// Answered without showing it: the namespace's connect after the handshake, a pong for a ping.
    Answer(String),
    /// A line to show: its kind ("open", "event", "binary", "close" or "error") and text.
    Line(&'static str, String),
    /// Nothing to show or answer.
    Quiet,
}

/// Reads one WebSocket text from the server, on a connection to `namespace`.
pub fn read(namespace: &str, text: &str) -> Read {
    let mut chars = text.chars();
    match chars.next() {
        Some('0') => Read::Answer(format!("40{}", prefix(namespace))),
        Some('2') => Read::Answer("3".into()),
        Some('1') => Read::Line("close", "The server closed the connection.".into()),
        Some('4') => packet(chars.as_str()),
        _ => Read::Quiet,
    }
}

/// A Socket.IO packet: `<type>[<attachments>-][<namespace>,][<ack id>][<json>]`.
fn packet(p: &str) -> Read {
    let Some(kind) = p.chars().next() else { return Read::Quiet };
    let mut rest = &p[1..];
    if matches!(kind, '5' | '6') {
        return Read::Line("binary", "An event with binary data; its data is not shown.".into());
    }
    let namespace = match rest.strip_prefix('/').and_then(|r| r.split_once(',')) {
        Some((ns, r)) => {
            rest = r;
            format!("/{ns}")
        }
        None => "/".to_owned(),
    };
    let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let (ack, json) = rest.split_at(digits);
    let data: serde_json::Value = serde_json::from_str(json).unwrap_or(serde_json::Value::Null);
    let at = if namespace == "/" { String::new() } else { format!(" ({namespace})") };
    match kind {
        '0' => Read::Line("open", format!("Connected to namespace {namespace}")),
        '1' => Read::Line("close", format!("The server left namespace {namespace}.")),
        '2' => {
            let mut args = data.as_array().cloned().unwrap_or_default();
            let name = if args.is_empty() { String::new() } else { args.remove(0).as_str().unwrap_or_default().to_owned() };
            let shown = match args.len() {
                0 => String::new(),
                1 => format!(" {}", args[0]),
                _ => format!(" {}", serde_json::Value::Array(args)),
            };
            let wants = if ack.is_empty() { String::new() } else { format!(" (wants ack {ack})") };
            Read::Line("event", format!("{name}{at}:{shown}{wants}"))
        }
        '3' => Read::Line("event", format!("ack {ack}{at}: {}", match data.as_array() {
            Some(a) if a.len() == 1 => a[0].to_string(),
            _ => data.to_string(),
        })),
        '4' => Read::Line("error", data.get("message").and_then(|m| m.as_str()).map_or_else(|| format!("Could not connect to namespace {namespace}."), |m| format!("Could not connect to namespace {namespace}: {m}"))),
        _ => Read::Quiet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address("http://localhost:3000"), ("ws://localhost:3000/socket.io/?EIO=4&transport=websocket".into(), "/".into()));
        assert_eq!(address("https://a.io/admin?token=x"), ("wss://a.io/socket.io/?token=x&EIO=4&transport=websocket".into(), "/admin".into()));
        assert_eq!(address("localhost:3000/chat/"), ("ws://localhost:3000/socket.io/?EIO=4&transport=websocket".into(), "/chat".into()));
        assert_eq!(address("wss://a.io/api/socket.io"), ("wss://a.io/api/socket.io/?EIO=4&transport=websocket".into(), "/".into()));
    }

    #[test]
    fn emits() {
        assert_eq!(emit("/", 1, "hello", ""), r#"421["hello"]"#);
        assert_eq!(emit("/", 2, "hello", r#"{"a":1}"#), r#"422["hello",{"a":1}]"#);
        assert_eq!(emit("/chat", 3, "say", "hi there"), r#"42/chat,3["say","hi there"]"#);
    }

    #[test]
    fn reads() {
        assert_eq!(read("/", r#"0{"sid":"x","pingInterval":25000}"#), Read::Answer("40".into()));
        assert_eq!(read("/chat", r#"0{"sid":"x"}"#), Read::Answer("40/chat,".into()));
        assert_eq!(read("/", "2"), Read::Answer("3".into()));
        assert_eq!(read("/", "6"), Read::Quiet);
        assert_eq!(read("/", r#"40{"sid":"y"}"#), Read::Line("open", "Connected to namespace /".into()));
        assert_eq!(read("/", r#"42["news",{"id":1}]"#), Read::Line("event", r#"news: {"id":1}"#.into()));
        assert_eq!(read("/", r#"42["two",1,"b"]"#), Read::Line("event", r#"two: [1,"b"]"#.into()));
        assert_eq!(read("/", r#"42["ping"]"#), Read::Line("event", "ping:".into()));
        assert_eq!(read("/chat", r#"42/chat,7["say","hi"]"#), Read::Line("event", r#"say (/chat): "hi" (wants ack 7)"#.into()));
        assert_eq!(read("/", r#"431["ok"]"#), Read::Line("event", r#"ack 1: "ok""#.into()));
        assert_eq!(read("/", r#"44{"message":"Not authorized"}"#), Read::Line("error", "Could not connect to namespace /: Not authorized".into()));
        assert!(matches!(read("/", r#"451-["file",{"_placeholder":true,"num":0}]"#), Read::Line("binary", _)));
        assert_eq!(read("/", "41"), Read::Line("close", "The server left namespace /.".into()));
    }
}
