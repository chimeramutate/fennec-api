//! Kafka's protocol over one TCP connection: logging in with SASL PLAIN, producing records and
//! consuming topics from a partition's latest or first offset.
//!
//! The versions asked for (Produce 3, Fetch 4, ListOffsets 1, Metadata 4, SaslHandshake 1,
//! SaslAuthenticate 0) are ones every broker from Kafka 1.0 to 4.x takes.
// ponytail: one connection, to the broker given; a partition led by another broker answers
// NOT_LEADER_OR_FOLLOWER, said as such. A connection a leader would be the upgrade.
// ponytail: compressed batches are named, not read; gzip, snappy, lz4 and zstd decoders would be.

use std::collections::HashMap;

/// The TCP address for a broker's: kafka://host[:9092] or host:port as tcp://, kafkas:// or
/// ssl://host[:9093] as tls://.
pub fn address(url: &str) -> String {
    let url = url.trim();
    let (tls, rest) = match url.split_once("://") {
        Some((s, rest)) => (s.eq_ignore_ascii_case("kafkas") || s.eq_ignore_ascii_case("ssl") || s.eq_ignore_ascii_case("tls"), rest),
        None => (false, url),
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let has_port = host.rsplit_once(':').is_some_and(|(h, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (!h.starts_with('[') || h.ends_with(']')));
    let port = if has_port { "" } else if tls { ":9093" } else { ":9092" };
    format!("{}://{host}{port}", if tls { "tls" } else { "tcp" })
}

const PRODUCE: i16 = 0;
const FETCH: i16 = 1;
const LIST_OFFSETS: i16 = 2;
const METADATA: i16 = 3;
const SASL_HANDSHAKE: i16 = 17;
const SASL_AUTHENTICATE: i16 = 36;

/// What a broker's error code means, by its name in Kafka's docs.
fn error(code: i16) -> String {
    let name = match code {
        1 => "OFFSET_OUT_OF_RANGE",
        2 => "CORRUPT_MESSAGE",
        3 => "UNKNOWN_TOPIC_OR_PARTITION: no such topic or partition",
        5 => "LEADER_NOT_AVAILABLE",
        6 => "NOT_LEADER_OR_FOLLOWER: another broker leads this partition; connect to that one",
        7 => "REQUEST_TIMED_OUT",
        10 => "MESSAGE_TOO_LARGE",
        17 => "INVALID_TOPIC_EXCEPTION",
        19 => "NOT_ENOUGH_REPLICAS",
        29 => "TOPIC_AUTHORIZATION_FAILED",
        31 => "CLUSTER_AUTHORIZATION_FAILED",
        33 => "UNSUPPORTED_SASL_MECHANISM: the broker does not take PLAIN",
        34 => "ILLEGAL_SASL_STATE",
        35 => "UNSUPPORTED_VERSION",
        58 => "SASL_AUTHENTICATION_FAILED: wrong user name or password",
        87 => "INVALID_RECORD",
        _ => return format!("error {code}"),
    };
    format!("{name} ({code})")
}

fn string(s: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(&(s.len() as i16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn bytes(b: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(b.len() as i32).to_be_bytes());
    out.extend_from_slice(b);
}

fn varint(v: i64, out: &mut Vec<u8>) {
    let mut z = ((v << 1) ^ (v >> 63)) as u64;
    while z >= 0x80 {
        out.push((z as u8) | 0x80);
        z >>= 7;
    }
    out.push(z as u8);
}

/// A varint's bytes, then the bytes themselves; none is -1.
fn var_bytes(b: Option<&[u8]>, out: &mut Vec<u8>) {
    match b {
        Some(b) => {
            varint(b.len() as i64, out);
            out.extend_from_slice(b);
        }
        None => varint(-1, out),
    }
}

/// CRC-32C (Castagnoli), as a record batch is checked with.
fn crc32c(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0x82F6_3B78 } else { crc >> 1 };
        }
    }
    !crc
}

/// Kafka's murmur2, as its own producers pick a key's partition with.
fn murmur2(data: &[u8]) -> i32 {
    const M: u32 = 0x5bd1_e995;
    let mut h: u32 = 0x9747_b28c ^ data.len() as u32;
    let chunks = data.chunks_exact(4);
    let rest = chunks.remainder();
    for c in chunks {
        let mut k = u32::from_le_bytes([c[0], c[1], c[2], c[3]]).wrapping_mul(M);
        k ^= k >> 24;
        h = h.wrapping_mul(M) ^ k.wrapping_mul(M);
    }
    if rest.len() >= 3 {
        h ^= u32::from(rest[2]) << 16;
    }
    if rest.len() >= 2 {
        h ^= u32::from(rest[1]) << 8;
    }
    if !rest.is_empty() {
        h ^= u32::from(rest[0]);
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    (h ^ (h >> 15)) as i32
}

/// A key's partition among `count`, as Kafka's default partitioner picks it.
pub fn partition_of(key: &[u8], count: usize) -> i32 {
    ((murmur2(key) & 0x7fff_ffff) as usize % count.max(1)) as i32
}

/// One record in a batch of its own, magic 2, uncompressed.
fn batch(key: Option<&[u8]>, value: &[u8], headers: &[(String, String)], now_ms: i64) -> Vec<u8> {
    let mut record = vec![0u8];
    varint(0, &mut record);
    varint(0, &mut record);
    var_bytes(key, &mut record);
    var_bytes(Some(value), &mut record);
    varint(headers.len() as i64, &mut record);
    for (k, v) in headers {
        var_bytes(Some(k.as_bytes()), &mut record);
        var_bytes(Some(v.as_bytes()), &mut record);
    }
    // From the attributes on: what the CRC covers.
    let mut tail = 0i16.to_be_bytes().to_vec();
    tail.extend_from_slice(&0i32.to_be_bytes());
    tail.extend_from_slice(&now_ms.to_be_bytes());
    tail.extend_from_slice(&now_ms.to_be_bytes());
    tail.extend_from_slice(&(-1i64).to_be_bytes());
    tail.extend_from_slice(&(-1i16).to_be_bytes());
    tail.extend_from_slice(&(-1i32).to_be_bytes());
    tail.extend_from_slice(&1i32.to_be_bytes());
    varint(record.len() as i64, &mut tail);
    tail.extend_from_slice(&record);
    let mut out = 0i64.to_be_bytes().to_vec();
    out.extend_from_slice(&((4 + 1 + 4 + tail.len()) as i32).to_be_bytes());
    out.extend_from_slice(&(-1i32).to_be_bytes());
    out.push(2);
    out.extend_from_slice(&crc32c(&tail).to_be_bytes());
    out.extend_from_slice(&tail);
    out
}

/// Reads a broker's answer in order; short reads give zeros, never a panic.
struct Read<'a>(&'a [u8]);

impl<'a> Read<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let n = n.min(self.0.len());
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn i8(&mut self) -> i8 {
        self.take(1).first().map_or(0, |b| *b as i8)
    }
    fn i16(&mut self) -> i16 {
        let b = self.take(2);
        if b.len() == 2 { i16::from_be_bytes([b[0], b[1]]) } else { 0 }
    }
    fn i32(&mut self) -> i32 {
        let b = self.take(4);
        if b.len() == 4 { i32::from_be_bytes([b[0], b[1], b[2], b[3]]) } else { 0 }
    }
    fn i64(&mut self) -> i64 {
        let b = self.take(8);
        if b.len() == 8 { i64::from_be_bytes(b.try_into().unwrap_or_default()) } else { 0 }
    }
    fn string(&mut self) -> String {
        let n = self.i16();
        if n < 0 { String::new() } else { String::from_utf8_lossy(self.take(n as usize)).into_owned() }
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.i32();
        (n >= 0).then(|| self.take(n as usize))
    }
    /// An array's length; null as none.
    fn len(&mut self) -> usize {
        self.i32().max(0) as usize
    }
    fn varint(&mut self) -> i64 {
        let (mut z, mut shift) = (0u64, 0);
        while let Some(&b) = self.take(1).first() {
            z |= u64::from(b & 0x7f) << shift;
            shift += 7;
            if b & 0x80 == 0 || shift > 63 {
                break;
            }
        }
        ((z >> 1) as i64) ^ -((z & 1) as i64)
    }
    fn var_bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.varint();
        (n >= 0).then(|| self.take(n as usize))
    }
}

