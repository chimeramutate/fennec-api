//! MQTT 3.1.1 over a TCP connection: the address, the packets a client sends, and what the broker's bytes come to.

/// The TCP address for a broker's: mqtt://host (port 1883) as tcp://, mqtts://host (port 8883) as tls://.
pub fn address(url: &str) -> String {
    let url = url.trim();
    let (tls, rest) = match url.split_once("://") {
        Some((s, rest)) => (matches!(s.to_ascii_lowercase().as_str(), "mqtts" | "ssl" | "tls"), rest),
        None => (false, url),
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // A port is there when what follows the last colon is digits, past any [IPv6] brackets.
    let has_port = host.rsplit_once(':').is_some_and(|(h, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (!h.starts_with('[') || h.ends_with(']')));
    let port = if has_port { "" } else if tls { ":8883" } else { ":1883" };
    format!("{}://{host}{port}", if tls { "tls" } else { "tcp" })
}

/// The remaining length, as MQTT writes it: 7 bits a byte, low first.
fn length(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            return;
        }
    }
}

fn string(s: &[u8], out: &mut Vec<u8>) {
    let s = &s[..s.len().min(u16::MAX as usize)];
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s);
}

fn packet(first: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![first];
    length(body.len(), &mut out);
    out.extend_from_slice(body);
    out
}

/// The message the broker publishes for us when we go without a DISCONNECT.
pub struct Will<'a> {
    pub topic: &'a str,
    pub message: &'a [u8],
    pub qos: u8,
    pub retain: bool,
}

/// CONNECT: a clean session or one the broker keeps, a last will and a user and password when given.
pub fn connect(client: &str, login: Option<(&str, &str)>, keep_alive: u16, clean: bool, will: Option<&Will>) -> Vec<u8> {
    let mut body = Vec::new();
    string(b"MQTT", &mut body);
    body.push(4);
    let will_flags = will.map_or(0, |w| 0x04 | (w.qos.min(2) << 3) | if w.retain { 0x20 } else { 0 });
    body.push(if clean { 0x02 } else { 0 } | will_flags | login.map_or(0, |(_, p)| 0x80 | if p.is_empty() { 0 } else { 0x40 }));
    body.extend_from_slice(&keep_alive.to_be_bytes());
    string(client.as_bytes(), &mut body);
    if let Some(w) = will {
        string(w.topic.as_bytes(), &mut body);
        string(w.message, &mut body);
    }
    if let Some((user, password)) = login {
        string(user.as_bytes(), &mut body);
        if !password.is_empty() {
            string(password.as_bytes(), &mut body);
        }
    }
    packet(0x10, &body)
}

/// SUBSCRIBE to each filter at QoS 1, which the broker may lower.
pub fn subscribe(id: u16, filters: &[String]) -> Vec<u8> {
    let mut body = id.to_be_bytes().to_vec();
    for f in filters {
        string(f.as_bytes(), &mut body);
        body.push(1);
    }
    packet(0x82, &body)
}

/// PUBLISH at a QoS, kept by the broker for later subscribers when `retain`. QoS 1 and 2 carry
/// the packet id the broker's PUBACK, or PUBREC then PUBCOMP, answer with.
pub fn publish(topic: &str, payload: &[u8], retain: bool, qos: u8, id: u16) -> Vec<u8> {
    let qos = qos.min(2);
    let mut body = Vec::new();
    string(topic.as_bytes(), &mut body);
    if qos > 0 {
        body.extend_from_slice(&id.to_be_bytes());
    }
    body.extend_from_slice(payload);
    packet(0x30 | (qos << 1) | u8::from(retain), &body)
}

pub const PING: [u8; 2] = [0xC0, 0];
pub const DISCONNECT: [u8; 2] = [0xE0, 0];

