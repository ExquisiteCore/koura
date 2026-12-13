mod info_sync;
mod key_exchange;
mod trans_emp;
mod wtlogin;

use std::{future::Future, sync::Arc};

use bytes::Bytes;
pub(crate) use info_sync::{RegisterError, try_online};
pub use trans_emp::{QrCode, QrcodeState};

use crate::{
    common::{Bot, Extensions},
    plugin::{KeyExchangeSession, SessionManager},
    service::ServiceContext,
};

pub(crate) fn require_session_manager_from_ext(
    extensions: &Extensions,
) -> anyhow::Result<&Arc<SessionManager>> {
    extensions
        .get::<Arc<SessionManager>>()
        .ok_or_else(|| anyhow::anyhow!("SessionPlugin is not registered"))
}

pub(crate) fn require_session_manager(
    ctx: &ServiceContext,
) -> anyhow::Result<&Arc<SessionManager>> {
    require_session_manager_from_ext(ctx.extensions())
}

pub trait LoginServiceExt {
    fn key_exchange(&self) -> impl Future<Output = anyhow::Result<KeyExchangeSession>> + Send;
    fn fetch_qrcode(&self, qrcode_size: u32)
    -> impl Future<Output = anyhow::Result<QrCode>> + Send;
    fn get_qrcode_result(
        &self,
        qr_sig: Bytes,
    ) -> impl Future<Output = anyhow::Result<QrcodeState>> + Send;
}

impl LoginServiceExt for ServiceContext {
    async fn key_exchange(&self) -> anyhow::Result<KeyExchangeSession> {
        key_exchange::key_exchange(self).await
    }

    async fn fetch_qrcode(&self, qrcode_size: u32) -> anyhow::Result<QrCode> {
        trans_emp::fetch_qrcode(self, qrcode_size).await
    }

    async fn get_qrcode_result(&self, qr_sig: Bytes) -> anyhow::Result<QrcodeState> {
        trans_emp::get_qrcode_result(self, qr_sig).await
    }
}

/// High-level login & online operations on [`Bot`].
pub trait LoginBotExt {
    fn key_exchange(&self) -> impl Future<Output = anyhow::Result<KeyExchangeSession>> + Send;
    fn fetch_qrcode(&self, qrcode_size: u32)
    -> impl Future<Output = anyhow::Result<QrCode>> + Send;
    fn get_qrcode_result(
        &self,
        qr_sig: Bytes,
    ) -> impl Future<Output = anyhow::Result<QrcodeState>> + Send;
    fn qrcode_login(&self) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn online(&self) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl LoginBotExt for Bot {
    async fn key_exchange(&self) -> anyhow::Result<KeyExchangeSession> {
        self.service().key_exchange().await
    }

    async fn fetch_qrcode(&self, qrcode_size: u32) -> anyhow::Result<QrCode> {
        self.service().fetch_qrcode(qrcode_size).await
    }

    async fn get_qrcode_result(&self, qr_sig: Bytes) -> anyhow::Result<QrcodeState> {
        self.service().get_qrcode_result(qr_sig).await
    }

    async fn qrcode_login(&self) -> anyhow::Result<()> {
        wtlogin::bot_qrcode_login(self).await
    }

    async fn online(&self) -> anyhow::Result<()> {
        info_sync::bot_online(self).await
    }
}
