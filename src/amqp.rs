//! AMQP 0-9-1, as RabbitMQ speaks it, over a TCP connection: the handshake, consuming from queues,
//! publishing to an exchange and the messages delivered.

/// The TCP address and virtual host for a broker's: amqp://host[:5672][/vhost] as tcp://,
/// amqps://host[:5671][/vhost] as tls://. No vhost, or `%2F`, is `/`.
pub fn address(url: &str) -> (String, String) {
    let url = url.trim();
    let (tls, rest) = match url.split_once("://") {
        Some((s, rest)) => (s.eq_ignore_ascii_case("amqps"), rest),
        None => (false, url),
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let has_port = host.rsplit_once(':').is_some_and(|(h, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (!h.starts_with('[') || h.ends_with(']')));
    let port = if has_port { "" } else if tls { ":5671" } else { ":5672" };
    let vhost = path.split(['?', '#']).next().unwrap_or_default();
    let vhost = if vhost.is_empty() { "/".to_owned() } else { vhost.replace("%2F", "/").replace("%2f", "/") };
    (format!("{}://{host}{port}", if tls { "tls" } else { "tcp" }), vhost)
}

const END: u8 = 0xCE;
/// The largest frame asked for; the broker may lower it.
const FRAME_MAX: u32 = 131_072;
/// Seconds between heartbeats asked for; the broker may lower it.
const HEARTBEAT: u16 = 30;

fn frame(kind: u8, channel: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out.push(END);
    out
}

fn method(channel: u16, class: u16, id: u16, args: &[u8]) -> Vec<u8> {
    let mut p = class.to_be_bytes().to_vec();
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(args);
    frame(1, channel, &p)
}

fn short(s: &str, out: &mut Vec<u8>) {
    let b = &s.as_bytes()[..s.len().min(255)];
    out.push(b.len() as u8);
    out.extend_from_slice(b);
}

fn long(b: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(b.len() as u32).to_be_bytes());
    out.extend_from_slice(b);
}

/// Reads the broker's method arguments in order.
struct Args<'a>(&'a [u8]);

impl Args<'_> {
    fn take(&mut self, n: usize) -> &[u8] {
        let n = n.min(self.0.len());
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn u16(&mut self) -> u16 {
        let b = self.take(2);
        if b.len() == 2 { u16::from_be_bytes([b[0], b[1]]) } else { 0 }
    }
    fn u32(&mut self) -> u32 {
        let b = self.take(4);
        if b.len() == 4 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) } else { 0 }
    }
    fn u64(&mut self) -> u64 {
        let b = self.take(8);
        if b.len() == 8 { u64::from_be_bytes(b.try_into().unwrap_or_default()) } else { 0 }
    }
    fn short(&mut self) -> String {
        let n = self.take(1).first().copied().unwrap_or(0) as usize;
        String::from_utf8_lossy(self.take(n)).into_owned()
    }
}

/// What the session tells the page.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// A line to show: "open", "event" or "error", and its text.
    Line(&'static str, String),
    /// The broker ended the connection, or the channel, which this session does not reopen.
    Ended,
}

/// A connection to one broker, on one channel, as it goes.
pub struct Session {
    vhost: String,
    login: (String, String),
    /// What came that is not a whole frame yet.
    buf: Vec<u8>,
    /// Channel 1 is open: consuming and publishing may go.
    open: bool,
    frame_max: u32,
    /// Seconds between heartbeats; 0 for none.
    pub heartbeat: u16,
    /// Queues asked for and not yet consumed from; once open, consumed at once.
    wanted: Vec<String>,
    /// Queues being consumed from, in the order asked for.
    pub consuming: Vec<String>,
    /// How many of them the broker confirmed.
    confirmed: usize,
    /// A delivery whose body is coming: its exchange and routing key, its size, and the body so far.
    delivery: Option<(String, String, u64, Vec<u8>)>,
}

