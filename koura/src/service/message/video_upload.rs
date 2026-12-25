use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::service::highway::v2::{
    ExtBizInfo, FileInfo, MsgInfo, Ntv2RichMediaResp, PicExtBizInfo, PttExtBizInfo, UploadResp,
    VideoExtBizInfo,
};
use prost::Message;

use crate::{
    common::{Bot, ProtocolSet, entity::Scene},
    message::{LocalVideo, RichMediaExt, Video},
    plugin::highway::require_bot_highway,
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext,
        packet::nt_v2_richmedia::{
            build_upload_request_with_sub_files, gen_ext_with_hashes, gen_sub_ext,
        },
    },
};

const THUMBNAIL_SUB_FILE_TYPE: u32 = 100;
const PRIVATE_VIDEO_HIGHWAY_CMD: u32 = 1001;
const PRIVATE_VIDEO_THUMB_HIGHWAY_CMD: u32 = 1002;
const GROUP_VIDEO_HIGHWAY_CMD: u32 = 1005;
const GROUP_VIDEO_THUMB_HIGHWAY_CMD: u32 = 1006;

#[oidb_command(0x11e9, 100)]
pub(crate) struct PrivateVideoUploadReq {
    uin: i64,
    uid: String,
    file_info: FileInfo,
    thumbnail_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[oidb_command(0x11ea, 100)]
pub(crate) struct GroupVideoUploadReq {
    group: i64,
    file_info: FileInfo,
    thumbnail_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[derive(Debug)]
pub(crate) struct VideoUploadResp {
    upload: UploadResp,
}

impl OidbServiceRequest for PrivateVideoUploadReq {
    type Response = VideoUploadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request_with_sub_files::<LocalVideo>(
            Scene::Private(self.uin, self.uid),
            self.file_info,
            vec![(THUMBNAIL_SUB_FILE_TYPE, self.thumbnail_info)],
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_video_upload_resp(data)
    }
}

impl OidbServiceRequest for GroupVideoUploadReq {
    type Response = VideoUploadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request_with_sub_files::<LocalVideo>(
            Scene::Group(self.group),
            self.file_info,
            vec![(THUMBNAIL_SUB_FILE_TYPE, self.thumbnail_info)],
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_video_upload_resp(data)
    }
}

fn decode_video_upload_resp(data: Bytes) -> anyhow::Result<VideoUploadResp> {
    let resp = Ntv2RichMediaResp::decode(data)?;
    let upload = resp
        .upload
        .ok_or_else(|| anyhow::anyhow!("empty upload response"))?;
    Ok(VideoUploadResp { upload })
}

fn video_ext_biz_info() -> ExtBizInfo {
    ExtBizInfo {
        pic: Some(PicExtBizInfo {
            biz_type: Some(0),
            text_summary: Some(String::new()),
            ..Default::default()
        }),
        video: Some(VideoExtBizInfo {
            bytes_pb_reserve: Some(Bytes::from_static(&[0x80, 0x01, 0x00])),
            ..Default::default()
        }),
        ptt: Some(PttExtBizInfo {
            bytes_reserve: Some(Bytes::new()),
            bytes_pb_reserve: Some(Bytes::new()),
            bytes_general_flags: Some(Bytes::new()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(super) async fn upload_private_video(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    video: &LocalVideo,
) -> anyhow::Result<VideoUploadResp> {
    ctx.send_request(PrivateVideoUploadReq {
        uin,
        uid,
        file_info: video.build_file_info()?,
        thumbnail_info: video.build_thumbnail_file_info()?,
        ext_biz_info: video_ext_biz_info(),
    })
    .await
}

pub(super) async fn upload_group_video(
    ctx: &ServiceContext,
    group: i64,
    video: &LocalVideo,
) -> anyhow::Result<VideoUploadResp> {
    ctx.send_request(GroupVideoUploadReq {
        group,
        file_info: video.build_file_info()?,
        thumbnail_info: video.build_thumbnail_file_info()?,
        ext_biz_info: video_ext_biz_info(),
    })
    .await
}

async fn upload_video_media(
    bot: &Bot,
    mut video: LocalVideo,
    upload: UploadResp,
    video_cmd: u32,
    thumb_cmd: u32,
) -> anyhow::Result<Video> {
    let highway = require_bot_highway(bot)?;
    let block_size = highway.block_size() as u32;

    if let Some(ext) = gen_ext_with_hashes(&upload, block_size, video.highway_sha1_hashes()) {
        let mut stream = video
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("video stream empty"))?;
        highway
            .upload(
                bot.service(),
                video_cmd,
                &mut stream,
                video.size,
                video.md5,
                Some(ext.encode_to_vec().into()),
            )
            .await?;
    }

    if let Some(sub_file_info) = upload.sub_file_infos.first()
        && let Some(sub_ext) = gen_sub_ext(
            &upload,
            sub_file_info,
            block_size,
            vec![Bytes::copy_from_slice(&video.thumbnail.sha1)],
        )
    {
        let mut thumb_stream = video
            .thumbnail
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("video thumbnail stream empty"))?;
        highway
            .upload(
                bot.service(),
                thumb_cmd,
                &mut thumb_stream,
                video.thumbnail.size,
                video.thumbnail.md5,
                Some(sub_ext.encode_to_vec().into()),
            )
            .await?;
    }

    build_video(video, upload.msg_info.unwrap_or_default())
}

pub(super) async fn bot_upload_private_video(
    bot: &Bot,
    uin: i64,
    video: LocalVideo,
) -> anyhow::Result<Video> {
    let uid = bot.resolve_uid_required(uin)?.to_string();
    let upload_resp = upload_private_video(bot.service(), uin, uid, &video).await?;
    upload_video_media(
        bot,
        video,
        upload_resp.upload,
        PRIVATE_VIDEO_HIGHWAY_CMD,
        PRIVATE_VIDEO_THUMB_HIGHWAY_CMD,
    )
    .await
}

pub(super) async fn bot_upload_group_video(
    bot: &Bot,
    group: i64,
    video: LocalVideo,
) -> anyhow::Result<Video> {
    let upload_resp = upload_group_video(bot.service(), group, &video).await?;
    upload_video_media(
        bot,
        video,
        upload_resp.upload,
        GROUP_VIDEO_HIGHWAY_CMD,
        GROUP_VIDEO_THUMB_HIGHWAY_CMD,
    )
    .await
}

fn build_video(local_video: LocalVideo, msg_info: MsgInfo) -> anyhow::Result<Video> {
    let index0 = msg_info
        .msg_info_body
        .first()
        .ok_or_else(|| anyhow::anyhow!("message info body empty"))?
        .index
        .as_ref();
    let duration = local_video.duration_secs();
    Ok(Video {
        name: index0
            .and_then(|t| t.info.as_ref())
            .and_then(|t| t.file_name.clone())
            .unwrap_or_default(),
        file_uuid: index0.and_then(|t| t.file_uuid.clone()).unwrap_or_default(),
        md5: local_video.md5,
        sha1: local_video.sha1,
        width: local_video.width,
        height: local_video.height,
        duration,
        opaque: Some(msg_info.encode_to_vec().into()),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use koura_core::{Extensions, OidbCommandMarker, SsoAuth};
    use koura_types::{AppInfo, DeviceInfo, Protocol, Sig, WtLoginSdkInfo};
    use koura_proto::service::highway::v2::{
        IPv4, IndexNode, MsgInfoBody, Ntv2RichMediaReq, SubFileInfo,
    };

    use super::*;
    use crate::{
        message::{Element, ImageFormat, LocalImage, MessageChain, encode_chain, parse_elements},
        utils::io::SHA1_STREAM_BLOCK_SIZE,
    };

    fn test_env() -> (AppInfo, DeviceInfo, SsoAuth, Extensions) {
        let app_info = AppInfo {
            current_version: "7.0.1".into(),
            pt_version: "2.0.0".into(),
            sso_version: 23,
            package_name: "com.tencent.qq".into(),
            apk_signature_md5: Bytes::new(),
            sdk_info: WtLoginSdkInfo {
                sdk_build_time: 0,
                sdk_version: "0.0.1".into(),
                misc_bitmap: 0,
                sub_sigmap: 0,
                main_sigmap: Sig::empty(),
            },
            app_id: 1,
            sub_app_id: 1,
            qua: "TEST".into(),
            app_client_version: 1,
            protocol: Protocol::MacOs,
        };
        let device_info = DeviceInfo::random("Mac", "", "", "mac");
        let auth = SsoAuth::default();
        let extensions = Extensions::new();
        (app_info, device_info, auth, extensions)
    }

    fn sample_local_video(video_bytes: Vec<u8>) -> LocalVideo {
        let thumb =
            LocalImage::from_parts(vec![0xFF, 0xD8, 0xFF, 0xD9], 640, 360, ImageFormat::Jpeg);
        LocalVideo::from_parts(video_bytes, thumb, 1280, 720, Duration::from_secs(12))
    }

    #[test]
    fn video_oidb_commands_and_upload_request_encoding() {
        assert_eq!(
            <PrivateVideoUploadReq as OidbCommandMarker>::COMMAND,
            0x11e9
        );
        assert_eq!(<PrivateVideoUploadReq as OidbCommandMarker>::SERVICE, 100);
        assert_eq!(<GroupVideoUploadReq as OidbCommandMarker>::COMMAND, 0x11ea);
        assert_eq!(<GroupVideoUploadReq as OidbCommandMarker>::SERVICE, 100);

        let (app_info, device_info, auth, extensions) = test_env();
        let env = PacketEnv {
            app_info: &app_info,
            device_info: &device_info,
            auth: &auth,
            extensions: &extensions,
        };
        let video = sample_local_video(vec![0x55; 2048]);

        let private_bytes = PrivateVideoUploadReq {
            uin: 12345,
            uid: "u_target".into(),
            file_info: video.build_file_info().unwrap(),
            thumbnail_info: video.build_thumbnail_file_info().unwrap(),
            ext_biz_info: video_ext_biz_info(),
        }
        .encode(&env)
        .unwrap();
        let private_pb = Ntv2RichMediaReq::decode(private_bytes).unwrap();
        let head = private_pb.req_head.unwrap();
        assert_eq!(head.common.unwrap().command, Some(100));
        let scene = head.scene.unwrap();
        assert_eq!(scene.request_type, Some(2));
        assert_eq!(scene.business_type, Some(2));
        assert_eq!(scene.scene_type, Some(1));
        assert_eq!(scene.c2_c.unwrap().target_uid.as_deref(), Some("u_target"));

        let upload = private_pb.upload.unwrap();
        assert_eq!(upload.upload_info.len(), 2);
        assert_eq!(upload.upload_info[0].sub_file_type, Some(0));
        assert_eq!(
            upload.upload_info[0]
                .file_info
                .as_ref()
                .unwrap()
                .r#type
                .as_ref()
                .unwrap()
                .r#type,
            Some(2)
        );
        assert_eq!(upload.upload_info[1].sub_file_type, Some(100));
        assert_eq!(
            upload.upload_info[1]
                .file_info
                .as_ref()
                .unwrap()
                .r#type
                .as_ref()
                .unwrap()
                .r#type,
            Some(1)
        );
        assert_eq!(
            upload
                .ext_biz_info
                .unwrap()
                .video
                .unwrap()
                .bytes_pb_reserve
                .as_deref(),
            Some(&[0x80, 0x01, 0x00][..])
        );

        let group_bytes = GroupVideoUploadReq {
            group: 987654,
            file_info: video.build_file_info().unwrap(),
            thumbnail_info: video.build_thumbnail_file_info().unwrap(),
            ext_biz_info: video_ext_biz_info(),
        }
        .encode(&env)
        .unwrap();
        let group_pb = Ntv2RichMediaReq::decode(group_bytes).unwrap();
        let group_scene = group_pb.req_head.unwrap().scene.unwrap();
        assert_eq!(group_scene.scene_type, Some(2));
        assert_eq!(group_scene.group.unwrap().group_uin, Some(987654));
    }

    #[test]
    fn video_highway_ext_and_sub_ext_generation() {
        let video = sample_local_video(vec![0x77; SHA1_STREAM_BLOCK_SIZE + 128]);
        let hashes = video.highway_sha1_hashes();
        assert_eq!(hashes.len(), 2);
        assert_eq!(hashes[1].as_ref(), video.sha1.as_slice());

        let msg_info = MsgInfo {
            msg_info_body: vec![MsgInfoBody {
                index: Some(IndexNode {
                    info: Some(video.build_file_info().unwrap()),
                    file_uuid: Some("video-uuid-1".into()),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        };
        let upload = UploadResp {
            u_key: Some("video-ukey".into()),
            i_pv4s: vec![IPv4 {
                out_ip: Some(u32::from_le_bytes([127, 0, 0, 1])),
                out_port: Some(8080),
                ..Default::default()
            }],
            msg_info: Some(msg_info.clone()),
            sub_file_infos: vec![SubFileInfo {
                sub_type: Some(100),
                u_key: Some("thumb-ukey".into()),
                i_pv4s: vec![IPv4 {
                    out_ip: Some(u32::from_le_bytes([10, 0, 0, 2])),
                    out_port: Some(443),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };

        let main_ext = gen_ext_with_hashes(&upload, 1024 * 1024, hashes.clone()).unwrap();
        assert_eq!(main_ext.file_uuid.as_deref(), Some("video-uuid-1"));
        assert_eq!(main_ext.u_key.as_deref(), Some("video-ukey"));
        assert_eq!(main_ext.hash.unwrap().file_sha1, hashes);
        assert_eq!(
            main_ext.network.unwrap().i_pv4s[0]
                .domain
                .as_ref()
                .unwrap()
                .ip
                .as_deref(),
            Some("127.0.0.1")
        );

        let sub_ext = gen_sub_ext(
            &upload,
            &upload.sub_file_infos[0],
            1024 * 1024,
            vec![Bytes::copy_from_slice(&video.thumbnail.sha1)],
        )
        .unwrap();
        assert_eq!(sub_ext.file_uuid.as_deref(), Some("video-uuid-1"));
        assert_eq!(sub_ext.u_key.as_deref(), Some("thumb-ukey"));
        assert_eq!(
            sub_ext.network.unwrap().i_pv4s[0]
                .domain
                .as_ref()
                .unwrap()
                .ip
                .as_deref(),
            Some("10.0.0.2")
        );

        // Fast-upload skip when u_key is empty or None
        let fast_upload = UploadResp {
            u_key: Some(String::new()),
            msg_info: Some(msg_info),
            sub_file_infos: vec![SubFileInfo {
                sub_type: Some(100),
                u_key: None,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(gen_ext_with_hashes(&fast_upload, 1024 * 1024, vec![]).is_none());
        assert!(
            gen_sub_ext(
                &fast_upload,
                &fast_upload.sub_file_infos[0],
                1024 * 1024,
                vec![]
            )
            .is_none()
        );
    }

    #[test]
    fn video_element_encode_and_decode_roundtrip() {
        let local_video = sample_local_video(vec![0x22; 512]);
        let msg_info = MsgInfo {
            msg_info_body: vec![MsgInfoBody {
                index: Some(IndexNode {
                    info: Some(local_video.build_file_info().unwrap()),
                    file_uuid: Some("uuid-video-roundtrip".into()),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        };
        let video = build_video(local_video, msg_info).unwrap();
        assert_eq!(video.to_string(), "[视频]");

        for (scene, expected_biz) in [
            (Scene::Private(10001, "u_abc".into()), 11u32),
            (Scene::Group(20002), 21u32),
        ] {
            let elems = encode_chain(MessageChain::new().video(video.clone()), &scene).unwrap();
            assert_eq!(elems.len(), 1);
            let common = elems[0].common_elem.as_ref().unwrap();
            assert_eq!(common.service_type, Some(48));
            assert_eq!(common.business_type, Some(expected_biz));

            let decoded = parse_elements(&scene, elems).unwrap();
            assert_eq!(decoded.len(), 1);
            match &decoded[0] {
                Element::Video(v) => {
                    assert_eq!(v.file_uuid, "uuid-video-roundtrip");
                    assert_eq!(v.name, "video.mp4");
                    assert_eq!(v.width, 1280);
                    assert_eq!(v.height, 720);
                    assert_eq!(v.duration, 12);
                    assert_eq!(v.md5, video.md5);
                    assert_eq!(v.sha1, video.sha1);
                    assert!(v.opaque.is_some());
                }
                other => panic!("expected Element::Video, got {other:?}"),
            }
        }
    }
}
