//! Collections of requests, as this extension keeps them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    pub name: String,
    /// `{{key}}` in a url, header, auth or body takes its value when sent.
    #[serde(default)]
    pub variables: Vec<Kv>,
    /// What a request with `Auth::Inherit` sends.
    #[serde(default)]
    pub auth: Auth,
    #[serde(default)]
    pub requests: Vec<Request>,
    /// Postman's pre-request and post-response (test) scripts, in JavaScript.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pre_script: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub post_script: String,
    /// Scripts of the folders that have them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
}

/// A folder's scripts. A folder itself is only the path its requests share.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pre_script: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub post_script: String,
}

/// A set of variables such as Dev or Prod, kept apart from the collections:
/// the one in use goes over any collection's variables.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub name: String,
    #[serde(default)]
    pub variables: Vec<Kv>,
}

impl Collection {
    /// How many scripts it holds: its own, its folders' and its requests'.
    pub fn script_places(&self) -> [usize; 3] {
        let count = |pairs: &mut dyn Iterator<Item = [&String; 2]>| pairs.flatten().filter(|s| !s.trim().is_empty()).count();
        [
            count(&mut std::iter::once([&self.pre_script, &self.post_script])),
            count(&mut self.folders.iter().map(|f| [&f.pre_script, &f.post_script])),
            count(&mut self.requests.iter().map(|r| [&r.pre_script, &r.post_script])),
        ]
    }

    /// Every script it holds that is not blank.
    pub fn all_scripts(&self) -> Vec<&str> {
        std::iter::once([&self.pre_script, &self.post_script])
            .chain(self.folders.iter().map(|f| [&f.pre_script, &f.post_script]))
            .chain(self.requests.iter().map(|r| [&r.pre_script, &r.post_script]))
            .flatten()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .collect()
    }

    pub fn script_count(&self) -> usize {
        self.script_places().iter().sum()
    }

    /// Takes every script out, keeping the requests.
    pub fn drop_scripts(&mut self) {
        let all = std::iter::once([&mut self.pre_script, &mut self.post_script])
            .chain(self.folders.iter_mut().map(|f| [&mut f.pre_script, &mut f.post_script]))
            .chain(self.requests.iter_mut().map(|r| [&mut r.pre_script, &mut r.post_script]));
        all.flatten().for_each(String::clear);
    }

    /// Whether an export would carry a token, password or key: in an auth, or
    /// as a variable's value, where tokens are usually kept.
    pub fn has_credentials(&self) -> bool {
        let filled = |a: &Auth| match a {
            Auth::Bearer { token } => !token.is_empty(),
            Auth::Basic { username, password } => !username.is_empty() || !password.is_empty(),
            Auth::ApiKey { value, .. } => !value.is_empty(),
            Auth::Digest { password, .. } => !password.is_empty(),
            Auth::Aws { secret_key, .. } => !secret_key.is_empty(),
            Auth::OAuth2(o) => [&o.client_secret, &o.password, &o.access_token, &o.refresh_token].iter().any(|s| !s.is_empty()),
            Auth::Inherit | Auth::None => false,
        };
        filled(&self.auth) || self.requests.iter().any(|r| filled(&r.auth)) || self.variables.iter().any(|v| !v.value.is_empty())
    }

    /// The scripts `r` runs, in Postman's order: the collection's, its
    /// folders' from the outermost in, then its own.
    pub fn scripts<'a>(&'a self, r: &'a Request, post: bool) -> Vec<&'a str> {
        let pick = |pre: &'a String, post_s: &'a String| if post { post_s.as_str() } else { pre.as_str() };
        let folders = (1..=r.folder.len()).filter_map(|n| self.folders.iter().find(|f| f.path == r.folder[..n]));
        std::iter::once(pick(&self.pre_script, &self.post_script)).chain(folders.map(|f| pick(&f.pre_script, &f.post_script))).chain([pick(&r.pre_script, &r.post_script)]).collect()
    }

    /// As a request sees it: `env`'s variables over the collection's.
    /// As it goes to a file: its secret variables' values left out.
    /// The requests under folder `under` in the order the tree shows them: each
    /// folder's in turn, as they first appear, then the ones in `under` itself.
    pub fn run_order(&self, under: &[String]) -> Vec<usize> {
        let mut subs: Vec<&String> = Vec::new();
        for r in self.requests.iter().filter(|r| r.folder.len() > under.len() && r.folder.starts_with(under)) {
            if !subs.contains(&&r.folder[under.len()]) {
                subs.push(&r.folder[under.len()]);
            }
        }
        // The sidebar's order: folders first, each list by natural name.
        subs.sort_by_cached_key(|f| natural(f));
        let mut out: Vec<usize> = subs.into_iter().flat_map(|f| self.run_order(&[under, std::slice::from_ref(f)].concat())).collect();
        let mut here: Vec<usize> = (0..self.requests.len()).filter(|i| self.requests[*i].folder == under).collect();
        here.sort_by_cached_key(|i| natural(&self.requests[*i].name));
        out.extend(here);
        out
    }

    pub fn stored(&self) -> Collection {
        Collection { variables: bare(&self.variables), ..self.clone() }
    }

    pub fn resolved(&self, env: Option<&Environment>) -> Collection {
        let mut c = self.clone();
        for v in env.iter().flat_map(|e| &e.variables).filter(|v| v.on) {
            c.variables.retain(|x| x.key != v.key);
            c.variables.push(v.clone());
        }
        c
    }

    /// Puts back what a script left of `resolved`'s variables: a name goes
    /// to `env` when it has it or is new, else to the collection.
    // ponytail: with an environment in use, an unset name stays; drop it when scripts need unset there.
    pub fn take_back(&mut self, env: Option<&mut Environment>, vars: Vec<Kv>) {
        let Some(env) = env else {
            // A script's variables come back without their secret marks.
            let secret: Vec<String> = self.variables.iter().filter(|v| v.secret).map(|v| v.key.clone()).collect();
            self.variables = vars.into_iter().map(|v| Kv { secret: secret.contains(&v.key), ..v }).collect();
            return;
        };
        for v in vars {
            if let Some(x) = env.variables.iter_mut().find(|x| x.on && x.key == v.key) {
                x.value = v.value;
            } else if let Some(x) = self.variables.iter_mut().find(|x| x.key == v.key) {
                x.value = v.value;
            } else {
                env.variables.push(v);
            }
        }
    }
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// A Kafka request's record, beyond its topic, value and headers, and how it consumes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Kafka {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// A partition's number; empty picks one by the key, or in turn without one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub partition: String,
    /// Sent without waiting for the broker to say it has the record (acks=0).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_acks: bool,
    /// Consumes from each partition's first record, not from now on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_start: bool,
}

