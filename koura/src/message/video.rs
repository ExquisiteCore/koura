use std::{
    collections::VecDeque,
    io::{Cursor, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use bytes::Bytes;
use koura_proto::{
    message::v2::{CommonElem, Elem},
    service::highway::v2::{FileInfo, FileType, MsgInfo},
};
use koura_types::message::Video;
use prost::Message;
use tokio::fs::File;

use crate::{
    common::entity::Scene,
    message::{
        LocalImage, MessageDecodeCommonElem, MessageEncode, RichMedia, RichMediaExt,
        utils::parse_hash,
    },
    utils::io::{AsyncStream, hash_reader_with_sha1_stream},
};

impl MessageEncode for Video {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let pb_elem = self
            .opaque
            .ok_or_else(|| anyhow::anyhow!("video is missing opaque msg_info payload"))?;
        let elems = vec![Elem {
            common_elem: Some(CommonElem {
                service_type: Some(48),
                pb_elem: Some(pb_elem),
                business_type: Some(scene.business_type() * 10 + 1),
            }),
            ..Default::default()
        }];
        Ok(elems)
    }
}

impl MessageDecodeCommonElem for Video {
    const SERVICE_TYPE: u32 = 48;
    const CATEGORY: u32 = 1;

    fn decode_common_elem(
        pb_elem: Bytes,
        _elem: Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        let msg_info = MsgInfo::decode(pb_elem.as_ref())?;
        let index_node = msg_info
            .msg_info_body
            .iter()
            .find_map(|body| {
                body.index
                    .as_ref()
                    .filter(|index| index.sub_type.unwrap_or_default() == 0)
            })
            .or_else(|| {
                msg_info
                    .msg_info_body
                    .first()
                    .and_then(|body| body.index.as_ref())
            })
            .ok_or_else(|| anyhow::anyhow!("video msg_info missing index node"))?;
        let FileInfo {
            file_name,
            file_hash,
            file_sha1,
            width,
            height,
            time,
            ..
        } = index_node
            .info
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("video index node missing file info"))?;

        Ok(Some(Self {
            name: file_name.clone().unwrap_or_default(),
            file_uuid: index_node.file_uuid().to_string(),
            md5: parse_hash(file_hash.as_deref().unwrap_or_default())?,
            sha1: parse_hash(file_sha1.as_deref().unwrap_or_default())?,
            width: width.unwrap_or_default(),
            height: height.unwrap_or_default(),
            duration: time.unwrap_or_default(),
            opaque: Some(pb_elem),
        }))
    }
}

/// 本地视频，不能直接发送，需先上传换取 [`Video`]
pub struct LocalVideo {
    pub(crate) size: usize,
    pub(crate) md5: [u8; 16],
    pub(crate) sha1: [u8; 20],
    pub(crate) sha1_states: Vec<Bytes>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) duration: Duration,
    pub(crate) thumbnail: LocalImage,
    pub(crate) stream: Option<AsyncStream>,
}

impl RichMedia for LocalVideo {
    const REQUEST_TYPE: u32 = 2;
    const BUSINESS_TYPE: u32 = 2;
}

impl RichMediaExt for LocalVideo {
    fn build_file_info(&self) -> anyhow::Result<FileInfo> {
        let md5 = hex::encode(self.md5);
        let sha1 = hex::encode(self.sha1);
        let info = FileInfo {
            file_size: Some(self.size as u32),
            file_hash: Some(md5),
            file_sha1: Some(sha1),
            file_name: Some("video.mp4".to_string()),
            r#type: Some(FileType {
                r#type: Some(Self::BUSINESS_TYPE),
                pic_format: Some(0),
                video_format: Some(0),
                voice_format: Some(0),
            }),
            width: Some(self.width),
            height: Some(self.height),
            time: Some(self.duration_secs()),
            original: Some(0),
        };
        Ok(info)
    }
}

impl LocalVideo {
    pub(crate) fn duration_secs(&self) -> u32 {
        self.duration.as_secs_f32().round() as u32
    }

