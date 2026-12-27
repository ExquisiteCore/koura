use anyhow::Context;
use bytes::{Bytes, BytesMut};
use koura_proto::service::v2::RspBody;
use prost::Message;
use reqwest::Method;

use super::transport::{EndPoint, SliceUploadError, Transport};

const MAX_RESPONSE_SIZE: usize = 4 << 20;

#[derive(Debug, Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
}

#[async_trait::async_trait]
impl Transport for HttpTransport {
    async fn connect(end_point: &EndPoint) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(end_point.request_timeout)
            .resolve(end_point.domain.as_str(), end_point.addr)
            .build()?;
        Ok(Self { client })
    }

    async fn upload_slice(&self, url: &str, data: Bytes) -> anyhow::Result<Bytes> {
        let mut rsp = self
            .client
            .request(Method::POST, url)
            .header("Accept", "*/*")
            .header(
                "User-Agent",
                "Mozilla/5.0 (compatible; MSIE 10.0; Windows NT 6.2)",
            )
            .header("X-Retried-Times", "0")
            .header("Content-Length", data.len())
            .body(data)
            .send()
            .await?;

        let status = rsp.status();
        let expected_len = rsp.content_length();
        if let Some(len) = expected_len
            && len > MAX_RESPONSE_SIZE as u64
        {
            return Err(SliceUploadError::ResponseTooLarge {
                limit: MAX_RESPONSE_SIZE,
            }
            .into());
        }

        let mut buf = BytesMut::with_capacity(
            expected_len
                .map(|n| (n as usize).min(MAX_RESPONSE_SIZE))
                .unwrap_or(0),
        );
        while let Some(chunk) = rsp.chunk().await? {
            if buf.len() + chunk.len() > MAX_RESPONSE_SIZE {
                return Err(SliceUploadError::ResponseTooLarge {
                    limit: MAX_RESPONSE_SIZE,
                }
                .into());
            }
            buf.extend_from_slice(&chunk);
        }
        let body = buf.freeze();

        if !status.is_success() {
            if let Ok(parsed) = RspBody::decode(body.as_ref())
                && (parsed.error_code.is_some()
                    || parsed
                        .error_msg
                        .as_deref()
                        .is_some_and(|msg| !msg.is_empty()))
            {
                return Err(SliceUploadError::Service {
                    code: parsed.error_code.unwrap_or_default(),
                    message: parsed.error_msg.unwrap_or_default(),
                    retryable: parsed.retryable.unwrap_or(false),
                    retry_type: parsed.retry_type.unwrap_or_default(),
                    retry_gap_ms: parsed.retry_gap_ms.unwrap_or_default(),
                })
                .with_context(|| format!("sliceupload HTTP status {}", status.as_u16()));
            }

            let preview = String::from_utf8_lossy(&body[..body.len().min(1024)]).into_owned();
            return Err(SliceUploadError::HttpStatus {
                status: status.as_u16(),
                body: preview,
            }
            .into());
        }

        Ok(body)
    }
}
