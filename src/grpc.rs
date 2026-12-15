//! gRPC without generated code: a schema from server reflection or a .proto
//! file, and messages written and shown as JSON.

use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, MethodDescriptor, SerializeOptions};

/// The reflection service, newest first; older servers only have v1alpha.
pub const REFLECTION: [&str; 2] = ["/grpc.reflection.v1.ServerReflection/ServerReflectionInfo", "/grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo"];

/// The base address Portix dials: grpc:// and bare host:port go in the clear, grpcs:// over TLS.
pub fn address(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if let Some(rest) = url.strip_prefix("grpcs://") {
        format!("https://{rest}")
    } else if let Some(rest) = url.strip_prefix("grpc://") {
        format!("http://{rest}")
    } else if url.contains("://") {
        url.to_owned()
    } else {
        format!("http://{url}")
    }
}

/// grpc-status's name.
pub fn code(status: u32) -> &'static str {
    const NAMES: [&str; 17] = ["OK", "CANCELLED", "UNKNOWN", "INVALID_ARGUMENT", "DEADLINE_EXCEEDED", "NOT_FOUND", "ALREADY_EXISTS", "PERMISSION_DENIED", "RESOURCE_EXHAUSTED", "FAILED_PRECONDITION", "ABORTED", "OUT_OF_RANGE", "UNIMPLEMENTED", "INTERNAL", "UNAVAILABLE", "DATA_LOSS", "UNAUTHENTICATED"];
    NAMES.get(status as usize).copied().unwrap_or("UNKNOWN")
}

