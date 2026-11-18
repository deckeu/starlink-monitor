//! Local SpaceX Device API client (gRPC on the dish, 192.168.100.1:9200).
//!
//! The dish's message definitions are NOT compiled in: they are read from the dish itself through
//! gRPC server reflection when connecting (like the Python backend's starlink-grpc-core), so new
//! firmware fields appear automatically and the unofficial `get_status` keeps working. Requests
//! and answers are built/decoded as dynamic messages (prost-reflect) and returned as JSON in the
//! same shape as Python's `MessageToDict(preserving_proto_field_name=True,
//! always_print_fields_with_no_presence=True)`, which is what the API and UI expect.
use anyhow::{anyhow, bail, Context, Result};
use bytes::{Buf, BufMut};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, MessageDescriptor, SerializeOptions, Value};
use prost_types::{FileDescriptorProto, FileDescriptorSet};
use std::collections::HashMap;
use std::time::Duration;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::transport::{Channel, Endpoint};

const SERVICE: &str = "SpaceX.API.Device.Device";
const METHOD: &str = "/SpaceX.API.Device.Device/Handle";

/// Raw bytes in/out: messages are encoded/decoded by prost-reflect, not by generated code.
#[derive(Clone, Default)]
struct RawCodec;
#[derive(Clone, Default)]
struct RawEnc;
#[derive(Clone, Default)]
struct RawDec;
impl Encoder for RawEnc {
    type Item = Vec<u8>;
    type Error = tonic::Status;
    fn encode(&mut self, item: Vec<u8>, dst: &mut EncodeBuf<'_>) -> Result<(), Self::Error> {
        dst.put_slice(&item);
        Ok(())
    }
}
impl Decoder for RawDec {
    type Item = Vec<u8>;
    type Error = tonic::Status;
    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<Vec<u8>>, Self::Error> {
        let mut v = vec![0; src.remaining()];
        src.copy_to_slice(&mut v);
        Ok(Some(v))
    }
}
impl Codec for RawCodec {
    type Encode = Vec<u8>;
    type Decode = Vec<u8>;
    type Encoder = RawEnc;
    type Decoder = RawDec;
    fn encoder(&mut self) -> RawEnc {
        RawEnc
    }
    fn decoder(&mut self) -> RawDec {
        RawDec
    }
}

/// Descriptors of the dish API, read from the dish by reflection.
#[derive(Clone)]
pub struct Schema {
    pub request: MessageDescriptor,
    pub response: MessageDescriptor,
}

#[derive(Clone)]
pub struct Dish {
    channel: Channel,
    schema: Schema,
    pub target: String,
}

impl Dish {
    /// Connect and load the API schema by reflection (one-off, ~0.1 s on a Standard dish).
    pub async fn connect(target: &str, timeout: Duration) -> Result<Dish> {
        let channel = Endpoint::from_shared(format!("http://{target}"))?
            .connect_timeout(timeout)
            .timeout(timeout)
            .tcp_nodelay(true)
            .http2_adaptive_window(true)
            .connect()
            .await
            .with_context(|| format!("connect {target}"))?;
        let pool = reflect(channel.clone(), timeout).await.context("reading the dish API by reflection")?;
        let request = pool.get_message_by_name("SpaceX.API.Device.Request").ok_or_else(|| anyhow!("no Request type"))?;
        let response = pool.get_message_by_name("SpaceX.API.Device.Response").ok_or_else(|| anyhow!("no Response type"))?;
        Ok(Dish { channel, schema: Schema { request, response }, target: target.to_string() })
    }

