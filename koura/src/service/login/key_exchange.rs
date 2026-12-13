use bytes::Bytes;
use jiff::Timestamp;
use koura_core::{
    EncryptType, Metadata, PacketEnv, RequestType, ServiceRequest, utils::binary::Writer,
};
use koura_macros::command;
use koura_proto::login::v2::{
    KeyExchangeRequest, KeyExchangeRequestBuf, KeyExchangeResponse as PbKeyExchangeResponse,
    KeyExchangeResponseSecret,
};
use koura_types::ProtocolSet;
use prost::Message;
use sha2::{Digest, Sha256};

use crate::{
    plugin::KeyExchangeSession,
    service::{
        ServiceContext,
        login::{require_session_manager, require_session_manager_from_ext},
    },
    utils::crypto::aes::{aes_gcm_decrypt, aes_gcm_encrypt},
};

const SERVER_PUBLIC_KEY: [u8; 65] = [
    0x04, // uncompressed
    0x9D, 0x14, 0x23, 0x33, 0x27, 0x35, 0x98, 0x0E, 0xDA, 0xBE, 0x7E, 0x9E, 0xA4, 0x51, 0xB3, 0x39,
    0x5B, 0x6F, 0x35, 0x25, 0x0D, 0xB8, 0xFC, 0x56, 0xF2, 0x58, 0x89, 0xF6, 0x28, 0xCB, 0xAE, 0x3E,
    0x8E, 0x73, 0x07, 0x79, 0x14, 0x07, 0x1E, 0xEE, 0xBC, 0x10, 0x8F, 0x4E, 0x01, 0x70, 0x05, 0x77,
    0x92, 0xBB, 0x17, 0xAA, 0x30, 0x3A, 0xF6, 0x52, 0x31, 0x3D, 0x17, 0xC1, 0xAC, 0x81, 0x5E, 0x79,
];

const VERIFY_KEY: [u8; 32] = [
    0xe2, 0x73, 0x3b, 0xf4, 0x03, 0x14, 0x99, 0x13, 0xcb, 0xf8, 0x0c, 0x7a, 0x95, 0x16, 0x8b, 0xd4,
    0xca, 0x69, 0x35, 0xee, 0x53, 0xcd, 0x39, 0x76, 0x4b, 0xee, 0xbe, 0x2e, 0x00, 0x7e, 0x3a, 0xee,
];

#[command("trpc.login.ecdh.EcdhService.SsoKeyExchange")]
pub(crate) struct KeyExchangeReq;

impl ServiceRequest for KeyExchangeReq {
    type Response = KeyExchangeSession;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::Empty,
        request_type: RequestType::D2Auth,
        support_protocols: ProtocolSet::all(),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let pub_key = manager.ecdh().public_key_bytes();
        let share_key = manager.ecdh().compute_shared_secret(&SERVER_PUBLIC_KEY)?;
        let timestamp = Timestamp::now().as_second();

        let sec_buf = KeyExchangeRequestBuf {
            uin: Some(env.auth.uin.to_string()),
            guid: Some(Bytes::copy_from_slice(env.device_info.guid.as_slice())),
        };
        let sec_data = sec_buf.encode_to_vec();
        let enc = aes_gcm_encrypt(share_key.as_slice(), sec_data.as_slice())?;

        let mut verify_writer = Writer::new();
        verify_writer
            .write_bytes(&pub_key)
            .write_u32(1)
            .write_bytes(&enc)
            .write_i64(timestamp);
        let verify_data = verify_writer.into_bytes();
        let hash = Sha256::digest(&verify_data);
        let verify_hash = aes_gcm_encrypt(VERIFY_KEY.as_slice(), hash.as_slice())?;

        let req = KeyExchangeRequest {
            public_key: Some(pub_key.into()),
            r#type: Some(1),
            secret: Some(enc),
            timestamp: Some(timestamp),
            verify_hash: Some(verify_hash),
        };
        Ok(req.encode_to_vec().into())
    }

    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let resp = PbKeyExchangeResponse::decode(data)?;
        let server_pub_key = resp
            .public_key
            .ok_or_else(|| anyhow::anyhow!("key exchange response missing public_key"))?;
        let encrypted_secret = resp
            .secret
            .ok_or_else(|| anyhow::anyhow!("key exchange response missing secret"))?;

        let share_key = manager
            .ecdh()
            .compute_shared_secret(server_pub_key.as_ref())?;
        let decrypted = aes_gcm_decrypt(share_key.as_slice(), encrypted_secret.as_ref())?;
        let secret = KeyExchangeResponseSecret::decode(decrypted)?;

        let session_key = secret
            .session_key
            .ok_or_else(|| anyhow::anyhow!("key exchange secret missing session_key"))?;
        let session_ticket = secret
            .session_ticket
            .ok_or_else(|| anyhow::anyhow!("key exchange secret missing session_ticket"))?;
        let expiration = secret.expiration.unwrap_or_default();

        Ok(KeyExchangeSession {
            session_ticket,
            session_key,
            expiration,
        })
    }
}

pub(super) async fn key_exchange(ctx: &ServiceContext) -> anyhow::Result<KeyExchangeSession> {
    let manager = require_session_manager(ctx)?;
    let session = ctx.send_request(KeyExchangeReq).await?;
    manager.set_key_exchange(session.clone());
    Ok(session)
}