#[derive(Clone, PartialEq, Message)]
struct Ask {
    #[prost(oneof = "What", tags = "4, 7")]
    what: Option<What>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum What {
    #[prost(string, tag = "4")]
    FileContainingSymbol(String),
    #[prost(string, tag = "7")]
    ListServices(String),
}

#[derive(Clone, PartialEq, Message)]
struct Told {
    #[prost(oneof = "Got", tags = "4, 6, 7")]
    got: Option<Got>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum Got {
    #[prost(message, tag = "4")]
    Files(Files),
    #[prost(message, tag = "6")]
    Services(Services),
    #[prost(message, tag = "7")]
    Error(Failed),
}

#[derive(Clone, PartialEq, Message)]
struct Files {
    #[prost(bytes = "vec", repeated, tag = "1")]
    file_descriptor_proto: Vec<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
struct Services {
    #[prost(message, repeated, tag = "1")]
    service: Vec<Service>,
}

#[derive(Clone, PartialEq, Message)]
struct Service {
    #[prost(string, tag = "1")]
    name: String,
}

#[derive(Clone, PartialEq, Message)]
struct Failed {
    #[prost(int32, tag = "1")]
    error_code: i32,
    #[prost(string, tag = "2")]
    error_message: String,
}

/// The reflection message asking for the server's services.
pub fn ask_services() -> Vec<u8> {
    Ask { what: Some(What::ListServices(String::new())) }.encode_to_vec()
}

/// One reflection message per service, each asking for the files that define it.
pub fn ask_files(services: &[String]) -> Vec<Vec<u8>> {
    services.iter().map(|s| Ask { what: Some(What::FileContainingSymbol(s.clone())) }.encode_to_vec()).collect()
}

/// The services and file descriptors in the reflection answers.
pub fn told(messages: &[Vec<u8>]) -> Result<(Vec<String>, Vec<Vec<u8>>), String> {
    let (mut services, mut files) = (Vec::new(), Vec::new());
    for m in messages {
        match Told::decode(m.as_slice()).map_err(|e| format!("The reflection answer could not be read: {e}"))?.got {
            Some(Got::Services(s)) => services.extend(s.service.into_iter().map(|s| s.name)),
            Some(Got::Files(f)) => files.extend(f.file_descriptor_proto),
            Some(Got::Error(e)) => return Err(format!("The server's reflection said: {} ({})", e.error_message, e.error_code)),
            None => {}
        }
    }
    Ok((services, files))
}

/// A schema of the files reflection sent, in any order; the same file twice counts once.
pub fn pool(mut files: Vec<Vec<u8>>) -> Result<DescriptorPool, String> {
    files.sort();
    files.dedup();
    // A FileDescriptorSet: each file as field 1.
    let mut set = Vec::new();
    for f in &files {
        prost::encoding::bytes::encode(1, f, &mut set);
    }
    DescriptorPool::decode(set.as_slice()).map_err(|e| format!("The server's schema could not be read: {e}"))
}

/// A schema from the text of a .proto file; it may import Google's well-known types, nothing else.
pub fn compile(proto: &str) -> Result<DescriptorPool, String> {
    struct One(String);
    impl protox::file::FileResolver for One {
        fn open_file(&self, name: &str) -> Result<protox::file::File, protox::Error> {
            if name == "request.proto" { protox::file::File::from_source(name, &self.0) } else { Err(protox::Error::file_not_found(name)) }
        }
    }
    let mut files = protox::file::ChainFileResolver::new();
    files.add(One(proto.to_owned()));
    files.add(protox::file::GoogleFileResolver::new());
    let mut c = protox::Compiler::with_file_resolver(files);
    c.include_imports(true);
    c.open_file("request.proto").map_err(|e| format!("The .proto file has an error: {e}"))?;
    Ok(c.descriptor_pool())
}

/// Every method as package.Service/Method, reflection's own left out.
pub fn methods(pool: &DescriptorPool) -> Vec<String> {
    pool.services().filter(|s| !s.full_name().starts_with("grpc.reflection.")).flat_map(|s| s.methods().map(|m| format!("{}/{}", m.parent_service().full_name(), m.name())).collect::<Vec<_>>()).collect()
}

pub fn method(pool: &DescriptorPool, rpc: &str) -> Result<MethodDescriptor, String> {
    let (service, name) = rpc.trim_start_matches('/').split_once('/').ok_or("Choose a method.")?;
    pool.get_service_by_name(service).and_then(|s| s.methods().find(|m| m.name() == name)).ok_or_else(|| format!("The schema has no method {rpc}."))
}

/// The messages to send, from JSON: an array is several, for a method that takes a stream.
pub fn encode(m: &MethodDescriptor, json: &str) -> Result<Vec<Vec<u8>>, String> {
    let json = if json.trim().is_empty() { "{}" } else { json };
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("The message is not valid JSON: {e}"))?;
    let values = match value {
        serde_json::Value::Array(all) if m.is_client_streaming() => all,
        one => vec![one],
    };
    values
        .into_iter()
        .map(|v| DynamicMessage::deserialize(m.input(), v).map(|d| d.encode_to_vec()).map_err(|e| format!("The message does not fit {}: {e}", m.input().full_name())))
        .collect()
}

/// What came back, as JSON: an array when there is more than one.
pub fn decode(m: &MethodDescriptor, messages: &[Vec<u8>]) -> Result<String, String> {
    let mut out = messages
        .iter()
        .map(|b| DynamicMessage::decode(m.output(), b.as_slice()).map_err(|e| format!("An answer does not fit {}: {e}", m.output().full_name())).and_then(|d| serde_json::to_value(&d).map_err(|e| e.to_string())))
        .collect::<Result<Vec<_>, _>>()?;
    let value = if out.len() == 1 { out.remove(0) } else { serde_json::Value::Array(out) };
    Ok(serde_json::to_string_pretty(&value).unwrap_or_default())
}

/// A message to start from: every field of the input, nested ones too, at its default.
pub fn example(m: &MethodDescriptor) -> String {
    fn filled(d: prost_reflect::MessageDescriptor, depth: u8) -> DynamicMessage {
        let mut msg = DynamicMessage::new(d.clone());
        for f in d.fields() {
            if let (prost_reflect::Kind::Message(inner), false, true) = (f.kind(), f.is_list() || f.is_map(), depth < 3) {
                // Well-known types are written as strings and numbers; left as they are.
                if !inner.full_name().starts_with("google.protobuf.") {
                    msg.set_field(&f, prost_reflect::Value::Message(filled(inner, depth + 1)));
                }
            }
        }
        msg
    }
    let msg = filled(m.input(), 0);
    let mut out = serde_json::Serializer::pretty(Vec::new());
    let _ = msg.serialize_with_options(&mut out, &SerializeOptions::new().skip_default_fields(false));
    let one = String::from_utf8(out.into_inner()).unwrap_or_default();
    if m.is_client_streaming() { format!("[\n{one}\n]") } else { one }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROTO: &str = r#"
        syntax = "proto3";
        package shop;
        import "google/protobuf/timestamp.proto";
        message Item { string name = 1; int32 count = 2; }
        message Order { string id = 1; Item item = 2; repeated string tags = 3; google.protobuf.Timestamp at = 4; }
        message Placed { string id = 1; bool ok = 2; }
        service Orders {
            rpc Place(Order) returns (Placed);
            rpc Watch(Order) returns (stream Placed);
            rpc Bulk(stream Order) returns (Placed);
        }
    "#;

    #[test]
    fn addresses_are_made_dialable() {
        assert_eq!(address("grpc://localhost:50051/"), "http://localhost:50051");
        assert_eq!(address("grpcs://api.example.com"), "https://api.example.com");
        assert_eq!(address("localhost:50051"), "http://localhost:50051");
        assert_eq!(address("https://api.example.com"), "https://api.example.com");
    }

    #[test]
    fn a_proto_file_gives_its_methods_and_messages_go_both_ways() {
        let pool = compile(PROTO).unwrap();
        assert_eq!(methods(&pool), ["shop.Orders/Place", "shop.Orders/Watch", "shop.Orders/Bulk"]);
        let place = method(&pool, "shop.Orders/Place").unwrap();
        let sent = encode(&place, r#"{"id":"a1","item":{"name":"tea","count":2}}"#).unwrap();
        assert_eq!(sent.len(), 1);
        // The answer type read back: an Order's bytes are not a Placed, so make one.
        let placed = DynamicMessage::deserialize(place.output(), serde_json::json!({"id":"a1","ok":true})).unwrap().encode_to_vec();
        assert_eq!(decode(&place, &[placed.clone()]).unwrap(), "{\n  \"id\": \"a1\",\n  \"ok\": true\n}");
        assert!(decode(&place, &[placed.clone(), placed]).unwrap().starts_with('['));
        // A stream of messages is a JSON array.
        assert_eq!(encode(&method(&pool, "shop.Orders/Bulk").unwrap(), r#"[{"id":"a"},{"id":"b"}]"#).unwrap().len(), 2);
        assert!(encode(&place, r#"{"nope":1}"#).unwrap_err().contains("shop.Order"));
        assert!(compile("syntax = \"proto3\"; import \"mine.proto\";").is_err());
    }

    #[test]
    fn an_example_shows_every_field() {
        let pool = compile(PROTO).unwrap();
        let e = example(&method(&pool, "shop.Orders/Place").unwrap());
        for f in ["\"id\"", "\"item\"", "\"name\"", "\"count\"", "\"tags\""] {
            assert!(e.contains(f), "{f} in {e}");
        }
        assert!(example(&method(&pool, "shop.Orders/Bulk").unwrap()).starts_with('['));
    }

    #[test]
    fn reflection_answers_build_a_schema() {
        // What a server sends: its services, then the file of each, with its imports.
        let set = compile(PROTO).unwrap().encode_to_vec();
        let files: Vec<Vec<u8>> = prost_reflect::prost_types::FileDescriptorSet::decode(set.as_slice()).unwrap().file.iter().rev().map(|f| f.encode_to_vec()).collect();
        let answers = vec![
            Told { got: Some(Got::Services(Services { service: vec![Service { name: "shop.Orders".into() }, Service { name: "grpc.reflection.v1.ServerReflection".into() }] })) }.encode_to_vec(),
            Told { got: Some(Got::Files(Files { file_descriptor_proto: files.clone() })) }.encode_to_vec(),
            Told { got: Some(Got::Files(Files { file_descriptor_proto: files })) }.encode_to_vec(),
        ];
        let (services, files) = told(&answers).unwrap();
        assert_eq!(services.len(), 2);
        assert_eq!(methods(&pool(files).unwrap()).len(), 3);
        let failed = Told { got: Some(Got::Error(Failed { error_code: 5, error_message: "not found".into() })) }.encode_to_vec();
        assert!(told(&[failed]).unwrap_err().contains("not found"));
        assert_eq!(ask_files(&services).len(), 2);
        assert!(!ask_services().is_empty());
        assert_eq!(code(0), "OK");
        assert_eq!(code(14), "UNAVAILABLE");
    }
}