impl Kafka {
    pub fn is_default(&self) -> bool {
        *self == Kafka::default()
    }
}

/// How an MQTT request connects, and the message the broker sends for it should it drop.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mqtt {
    /// Empty: a new random one each time.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    /// Seconds between the pings that keep the connection; none is 30, 0 sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_alive: Option<u16>,
    /// The broker keeps the session, its subscriptions and the messages missed, for the next
    /// connection with the same client id. Off connects with a clean session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_session: bool,
    /// The last will's topic; empty sends no will.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub will_topic: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub will_message: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub will_qos: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub will_retain: bool,
}

impl Mqtt {
    pub fn is_default(&self) -> bool {
        *self == Mqtt::default()
    }

    /// Seconds between pings.
    pub fn keep_alive(&self) -> u16 {
        self.keep_alive.unwrap_or(30)
    }
}

/// How a request is sent, as Postman's Settings tab has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// 0 waits Portix's 30 s.
    #[serde(default)]
    pub timeout_ms: u32,
    #[serde(default = "yes")]
    pub follow_redirects: bool,
    #[serde(default = "yes")]
    pub verify_tls: bool,
    /// http://host:port; empty sends direct.
    #[serde(default)]
    pub proxy: String,
    /// One of `HTTP_VERSIONS`; empty is HTTP/1.1.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub http_version: String,
}

/// The HTTP versions a request goes over, the first the default. Auto takes HTTP/2
/// where the server agrees to it, else HTTP/1.1; HTTP/3 falls back to Auto when QUIC
/// does not connect; HTTP/3 only does not.
pub const HTTP_VERSIONS: [&str; 5] = ["HTTP/1.1", "Auto", "HTTP/2", "HTTP/3", "HTTP/3 only"];

impl Default for Settings {
    fn default() -> Settings {
        Settings { timeout_ms: 0, follow_redirects: true, verify_tls: true, proxy: String::new(), http_version: String::new() }
    }
}

impl Settings {
    pub fn plain(&self) -> bool {
        *self == Settings::default()
    }

    /// The HTTP version it goes over, as `HTTP_VERSIONS` names it.
    pub fn version(&self) -> &str {
        HTTP_VERSIONS.iter().copied().find(|v| *v == self.http_version).unwrap_or(HTTP_VERSIONS[0])
    }
}

/// A body that is not text: form-data's fields (name, text or path, whether a file) or a file's path.
#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    Parts(Vec<(String, String, bool)>),
    File(String),
}

/// A request as it goes on the wire, variables filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct Wire {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub payload: Option<Payload>,
}

/// A key, a value, and whether it is sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kv {
    pub key: String,
    pub value: String,
    #[serde(default = "yes")]
    pub on: bool,
    /// A variable whose value is kept in the keychain, never in the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
}

/// `vars` with their secret values left out, as they go to a file.
pub fn bare(vars: &[Kv]) -> Vec<Kv> {
    vars.iter().map(|v| if v.secret { Kv { value: String::new(), ..v.clone() } } else { v.clone() }).collect()
}

fn yes() -> bool {
    true
}

