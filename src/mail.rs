use std::{env, net::IpAddr, sync::Arc, time::Duration};

use anyhow::{ensure, Context};
use lettre::{
    message::Mailbox, transport::smtp::authentication::Credentials, AsyncSmtpTransport,
    AsyncTransport, Message, Tokio1Executor,
};

use crate::error::ApiError;

#[derive(Clone)]
pub(crate) struct Invitations(Option<Arc<Mailer>>);

struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    activation_url: String,
}

impl Invitations {
    pub(crate) fn from_env(origin: &str) -> anyhow::Result<Self> {
        let host = env::var("SMTP_HOST").unwrap_or_default();
        if host.is_empty() {
            return Ok(Self(None));
        }
        let from = env::var("SMTP_FROM")?
            .parse()
            .context("invalid SMTP_FROM")?;
        let port = env::var("SMTP_PORT")
            .unwrap_or_else(|_| "587".into())
            .parse::<u16>()?;
        let local = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        let mut builder = match port {
            465 => AsyncSmtpTransport::<Tokio1Executor>::relay(&host)?,
            587 => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)?,
            _ if local => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&host),
            _ => anyhow::bail!("SMTP_PORT must be 465 or 587 for remote servers"),
        };
        let username = env::var("SMTP_USERNAME").unwrap_or_default();
        let password = env::var("SMTP_PASSWORD").unwrap_or_default();
        if !username.is_empty() || !password.is_empty() {
            ensure!(
                !username.is_empty() && !password.is_empty(),
                "set both SMTP_USERNAME and SMTP_PASSWORD"
            );
            ensure!(
                matches!(port, 465 | 587),
                "SMTP authentication requires TLS"
            );
            builder = builder.credentials(Credentials::new(username, password));
        }
        Ok(Self(Some(Arc::new(Mailer {
            transport: builder
                .port(port)
                .timeout(Some(Duration::from_secs(10)))
                .build(),
            from,
            activation_url: format!("{origin}/api/v1/auth/activate"),
        }))))
    }

    pub(crate) fn configured(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) async fn send(&self, email: &str, token: &str) -> Result<(), ApiError> {
        let mailer = self
            .0
            .as_ref()
            .ok_or_else(|| ApiError::unavailable("未配置邮件服务。"))?;
        let message = Message::builder()
            .from(mailer.from.clone())
            .to(email.parse().map_err(|_| ApiError::bad_request("邮箱格式无效。"))?)
            .subject("智向 · 请确认邮箱并激活账号")
            .body(format!("管理员已为您开通智向账号。请在 24 小时内点击以下链接，设置登录密码并确认激活：\n\n{}#{}\n\n激活后请使用本邮箱登录。请勿转发此邮件。如不知情，请忽略。", mailer.activation_url, token))
            .map_err(|_| ApiError::internal())?;
        mailer
            .transport
            .send(message)
            .await
            .map_err(|_| ApiError::delivery_failed())?;
        Ok(())
    }
}