    /// Call `Handle` with one request field set (e.g. "get_status", "get_diagnostics") to an empty
    /// message; returns the set oneof answer (e.g. "dish_get_status") as JSON.
    pub async fn call(&self, request_field: &str, timeout: Duration) -> Result<(String, serde_json::Value)> {
        let req_desc = &self.schema.request;
        let field = req_desc.get_field_by_name(request_field).ok_or_else(|| anyhow!("dish API has no request {request_field}"))?;
        let inner = match field.kind() {
            prost_reflect::Kind::Message(m) => DynamicMessage::new(m),
            _ => bail!("{request_field} is not a message field"),
        };
        let mut req = DynamicMessage::new(req_desc.clone());
        req.set_field(&field, Value::Message(inner));
        let bytes = req.encode_to_vec();

        let mut grpc = tonic::client::Grpc::new(self.channel.clone());
        grpc.ready().await.map_err(|e| anyhow!("channel not ready: {e}"))?;
        let mut r = tonic::Request::new(bytes);
        r.set_timeout(timeout);
        let resp = grpc
            .unary(r, tonic::codegen::http::uri::PathAndQuery::from_static(METHOD), RawCodec)
            .await
            .map_err(|s| anyhow!("{}: {}", s.code(), s.message()))?
            .into_inner();
        let msg = DynamicMessage::decode(self.schema.response.clone(), resp.as_slice())?;
        // the answer is the set member of the Response oneof (dish_get_status, ...)
        for (fd, v) in msg.fields() {
            if fd.containing_oneof().is_some() {
                if let Value::Message(m) = v {
                    return Ok((fd.name().to_string(), to_json(m)?));
                }
            }
        }
        bail!("empty answer from the dish")
    }
}

/// JSON like protobuf's MessageToDict(preserving_proto_field_name=True,
/// always_print_fields_with_no_presence=True): proto field names, zero values printed, enums as
/// names, 64-bit integers as strings.
pub fn to_json(m: &DynamicMessage) -> Result<serde_json::Value> {
    let opts = SerializeOptions::new().use_proto_field_name(true).skip_default_fields(false);
    let mut ser = serde_json::Serializer::new(Vec::new());
    m.serialize_with_options(&mut ser, &opts)?;
    Ok(serde_json::from_slice(&ser.into_inner())?)
}

/// Fetch the file descriptors behind the Device service (and their dependencies) by server
/// reflection. Tries reflection v1 first, then v1alpha (what current dish firmware serves).
async fn reflect(channel: Channel, timeout: Duration) -> Result<DescriptorPool> {
    use tonic_reflection::pb::v1alpha::{
        server_reflection_client::ServerReflectionClient, server_reflection_request::MessageRequest,
        server_reflection_response::MessageResponse, ServerReflectionRequest,
    };
    let mut client = ServerReflectionClient::new(channel);
    let mut files: HashMap<String, FileDescriptorProto> = HashMap::new();
    let mut todo: Vec<MessageRequest> = vec![MessageRequest::FileContainingSymbol(SERVICE.into())];
    while let Some(q) = todo.pop() {
        let req = ServerReflectionRequest { host: String::new(), message_request: Some(q) };
        let mut stream = tokio::time::timeout(timeout, client.server_reflection_info(tokio_stream::once(req)))
            .await
            .context("reflection timed out")??
            .into_inner();
        while let Some(r) = tokio::time::timeout(timeout, stream.message()).await.context("reflection timed out")?? {
            match r.message_response {
                Some(MessageResponse::FileDescriptorResponse(f)) => {
                    for raw in f.file_descriptor_proto {
                        let fd = FileDescriptorProto::decode(raw.as_slice())?;
                        let name = fd.name().to_string();
                        if files.contains_key(&name) {
                            continue;
                        }
                        for dep in &fd.dependency {
                            if !files.contains_key(dep) {
                                todo.push(MessageRequest::FileByFilename(dep.clone()));
                            }
                        }
                        files.insert(name, fd);
                    }
                }
                Some(MessageResponse::ErrorResponse(e)) => bail!("reflection error {}: {}", e.error_code, e.error_message),
                _ => {}
            }
        }
    }
    let mut set = FileDescriptorSet { file: files.into_values().collect() };
    // DescriptorPool needs dependencies before dependents
    set.file.sort_by_key(|f| f.dependency.len());
    let mut pool = DescriptorPool::new();
    let mut pending = set.file;
    for _ in 0..pending.len() + 1 {
        let mut left = Vec::new();
        for f in pending {
            if f.dependency.iter().all(|d| pool.get_file_by_name(d).is_some()) {
                pool.add_file_descriptor_proto(f)?;
            } else {
                left.push(f);
            }
        }
        if left.is_empty() {
            return Ok(pool);
        }
        pending = left;
    }
    bail!("unresolvable descriptor dependencies: {:?}", pending.iter().map(|f| f.name()).collect::<Vec<_>>())
}