impl Kv {
    pub fn new(key: &str, value: &str) -> Kv {
        Kv { key: key.into(), value: value.into(), on: true, secret: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Auth {
    /// The collection's.
    #[default]
    Inherit,
    None,
    Bearer { token: String },
    Basic { username: String, password: String },
    /// A header of its own name.
    ApiKey { key: String, value: String },
    /// Answers the server's 401 challenge.
    Digest { username: String, password: String },
    /// AWS Signature v4.
    Aws {
        access_key: String,
        secret_key: String,
        region: String,
        service: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_token: String,
    },
    #[serde(rename = "oauth2")]
    OAuth2(Box<OAuth2>),
}

/// OAuth 2.0 by client credentials or password, and the token it got.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OAuth2 {
    /// "client_credentials" or "password".
    #[serde(default)]
    pub grant: String,
    #[serde(default)]
    pub token_url: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// The client goes in the form, rather than in a Basic header.
    #[serde(default)]
    pub in_body: bool,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// Unix seconds; 0 when the server did not say.
    #[serde(default)]
    pub expires_at: u64,
}

pub const AUTHS: [&str; 8] = ["Inherit from collection", "No auth", "Bearer token", "Basic auth", "API key", "Digest auth", "AWS Signature", "OAuth 2.0"];

impl Auth {
    pub fn label(&self) -> &'static str {
        AUTHS[match self {
            Auth::Inherit => 0,
            Auth::None => 1,
            Auth::Bearer { .. } => 2,
            Auth::Basic { .. } => 3,
            Auth::ApiKey { .. } => 4,
            Auth::Digest { .. } => 5,
            Auth::Aws { .. } => 6,
            Auth::OAuth2(_) => 7,
        }]
    }

    pub fn from_label(label: &str) -> Auth {
        match label {
            "No auth" => Auth::None,
            "Bearer token" => Auth::Bearer { token: String::new() },
            "Basic auth" => Auth::Basic { username: String::new(), password: String::new() },
            "API key" => Auth::ApiKey { key: String::new(), value: String::new() },
            "Digest auth" => Auth::Digest { username: String::new(), password: String::new() },
            "AWS Signature" => Auth::Aws { access_key: String::new(), secret_key: String::new(), region: "us-east-1".into(), service: String::new(), session_token: String::new() },
            "OAuth 2.0" => Auth::OAuth2(Box::new(OAuth2 { grant: "client_credentials".into(), ..OAuth2::default() })),
            _ => Auth::Inherit,
        }
    }

    /// With `f` over each value a person types, as `{{variables}}` are filled in.
    pub fn filled(&self, f: &dyn Fn(&str) -> String) -> Auth {
        match self {
            Auth::Bearer { token } => Auth::Bearer { token: f(token) },
            Auth::Basic { username, password } => Auth::Basic { username: f(username), password: f(password) },
            Auth::ApiKey { key, value } => Auth::ApiKey { key: f(key), value: f(value) },
            Auth::Digest { username, password } => Auth::Digest { username: f(username), password: f(password) },
            Auth::Aws { access_key, secret_key, region, service, session_token } => Auth::Aws { access_key: f(access_key), secret_key: f(secret_key), region: f(region), service: f(service), session_token: f(session_token) },
            Auth::OAuth2(o) => Auth::OAuth2(Box::new(OAuth2 { token_url: f(&o.token_url), client_id: f(&o.client_id), client_secret: f(&o.client_secret), scope: f(&o.scope), username: f(&o.username), password: f(&o.password), ..(**o).clone() })),
            a => a.clone(),
        }
    }

    /// The header it sends, if any.
    pub fn header(&self) -> Option<(String, String)> {
        match self {
            Auth::Bearer { token } => Some(("Authorization".into(), format!("Bearer {token}"))),
            Auth::Basic { username, password } => Some(("Authorization".into(), format!("Basic {}", base64(format!("{username}:{password}").as_bytes())))),
            Auth::ApiKey { key, value } if !key.is_empty() => Some((key.clone(), value.clone())),
            Auth::OAuth2(o) if !o.access_token.is_empty() => Some(("Authorization".into(), format!("Bearer {}", o.access_token))),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyMode {
    #[default]
    None,
    Json,
    Text,
    Form,
    /// multipart/form-data: text fields and files.
    Multipart,
    /// A file's bytes as they are.
    File,
    Javascript,
    Html,
    Xml,
}

/// The languages of a raw body, as Postman lists them: label, Postman's name and Content-Type.
pub const RAW: [(BodyMode, &str, &str, &str); 5] = [
    (BodyMode::Text, "Text", "text", "text/plain"),
    (BodyMode::Javascript, "JavaScript", "javascript", "application/javascript"),
    (BodyMode::Json, "JSON", "json", "application/json"),
    (BodyMode::Html, "HTML", "html", "text/html"),
    (BodyMode::Xml, "XML", "xml", "application/xml"),
];

impl BodyMode {
    /// Its row in `RAW`, for a raw body.
    pub fn raw(self) -> Option<&'static (BodyMode, &'static str, &'static str, &'static str)> {
        RAW.iter().find(|r| r.0 == self)
    }
}

/// What a request speaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Http,
    /// A query and variables, sent as JSON in a POST.
    Graphql,
    /// A connection that stays open: messages both ways.
    Websocket,
    /// A GET whose answer is read as server-sent events.
    Sse,
    /// Messages as JSON, by a schema from server reflection or a .proto file.
    Grpc,
    /// Socket.IO's named events, over a WebSocket.
    #[serde(rename = "socketio")]
    SocketIo,
    /// A broker's topics: subscribed to, and published on.
    Mqtt,
    /// RabbitMQ's AMQP 0-9-1: queues consumed from, exchanges published to.
    Amqp,
    /// Kafka's topics: records produced to, and consumed from.
    Kafka,
}

pub const KINDS: [&str; 9] = ["HTTP", "GraphQL", "WebSocket", "SSE", "gRPC", "Socket.IO", "MQTT", "RabbitMQ", "Kafka"];

impl Kind {
    pub fn label(self) -> &'static str {
        KINDS[self as usize]
    }

    pub fn from_label(label: &str) -> Kind {
        [Kind::Http, Kind::Graphql, Kind::Websocket, Kind::Sse, Kind::Grpc, Kind::SocketIo, Kind::Mqtt, Kind::Amqp, Kind::Kafka][KINDS.iter().position(|k| *k == label).unwrap_or(0)]
    }

    /// Opened with Connect, not sent with Send.
    pub fn streams(self) -> bool {
        matches!(self, Kind::Websocket | Kind::Sse | Kind::SocketIo | Kind::Mqtt | Kind::Amqp | Kind::Kafka)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// Saved before kinds existed: HTTP.
    #[serde(default)]
    pub kind: Kind,
    pub name: String,
    /// The folders it sits in, outermost first, as in Postman.
    #[serde(default)]
    pub folder: Vec<String>,
    pub method: String,
    /// With its query: the parameters that are on.
    pub url: String,
    /// Query parameters turned off, kept out of the url.
    #[serde(default)]
    pub params_off: Vec<Kv>,
    #[serde(default)]
    pub headers: Vec<Kv>,
    #[serde(default)]
    pub auth: Auth,
    #[serde(default)]
    pub body_mode: BodyMode,
    /// For JSON and Text.
    #[serde(default)]
    pub body: String,
    /// For Form URL Encoded.
    #[serde(default)]
    pub form: Vec<Kv>,
    /// form-data's text fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub form_data: Vec<Kv>,
    /// form-data's files: the field's name, and the path of a file the user chose.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Kv>,
    /// binary's file: a path the user chose.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(default, skip_serializing_if = "Settings::plain")]
    pub settings: Settings,
    /// GraphQL's query, and its variables as JSON.
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub variables: String,
    /// Postman's pre-request and post-response (test) scripts, in JavaScript.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pre_script: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub post_script: String,
    /// Responses kept with it, as Postman's examples are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<Example>,
    /// gRPC's method, as package.Service/Method.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rpc: String,
    /// Socket.IO's event, MQTT's or Kafka's topic, or AMQP's routing key, to send to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub event: String,
    /// MQTT's topic filters to subscribe to, AMQP's queues or Kafka's topics to consume from, one a line.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subscribe: String,
    /// MQTT: the broker keeps what is published for later subscribers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retain: bool,
    /// AMQP's exchange to publish to; empty for the default one, which routes by queue name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub exchange: String,
    /// MQTT: the QoS to publish at, 0 to 2.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub qos: u8,
    /// MQTT: how it connects, and its last will.
    #[serde(default, skip_serializing_if = "Mqtt::is_default")]
    pub mqtt: Mqtt,
    /// Kafka: the record's key and partition, its acks, and where consuming starts.
    #[serde(default, skip_serializing_if = "Kafka::is_default")]
    pub kafka: Kafka,
    /// gRPC's schema from the text of a .proto file; none asks the server by reflection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proto: Option<String>,
}

/// A response saved with the request that got it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Example {
    pub name: String,
    /// The request as it went.
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<Kv>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    /// What came back.
    pub status: u16,
    #[serde(default)]
    pub response_headers: Vec<Kv>,
    #[serde(default)]
    pub response: String,
}

impl Request {
    pub fn new(name: &str) -> Request {
        Request {
            kind: Kind::Http,
            name: name.into(),
            folder: Vec::new(),
            method: "GET".into(),
            url: String::new(),
            params_off: Vec::new(),
            headers: Vec::new(),
            auth: Auth::Inherit,
            body_mode: BodyMode::None,
            body: String::new(),
            form: Vec::new(),
            form_data: Vec::new(),
            files: Vec::new(),
            file: String::new(),
            settings: Settings::default(),
            query: String::new(),
            variables: String::new(),
            pre_script: String::new(),
            post_script: String::new(),
            examples: Vec::new(),
            rpc: String::new(),
            event: String::new(),
            subscribe: String::new(),
            retain: false,
            exchange: String::new(),
            qos: 0,
            mqtt: Mqtt::default(),
            kafka: Kafka::default(),
            proto: None,
        }
    }

