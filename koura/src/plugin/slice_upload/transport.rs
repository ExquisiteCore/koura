use std::{net::SocketAddr, time::Duration};

use bytes::Bytes;
use digest::Digest;
use koura_proto::service::v2::{CumulateSha1, ReqBody, RspBody, SliceUploadReq};
use prost::Message;
use sha1::Sha1;

#[derive(Debug, Clone)]
pub struct EndPoint {
    pub addr: SocketAddr,
    pub domain: String,
    pub request_timeout: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum SliceUploadError {
    #[error("sliceupload server error {code}: {message}")]
    Service {
        code: i32,
        message: String,
        retryable: bool,
        retry_type: u32,
        retry_gap_ms: u64,
    },
    #[error("sliceupload HTTP status {status}: {body}")]
    HttpStatus { status: u16, body: String },
    #[error("sliceupload response body too large (exceeded {limit} bytes)")]
    ResponseTooLarge { limit: usize },
    #[error("sliceupload invalid response: {0}")]
    InvalidResponse(String),
}

#[async_trait::async_trait]
pub trait Transport: Sized + Send + Sync {
    async fn connect(end_point: &EndPoint) -> anyhow::Result<Self>;
    async fn upload_slice(&self, url: &str, data: Bytes) -> anyhow::Result<Bytes>;
}

#[derive(Debug, Clone)]
pub(crate) struct SliceInitInfo {
    pub cumulate_sha1: Vec<Bytes>,
    pub extend_type: u32,
    pub extend_info: Bytes,
}

#[derive(Debug, Clone)]
pub(crate) struct SliceContext {
    pub upload_seq: u64,
    pub app_id: u32,
    pub file_uuid: String,
}

#[derive(Debug)]
pub(crate) struct Slice {
    pub start_pos: u64,
    pub data: Bytes,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SliceAck {
    pub renewed_ukey: Option<Bytes>,
    pub progress: Option<f32>,
}

impl Slice {
    pub(crate) fn encode(self, ctx: &SliceContext, ukey: Bytes) -> Bytes {
        self.encode_inner(ctx, ukey, None)
    }

    pub(crate) fn encode_with_init_info(
        self,
        ctx: &SliceContext,
        ukey: Bytes,
        init: &SliceInitInfo,
    ) -> Bytes {
        self.encode_inner(ctx, ukey, Some(init))
    }

    fn encode_inner(
        self,
        ctx: &SliceContext,
        ukey: Bytes,
        init: Option<&SliceInitInfo>,
    ) -> Bytes {
        debug_assert!(!self.data.is_empty(), "slice data must be non-empty");
        let sha1_digest = Sha1::digest(&self.data);
        let end_pos = self.start_pos + self.data.len() as u64 - 1;

        let (cumulate_sha1, extend_type, extend_info) = match init {
            Some(init) => (
                (!init.cumulate_sha1.is_empty()).then(|| CumulateSha1 {
                    sha1: init.cumulate_sha1.clone(),
                }),
                Some(init.extend_type),
                Some(init.extend_info.clone()),
            ),
            None => (None, Some(0), Some(Bytes::new())),
        };

        let slice = SliceUploadReq {
            file_uuid: Some(ctx.file_uuid.clone()),
            ukey: Some(ukey),
            start_pos: Some(self.start_pos),
            end_pos: Some(end_pos),
            range_sha1: Some(Bytes::copy_from_slice(sha1_digest.as_slice())),
            cumulate_sha1,
            file_range_data: Some(self.data),
            extend_type,
            extend_info,
        };

        let req = ReqBody {
            cmd: Some(0),
            appid: Some(ctx.app_id),
            seq: Some(ctx.upload_seq),
            upload_req: Some(slice),
        };
        req.encode_to_vec().into()
    }
}

pub(crate) fn decode_slice_response(
    expected_seq: u64,
    payload: Bytes,
) -> anyhow::Result<SliceAck> {
    let rsp = RspBody::decode(payload)?;

    if rsp.error_code.is_none() && rsp.upload_rsp.is_none() {
        return Err(
            SliceUploadError::InvalidResponse("response has no upload result".into()).into(),
        );
    }

    if let Some(seq) = rsp.seq
        && seq != expected_seq
    {
        return Err(SliceUploadError::InvalidResponse(format!(
            "upload seq mismatch: expected {expected_seq}, got {seq}"
        ))
        .into());
    }

    let error_code = rsp.error_code.unwrap_or_default();
    if error_code != 0 {
        return Err(SliceUploadError::Service {
            code: error_code,
            message: rsp.error_msg.unwrap_or_default(),
            retryable: rsp.retryable.unwrap_or(false),
            retry_type: rsp.retry_type.unwrap_or_default(),
            retry_gap_ms: rsp.retry_gap_ms.unwrap_or_default(),
        }
        .into());
    }

    let (renewed_ukey, progress) = match rsp.upload_rsp {
        Some(upload_rsp) => {
            let renewed = if upload_rsp.is_ukey_changed == Some(true) {
                Some(Bytes::from(upload_rsp.new_u_key.unwrap_or_default()))
            } else {
                None
            };
            (renewed, upload_rsp.progress)
        }
        None => (None, None),
    };

    Ok(SliceAck {
        renewed_ukey,
        progress,
    })
}