impl Session {
    /// A session, and the protocol header that opens it.
    pub fn new(vhost: &str, user: &str, password: &str, queues: Vec<String>) -> (Session, Vec<u8>) {
        let s = Session { vhost: vhost.into(), login: (user.into(), password.into()), buf: Vec::new(), open: false, frame_max: FRAME_MAX, heartbeat: HEARTBEAT, wanted: queues, consuming: Vec::new(), confirmed: 0, delivery: None };
        (s, b"AMQP\x00\x00\x09\x01".to_vec())
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Consumes from the queues not consumed from yet; once open, or as soon as it is.
    pub fn consume(&mut self, queues: &[String]) -> Vec<u8> {
        for q in queues {
            if !self.consuming.contains(q) && !self.wanted.contains(q) {
                self.wanted.push(q.clone());
            }
        }
        if !self.open {
            return Vec::new();
        }
        let mut out = Vec::new();
        for q in std::mem::take(&mut self.wanted) {
            let mut a = 0u16.to_be_bytes().to_vec();
            short(&q, &mut a);
            short("", &mut a);
            // no-ack: the broker counts a message delivered once it is sent.
            a.push(0b0000_0010);
            a.extend_from_slice(&0u32.to_be_bytes());
            out.extend(method(1, 60, 20, &a));
            self.consuming.push(q);
        }
        out
    }

    /// A message to `exchange` (empty: the default one, which routes by queue name) by `key`.
    pub fn publish(&self, exchange: &str, key: &str, body: &[u8]) -> Vec<u8> {
        let mut a = 0u16.to_be_bytes().to_vec();
        short(exchange, &mut a);
        short(key, &mut a);
        a.push(0);
        let mut out = method(1, 60, 40, &a);
        let mut h = 60u16.to_be_bytes().to_vec();
        h.extend_from_slice(&0u16.to_be_bytes());
        h.extend_from_slice(&(body.len() as u64).to_be_bytes());
        h.extend_from_slice(&0u16.to_be_bytes());
        out.extend(frame(2, 1, &h));
        let room = (self.frame_max as usize).saturating_sub(8).max(1);
        for part in body.chunks(room) {
            out.extend(frame(3, 1, part));
        }
        out
    }

    pub fn heartbeat_frame() -> Vec<u8> {
        frame(8, 0, &[])
    }

    /// Takes the broker's bytes: what to send back, and what to show.
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<Event>) {
        self.buf.extend_from_slice(bytes);
        let (mut out, mut events) = (Vec::new(), Vec::new());
        // The broker turned the protocol header down, and sent its own.
        if self.buf.starts_with(b"AMQP") && self.buf.len() >= 8 {
            events.push(Event::Line("error", format!("The broker speaks AMQP {}-{}-{}, not 0-9-1.", self.buf[5], self.buf[6], self.buf[7])));
            events.push(Event::Ended);
            self.buf.clear();
            return (out, events);
        }
        while self.buf.len() >= 7 {
            let size = u32::from_be_bytes([self.buf[3], self.buf[4], self.buf[5], self.buf[6]]) as usize;
            if self.buf.len() < 8 + size {
                break;
            }
            let kind = self.buf[0];
            let payload: Vec<u8> = self.buf[7..7 + size].to_vec();
            self.buf.drain(..8 + size);
            match kind {
                1 => self.method(&payload, &mut out, &mut events),
                2 => {
                    let mut a = Args(&payload);
                    a.take(4);
                    if let Some(d) = &mut self.delivery {
                        d.2 = a.u64();
                    }
                }
                3 => {
                    if let Some(d) = &mut self.delivery {
                        d.3.extend_from_slice(&payload);
                    }
                }
                _ => {}
            }
            // A delivery shows once its whole body came, or at once when it has none.
            if self.delivery.as_ref().is_some_and(|d| d.2 != u64::MAX && d.3.len() as u64 >= d.2)
                && let Some((exchange, key, _, body)) = self.delivery.take()
            {
                let from = if exchange.is_empty() { key } else if key.is_empty() { exchange } else { format!("{exchange} \u{2192} {key}") };
                events.push(Event::Line("event", format!("{from}: {}", String::from_utf8_lossy(&body))));
            }
        }
        (out, events)
    }