    /// A GraphQL request: always a POST, with no variables yet.
    pub fn new_graphql(name: &str) -> Request {
        Request { kind: Kind::Graphql, method: "POST".into(), variables: "{}".into(), ..Request::new(name) }
    }

    /// Its folders, then its name.
    pub fn path(&self) -> Vec<&str> {
        self.folder.iter().map(String::as_str).chain([self.name.as_str()]).collect()
    }

    /// The query parameters: those in the url, then those turned off.
    pub fn params(&self) -> Vec<Kv> {
        let query = self.url.split_once('?').map_or("", |(_, q)| q);
        let query = query.split('#').next().unwrap_or_default();
        query.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').map_or_else(|| Kv::new(p, ""), |(k, v)| Kv::new(k, v))).chain(self.params_off.iter().cloned()).collect()
    }

    /// Puts `params` back: those on into the url's query, the rest aside.
    pub fn set_params(&mut self, params: Vec<Kv>) {
        let (base, fragment) = match self.url.split_once('#') {
            Some((u, f)) => (u.to_owned(), format!("#{f}")),
            None => (self.url.clone(), String::new()),
        };
        let base = base.split_once('?').map_or(base.as_str(), |(b, _)| b).to_owned();
        let query: Vec<String> = params.iter().filter(|p| p.on).map(|p| if p.value.is_empty() { p.key.clone() } else { format!("{}={}", p.key, p.value) }).collect();
        self.url = if query.is_empty() { format!("{base}{fragment}") } else { format!("{base}?{}{fragment}", query.join("&")) };
        self.params_off = params.into_iter().filter(|p| !p.on).collect();
    }

    /// The request with the `{{variables}}` of `vars` that are on filled in,
    /// others left as they are.
    pub fn filled(&self, vars: &[Kv]) -> Request {
        let vars: Vec<(String, String)> = vars.iter().filter(|v| v.on).map(|v| (v.key.clone(), v.value.clone())).collect();
        let f = |s: &str| fill(s, &vars);
        let rows = |rows: &[Kv]| rows.iter().map(|k| Kv { key: f(&k.key), value: f(&k.value), ..k.clone() }).collect();
        let auth = self.auth.filled(&f);
        Request { url: f(&self.url), params_off: rows(&self.params_off), headers: rows(&self.headers), form: rows(&self.form), form_data: rows(&self.form_data), files: rows(&self.files), body: f(&self.body), query: f(&self.query), variables: f(&self.variables), auth, ..self.clone() }
    }

    /// What goes on the wire, with `{{variables}}` of `c` filled in: the
    /// headers on, the auth header and a content type when the body has one
    /// and no header names it. `Err` names the variables with no value.
    /// The auth it goes with, `c`'s when it inherits, with `c`'s `{{variables}}` filled in.
    pub fn auth_in(&self, c: &Collection) -> Auth {
        let vars: Vec<(String, String)> = c.variables.iter().filter(|v| v.on).map(|v| (v.key.clone(), v.value.clone())).collect();
        (if self.auth == Auth::Inherit { &c.auth } else { &self.auth }).filled(&|s| fill(s, &vars))
    }

    pub fn wire(&self, c: &Collection) -> Result<Wire, String> {
        let auth = self.auth_in(c);
        let mut headers: Vec<(String, String)> = self.headers.iter().filter(|h| h.on && !h.key.is_empty()).map(|h| (h.key.clone(), h.value.clone())).collect();
        let has = |headers: &[(String, String)], name: &str| headers.iter().any(|(h, _)| h.eq_ignore_ascii_case(name));
        if let Some((n, v)) = auth.header().filter(|(n, _)| !has(&headers, n)) {
            headers.push((n, v));
        }
        let graphql = self.kind == Kind::Graphql;
        // form-data and binary bodies are made by Portix, which sets their Content-Type.
        // JSON goes without its `//` and `/* */` comments, as Postman sends it.
        let variables = strip_json_comments(&self.variables);
        let (body, kind) = if graphql { (format!("{}\n{}", self.query, variables), Some("application/json")) } else { match self.body_mode {
            BodyMode::None | BodyMode::Multipart | BodyMode::File => (String::new(), None),
            BodyMode::Json => (strip_json_comments(&self.body), BodyMode::Json.raw().map(|r| r.3)),
            m @ (BodyMode::Text | BodyMode::Javascript | BodyMode::Html | BodyMode::Xml) => (self.body.clone(), m.raw().map(|r| r.3)),
            BodyMode::Form => (self.form.iter().filter(|p| p.on).map(|p| format!("{}={}", encode(&p.key), encode(&p.value))).collect::<Vec<_>>().join("&"), Some("application/x-www-form-urlencoded")),
        } };
        if let Some(kind) = kind.filter(|_| !has(&headers, "content-type")) {
            headers.push(("Content-Type".into(), kind.into()));
        }
        let texts: Vec<&Kv> = self.form_data.iter().filter(|p| p.on && !p.key.is_empty()).collect();
        let files: Vec<&Kv> = self.files.iter().filter(|p| p.on && !p.value.is_empty()).collect();
        let parts: String = if self.body_mode == BodyMode::Multipart && !graphql { texts.iter().map(|p| format!("{} {} ", p.key, p.value)).collect() } else { String::new() };
        let vars: Vec<(String, String)> = c.variables.iter().filter(|v| v.on).map(|v| (v.key.clone(), v.value.clone())).collect();
        let all = format!("{} {} {} {parts}", self.url, headers.iter().map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>().join(" "), body);
        let missing = unknown(&all, &vars);
        if !missing.is_empty() {
            return Err(format!("No value for {}. Add it to the collection's or environment's variables.", missing.iter().map(|k| format!("{{{{{k}}}}}")).collect::<Vec<_>>().join(", ")));
        }
        let payload = match self.body_mode {
            _ if graphql => None,
            BodyMode::Multipart => Some(Payload::Parts(texts.iter().map(|p| (fill(&p.key, &vars), fill(&p.value, &vars), false)).chain(files.iter().map(|p| (fill(&p.key, &vars), p.value.clone(), true))).collect())),
            BodyMode::File if self.file.is_empty() => return Err("Choose a file to send, in the Body tab.".into()),
            BodyMode::File => Some(Payload::File(self.file.clone())),
            _ => None,
        };
        let body = if graphql { graphql_body(&fill(&self.query, &vars), &fill(&variables, &vars))? } else { fill(&body, &vars) };
        Ok(Wire { url: fill(&self.url, &vars), headers: headers.into_iter().map(|(n, v)| (fill(&n, &vars), fill(&v, &vars))).collect(), body, payload })
    }
}

/// JSON with its `//` line and `/* */` block comments taken out, those in
/// strings left; a block comment's line breaks stay, so lines keep their numbers.
pub fn strip_json_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('/', Some('/')) => while chars.next_if(|&c| c != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                    }
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            _ => {
                in_string = c == '"';
                out.push(c);
            }
        }
    }
    out
}