/// What one of the broker's packets comes to.
#[derive(Debug, PartialEq)]
pub enum Read {
    /// CONNACK that took the connection: subscribe now.
    Connected,
    /// SUBACK: whether each filter of the SUBSCRIBE was taken.
    Subscribed(Vec<bool>),
    /// A message on a topic, and the PUBACK (QoS 1) or PUBREC (QoS 2) to send for it.
    Message { topic: String, payload: String, retained: bool, ack: Option<Vec<u8>> },
    /// The broker has what we published at QoS 1 (PUBACK) or 2 (PUBCOMP): its packet id and QoS.
    Delivered(u16, u8),
    /// A packet to send back and nothing to show: PUBREL for a PUBREC, PUBCOMP for a PUBREL.
    Reply(Vec<u8>),
    /// Shown as it is: its kind ("error") and text.
    Line(&'static str, String),
    Quiet,
}

/// Takes the whole packets from the front of `buf`, leaving a part one for the next read.
pub fn take(buf: &mut Vec<u8>) -> Vec<Read> {
    let mut out = Vec::new();
    loop {
        // The fixed header: a byte, then 1 to 4 bytes of length.
        let mut n = 0usize;
        let mut at = 1;
        let mut whole = false;
        while at < buf.len() && at <= 4 {
            n |= usize::from(buf[at] & 0x7f) << (7 * (at - 1));
            at += 1;
            if buf[at - 1] & 0x80 == 0 {
                whole = true;
                break;
            }
        }
        if !whole || buf.len() < at + n {
            return out;
        }
        let first = buf[0];
        let body: Vec<u8> = buf[at..at + n].to_vec();
        buf.drain(..at + n);
        out.push(read(first, &body));
    }
}

fn read(first: u8, body: &[u8]) -> Read {
    match first >> 4 {
        2 => match body.get(1).copied().unwrap_or(0xff) {
            0 => Read::Connected,
            code => Read::Line("error", format!("The broker refused the connection: {}.", match code {
                1 => "it does not speak MQTT 3.1.1",
                2 => "it does not take this client id",
                3 => "it is unavailable",
                4 => "the user name or password is wrong",
                5 => "not authorized",
                _ => "for a reason it did not name",
            })),
        },
        3 => {
            let qos = (first >> 1) & 3;
            let Some(len) = body.get(..2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]]))) else { return Read::Quiet };
            let Some(topic) = body.get(2..2 + len) else { return Read::Quiet };
            let mut rest = 2 + len;
            let mut ack = None;
            if qos > 0 {
                let Some(id) = body.get(rest..rest + 2) else { return Read::Quiet };
                ack = Some(vec![if qos == 1 { 0x40 } else { 0x50 }, 2, id[0], id[1]]);
                rest += 2;
            }
            Read::Message { topic: String::from_utf8_lossy(topic).into_owned(), payload: String::from_utf8_lossy(&body[rest..]).into_owned(), retained: first & 1 == 1, ack }
        }
        4 | 7 => body.get(..2).map_or(Read::Quiet, |b| Read::Delivered(u16::from_be_bytes([b[0], b[1]]), if first >> 4 == 4 { 1 } else { 2 })),
        5 => body.get(..2).map_or(Read::Quiet, |b| Read::Reply(vec![0x62, 2, b[0], b[1]])),
        6 => body.get(..2).map_or(Read::Quiet, |b| Read::Reply(vec![0x70, 2, b[0], b[1]])),
        9 => Read::Subscribed(body.get(2..).unwrap_or_default().iter().map(|c| *c != 0x80).collect()),
        _ => Read::Quiet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address("mqtt://localhost"), "tcp://localhost:1883");
        assert_eq!(address("mqtts://broker.io"), "tls://broker.io:8883");
        assert_eq!(address("broker.io:1884/x"), "tcp://broker.io:1884");
        assert_eq!(address("mqtt://[::1]"), "tcp://[::1]:1883");
        assert_eq!(address("mqtt://[::1]:9"), "tcp://[::1]:9");
    }

    #[test]
    fn packets_as_the_spec_writes_them() {
        assert_eq!(connect("c", None, 30, true, None), [0x10, 13, 0, 4, b'M', b'Q', b'T', b'T', 4, 0x02, 0, 30, 0, 1, b'c']);
        let login = connect("c", Some(("u", "p")), 30, true, None);
        assert_eq!((login[9], &login[15..]), (0xC2, &[0, 1, b'u', 0, 1, b'p'][..]));
        assert_eq!(subscribe(1, &["a/#".into()]), [0x82, 8, 0, 1, 0, 3, b'a', b'/', b'#', 1]);
        assert_eq!(publish("t", b"hi", true, 0, 9), [0x31, 5, 0, 1, b't', b'h', b'i']);
        assert_eq!(publish("t", b"hi", false, 2, 9), [0x34, 7, 0, 1, b't', 0, 9, b'h', b'i']);
        // A kept session and a will at QoS 1, retained: flags 0x2C, then the will after the client id.
        let will = Will { topic: "w", message: b"gone", qos: 1, retain: true };
        let c = connect("c", None, 0, false, Some(&will));
        assert_eq!((c[9], &c[10..12], &c[15..]), (0x2C, &[0, 0][..], &[0, 1, b'w', 0, 4, b'g', b'o', b'n', b'e'][..]));
        let mut big = Vec::new();
        length(321, &mut big);
        assert_eq!(big, [0xC1, 0x02]);
    }

    #[test]
    fn reads_packets_across_reads() {
        let mut buf = vec![0x20, 2, 0, 0, 0x90, 4, 0, 1, 1];
        assert_eq!(take(&mut buf), [Read::Connected]);
        assert_eq!(buf, [0x90, 4, 0, 1, 1]);
        buf.push(0x80);
        assert_eq!(take(&mut buf), [Read::Subscribed(vec![true, false])]);
        // A QoS 1 message, retained, with packet id 7.
        buf.extend_from_slice(&[0x33, 8, 0, 1, b't', 0, 7, b'o', b'k', b'!']);
        assert_eq!(take(&mut buf), [Read::Message { topic: "t".into(), payload: "ok!".into(), retained: true, ack: Some(vec![0x40, 2, 0, 7]) }]);
        // Our QoS 1 and 2 publishes answered; a QoS 2 message to us gets PUBREC, its PUBREL a PUBCOMP.
        buf.extend_from_slice(&[0x40, 2, 0, 3, 0x50, 2, 0, 4, 0x70, 2, 0, 4, 0x62, 2, 0, 8]);
        assert_eq!(take(&mut buf), [Read::Delivered(3, 1), Read::Reply(vec![0x62, 2, 0, 4]), Read::Delivered(4, 2), Read::Reply(vec![0x70, 2, 0, 8])]);
        buf.extend_from_slice(&[0x34, 5, 0, 1, b't', 0, 5]);
        assert!(matches!(&take(&mut buf)[..], [Read::Message { ack: Some(a), .. }] if *a == [0x50, 2, 0, 5]));
        buf.extend_from_slice(&[0x20, 2, 0, 4, 0xD0]);
        assert_eq!(take(&mut buf), [Read::Line("error", "The broker refused the connection: the user name or password is wrong.".into())]);
        assert_eq!(buf, [0xD0]);
        buf.push(0);
        assert_eq!(take(&mut buf), [Read::Quiet]);
    }
}