/// A record a fetch brought.
#[derive(Debug, PartialEq)]
pub struct Record {
    pub offset: i64,
    pub key: Option<String>,
    pub value: String,
    pub headers: Vec<(String, String)>,
}

/// The records of a fetch's record set from `from` on, and the offset to fetch next; a batch
/// it cannot read is said as an error and stepped over.
fn records(set: &[u8], from: i64) -> (Vec<Record>, i64, Vec<String>) {
    let (mut out, mut next, mut errors) = (Vec::new(), from, Vec::new());
    let mut r = Read(set);
    while r.0.len() >= 12 {
        let base = i64::from_be_bytes(r.0[..8].try_into().unwrap_or_default());
        let size = i32::from_be_bytes(r.0[8..12].try_into().unwrap_or_default()).max(0) as usize;
        // The last batch may come cut short: it comes whole on the next fetch.
        if r.0.len() < 12 + size {
            break;
        }
        r.take(12);
        let mut b = Read(r.take(size));
        b.i32();
        let magic = b.i8();
        b.take(4);
        let attributes = b.i16();
        let last = b.i32();
        b.take(8 + 8 + 8 + 2 + 4);
        let count = b.i32().max(0);
        let end = base + i64::from(last) + 1;
        if magic != 2 {
            errors.push(format!("Offsets {base} to {}: an old record format (magic {magic}), not shown", end - 1));
        } else if attributes & 0x07 != 0 {
            let codec = ["", "gzip", "snappy", "lz4", "zstd"].get((attributes & 0x07) as usize).copied().unwrap_or("an unknown codec");
            errors.push(format!("Offsets {base} to {}: compressed with {codec}, which Portix does not read yet", end - 1));
        } else if attributes & 0x20 == 0 {
            // Not a control batch, as a transaction's markers are.
            for _ in 0..count {
                let len = b.varint().max(0) as usize;
                let mut one = Read(b.take(len));
                one.i8();
                one.varint();
                let offset = base + one.varint();
                let key = one.var_bytes().map(|k| String::from_utf8_lossy(k).into_owned());
                let value = one.var_bytes().map(|v| String::from_utf8_lossy(v).into_owned()).unwrap_or_default();
                let headers = (0..one.varint().max(0)).map(|_| (one.var_bytes().map(|k| String::from_utf8_lossy(k).into_owned()).unwrap_or_default(), one.var_bytes().map(|v| String::from_utf8_lossy(v).into_owned()).unwrap_or_default())).collect();
                if offset >= from {
                    out.push(Record { offset, key, value, headers });
                }
            }
        }
        next = next.max(end);
    }
    (out, next, errors)
}