/// `{"query": …, "variables": …}`; no variables count as `{}`.
fn graphql_body(query: &str, variables: &str) -> Result<String, String> {
    let variables: serde_json::Value = if variables.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(variables).map_err(|e| format!("The variables are not valid JSON: {e}"))?
    };
    Ok(serde_json::json!({ "query": query, "variables": variables }).to_string())
}

/// A request as it was sent, kept in the history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    /// Unix seconds.
    pub at: u64,
    pub request: Request,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

pub const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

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
            None => match dynamic(key) {
                Some(value) => out.push_str(&value),
                None => out.push_str(&rest[open..open + 4 + close]),
            },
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
        if !variables.iter().any(|(k, _)| *k == key) && DYNAMIC.iter().all(|(k, _)| *k != key) && !found.contains(&key) {
            found.push(key);
        }
        rest = &rest[open + 4 + close..];
    }
    found
}

/// Postman's dynamic variables, each a new value whenever it is filled in, and what it gives.
pub const DYNAMIC: [(&str, &str); 5] = [
    ("$guid", "A new UUID v4"),
    ("$randomUUID", "A new UUID v4"),
    ("$timestamp", "The Unix time in seconds"),
    ("$isoTimestamp", "The time now in ISO 8601, UTC"),
    ("$randomInt", "A whole number from 0 to 1000"),
];

pub fn dynamic(name: &str) -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let mut bytes = [0u8; 16];
    let _ = getrandom::getrandom(&mut bytes);
    Some(match name {
        "$guid" | "$randomUUID" => {
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            let h: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
        }
        "$timestamp" => now.as_secs().to_string(),
        "$isoTimestamp" => iso(now),
        "$randomInt" => (u16::from_le_bytes([bytes[0], bytes[1]]) % 1001).to_string(),
        _ => return None,
    })
}

/// `2026-12-13T08:05:09.123Z` for a time since 1970.
fn iso(t: std::time::Duration) -> String {
    let (days, secs) = ((t.as_secs() / 86_400) as i64, t.as_secs() % 86_400);
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", secs / 3600, secs / 60 % 60, secs % 60, t.subsec_millis())
}

/// Percent-encoding for a form body.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            b => format!("%{b:02X}"),
        })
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

/// A body as people read it: JSON and HTML or XML indented, anything else as it came.
pub fn pretty(body: &str) -> String {
    if body.trim_start().starts_with('<') {
        return markup(body);
    }
    serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or_else(|| body.to_owned())
}

/// HTML or XML with each tag on its own line, indented by depth. An element holding
/// only text stays on one line; script, style, pre and textarea keep their text as it is.
fn markup(body: &str) -> String {
    const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
    const RAW: [&str; 4] = ["script", "style", "pre", "textarea"];
    let low = body.to_ascii_lowercase();
    let html = low.contains("<html") || low.contains("<!doctype html");
    // Tags and the text between them.
    let mut parts: Vec<&str> = vec![];
    let mut rest = body;
    while !rest.is_empty() {
        let end = if rest.starts_with("<!--") {
            rest.find("-->").map_or(rest.len(), |i| i + 3)
        } else if rest.starts_with('<') {
            rest.find('>').map_or(rest.len(), |i| i + 1)
        } else {
            rest.find('<').unwrap_or(rest.len())
        };
        parts.push(&rest[..end]);
        rest = &rest[end..];
    }
    let name = |tag: &str| tag.trim_start_matches(['<', '/']).split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("").to_ascii_lowercase();
    let opens = |tag: &str| {
        let closed = ["</", "<!", "<?"].iter().any(|p| tag.starts_with(p)) || tag.ends_with("/>") || (html && VOID.contains(&name(tag).as_str()));
        tag.starts_with('<') && !closed
    };
    let (mut out, mut depth, mut i) = (String::new(), 0usize, 0);
    let line = |out: &mut String, depth: usize, text: &str| {
        out.push_str(&"  ".repeat(depth));
        out.push_str(text);
        out.push('\n');
    };
    while i < parts.len() {
        let part = parts[i];
        if !part.starts_with('<') {
            if !part.trim().is_empty() {
                line(&mut out, depth, part.trim());
            }
            i += 1;
        } else if part.starts_with("</") {
            depth = depth.saturating_sub(1);
            line(&mut out, depth, part);
            i += 1;
        } else if opens(part) {
            let tag = name(part);
            // Find this element's closing tag right after its text, if that is all it holds.
            let text = parts.get(i + 1).filter(|t| !t.starts_with('<'));
            let after = if text.is_some() { i + 2 } else { i + 1 };
            let closes = parts.get(after).is_some_and(|t| t.starts_with("</") && name(t) == tag);
            if matches!(tag.as_str(), "script" | "style") || (RAW.contains(&tag.as_str()) && !closes) {
                // Code, or raw text holding a "<": on its own lines, as it came up to the closing tag.
                let end = (i + 1..parts.len()).find(|&j| parts[j].starts_with("</") && name(parts[j]) == tag).unwrap_or(parts.len());
                line(&mut out, depth, part);
                let inner: String = parts[i + 1..end].concat();
                if !inner.trim().is_empty() {
                    line(&mut out, depth + 1, inner.trim());
                }
                if let Some(close) = parts.get(end) {
                    line(&mut out, depth, close);
                }
                i = end + 1;
            } else if closes {
                let inner = text.map_or("", |t| if RAW.contains(&tag.as_str()) { t } else { t.trim() });
                line(&mut out, depth, &format!("{part}{inner}{}", parts[after]));
                i = after + 1;
            } else {
                line(&mut out, depth, part);
                depth += 1;
                i += 1;
            }
        } else {
            line(&mut out, depth, part);
            i += 1;
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// A size as people read it.
pub fn size(bytes: usize) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1 << 20 => format!("{:.1} KB", b as f64 / 1024.),
        b => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
    }
}

/// Whole milliseconds as people read them: under a second in ms, then in s and m.
fn took(millis: u32) -> String {
    match millis {
        m if m < 1000 => format!("{m} ms"),
        // Cut, not rounded, so 9999 ms stays under 10 s.
        m if m < 10_000 => format!("{}.{:02} s", m / 1000, m % 1000 / 10),
        m if m < 60_000 => format!("{}.{} s", m / 1000, m % 1000 / 100),
        m => format!("{} m {:02} s", m / 60_000, m / 1000 % 60),
    }
}

/// A time to the nanosecond as people read it: "850 ns", "420 µs", then as
/// `took` from a millisecond up.
pub fn took_ns(nanos: u64) -> String {
    match nanos {
        n if n < 1000 => format!("{n} ns"),
        n if n < 1_000_000 => format!("{} \u{b5}s", n / 1000),
        n => took(u32::try_from(n / 1_000_000).unwrap_or(u32::MAX)),
    }
}

/// What a status code means: the standard codes (RFC 9110 and the IANA registry).
pub fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        102 => "Processing",
        103 => "Early Hints",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        208 => "Already Reported",
        226 => "IM Used",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => "",
    }
}

