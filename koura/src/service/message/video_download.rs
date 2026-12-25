use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::service::highway::v2::{DownloadExt, IndexNode, Ntv2RichMediaResp};
use prost::Message;

use crate::{
    common::{ProtocolSet, entity::Scene},
    message::{LocalVideo, Video},
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext,
        message::utils::{extract_index_node, parse_download_url},
        packet::nt_v2_richmedia::build_download_request,
    },
};

#[oidb_command(0x11e9, 200)]
pub(crate) struct PrivateVideoDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

#[oidb_command(0x11ea, 200)]
pub(crate) struct GroupVideoDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

pub(crate) struct VideoDownloadResp {
    url: String,
}

impl OidbServiceRequest for PrivateVideoDownloadReq {
    type Response = VideoDownloadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalVideo>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(VideoDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

impl OidbServiceRequest for GroupVideoDownloadReq {
    type Response = VideoDownloadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalVideo>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(VideoDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

pub(super) async fn get_private_video_download_url(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    video: &Video,
) -> anyhow::Result<String> {
    let req = PrivateVideoDownloadReq {
        node: extract_index_node(video.opaque.as_deref(), 0)?,
        ext: None,
        scene: Scene::Private(uin, uid),
    };
    Ok(ctx.send_request(req).await?.url)
}

pub(super) async fn get_group_video_download_url(
    ctx: &ServiceContext,
    group: i64,
    video: &Video,
) -> anyhow::Result<String> {
    let req = GroupVideoDownloadReq {
        node: extract_index_node(video.opaque.as_deref(), 0)?,
        ext: None,
        scene: Scene::Group(group),
    };
    Ok(ctx.send_request(req).await?.url)
}

#[cfg(test)]
mod tests {
    use koura_core::{Extensions, OidbCommandMarker, SsoAuth};
    use koura_types::{AppInfo, DeviceInfo, Protocol, Sig, WtLoginSdkInfo};
    use koura_proto::service::highway::v2::{DownloadInfo, DownloadResp, Ntv2RichMediaReq};

    use super::*;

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
        (app_info, device_info, SsoAuth::default(), Extensions::new())
    }

    #[test]
    fn video_download_request_encode_and_response_decode() {
        assert_eq!(
            <PrivateVideoDownloadReq as OidbCommandMarker>::COMMAND,
            0x11e9
        );
        assert_eq!(<PrivateVideoDownloadReq as OidbCommandMarker>::SERVICE, 200);
        assert_eq!(
            <GroupVideoDownloadReq as OidbCommandMarker>::COMMAND,
            0x11ea
        );
        assert_eq!(<GroupVideoDownloadReq as OidbCommandMarker>::SERVICE, 200);

        let (app_info, device_info, auth, extensions) = test_env();
        let env = PacketEnv {
            app_info: &app_info,
            device_info: &device_info,
            auth: &auth,
            extensions: &extensions,
        };

        let encoded = GroupVideoDownloadReq {
            node: IndexNode {
                file_uuid: Some("uuid-v".into()),
                ..Default::default()
            },
            ext: None,
            scene: Scene::Group(54321),
        }
        .encode(&env)
        .unwrap();
        let req = Ntv2RichMediaReq::decode(encoded).unwrap();
        let scene = req.req_head.unwrap().scene.unwrap();
        assert_eq!(scene.request_type, Some(2));
        assert_eq!(scene.business_type, Some(2));
        assert_eq!(scene.scene_type, Some(2));

        let resp_bytes: Bytes = Ntv2RichMediaResp {
            download: Some(DownloadResp {
                r_key_param: Some("&rkey=xyz".into()),
                info: Some(DownloadInfo {
                    domain: Some("multimedia.nt.qq.com.cn".into()),
                    url_path: Some("/download?id=1".into()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec()
        .into();

        let decoded = GroupVideoDownloadReq::decode(resp_bytes, &env).unwrap();
        assert_eq!(
            decoded.url,
            "https://multimedia.nt.qq.com.cn/download?id=1&rkey=xyz"
        );
    }
}