/// What the session tells the page.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// A line to show: "open", "event", "ack" or "error", and its text.
    Line(&'static str, String),
    /// A login the broker refused: the connection is of no more use.
    Ended,
}

/// A record waiting for its topic's partitions, to pick one by its key.
struct Waiting {
    topic: String,
    key: Option<Vec<u8>>,
    value: Vec<u8>,
    headers: Vec<(String, String)>,
    acks: bool,
    now_ms: i64,
}

enum Pending {
    Handshake,
    Login,
    /// The cluster's brokers, on connecting.
    Hello,
    /// Topics' partitions: to consume from, or for records waiting.
    Topics { consume: bool },
    Offsets,
    Fetch,
    Produce { topic: String, partition: i32 },
}

/// One connection to a broker, as it goes.
pub struct Session {
    login: Option<(String, String)>,
    /// What came that is not a whole answer yet.
    buf: Vec<u8>,
    next_id: i32,
    pending: Vec<(i32, Pending)>,
    ready: bool,
    /// Consume from a partition's first offset, not its latest.
    pub from_start: bool,
    /// Topics asked to consume from, and not yet.
    wanted: Vec<String>,
    /// (topic, partition, next offset) being consumed.
    consuming: Vec<(String, i32, i64)>,
    fetching: bool,
    /// Each topic's partition count, as the broker said.
    partitions: HashMap<String, usize>,
    waiting: Vec<Waiting>,
    /// For a record without a key or a partition: the next partition in turn.
    turn: usize,
    /// Topics to ask for again, as the broker had no leader yet for a new one: which, whether
    /// to consume from them, and since when.
    again: Option<(Vec<String>, bool, std::time::Instant)>,
    retries: u8,
}

impl Session {
    /// A session, and what to send as soon as the connection is up.
    pub fn new(login: Option<(String, String)>, topics: Vec<String>, from_start: bool) -> (Session, Vec<u8>) {
        let mut s = Session { login, buf: Vec::new(), next_id: 1, pending: Vec::new(), ready: false, from_start, wanted: topics, consuming: Vec::new(), fetching: false, partitions: HashMap::new(), waiting: Vec::new(), turn: 0, again: None, retries: 0 };
        let hello = if s.login.is_some() {
            let mut b = Vec::new();
            string("PLAIN", &mut b);
            s.request(SASL_HANDSHAKE, 1, &b, Pending::Handshake)
        } else {
            s.metadata(&[], false, Pending::Hello)
        };
        (s, hello)
    }

    pub fn is_open(&self) -> bool {
        self.ready
    }

    pub fn consuming(&self) -> bool {
        !self.consuming.is_empty() || !self.wanted.is_empty()
    }