/// `label` lowercased, with each run of digits as a number, for sorting.
/// The JSON laid out with two-space indents, or None when it is not JSON.
pub fn beautify(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| serde_json::to_string_pretty(&v).ok())
}

pub fn natural(label: &str) -> Vec<(u64, String)> {
    let mut parts = Vec::new();
    let mut rest = label.to_lowercase();
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let (head, tail) = if digits > 0 { rest.split_at(digits) } else { rest.split_at(rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len())) };
        parts.push(if digits > 0 { (head.parse().unwrap_or(u64::MAX), String::new()) } else { (0, head.to_owned()) });
        rest = tail.to_owned();
    }
    parts
}


/// The last part of a path: what the UI and the console show of a file
/// chosen, as its folders name the user.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// An address as History shows it: the path and query first, as they tell
/// requests apart in a narrow list, then the host.
pub fn short(url: &str) -> String {
    let rest = url.trim().split_once("://").map_or(url.trim(), |(_, r)| r);
    match rest.find(['/', '?']) {
        Some(at) if rest[at..] != *"/" => format!("{}  {}", &rest[at..], &rest[..at]),
        Some(at) => rest[..at].to_owned(),
        None => rest.to_owned(),
    }
}

/// How many closed tabs are kept to reopen.
pub const CLOSED: usize = 10;

