use std::time::Duration;

use bytes::Bytes;
use jiff::Timestamp;
use koura_macros::{command, service_dispatch};
use koura_proto::system::v2::{SilenceState, SsoHeartBeatRequest, SsoHeartBeatResponse};
use prost::Message;

use crate::{
    common::Protocol,
    service::{EncryptType, Metadata, PacketEnv, RequestType, Service, ServiceContext},
};

pub(crate) const DEFAULT_SSO_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(270);
const MIN_SSO_HEARTBEAT_SECS: u64 = 30;
const MAX_SSO_HEARTBEAT_SECS: u64 = 600;

#[service_dispatch(
    SsoHeartBeatServicePc,
    SsoHeartBeatServiceMobile,
    response = SsoHeartBeatEventResp
)]
pub(crate) struct SsoHeartBeatEventReq;
pub(crate) struct SsoHeartBeatEventResp {
    pub(crate) interval: u64,
}

#[command("trpc.qq_new_tech.status_svc.StatusService.SsoHeartBeat")]
struct SsoHeartBeatServicePc;

impl Service<SsoHeartBeatEventReq> for SsoHeartBeatServicePc {
    type Response = SsoHeartBeatEventResp;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::D2,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::PC,
    };

    fn encode(_req: SsoHeartBeatEventReq, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(SsoHeartBeatRequest {
            r#type: Some(1),
            ..Default::default()
        }
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = SsoHeartBeatResponse::decode(data)?;
        Ok(SsoHeartBeatEventResp {
            interval: resp.interval.unwrap_or_default(),
        })
    }
}

#[command("trpc.qq_new_tech.status_svc.StatusService.SsoHeartBeat")]
struct SsoHeartBeatServiceMobile;

impl Service<SsoHeartBeatEventReq> for SsoHeartBeatServiceMobile {
    type Response = SsoHeartBeatEventResp;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::D2,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::MOBILE,
    };

    fn encode(_req: SsoHeartBeatEventReq, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(SsoHeartBeatRequest {
            r#type: Some(1),
            time: Some(Timestamp::now().as_millisecond() as u64),
            local_silence: Some(SilenceState {
                local_silence: Some(1),
            }),
            ..Default::default()
        }
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = SsoHeartBeatResponse::decode(data)?;
        Ok(SsoHeartBeatEventResp {
            interval: resp.interval.unwrap_or_default(),
        })
    }
}

pub(super) async fn sso_heartbeat(ctx: &ServiceContext) -> anyhow::Result<Duration> {
    let resp = ctx.send_request(SsoHeartBeatEventReq).await?;
    let interval = if resp.interval == 0 {
        DEFAULT_SSO_HEARTBEAT_INTERVAL
    } else {
        Duration::from_secs(
            resp.interval
                .clamp(MIN_SSO_HEARTBEAT_SECS, MAX_SSO_HEARTBEAT_SECS),
        )
    };
    Ok(interval)
}
