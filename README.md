# WeNexus

**自托管企业微信消息网关。** 用一个 HTTP API 和 Web 控制台管理应用、机器人与回调。

[下载 / Releases](https://github.com/donma033x/WeNexus/releases) · [English](#english) · [Issues](https://github.com/donma033x/WeNexus/issues)

## 功能

- **企业微信通道**：自建应用、群机器人、智能机器人（长连接或 URL 回调）。支持媒体消息和事件转发。
- **消息投递**：队列、重试、幂等和限流；在控制台查看发送结果。
- **自托管**：SQLite 或 PostgreSQL，凭据加密，支持企业微信扫码和 OIDC 登录。

**微信客服（kf）**已实现，尚未用真实客服账号做端到端验证。欢迎在 [Issues](https://github.com/donma033x/WeNexus/issues) 反馈使用结果，请勿附上密钥或用户数据。

## 快速开始

用 Docker Compose 在本机启动。首次管理员注册请先在本机完成，再对外开放。

```sh
git clone https://github.com/donma033x/WeNexus.git
cd WeNexus
umask 077
{
  printf 'GATEWAY_MASTER_KEY=%s\n' "$(openssl rand -hex 32)"
  printf 'GATEWAY_ADMIN_TOKEN=%s\n' "$(openssl rand -hex 24)"
  printf 'PUBLIC_BASE_URL=http://127.0.0.1:18090\n'
} > .env
docker compose up -d --build
```

打开 `http://127.0.0.1:18090` 创建管理员账号，再用「接入向导」添加通道。接收回调时，请配置可被企业微信访问的 HTTPS 地址，并更新 `.env` 中的 `PUBLIC_BASE_URL`。更多配置见 [`.env.example`](.env.example)。

不使用 Docker？[Releases](https://github.com/donma033x/WeNexus/releases) 提供 Linux（x86_64 / ARM64）单文件、DEB、RPM，以及 macOS（Intel / Apple Silicon）和 Windows（x86_64 / ARM64）可执行文件和各包的校验和。macOS 包未通过 Apple 公证。容器镜像支持 Linux amd64 和 arm64。

## 发送消息

在自建应用详情中创建 API Key，再调用：

```sh
curl -fsS 'http://127.0.0.1:18090/v1/messages?wait=5' \
  -H "Authorization: Bearer $WENEXUS_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"type":"text","to":["USER_ID"],"content":"Hello from WeNexus"}'
```

将 `$WENEXUS_API_KEY` 设为调用密钥，将 `USER_ID` 换成企业微信成员的 UserID。接口定义：`/openapi.json`。

## English

**WeNexus is a self-hosted WeCom messaging gateway.** Manage apps, bots and callbacks through one HTTP API and web console.

- **Channels:** WeCom custom apps, group bots, and smart bots over persistent connections or URL callbacks. Supports media and event forwarding.
- **Delivery:** queued sends with retries, idempotency and rate limits; inspect delivery status in the console.
- **Deployment:** SQLite or PostgreSQL, encrypted credentials, and WeCom QR or OIDC sign-in.

**WeChat Customer Service (kf)** is implemented but has not been verified end to end with a real service account. If you try it, share your experience in [Issues](https://github.com/donma033x/WeNexus/issues). Do not include credentials or personal data.

Run the [Docker Compose quickstart](#快速开始) and open `http://127.0.0.1:18090`. Create the first admin locally before exposing the service, then add a channel in the setup wizard. To receive callbacks, set `PUBLIC_BASE_URL` to an HTTPS address WeCom can reach. See [`.env.example`](.env.example) for settings and [Releases](https://github.com/donma033x/WeNexus/releases) for Linux x86_64/ARM64 binaries, DEB and RPM packages, macOS Intel and Apple Silicon binaries, and Windows x86_64/ARM64 binaries. macOS archives are not notarized. Container images support Linux amd64 and arm64. The API spec is at `/openapi.json`.
