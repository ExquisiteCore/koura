use std::{
    io::SeekFrom,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, bail};
use arc_swap::ArcSwap;
use bytes::Bytes;
use futures_util::{TryStreamExt, stream};
use koura_proto::service::highway::v2::{IPv4, IPv6, UploadResp};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};
use tracing::debug;

use super::{
    http::HttpTransport,
    transport::{EndPoint, Slice, SliceContext, SliceInitInfo, Transport, decode_slice_response},
};
use crate::utils::io::{SHA1_STATE_PIECE_SIZE, compute_sha1_states};

pub const DEFAULT_SLICE_SIZE: usize = 1 << 20;
pub const DEFAULT_CONCURRENCY: usize = 4;
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_DOMAIN: &str = "multimedia.nt.qq.com.cn";
pub const DEFAULT_HTTPS_PORT: u16 = 443;

static NEXT_UPLOAD_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct SliceUploadConfig {
    pub slice_size: usize,
    pub concurrency: usize,
    pub request_timeout: Duration,
    pub endpoint: SocketAddr,
    pub domain: String,
}

impl SliceUploadConfig {
    pub fn endpoint(&self) -> EndPoint {
        EndPoint {
            addr: self.endpoint,
            domain: self.domain.clone(),
            request_timeout: self.request_timeout,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SliceUploadMeta {
    pub file_uuid: String,
    pub ukey: Bytes,
    pub app_id: u32,
    pub extend_type: u32,
    pub extend_info: Bytes,
    pub cumulate_sha1: Vec<Bytes>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceUploadResult {
    pub upload_seq: u64,
    pub ukey: Bytes,
    pub skipped: bool,
}

/// Uploads the primary file (`subtype == 0`) negotiated in `upload_resp` using [`HttpTransport`].
///
/// If the server indicates rapid upload (missing/empty `u_key`), this returns immediately with
/// `skipped = true`. If the server renews the `u_key` during upload, `upload_resp` is updated.
pub async fn upload<R: AsyncRead + AsyncSeek + Unpin>(
    data_stream: &mut R,
    file_size: usize,
    upload_resp: &mut UploadResp,
) -> anyhow::Result<SliceUploadResult> {
    upload_subfile(data_stream, file_size, upload_resp, 0).await
}

/// Uploads the primary file (`subtype == 0`) or a negotiated subfile using [`HttpTransport`].
pub async fn upload_subfile<R: AsyncRead + AsyncSeek + Unpin>(
    data_stream: &mut R,
    file_size: usize,
    upload_resp: &mut UploadResp,
    subtype: u32,
) -> anyhow::Result<SliceUploadResult> {
    upload_subfile_with_transport::<HttpTransport, _>(
        data_stream,
        file_size,
        upload_resp,
        subtype,
        DEFAULT_REQUEST_TIMEOUT,
    )
    .await
}

/// Uploads the negotiated file or subfile over a pluggable [`Transport`].
pub async fn upload_subfile_with_transport<T: Transport, R: AsyncRead + AsyncSeek + Unpin>(
    data_stream: &mut R,
    file_size: usize,
    upload_resp: &mut UploadResp,
    subtype: u32,
    request_timeout: Duration,
) -> anyhow::Result<SliceUploadResult> {
    let Some(prepared) = prepare_upload(upload_resp, subtype, request_timeout)? else {
        return Ok(SliceUploadResult {
            upload_seq: 0,
            ukey: Bytes::new(),
            skipped: true,
        });
    };

    if file_size == 0 {
        bail!("sliceupload: positive file_size is required");
    }

    data_stream.seek(SeekFrom::Start(0)).await?;
    let cumulate_sha1 = compute_sha1_states(
        &mut data_stream.take(file_size as u64),
        SHA1_STATE_PIECE_SIZE,
    )
    .await?;
    data_stream.seek(SeekFrom::Start(0)).await?;
    let meta = SliceUploadMeta {
        cumulate_sha1,
        ..prepared.meta
    };

    debug!(
        domain = %prepared.config.domain,
        endpoint = %prepared.config.endpoint,
        slice_size = prepared.config.slice_size,
        concurrency = prepared.config.concurrency,
        subtype,
        "starting slice upload"
    );

    let transport = T::connect(&prepared.config.endpoint()).await?;
    let result =
        upload_with_connected_transport(&transport, &prepared.config, meta, data_stream, file_size)
            .await?;

    apply_renewed_ukey(upload_resp, subtype, result.ukey.clone());
    Ok(result)
}

/// Executes the three-phase slice upload protocol over an already-connected [`Transport`]:
/// 1. First slice serially (carries `cumulate_sha1` and storage extension metadata).
/// 2. Middle slices concurrently with bounded concurrency via `try_unfold`.
/// 3. Last slice serially after all previous slices complete.
pub async fn upload_with_connected_transport<T: Transport, R: AsyncRead + AsyncSeek + Unpin>(
    transport: &T,
    config: &SliceUploadConfig,
    meta: SliceUploadMeta,
    data_stream: &mut R,
    file_size: usize,
) -> anyhow::Result<SliceUploadResult> {
    if file_size == 0 {
        bail!("sliceupload: positive file_size is required");
    }
    if meta.file_uuid.is_empty() || meta.ukey.is_empty() {
        bail!("sliceupload: file_uuid and ukey are required");
    }
    if config.domain.is_empty() {
        bail!("sliceupload: domain is required");
    }

    let slice_size = config.slice_size.max(1);
    let concurrency = config.concurrency.max(1);
    let upload_seq = NEXT_UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
    let url = format!("https://{}/sliceupload", config.domain);

    let ctx = SliceContext {
        upload_seq,
        app_id: meta.app_id,
        file_uuid: meta.file_uuid,
    };
    let init_info = SliceInitInfo {
        cumulate_sha1: meta.cumulate_sha1,
        extend_type: meta.extend_type,
        extend_info: meta.extend_info,
    };
    let ukey = ArcSwap::from_pointee(meta.ukey);

    data_stream.seek(SeekFrom::Start(0)).await?;

    let first_end = slice_size.min(file_size);
    let last_start = (file_size - 1) / slice_size * slice_size;

    // Phase 1: first slice (serial).
    let first_data = read_slice(data_stream, 0, first_end, file_size).await?;
    send_slice(
        transport,
        &url,
        &ctx,
        &ukey,
        Slice {
            start_pos: 0,
            data: first_data,
        },
        Some(&init_info),
    )
    .await?;

    if first_end == file_size {
        return Ok(SliceUploadResult {
            upload_seq,
            ukey: (**ukey.load()).clone(),
            skipped: false,
        });
    }

    // Phase 2: middle slices [first_end, last_start) (bounded concurrency).
    // When there are only 2 slices, first_end == last_start and the stream ends immediately.
    let middle_slices = stream::try_unfold(
        (&mut *data_stream, first_end),
        move |(data_stream, offset)| async move {
            if offset >= last_start {
                return Ok::<_, anyhow::Error>(None);
            }
            let len = slice_size.min(last_start - offset);
            let data = read_slice(data_stream, offset, len, file_size).await?;
            Ok(Some(((offset, data), (data_stream, offset + len))))
        },
    );

    let url_ref = url.as_str();
    let ctx_ref = &ctx;
    let ukey_ref = &ukey;
    middle_slices
        .try_for_each_concurrent(concurrency, move |(offset, data)| async move {
            send_slice(
                transport,
                url_ref,
                ctx_ref,
                ukey_ref,
                Slice {
                    start_pos: offset as u64,
                    data,
                },
                None,
            )
            .await
        })
        .await?;

    // Phase 3: last slice [last_start, file_size) (serial, cursor is already at last_start).
    let last_len = file_size - last_start;
    let last_data = read_slice(data_stream, last_start, last_len, file_size).await?;
    send_slice(
        transport,
        &url,
        &ctx,
        &ukey,
        Slice {
            start_pos: last_start as u64,
            data: last_data,
        },
        None,
    )
    .await?;

    Ok(SliceUploadResult {
        upload_seq,
        ukey: (**ukey.load()).clone(),
        skipped: false,
    })
}

async fn read_slice<R: AsyncRead + Unpin>(
    data_stream: &mut R,
    offset: usize,
    len: usize,
    file_size: usize,
) -> anyhow::Result<Bytes> {
    let mut buf = vec![0u8; len];
    data_stream.read_exact(&mut buf).await.with_context(|| {
        format!("sliceupload read failed: offset={offset}, slice_len={len}, file_size={file_size}")
    })?;
    Ok(Bytes::from(buf))
}

async fn send_slice<T: Transport>(
    transport: &T,
    url: &str,
    ctx: &SliceContext,
    ukey: &ArcSwap<Bytes>,
    slice: Slice,
    init: Option<&SliceInitInfo>,
) -> anyhow::Result<()> {
    let start_pos = slice.start_pos;
    let slice_len = slice.data.len();
    let current_ukey = (**ukey.load()).clone();
    let body = match init {
        Some(init_info) => slice.encode_with_init_info(ctx, current_ukey, init_info),
        None => slice.encode(ctx, current_ukey),
    };

    let resp_bytes = transport.upload_slice(url, body).await.with_context(|| {
        format!(
            "sliceupload request failed: seq={}, start_pos={start_pos}, slice_len={slice_len}",
            ctx.upload_seq
        )
    })?;

    let ack = decode_slice_response(ctx.upload_seq, resp_bytes).with_context(|| {
        format!(
            "sliceupload response failed: seq={}, start_pos={start_pos}, slice_len={slice_len}",
            ctx.upload_seq
        )
    })?;

    if let Some(new_ukey) = ack.renewed_ukey {
        debug!(seq = ctx.upload_seq, start_pos, "sliceupload ukey renewed");
        ukey.store(Arc::new(new_ukey));
    }

    if let Some(progress) = ack.progress {
        debug!(
            seq = ctx.upload_seq,
            start_pos, progress, "sliceupload slice acknowledged"
        );
    }

    Ok(())
}

struct PreparedUpload {
    config: SliceUploadConfig,
    meta: SliceUploadMeta,
}

fn prepare_upload(
    upload_resp: &UploadResp,
    subtype: u32,
    request_timeout: Duration,
) -> anyhow::Result<Option<PreparedUpload>> {
    let msg_info = upload_resp
        .msg_info
        .as_ref()
        .context("sliceupload: negotiation has no msg_info")?;

    let index = msg_info
        .msg_info_body
        .iter()
        .filter_map(|body| body.index.as_ref())
        .find(|idx| idx.sub_type.unwrap_or(0) == subtype)
        .with_context(|| format!("sliceupload: missing index for subtype {subtype}"))?;

    let file_uuid = index
        .file_uuid
        .as_deref()
        .filter(|uuid| !uuid.is_empty())
        .with_context(|| format!("sliceupload: missing file_uuid for subtype {subtype}"))?
        .to_string();
    let app_id = index.app_id.unwrap_or_default();

    let (ukey, ipv4s, ipv6s): (Option<&Bytes>, &[IPv4], &[IPv6]) = if subtype == 0 {
        (
            upload_resp.ukey.as_ref(),
            &upload_resp.ipv4s,
            &upload_resp.ipv6s,
        )
    } else {
        let sub = upload_resp
            .sub_file_infos
            .iter()
            .find(|s| s.sub_type == Some(subtype))
            .with_context(|| format!("sliceupload: missing subfile info for subtype {subtype}"))?;
        (sub.ukey.as_ref(), &sub.ipv4s, &sub.ipv6s)
    };

    let Some(ukey) = ukey.filter(|k| !k.is_empty()) else {
        // Server confirmed rapid upload (file already exists).
        return Ok(None);
    };

    let endpoint = resolve_endpoint(ipv4s, ipv6s, DEFAULT_HTTPS_PORT)?;
    let domain = upload_resp
        .domain
        .as_deref()
        .filter(|d| !d.is_empty())
        .unwrap_or(DEFAULT_DOMAIN)
        .to_string();

    let (slice_size, concurrency) = match upload_resp.upload_control {
        Some(control) => {
            let slice_size = control
                .slice_size
                .filter(|&s| s > 0)
                .map(|s| usize::try_from(s).context("sliceupload: slice_size overflows usize"))
                .transpose()?
                .unwrap_or(DEFAULT_SLICE_SIZE);
            let concurrency = control
                .concurrency_count
                .filter(|&c| c > 0)
                .map(|c| c as usize)
                .unwrap_or(DEFAULT_CONCURRENCY);
            (slice_size, concurrency)
        }
        None => (DEFAULT_SLICE_SIZE, DEFAULT_CONCURRENCY),
    };

    let (extend_type, extend_info) = upload_resp
        .ext
        .iter()
        .find(|ext| ext.sub_type.unwrap_or(0) == subtype)
        .map(|ext| {
            (
                ext.ext_type.unwrap_or(0),
                ext.ext_value.clone().unwrap_or_default(),
            )
        })
        .unwrap_or_else(|| (0, Bytes::new()));

    Ok(Some(PreparedUpload {
        config: SliceUploadConfig {
            slice_size,
            concurrency,
            request_timeout,
            endpoint,
            domain,
        },
        meta: SliceUploadMeta {
            file_uuid,
            ukey: ukey.clone(),
            app_id,
            extend_type,
            extend_info,
            cumulate_sha1: Vec::new(),
        },
    }))
}

fn resolve_endpoint(ipv4s: &[IPv4], ipv6s: &[IPv6], port: u16) -> anyhow::Result<SocketAddr> {
    if let Some(ip) = ipv4s
        .iter()
        .filter_map(|v| v.out_ip)
        .find(|&ip| ip != 0)
        .map(|ip| IpAddr::V4(Ipv4Addr::from(ip.to_le_bytes())))
    {
        return Ok(SocketAddr::new(ip, port));
    }

    if let Some(ip) = ipv6s
        .iter()
        .filter_map(|v| v.out_ip.as_ref())
        .find_map(|raw| <[u8; 16]>::try_from(raw.as_ref()).ok())
        .map(|octets| IpAddr::V6(Ipv6Addr::from(octets)))
    {
        return Ok(SocketAddr::new(ip, port));
    }

    bail!("sliceupload: negotiation has no valid upload IP")
}

fn apply_renewed_ukey(upload_resp: &mut UploadResp, subtype: u32, ukey: Bytes) {
    if subtype == 0 {
        upload_resp.ukey = Some(ukey);
    } else if let Some(sub) = upload_resp
        .sub_file_infos
        .iter_mut()
        .find(|s| s.sub_type == Some(subtype))
    {
        sub.ukey = Some(ukey);
    }
}