    fn method(&mut self, p: &[u8], out: &mut Vec<u8>, events: &mut Vec<Event>) {
        let mut a = Args(p);
        let (class, id) = (a.u16(), a.u16());
        match (class, id) {
            // Connection.Start: log in with PLAIN.
            (10, 10) => {
                // Client properties: { capabilities: { authentication_failure_close: true } }, so a
                // refused login comes back as a Close with its reason, not a dropped connection.
                let mut caps = Vec::new();
                short("authentication_failure_close", &mut caps);
                caps.extend_from_slice(b"t\x01");
                let mut props = Vec::new();
                short("capabilities", &mut props);
                props.push(b'F');
                long(&caps, &mut props);
                let mut r = Vec::new();
                long(&props, &mut r);
                short("PLAIN", &mut r);
                long(format!("\0{}\0{}", self.login.0, self.login.1).as_bytes(), &mut r);
                short("en_US", &mut r);
                out.extend(method(0, 10, 11, &r));
            }
            // Connection.Tune: take the lower of each, then open the vhost.
            (10, 30) => {
                let channels = a.u16();
                let frame_max = a.u32();
                let beat = a.u16();
                self.frame_max = if frame_max == 0 { FRAME_MAX } else { frame_max.min(FRAME_MAX) };
                self.heartbeat = if beat == 0 { 0 } else { beat.min(HEARTBEAT) };
                let mut r = channels.to_be_bytes().to_vec();
                r.extend_from_slice(&self.frame_max.to_be_bytes());
                r.extend_from_slice(&self.heartbeat.to_be_bytes());
                out.extend(method(0, 10, 31, &r));
                let mut o = Vec::new();
                short(&self.vhost, &mut o);
                short("", &mut o);
                o.push(0);
                out.extend(method(0, 10, 40, &o));
            }
            // Connection.OpenOk: open channel 1.
            (10, 41) => {
                let mut r = Vec::new();
                short("", &mut r);
                out.extend(method(1, 20, 10, &r));
            }
            // Channel.OpenOk.
            (20, 11) => {
                self.open = true;
                events.push(Event::Line("open", format!("Connected to the broker, vhost {}", self.vhost)));
                out.extend(self.consume(&[]));
            }
            // Basic.ConsumeOk: which queue is told by the order they were asked for.
            (60, 21) => {
                if let Some(q) = self.consuming.get(self.confirmed) {
                    events.push(Event::Line("open", format!("Consuming from {q}")));
                }
                self.confirmed += 1;
            }
            // Basic.Deliver: its content header and body follow.
            (60, 60) => {
                a.short();
                a.u64();
                a.take(1);
                let exchange = a.short();
                let key = a.short();
                self.delivery = Some((exchange, key, u64::MAX, Vec::new()));
            }
            // Connection.Close or Channel.Close: why, answered, and the end.
            (10, 50) | (20, 40) => {
                let code = a.u16();
                let text = a.short();
                out.extend(if class == 10 { method(0, 10, 51, &[]) } else { method(1, 20, 41, &[]) });
                events.push(Event::Line("error", format!("The broker closed the {}: {code} {text}", if class == 10 { "connection" } else { "channel" })));
                events.push(Event::Ended);
                self.open = false;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address("amqp://localhost"), ("tcp://localhost:5672".into(), "/".into()));
        assert_eq!(address("amqps://mq.example.com/prod"), ("tls://mq.example.com:5671".into(), "prod".into()));
        assert_eq!(address("localhost:5673/%2F"), ("tcp://localhost:5673".into(), "/".into()));
    }

    /// A method frame from the broker.
    fn from_broker(channel: u16, class: u16, id: u16, args: &[u8]) -> Vec<u8> {
        method(channel, class, id, args)
    }

    #[test]
    fn opens_consumes_and_reads_a_delivery() {
        let (mut s, hello) = Session::new("/", "guest", "guest", vec!["jobs".into()]);
        assert_eq!(hello, b"AMQP\x00\x00\x09\x01");
        // Start: answered with StartOk, PLAIN.
        let (out, _) = s.feed(&from_broker(0, 10, 10, &[0, 9, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(&out[7..11], &[0, 10, 0, 11]);
        assert!(out.windows(12).any(|w| w == b"\0guest\0guest"));
        assert_eq!(*out.last().unwrap(), END);
        // Tune, split across two reads: TuneOk with the lower values, then Open.
        let tune = from_broker(0, 10, 30, &[0x07, 0xFF, 0, 2, 0, 0, 0, 60]);
        let (out, _) = s.feed(&tune[..5]);
        assert!(out.is_empty());
        let (out, _) = s.feed(&tune[5..]);
        assert_eq!((&out[7..11], &out[13..17], &out[17..19]), (&[0, 10, 0, 31][..], &131_072u32.to_be_bytes()[..], &30u16.to_be_bytes()[..]));
        assert_eq!(s.heartbeat, 30);
        // OpenOk: Channel.Open; Channel.OpenOk: consumes the queue asked for.
        let (out, _) = s.feed(&from_broker(0, 10, 41, &[0]));
        assert_eq!(&out[7..11], &[0, 20, 0, 10]);
        let (out, events) = s.feed(&from_broker(1, 20, 11, &[0, 0, 0, 0]));
        assert!(s.is_open());
        assert_eq!(events, [Event::Line("open", "Connected to the broker, vhost /".into())]);
        assert_eq!(&out[7..11], &[0, 60, 0, 20]);
        assert!(out.windows(5).any(|w| w == b"\x04jobs"));
        assert!(s.consume(&["jobs".into()]).is_empty());
        let (_, events) = s.feed(&from_broker(1, 60, 21, &[4, b'c', b't', b'a', b'g']));
        assert_eq!(events, [Event::Line("open", "Consuming from jobs".into())]);
        // A delivery: Deliver, its header (5 bytes), its body in two frames.
        let mut d = Vec::new();
        short("ctag", &mut d);
        d.extend_from_slice(&1u64.to_be_bytes());
        d.push(0);
        short("", &mut d);
        short("jobs", &mut d);
        let mut bytes = from_broker(1, 60, 60, &d);
        let mut h = 60u16.to_be_bytes().to_vec();
        h.extend_from_slice(&[0, 0]);
        h.extend_from_slice(&5u64.to_be_bytes());
        h.extend_from_slice(&[0, 0]);
        bytes.extend(frame(2, 1, &h));
        bytes.extend(frame(3, 1, b"hel"));
        bytes.extend(frame(3, 1, b"lo"));
        let (_, events) = s.feed(&bytes);
        assert_eq!(events, [Event::Line("event", "jobs: hello".into())]);
        // A closed channel ends it, answered with CloseOk.
        let mut c = 404u16.to_be_bytes().to_vec();
        short("NOT_FOUND - no queue 'x'", &mut c);
        c.extend_from_slice(&[0, 60, 0, 20]);
        let (out, events) = s.feed(&from_broker(1, 20, 40, &c));
        assert_eq!(&out[7..11], &[0, 20, 0, 41]);
        assert_eq!(events, [Event::Line("error", "The broker closed the channel: 404 NOT_FOUND - no queue 'x'".into()), Event::Ended]);
    }

    #[test]
    fn publishes_in_frames() {
        let (s, _) = Session::new("/", "guest", "guest", vec![]);
        let out = s.publish("logs", "app.error", b"boom");
        // Method, header, one body frame.
        assert_eq!(&out[7..11], &[0, 60, 0, 40]);
        assert!(out.windows(10).any(|w| w == b"\x04logs\x09app."));
        assert!(out.ends_with(&[3, 0, 1, 0, 0, 0, 4, b'b', b'o', b'o', b'm', END]));
        assert_eq!(Session::heartbeat_frame(), [8, 0, 0, 0, 0, 0, 0, END]);
    }
}