    fn request(&mut self, key: i16, version: i16, body: &[u8], then: Pending) -> Vec<u8> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let mut m = key.to_be_bytes().to_vec();
        m.extend_from_slice(&version.to_be_bytes());
        m.extend_from_slice(&id.to_be_bytes());
        string("portix", &mut m);
        m.extend_from_slice(body);
        let mut out = (m.len() as i32).to_be_bytes().to_vec();
        out.extend(m);
        // acks=0 is not answered: nothing to wait for.
        if !matches!(then, Pending::Produce { partition: -1, .. }) {
            self.pending.push((id, then));
        }
        out
    }

    fn metadata(&mut self, topics: &[String], create: bool, then: Pending) -> Vec<u8> {
        let mut b = (topics.len() as i32).to_be_bytes().to_vec();
        topics.iter().for_each(|t| string(t, &mut b));
        b.push(u8::from(create));
        self.request(METADATA, 4, &b, then)
    }

    /// Consumes from `topics` not consumed from yet; once connected, or as soon as it is.
    pub fn consume(&mut self, topics: &[String]) -> Vec<u8> {
        for t in topics {
            if !self.wanted.contains(t) && !self.consuming.iter().any(|(c, ..)| c == t) {
                self.wanted.push(t.clone());
            }
        }
        if !self.ready || self.wanted.is_empty() {
            return Vec::new();
        }
        let wanted = std::mem::take(&mut self.wanted);
        self.metadata(&wanted, false, Pending::Topics { consume: true })
    }

    /// Sends a record to `topic`: to `partition`, or with none to its key's, or the next in turn.
    /// Without `acks` the broker does not answer.
    #[allow(clippy::too_many_arguments)]
    pub fn produce(&mut self, topic: &str, key: Option<&[u8]>, partition: Option<i32>, value: &[u8], headers: &[(String, String)], acks: bool, now_ms: i64) -> Vec<u8> {
        let w = Waiting { topic: topic.into(), key: key.map(<[u8]>::to_vec), value: value.into(), headers: headers.to_vec(), acks, now_ms };
        match (partition, self.partitions.get(topic)) {
            (Some(p), _) => self.send(&w, p),
            (None, Some(&n)) => {
                let p = self.pick(w.key.as_deref(), n);
                self.send(&w, p)
            }
            (None, None) => {
                self.waiting.push(w);
                // The broker makes the topic if it may, as a producer's metadata asks it to.
                self.metadata(&[topic.to_owned()], true, Pending::Topics { consume: false })
            }
        }
    }

    fn pick(&mut self, key: Option<&[u8]>, n: usize) -> i32 {
        match key {
            Some(k) => partition_of(k, n),
            None => {
                self.turn = self.turn.wrapping_add(1);
                (self.turn % n.max(1)) as i32
            }
        }
    }

    fn send(&mut self, w: &Waiting, partition: i32) -> Vec<u8> {
        let mut b = (-1i16).to_be_bytes().to_vec();
        b.extend_from_slice(&(if w.acks { -1i16 } else { 0 }).to_be_bytes());
        b.extend_from_slice(&30_000i32.to_be_bytes());
        b.extend_from_slice(&1i32.to_be_bytes());
        string(&w.topic, &mut b);
        b.extend_from_slice(&1i32.to_be_bytes());
        b.extend_from_slice(&partition.to_be_bytes());
        bytes(&batch(w.key.as_deref(), &w.value, &w.headers, w.now_ms), &mut b);
        let then = Pending::Produce { topic: w.topic.clone(), partition: if w.acks { partition } else { -1 } };
        self.request(PRODUCE, 3, &b, then)
    }

    fn fetch(&mut self) -> Vec<u8> {
        if self.fetching || self.consuming.is_empty() {
            return Vec::new();
        }
        self.fetching = true;
        let mut b = (-1i32).to_be_bytes().to_vec();
        // Waits up to half a second for something to come; up to 1 MB a partition, 4 MB in all.
        b.extend_from_slice(&500i32.to_be_bytes());
        b.extend_from_slice(&1i32.to_be_bytes());
        b.extend_from_slice(&4_194_304i32.to_be_bytes());
        b.push(0);
        let mut topics: Vec<(&str, Vec<(i32, i64)>)> = Vec::new();
        for (t, p, o) in &self.consuming {
            match topics.iter_mut().find(|(n, _)| n == t) {
                Some((_, ps)) => ps.push((*p, *o)),
                None => topics.push((t, vec![(*p, *o)])),
            }
        }
        b.extend_from_slice(&(topics.len() as i32).to_be_bytes());
        for (t, ps) in topics {
            string(t, &mut b);
            b.extend_from_slice(&(ps.len() as i32).to_be_bytes());
            for (p, o) in ps {
                b.extend_from_slice(&p.to_be_bytes());
                b.extend_from_slice(&o.to_be_bytes());
                b.extend_from_slice(&1_048_576i32.to_be_bytes());
            }
        }
        self.request(FETCH, 4, &b, Pending::Fetch)
    }

    /// What is due to go now: topics asked for again 200 ms after the broker had no leader for them.
    pub fn tick(&mut self) -> Vec<u8> {
        match self.again.take() {
            Some((topics, consume, since)) if since.elapsed().as_millis() >= 200 => self.metadata(&topics, !consume, Pending::Topics { consume }),
            kept => {
                self.again = kept;
                Vec::new()
            }
        }
    }

    /// Takes the broker's bytes: what to send back, and what to show.
    pub fn feed(&mut self, got: &[u8]) -> (Vec<u8>, Vec<Event>) {
        self.buf.extend_from_slice(got);
        let (mut out, mut events) = (Vec::new(), Vec::new());
        while self.buf.len() >= 4 {
            let size = i32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]).max(0) as usize;
            if self.buf.len() < 4 + size {
                break;
            }
            let answer: Vec<u8> = self.buf[4..4 + size].to_vec();
            self.buf.drain(..4 + size);
            let mut r = Read(&answer);
            let id = r.i32();
            let Some(at) = self.pending.iter().position(|(i, _)| *i == id) else { continue };
            let (_, then) = self.pending.remove(at);
            self.answer(then, r, &mut out, &mut events);
        }
        (out, events)
    }

    fn answer(&mut self, then: Pending, mut r: Read, out: &mut Vec<u8>, events: &mut Vec<Event>) {
        match then {
            Pending::Handshake => {
                let code = r.i16();
                if code != 0 {
                    events.push(Event::Line("error", format!("The broker refused to log in: {}", error(code))));
                    events.push(Event::Ended);
                    return;
                }
                let (user, password) = self.login.clone().unwrap_or_default();
                let mut b = Vec::new();
                bytes(format!("\0{user}\0{password}").as_bytes(), &mut b);
                out.extend(self.request(SASL_AUTHENTICATE, 0, &b, Pending::Login));
            }
            Pending::Login => {
                let code = r.i16();
                let message = r.string();
                if code != 0 {
                    let why = if message.is_empty() { error(code) } else { format!("{}. The broker says: {message}", error(code)) };
                    events.push(Event::Line("error", format!("The broker refused the login: {why}")));
                    events.push(Event::Ended);
                    return;
                }
                out.extend(self.metadata(&[], false, Pending::Hello));
            }
            Pending::Hello => {
                r.i32();
                let brokers: Vec<String> = (0..r.len())
                    .map(|_| {
                        r.i32();
                        let host = r.string();
                        let port = r.i32();
                        r.string();
                        format!("{host}:{port}")
                    })
                    .collect();
                let cluster = r.string();
                self.ready = true;
                let of = if cluster.is_empty() { String::new() } else { format!(" {cluster}") };
                let many = if brokers.len() == 1 { "1 broker".to_owned() } else { format!("{} brokers", brokers.len()) };
                events.push(Event::Line("open", format!("Connected to the cluster{of}: {many}, {}", brokers.join(", "))));
                out.extend(self.consume(&[]));
            }
            Pending::Topics { consume } => {
                r.i32();
                for _ in 0..r.len() {
                    r.i32();
                    r.string();
                    r.i32();
                    r.string();
                }
                r.string();
                r.i32();
                let mut found: Vec<(String, i16, Vec<i32>)> = Vec::new();
                for _ in 0..r.len() {
                    let code = r.i16();
                    let name = r.string();
                    r.i8();
                    let ps = (0..r.len())
                        .map(|_| {
                            r.i16();
                            let p = r.i32();
                            r.i32();
                            (0..r.len()).for_each(|_| _ = r.i32());
                            (0..r.len()).for_each(|_| _ = r.i32());
                            p
                        })
                        .collect();
                    found.push((name, code, ps));
                }
                // A topic just made has no leader for a moment, and one being made for a
                // produce is unknown till it is (KRaft): asked again by `tick`, for up to 4 s.
                let later = |code: i16| code == 5 || (code == 3 && !consume);
                if found.iter().any(|(_, code, _)| later(*code)) && self.retries < 20 {
                    self.retries += 1;
                    let again: Vec<String> = found.iter().filter(|(_, c, _)| later(*c)).map(|(n, ..)| n.clone()).collect();
                    self.again = Some((again, consume, std::time::Instant::now()));
                    found.retain(|(_, c, _)| !later(*c));
                } else {
                    self.retries = 0;
                }
                let mut offsets: Vec<(String, Vec<i32>)> = Vec::new();
                for (name, code, ps) in found {
                    if code != 0 || ps.is_empty() {
                        let why = if code == 0 { "it has no partitions".to_owned() } else { error(code) };
                        events.push(Event::Line("error", format!("{name}: {why}")));
                        self.waiting.retain(|w| w.topic != name);
                        continue;
                    }
                    self.partitions.insert(name.clone(), ps.len());
                    if consume {
                        offsets.push((name.clone(), ps));
                    }
                    for w in std::mem::take(&mut self.waiting) {
                        if w.topic == name {
                            let p = self.pick(w.key.as_deref(), self.partitions[&name]);
                            out.extend(self.send(&w, p));
                        } else {
                            self.waiting.push(w);
                        }
                    }
                }
                if !offsets.is_empty() {
                    // Each partition's latest offset (-1), or its first (-2).
                    let mut b = (-1i32).to_be_bytes().to_vec();
                    b.extend_from_slice(&(offsets.len() as i32).to_be_bytes());
                    for (t, ps) in &offsets {
                        string(t, &mut b);
                        b.extend_from_slice(&(ps.len() as i32).to_be_bytes());
                        for p in ps {
                            b.extend_from_slice(&p.to_be_bytes());
                            b.extend_from_slice(&(if self.from_start { -2i64 } else { -1 }).to_be_bytes());
                        }
                    }
                    out.extend(self.request(LIST_OFFSETS, 1, &b, Pending::Offsets));
                }
            }
            Pending::Offsets => {
                let mut started: Vec<(String, usize)> = Vec::new();
                for _ in 0..r.len() {
                    let topic = r.string();
                    for _ in 0..r.len() {
                        let p = r.i32();
                        let code = r.i16();
                        r.i64();
                        let offset = r.i64();
                        if code != 0 {
                            events.push(Event::Line("error", format!("{topic}/{p}: {}", error(code))));
                            continue;
                        }
                        self.consuming.push((topic.clone(), p, offset));
                        match started.iter_mut().find(|(t, _)| *t == topic) {
                            Some((_, n)) => *n += 1,
                            None => started.push((topic.clone(), 1)),
                        }
                    }
                }
                for (t, n) in started {
                    let from = if self.from_start { "the start" } else { "now on" };
                    events.push(Event::Line("open", format!("Consuming from {t}, {n} partition{}, from {from}", if n == 1 { "" } else { "s" })));
                }
                out.extend(self.fetch());
            }
            Pending::Fetch => {
                self.fetching = false;
                r.i32();
                for _ in 0..r.len() {
                    let topic = r.string();
                    for _ in 0..r.len() {
                        let p = r.i32();
                        let code = r.i16();
                        r.i64();
                        r.i64();
                        for _ in 0..r.i32().max(0) {
                            r.i64();
                            r.i64();
                        }
                        let set = r.bytes().unwrap_or_default();
                        let Some(at) = self.consuming.iter().position(|(t, q, _)| *t == topic && *q == p) else { continue };
                        if code != 0 {
                            events.push(Event::Line("error", format!("{topic}/{p}: {}; not consumed from any more", error(code))));
                            self.consuming.remove(at);
                            continue;
                        }
                        let (got, next, errors) = records(set, self.consuming[at].2);
                        self.consuming[at].2 = next;
                        for e in errors {
                            events.push(Event::Line("error", format!("{topic}/{p}: {e}")));
                        }
                        for rec in got {
                            let key = rec.key.map_or(String::new(), |k| format!(" key {k}"));
                            let headers = if rec.headers.is_empty() { String::new() } else { format!(" ({})", rec.headers.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(", ")) };
                            events.push(Event::Line("event", format!("{topic}/{p} #{}{key}{headers}: {}", rec.offset, rec.value)));
                        }
                    }
                }
                out.extend(self.fetch());
            }
            Pending::Produce { topic, partition } => {
                for _ in 0..r.len() {
                    r.string();
                    for _ in 0..r.len() {
                        let p = r.i32();
                        let code = r.i16();
                        let offset = r.i64();
                        r.i64();
                        events.push(if code == 0 { Event::Line("ack", format!("{topic}/{p} has it at offset {offset}")) } else { Event::Line("error", format!("{topic}/{partition}: {}", error(code))) });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address("kafka://localhost"), "tcp://localhost:9092");
        assert_eq!(address("localhost:29092"), "tcp://localhost:29092");
        assert_eq!(address("kafkas://broker.example.com"), "tls://broker.example.com:9093");
        assert_eq!(address("ssl://b:9094/x"), "tls://b:9094");
    }

    #[test]
    fn checksums_and_partitions_match_kafkas() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        // Kafka's UtilsTest.testMurmur2.
        assert_eq!(murmur2(b"21"), -973_932_308);
        assert_eq!(murmur2(b"foobar"), -790_332_482);
        assert_eq!(murmur2(b"a-little-bit-long-string"), -985_981_536);
        assert_eq!(murmur2(b"a-little-bit-longer-string"), -1_486_304_829);
        assert_eq!(murmur2(b"lkjh234lh9fiuh90y23oiuhsafujhadof229phr9h19h89h8"), -58_897_971);
        assert_eq!(murmur2(b"abc"), 479_470_107);
    }

    #[test]
    fn a_batch_reads_back_as_its_record() {
        let b = batch(Some(b"k1"), b"{\"a\":1}", &[("trace".into(), "x".into())], 1_700_000_000_000);
        // The CRC covers what follows it.
        assert_eq!(u32::from_be_bytes(b[17..21].try_into().unwrap()), crc32c(&b[21..]));
        let mut set = b.clone();
        // A second batch at offset 1, cut short: left for the next fetch.
        let mut two = b.clone();
        two[..8].copy_from_slice(&1i64.to_be_bytes());
        set.extend_from_slice(&two[..20]);
        let (got, next, errors) = records(&set, 0);
        assert_eq!(got, [Record { offset: 0, key: Some("k1".into()), value: "{\"a\":1}".into(), headers: vec![("trace".into(), "x".into())] }]);
        assert_eq!((next, errors.len()), (1, 0));
        // Records before the offset asked for are not shown again.
        assert!(records(&b, 1).0.is_empty());
    }

    /// An answer from the broker to request `id`.
    fn answer(id: i32, body: &[u8]) -> Vec<u8> {
        let mut m = id.to_be_bytes().to_vec();
        m.extend_from_slice(body);
        let mut out = (m.len() as i32).to_be_bytes().to_vec();
        out.extend(m);
        out
    }

    #[test]
    fn logs_in_consumes_and_produces() {
        let (mut s, hello) = Session::new(Some(("alice".into(), "secret".into())), vec!["orders".into()], true);
        // SaslHandshake v1, PLAIN.
        assert_eq!(&hello[4..8], &[0, 17, 0, 1]);
        let (out, _) = s.feed(&answer(1, &[0, 0, 0, 0, 0, 1, 0, 5, b'P', b'L', b'A', b'I', b'N']));
        assert_eq!(&out[4..8], &[0, 36, 0, 0]);
        assert!(out.windows(13).any(|w| w == b"\0alice\0secret"));
        // Logged in, then the cluster's brokers.
        let (out, _) = s.feed(&answer(2, &[0, 0, 0xFF, 0xFF, 0, 0, 0, 0]));
        assert_eq!(&out[4..8], &[0, 3, 0, 4]);
        let mut m = 0i32.to_be_bytes().to_vec();
        m.extend_from_slice(&1i32.to_be_bytes());
        m.extend_from_slice(&1i32.to_be_bytes());
        string("localhost", &mut m);
        m.extend_from_slice(&9092i32.to_be_bytes());
        m.extend_from_slice(&(-1i16).to_be_bytes());
        string("c1", &mut m);
        m.extend_from_slice(&1i32.to_be_bytes());
        m.extend_from_slice(&0i32.to_be_bytes());
        let (out, events) = s.feed(&answer(3, &m));
        assert!(s.is_open());
        assert_eq!(events, [Event::Line("open", "Connected to the cluster c1: 1 broker, localhost:9092".into())]);
        // Then the topic to consume from.
        assert_eq!(&out[4..8], &[0, 3, 0, 4]);
        let mut t = 0i32.to_be_bytes().to_vec();
        t.extend_from_slice(&0i32.to_be_bytes());
        t.extend_from_slice(&(-1i16).to_be_bytes());
        t.extend_from_slice(&1i32.to_be_bytes());
        t.extend_from_slice(&1i32.to_be_bytes());
        t.extend_from_slice(&0i16.to_be_bytes());
        string("orders", &mut t);
        t.push(0);
        t.extend_from_slice(&1i32.to_be_bytes());
        t.extend_from_slice(&0i16.to_be_bytes());
        t.extend_from_slice(&0i32.to_be_bytes());
        t.extend_from_slice(&1i32.to_be_bytes());
        t.extend_from_slice(&0i32.to_be_bytes());
        t.extend_from_slice(&0i32.to_be_bytes());
        let (out, _) = s.feed(&answer(4, &t));
        // ListOffsets v1, from the start (-2).
        assert_eq!(&out[4..8], &[0, 2, 0, 1]);
        assert!(out.ends_with(&(-2i64).to_be_bytes()));
        let mut o = 1i32.to_be_bytes().to_vec();
        string("orders", &mut o);
        o.extend_from_slice(&1i32.to_be_bytes());
        o.extend_from_slice(&0i32.to_be_bytes());
        o.extend_from_slice(&0i16.to_be_bytes());
        o.extend_from_slice(&(-1i64).to_be_bytes());
        o.extend_from_slice(&5i64.to_be_bytes());
        let (out, events) = s.feed(&answer(5, &o));
        assert_eq!(events, [Event::Line("open", "Consuming from orders, 1 partition, from the start".into())]);
        // Fetch v4 from offset 5.
        assert_eq!(&out[4..8], &[0, 1, 0, 4]);
        assert!(out.windows(8).any(|w| w == 5i64.to_be_bytes()));
        // A record comes; the next fetch goes from after it.
        let mut rec = batch(None, b"hi", &[], 0);
        rec[..8].copy_from_slice(&5i64.to_be_bytes());
        let mut f = 0i32.to_be_bytes().to_vec();
        f.extend_from_slice(&1i32.to_be_bytes());
        string("orders", &mut f);
        f.extend_from_slice(&1i32.to_be_bytes());
        f.extend_from_slice(&0i32.to_be_bytes());
        f.extend_from_slice(&0i16.to_be_bytes());
        f.extend_from_slice(&6i64.to_be_bytes());
        f.extend_from_slice(&6i64.to_be_bytes());
        f.extend_from_slice(&0i32.to_be_bytes());
        bytes(&rec, &mut f);
        let (out, events) = s.feed(&answer(6, &f));
        assert_eq!(events, [Event::Line("event", "orders/0 #5: hi".into())]);
        assert!(out.windows(8).any(|w| w == 6i64.to_be_bytes()));
        // A known topic's record with a key goes at once, to the key's partition.
        let out = s.produce("orders", Some(b"k"), None, b"v", &[], true, 0);
        assert_eq!(&out[4..8], &[0, 0, 0, 3]);
        let mut p = 1i32.to_be_bytes().to_vec();
        string("orders", &mut p);
        p.extend_from_slice(&1i32.to_be_bytes());
        p.extend_from_slice(&0i32.to_be_bytes());
        p.extend_from_slice(&0i16.to_be_bytes());
        p.extend_from_slice(&7i64.to_be_bytes());
        p.extend_from_slice(&(-1i64).to_be_bytes());
        p.extend_from_slice(&0i32.to_be_bytes());
        let (_, events) = s.feed(&answer(8, &p));
        assert_eq!(events, [Event::Line("ack", "orders/0 has it at offset 7".into())]);
        // Without acks nothing is waited for.
        s.produce("orders", None, Some(0), b"v", &[], false, 0);
        assert!(!s.pending.iter().any(|(_, p)| matches!(p, Pending::Produce { .. })));
        // A topic being made for a produce is unknown at first: asked again, not an error.
        let out = s.produce("new", None, None, b"v", &[], true, 0);
        assert_eq!(&out[4..8], &[0, 3, 0, 4]);
        let mut n = 0i32.to_be_bytes().to_vec();
        n.extend_from_slice(&0i32.to_be_bytes());
        n.extend_from_slice(&(-1i16).to_be_bytes());
        n.extend_from_slice(&1i32.to_be_bytes());
        n.extend_from_slice(&1i32.to_be_bytes());
        n.extend_from_slice(&3i16.to_be_bytes());
        string("new", &mut n);
        n.push(0);
        n.extend_from_slice(&0i32.to_be_bytes());
        let (_, events) = s.feed(&answer(10, &n));
        assert!(events.is_empty());
        assert!(s.again.as_ref().is_some_and(|(t, consume, _)| t == &["new".to_owned()] && !consume));
    }

    #[test]
    fn a_refused_login_ends_it() {
        let (mut s, _) = Session::new(Some(("a".into(), "b".into())), vec![], false);
        s.feed(&answer(1, &[0, 0, 0, 0, 0, 1, 0, 5, b'P', b'L', b'A', b'I', b'N']));
        let mut b = 58i16.to_be_bytes().to_vec();
        string("Authentication failed: Invalid username or password", &mut b);
        b.extend_from_slice(&0i32.to_be_bytes());
        let (_, events) = s.feed(&answer(2, &b));
        assert_eq!(events, [Event::Line("error", "The broker refused the login: SASL_AUTHENTICATION_FAILED: wrong user name or password (58). The broker says: Authentication failed: Invalid username or password".into()), Event::Ended]);
    }
}