    pub(crate) fn build_thumbnail_file_info(&self) -> anyhow::Result<FileInfo> {
        let mut info = self.thumbnail.build_file_info()?;
        info.file_name = Some(format!("video.{}", self.thumbnail.format));
        info.original = Some(0);
        if info.width.unwrap_or_default() == 0 {
            info.width = Some(self.width);
        }
        if info.height.unwrap_or_default() == 0 {
            info.height = Some(self.height);
        }
        Ok(info)
    }

    /// Returns the streaming SHA-1 checkpoint list (`[intermediate_1MB..., final_sha1]`)
    /// expected by NTQQ Highway video uploads.
    pub(crate) fn highway_sha1_hashes(&self) -> Vec<Bytes> {
        let mut hashes = Vec::with_capacity(self.sha1_states.len() + 1);
        hashes.extend(self.sha1_states.iter().cloned());
        hashes.push(Bytes::copy_from_slice(&self.sha1));
        hashes
    }

    pub fn from_parts(
        data: impl Into<Bytes>,
        thumbnail: LocalImage,
        width: u32,
        height: u32,
        duration: Duration,
    ) -> Self {
        let data = data.into();
        let hashes = hash_reader_with_sha1_stream(&mut Cursor::new(data.as_ref()))
            .expect("in-memory cursor read cannot fail");

        Self {
            size: hashes.size,
            md5: hashes.md5,
            sha1: hashes.sha1,
            sha1_states: hashes.sha1_states,
            width,
            height,
            duration,
            thumbnail,
            stream: Some(Box::new(Cursor::new(data))),
        }
    }

    pub async fn from_path_with_thumbnail(
        path: impl AsRef<Path>,
        thumbnail: LocalImage,
        width: u32,
        height: u32,
        duration: Duration,
    ) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (file, hashes) = tokio::task::spawn_blocking(move || {
            let mut file = std::fs::File::open(&path)?;
            let hashes = hash_reader_with_sha1_stream(&mut file)?;
            file.seek(SeekFrom::Start(0))?;
            anyhow::Ok((file, hashes))
        })
        .await??;

        Ok(Self {
            size: hashes.size,
            md5: hashes.md5,
            sha1: hashes.sha1,
            sha1_states: hashes.sha1_states,
            width,
            height,
            duration,
            thumbnail,
            stream: Some(Box::new(File::from_std(file))),
        })
    }

    #[cfg(feature = "video-probe")]
    pub async fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (file, hashes, width, height, duration, thumbnail) =
            tokio::task::spawn_blocking(move || {
                let inspected = koura_media::video::inspect(koura_media::MediaSource::path(&path))
                    .jpeg()
                    .run()?;
                let thumbnail = LocalImage::from_parts(
                    inspected.image.data,
                    inspected.image.width,
                    inspected.image.height,
                    crate::message::ImageFormat::Jpeg,
                );
                let mut file = std::fs::File::open(&path)?;
                let hashes = hash_reader_with_sha1_stream(&mut file)?;
                file.seek(SeekFrom::Start(0))?;
                anyhow::Ok((
                    file,
                    hashes,
                    inspected.metadata.width,
                    inspected.metadata.height,
                    inspected.metadata.duration.unwrap_or_default(),
                    thumbnail,
                ))
            })
            .await??;

        Ok(Self {
            size: hashes.size,
            md5: hashes.md5,
            sha1: hashes.sha1,
            sha1_states: hashes.sha1_states,
            width,
            height,
            duration,
            thumbnail,
            stream: Some(Box::new(File::from_std(file))),
        })
    }

    #[cfg(feature = "video-probe")]
    pub async fn from_bytes(data: impl Into<Bytes>) -> anyhow::Result<Self> {
        let data = data.into();
        let probe_bytes = data.clone();
        let (width, height, duration, thumbnail) = tokio::task::spawn_blocking(move || {
            let inspected =
                koura_media::video::inspect(koura_media::MediaSource::bytes(probe_bytes))
                    .jpeg()
                    .run()?;
            let thumbnail = LocalImage::from_parts(
                inspected.image.data,
                inspected.image.width,
                inspected.image.height,
                crate::message::ImageFormat::Jpeg,
            );
            anyhow::Ok((
                inspected.metadata.width,
                inspected.metadata.height,
                inspected.metadata.duration.unwrap_or_default(),
                thumbnail,
            ))
        })
        .await??;

        Ok(Self::from_parts(data, thumbnail, width, height, duration))
    }
}
