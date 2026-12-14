#![cfg(feature = "macros")]

use bytes::Bytes;
use koura_core::{
    CommandMarker, EncryptType, Metadata, OidbCommandMarker, OidbService, PacketEnv, RequestType,
    Service, command, oidb_command, service_dispatch,
    types::{Protocol, ProtocolSet},
};

#[service_dispatch(PingPc, PingAndroid, response = PingResp)]
struct PingReq;

struct PingResp;

#[command("Test.PingPc")]
struct PingPc;

impl Service<PingReq> for PingPc {
    type Response = PingResp;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::D2,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::PC,
    };

    fn encode(_req: PingReq, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(Bytes::new())
    }

    fn decode(_data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        Ok(PingResp)
    }
}

#[oidb_command(0x1234, 1)]
struct PingAndroid;

impl OidbService<PingReq> for PingAndroid {
    type Response = PingResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = Protocol::ANDROID;

    fn encode(_req: PingReq, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(Bytes::new())
    }

    fn decode(_data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        Ok(PingResp)
    }
}

#[test]
fn reexported_macros_work_from_external_crate_context() {
    assert_eq!(PingPc::COMMAND, "Test.PingPc");
    assert_eq!(<PingAndroid as CommandMarker>::COMMAND, "OidbSvcTrpcTcp.0x1234_1");
    assert_eq!(<PingAndroid as OidbCommandMarker>::COMMAND, 0x1234);
    assert_eq!(PingAndroid::SERVICE, 1);

    fn assert_dispatch<T: koura_core::DispatchRequest<Response = PingResp>>() {}
    assert_dispatch::<PingReq>();
}