/// Puts `item` first in `list`, drops an equal one, and keeps `CLOSED` at most.
pub fn remember<T: PartialEq>(list: &mut Vec<T>, item: T) {
    list.retain(|x| *x != item);
    list.insert(0, item);
    list.truncate(CLOSED);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_tabs_come_most_recent_first_without_repeats_and_capped() {
        let mut l = Vec::new();
        for i in [1, 2, 3, 2] {
            remember(&mut l, i);
        }
        assert_eq!(l, [2, 3, 1]);
        for i in 10..30 {
            remember(&mut l, i);
        }
        assert_eq!(l.len(), CLOSED);
        assert_eq!(l[0], 29);
    }

    #[test]
    fn a_secret_value_stays_out_of_the_file_and_keeps_its_mark_through_a_script() {
        let token = Kv { secret: true, ..Kv::new("token", "s3cret") };
        let mut c = Collection { variables: vec![Kv::new("base", "http://x"), token.clone()], ..Default::default() };
        let file = serde_json::to_string(&c.stored()).unwrap();
        assert!(!file.contains("s3cret") && file.contains(r#""secret":true"#) && file.contains("http://x"));
        assert!(!serde_json::to_string(&Kv::new("a", "b")).unwrap().contains("secret"), "plain rows read as before");
        c.take_back(None, vec![Kv::new("base", "http://x"), Kv::new("token", "new")]);
        assert_eq!(c.variables[1], Kv { value: "new".into(), ..token });
    }

    #[test]
    fn a_run_goes_in_the_tree_s_order() {
        let r = |name: &str, folder: &[&str]| Request { folder: folder.iter().map(|s| s.to_string()).collect(), ..Request::new(name) };
        let c = Collection { requests: vec![r("Request 10", &[]), r("b1", &["B"]), r("a2", &["A"]), r("aa1", &["A", "AA"]), r("a1", &["A"]), r("Request 2", &[])], ..Default::default() };
        assert_eq!(c.run_order(&[]), [3, 4, 2, 1, 5, 0]);
        assert_eq!(c.run_order(&["A".to_owned()]), [3, 4, 2]);
        assert!(c.run_order(&["Z".to_owned()]).is_empty());
    }

    #[test]
    fn short_puts_the_path_before_the_host() {
        assert_eq!(short("http://127.0.0.1:8765/login"), "/login  127.0.0.1:8765");
        assert_eq!(short("{{base}}/users?page=1"), "/users?page=1  {{base}}");
        assert_eq!(short("https://example.com/"), "example.com");
        assert_eq!(short("example.com"), "example.com");
    }

    #[test]
    fn names_sort_with_numbers_in_order() {
        let mut names = ["Request 10", "request 2", "Health check", "Request 1"];
        names.sort_by_key(|n| natural(n));
        assert_eq!(names, ["Health check", "Request 1", "request 2", "Request 10"]);
    }

    #[test]
    fn a_saved_request_without_a_kind_is_http() {
        let r: Request = serde_json::from_str(r#"{"name":"a","method":"GET","url":"http://x"}"#).unwrap();
        assert_eq!(r.kind, Kind::Http);
    }

    #[test]
    fn graphql_goes_as_post_json_with_query_and_variables() {
        let c = Collection { variables: vec![Kv::new("id", "7")], ..Default::default() };
        let mut r = Request::new_graphql("q");
        r.url = "http://x/graphql".into();
        r.query = "query($id: ID!) { user(id: $id) { name } }".into();
        r.variables = r#"{"id": "{{id}}"}"#.into();
        let Wire { url, headers, body, .. } = r.wire(&c).unwrap();
        assert_eq!(url, "http://x/graphql");
        assert!(headers.contains(&("Content-Type".into(), "application/json".into())));
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["variables"]["id"], "7");
        assert!(v["query"].as_str().unwrap().contains("user(id: $id)"));
    }

    #[test]
    fn json_comments_are_left_out_but_not_in_strings() {
        assert_eq!(strip_json_comments("{\n  \"a\": 1, // one\n  // \"b\": 2\n}"), "{\n  \"a\": 1, \n  \n}");
        assert_eq!(strip_json_comments(r#"{"u": "http://x/*y*/", "q": "say \"//hi\""}"#), r#"{"u": "http://x/*y*/", "q": "say \"//hi\""}"#);
        assert_eq!(strip_json_comments("[1, /* two\n three */ 4]"), "[1, \n 4]");
        assert_eq!(strip_json_comments("[1 /*/ 2 */]"), "[1 ]", "the block's opening star does not close it");
        let plain = "{\"é\": \"a\\\\\", \"b\": [1, 2]}\n";
        assert_eq!(strip_json_comments(plain), plain, "no comments, the same bytes");
        let mut r = Request { url: "http://x".into(), body_mode: BodyMode::Json, body: "{\"a\": 1 // note\n}".into(), ..Request::new("r") };
        assert_eq!(r.wire(&Collection::default()).unwrap().body, "{\"a\": 1 \n}");
        r.body_mode = BodyMode::Text;
        assert_eq!(r.wire(&Collection::default()).unwrap().body, "{\"a\": 1 // note\n}", "text goes as typed");
        let mut g = Request::new_graphql("q");
        g.url = "http://x".into();
        g.variables = "{\"id\": 7} // seven".into();
        assert!(g.wire(&Collection::default()).unwrap().body.contains(r#""variables":{"id":7}"#));
    }

    #[test]
    fn graphql_variables_that_are_not_json_send_nothing() {
        let mut r = Request::new_graphql("q");
        r.url = "http://x".into();
        r.variables = "{id: 7".into();
        assert!(r.wire(&Collection::default()).unwrap_err().contains("not valid JSON"));
    }

    #[test]
    fn the_environment_in_use_goes_over_the_collection_and_takes_script_values_back() {
        let mut c = Collection { variables: vec![Kv::new("base", "http://x"), Kv::new("v", "1")], ..Default::default() };
        let mut dev = Environment { name: "Dev".into(), variables: vec![Kv::new("base", "http://dev"), Kv { on: false, ..Kv::new("v", "off") }] };
        assert_eq!(c.resolved(None).variables, c.variables);
        assert_eq!(c.resolved(Some(&dev)).variables, vec![Kv::new("v", "1"), Kv::new("base", "http://dev")]);
        let Wire { url, .. } = Request { url: "{{base}}/u".into(), ..Request::new("r") }.wire(&c.resolved(Some(&dev))).unwrap();
        assert_eq!(url, "http://dev/u");
        c.take_back(Some(&mut dev), vec![Kv::new("v", "2"), Kv::new("base", "http://dev2"), Kv::new("token", "t")]);
        assert_eq!(c.variables, vec![Kv::new("base", "http://x"), Kv::new("v", "2")]);
        assert_eq!(dev.variables, vec![Kv::new("base", "http://dev2"), Kv { on: false, ..Kv::new("v", "off") }, Kv::new("token", "t")]);
    }

    #[test]
    fn dynamic_variables_fill_in_fresh_and_are_never_missing() {
        assert_eq!(iso(std::time::Duration::from_millis(1_765_613_109_123)), "2025-12-13T08:05:09.123Z");
        assert_eq!([7, 999, 1234, 9999, 12_345, 59_999, 65_000, 3_725_000].map(took), ["7 ms", "999 ms", "1.23 s", "9.99 s", "12.3 s", "59.9 s", "1 m 05 s", "62 m 05 s"]);
        assert_eq!([0, 850, 999, 1000, 420_500, 999_999, 1_000_000, 3_420_000, 4_000_123_456].map(took_ns), ["0 ns", "850 ns", "999 ns", "1 \u{b5}s", "420 \u{b5}s", "999 \u{b5}s", "1 ms", "3 ms", "4.00 s"]);
        assert_eq!(iso(std::time::Duration::ZERO), "1970-01-01T00:00:00.000Z");
        let (a, b) = (dynamic("$guid").unwrap(), dynamic("$guid").unwrap());
        assert!(a != b && a.len() == 36 && a.as_bytes()[14] == b'4', "{a}");
        assert!(dynamic("$randomInt").unwrap().parse::<u16>().unwrap() <= 1000);
        assert_eq!(dynamic("$nope"), None);
        let text = "{{$timestamp}} {{ $guid }} {{x}}";
        assert_eq!(unknown(text, &[]), vec!["x".to_owned()]);
        let filled = fill(text, &[]);
        assert!(filled.split(' ').next().unwrap().parse::<u64>().unwrap() > 1_700_000_000, "{filled}");
        assert!(filled.ends_with("{{x}}"));
    }

    #[test]
    fn params_follow_the_url_and_off_ones_stay_aside() {
        let mut r = Request { url: "{{base}}/users?page=1&q=ann#top".into(), ..Request::new("r") };
        assert_eq!(r.params(), vec![Kv::new("page", "1"), Kv::new("q", "ann")]);
        r.set_params(vec![Kv::new("page", "2"), Kv { on: false, ..Kv::new("q", "ann") }, Kv::new("sort", "")]);
        assert_eq!(r.url, "{{base}}/users?page=2&sort#top");
        assert_eq!(r.params().last(), Some(&Kv { on: false, ..Kv::new("q", "ann") }));
        r.set_params(vec![]);
        assert_eq!(r.url, "{{base}}/users#top");
    }

    #[test]
    fn the_wire_fills_variables_adds_auth_and_a_content_type() {
        let c = Collection { variables: vec![Kv::new("base", "http://x.test"), Kv::new("t", "abc")], auth: Auth::Bearer { token: "{{t}}".into() }, ..Default::default() };
        let r = Request { method: "POST".into(), url: "{{base}}/u".into(), headers: vec![Kv::new("Accept", "*/*"), Kv { on: false, ..Kv::new("X-Off", "1") }], body_mode: BodyMode::Json, body: "{}".into(), ..Request::new("r") };
        let Wire { url, headers, body, .. } = r.wire(&c).unwrap();
        assert_eq!(url, "http://x.test/u");
        assert_eq!(headers, vec![("Accept".into(), "*/*".into()), ("Authorization".into(), "Bearer abc".into()), ("Content-Type".into(), "application/json".into())]);
        assert_eq!(body, "{}");

        let form = Request { body_mode: BodyMode::Form, form: vec![Kv::new("user", "a b"), Kv::new("pw", "x&y")], auth: Auth::None, ..Request::new("f") };
        let Wire { headers, body, .. } = form.wire(&c).unwrap();
        assert_eq!(body, "user=a+b&pw=x%26y");
        assert_eq!(headers, vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())], "no auth sends none");

        let missing = Request { url: "{{nope}}/x".into(), ..Request::new("m") };
        assert!(missing.wire(&c).unwrap_err().contains("{{nope}}"));
    }

    #[test]
    fn variables_fill_in_and_unknown_ones_stay() {
        let vars = vec![("host".to_owned(), "api.example.com".to_owned())];
        assert_eq!(fill("https://{{host}}/{{ id }}", &vars), "https://api.example.com/{{ id }}");
        assert_eq!(fill("{{open", &vars), "{{open");
    }

    #[test]
    fn json_is_laid_out_in_its_order() {
        assert_eq!(beautify(r#"{"b":1,"a":[2]}"#).unwrap(), "{\n  \"b\": 1,\n  \"a\": [\n    2\n  ]\n}");
        assert_eq!(beautify("{name}"), None);
    }

    #[test]
    fn html_reads_indented() {
        let page = r#"<!doctype html><html lang="en"><head><title>Example Domain</title><meta name="viewport" content="x"><style>body{margin:0}a>b{}</style></head><body><div><h1>Hi</h1><p>Some text<br>more</p><p><a href="/x">Go</a></p></div></body></html>"#;
        let want = "<!doctype html>\n<html lang=\"en\">\n  <head>\n    <title>Example Domain</title>\n    <meta name=\"viewport\" content=\"x\">\n    <style>\n      body{margin:0}a>b{}\n    </style>\n  </head>\n  <body>\n    <div>\n      <h1>Hi</h1>\n      <p>\n        Some text\n        <br>\n        more\n      </p>\n      <p>\n        <a href=\"/x\">Go</a>\n      </p>\n    </div>\n  </body>\n</html>";
        assert_eq!(pretty(page), want);
        assert_eq!(pretty("<a><b/><c>1</c></a>"), "<a>\n  <b/>\n  <c>1</c>\n</a>");
        assert_eq!(pretty("plain"), "plain");
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"a"), "YQ==");
    }

    #[test]
    fn scripts_run_collection_then_folders_outermost_first_then_the_request() {
        let folder = |path: &[&str], pre: &str| Folder { path: path.iter().map(|p| p.to_string()).collect(), pre_script: pre.into(), post_script: format!("{pre}!") };
        let c = Collection { pre_script: "c".into(), post_script: "c!".into(), folders: vec![folder(&["A", "B"], "b"), folder(&["A"], "a"), folder(&["X"], "x")], ..Default::default() };
        let r = Request { folder: vec!["A".into(), "B".into()], pre_script: "r".into(), post_script: "r!".into(), ..Request::new("r") };
        assert_eq!(c.scripts(&r, false), ["c", "a", "b", "r"]);
        assert_eq!(c.scripts(&r, true), ["c!", "a!", "b!", "r!"]);
    }

    #[test]
    fn scripts_are_counted_and_dropped_and_credentials_found() {
        let mut r = Request::new("a");
        r.pre_script = "pm.sendRequest('http://x')".into();
        let mut c = Collection { post_script: "x".into(), folders: vec![Folder { path: vec!["f".into()], pre_script: " ".into(), post_script: "y".into() }], requests: vec![r], ..Default::default() };
        assert_eq!(c.script_places(), [1, 1, 1]);
        assert_eq!(c.script_count(), 3);
        assert_eq!(c.all_scripts(), ["x", "y", "pm.sendRequest('http://x')"], "every script, the blank one left out");
        c.drop_scripts();
        assert!(c.all_scripts().is_empty());
        assert_eq!(c.script_count(), 0);
        assert!(!c.has_credentials());
        c.requests[0].auth = Auth::Basic { username: String::new(), password: "p".into() };
        assert!(c.has_credentials());
        c.requests[0].auth = Auth::Bearer { token: String::new() };
        assert!(!c.has_credentials());
        c.variables = vec![Kv::new("token", "t")];
        assert!(c.has_credentials());
    }

    #[test]
    fn form_data_and_a_file_go_as_a_payload_with_variables_filled() {
        let c = Collection { variables: vec![Kv::new("who", "ann")], ..Collection::default() };
        let r = Request { method: "POST".into(), url: "http://h/up".into(), body_mode: BodyMode::Multipart, form_data: vec![Kv::new("name", "{{who}}"), Kv { on: false, ..Kv::new("off", "x") }], files: vec![Kv::new("doc", "/tmp/a.pdf")], auth: Auth::None, ..Request::new("u") };
        let w = r.wire(&c).unwrap();
        assert_eq!(w.payload, Some(Payload::Parts(vec![("name".into(), "ann".into(), false), ("doc".into(), "/tmp/a.pdf".into(), true)])));
        assert!(w.body.is_empty() && !w.headers.iter().any(|(n, _)| n == "Content-Type"));
        let missing = Request { form_data: vec![Kv::new("k", "{{nope}}")], ..r.clone() };
        assert!(missing.wire(&c).unwrap_err().contains("{{nope}}"));
        let binary = Request { body_mode: BodyMode::File, ..r.clone() };
        assert!(binary.wire(&c).unwrap_err().starts_with("Choose a file"));
        assert_eq!(Request { file: "/tmp/b.bin".into(), ..binary }.wire(&c).unwrap().payload, Some(Payload::File("/tmp/b.bin".into())));
    }
}
