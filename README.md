# WeNexus

[中文](#中文) | [English](#english)

---

## 中文

企业微信网关（Rust，单二进制 + SQLite）：一个实例托管多个企业微信通道，统一做双向消息、媒体文件、回调、限流幂等和凭据加密，自带 Web 控制台和接入向导。设计细节见 [DESIGN.md](DESIGN.md)。

### 快速开始

**前提**：Docker + docker compose（推荐），或 稳定版 Rust 工具链（本地跑用）。要收发双向消息，需要一个能从企业微信回调到的公网地址；只发不收用内网地址即可。

**1. 拿到代码**

    git clone https://github.com/donma033x/WeNexus.git
    cd WeNexus

**2. 配置环境**

    cp .env.example .env

`.env` 里只有两项必须填，其余有默认值：

| 变量 | 说明 |
|---|---|
| `GATEWAY_MASTER_KEY` | 64 位十六进制，凭据加密主密钥。生成：`openssl rand -hex 32` |
| `GATEWAY_ADMIN_TOKEN` | 管理 API 的 token，至少 16 字符 |
| `PUBLIC_BASE_URL` | 网关的公网地址，企业微信回调要用；只发不收可留默认 |

**3. 启动**

    docker compose up -d --build

数据在 `./data`。容器内监听 8080，compose 默认映射到 `127.0.0.1:18090`（改端口用 `HOST_PORT` 环境变量）。不用 Docker 的话：`set -a; . ./.env; set +a; cargo run --release -p gateway`。

**4. 验证起来了**

    curl http://127.0.0.1:18090/healthz    # 返回 ok
    curl http://127.0.0.1:18090/readyz     # {"ok":true,...} 表示 DB 也通

**5. 加第一个应用（两条路，选一）**

- **控制台**：浏览器打开 `http://<主机>:18090/`，首个注册的用户自动成为 superadmin。登录后进「接入向导」，选通道类型，向导会标出哪些步骤网关自动做、哪些要你去企业微信后台点，回调 URL/Token/EncodingAESKey 都由网关生成并给你复制。
- **API**：

    A=http://127.0.0.1:18090; T="Authorization: Bearer $GATEWAY_ADMIN_TOKEN"
    # 添加自建应用（会真实调企业微信校验 corpid/secret/agentid）
    curl -s $A/admin/v1/apps -H "$T" -H 'Content-Type: application/json' \
      -d '{"name":"notify","corp_id":"ww...","agent_id":1000002,"secret":"..."}'
    # 给应用发一把调用方 API key
    curl -s $A/admin/v1/apps/<app_id>/keys -H "$T" -d '{"name":"agent"}'

**6. 发一条消息验证**

    curl -s "$A/v1/messages?wait=5" -H "Authorization: Bearer wk_live_..." -H "Idempotency-Key: demo-1" \
      -H 'Content-Type: application/json' -d '{"to":["userid"],"content":"hello"}'

`wait=5` 会同步等到发送终态，返回 sent 即成功。

**7. 接收消息（可选）**

企业微信后台对应应用的「接收消息」里填 `<PUBLIC_BASE_URL>/cb/<app_id>`，Token 和 EncodingAESKey 用 `PATCH /admin/v1/apps/<id>` 的 `callback_token` / `callback_aes_key` 设置（向导里会直接给出）。

**常用入口**：控制台 `/`；OpenAPI `/openapi.json`；健康 `/healthz`、`/readyz`；Prometheus `/metrics`；接入向导 API `GET /admin/v1/setup/guide`。

### 单文件运行（不用 Docker）

[Releases](https://github.com/donma033x/WeNexus/releases) 页提供各平台的预编译产物（Linux 二进制为 musl 静态链接，不依赖系统 libc；Web 控制台已嵌进二进制）：

| 产物 | 平台 | 说明 |
| --- | --- | --- |
| `wenexus-x86_64-linux-musl` / `.tar.gz` | Linux x86_64 | 单文件静态二进制 / 同内容 tar 包 |
| `wenexus-aarch64-linux-musl` / `.tar.gz` | Linux ARM64 | 在 ARM64 runner 原生启动验证 `/healthz` |
| `wenexus_<version>_amd64.deb` | Debian/Ubuntu x86_64 | 安装到 `/usr/local/bin/wenexus`（不含 systemd 单元） |
| `wenexus_<version>_arm64.deb` | Debian/Ubuntu ARM64 | 同上 |
| `wenexus-<version>-1.x86_64.rpm` | RHEL/CentOS/Fedora x86_64 | 同上 |
| `wenexus-<version>-1.aarch64.rpm` | RHEL/CentOS/Fedora ARM64 | 同上 |
| `wenexus-x86_64-windows.exe` / `.zip` | Windows x86_64 | 已校验 PE 格式，未在 Windows 实机启动验证 |

推 `v*` tag 后由 GitHub Actions 自动构建并上传以上产物（`scripts/build-release.sh`）；校验和见 release 里的 `SHA256SUMS.txt`。

以 x86_64 为例：

    curl -fL -o wenexus \
      https://github.com/donma033x/WeNexus/releases/latest/download/wenexus-x86_64-linux-musl
    chmod +x wenexus
    export GATEWAY_MASTER_KEY=$(openssl rand -hex 32)
    export GATEWAY_ADMIN_TOKEN=$(openssl rand -hex 24)
    ./wenexus

默认监听 `0.0.0.0:8080`（`LISTEN` 可改），数据在 `./data`（自动创建）。验证：`curl http://127.0.0.1:8080/readyz`。从源码自己编同一个静态二进制：`docker buildx build --target binary --output type=local,dest=out .`，产物在 `out/wenexus`。

### 通道类型

- 自建应用：收发双向（回调验签、解密、去重），文本 / markdown / 卡片 / 媒体，撤回、模板卡片更新、自定义菜单透传
- 群机器人：webhook 单向推送，8 种消息类型
- 智能机器人（aibot）：长连接或 URL 回调两种接入，支持欢迎语；长连接地址可用 `AIBOT_WS_URL` 覆盖
- 微信客服（kf）：客服消息收发，5 条 / 48 小时窗口限制
- 企业微信扫码登录、OIDC SSO
- Server酱 / Bark 兼容入口

### 主要能力

- 幂等发送（`Idempotency-Key`）、每 API key 与每接收人限流、退避重试、死信重放、超长消息自动拆分
- 应用凭据与回调密钥 AES-256-GCM 加密存储，主密钥带版本、可离线轮换
- 调用方 API key（`wk_live_...`）只存 SHA-256
- 入站/出站终态记录按 `RETENTION_DAYS` 定时清扫
- Web 控制台：应用管理、按类型的接入向导、每应用发送设置（模板、接收组、静默时段、默认接收人）、SSO 设置

### 已知状态

- 微信客服（kf）尚未用真实账号做端到端验证。欢迎实际使用者在 [Issues](https://github.com/donma033x/WeNexus/issues) 反馈成功或失败，附版本、操作和脱敏日志，请勿贴凭据或用户信息。
- 智能机器人：长连接与 URL 回调两种模式都已用真实凭据联调连通（URL 回调 2026-12-06 真机实测：验签、解密、流式刷新、空应答兜底；向导里的 curl 示例 2026-12-11 逐条实测通过）。
- 自建应用、群机器人、企业微信登录有自动化测试和线上使用。
- Postgres 路径已用真实 PostgreSQL 16 跑通 e2e（2026-12-11，e2e + aibot 共 33 项测试全过，每测试独立 schema）。

### 主密钥轮换

离线工具，先备份数据库。环境里同时放旧 key 和更高版本的新 key（`GATEWAY_MASTER_KEYS=2:<新hex>,1:<旧hex>`）：

    wenexus rotate-keys            # 只检查，不写入
    wenexus rotate-keys --apply    # 把全部密文重新加密到最新版本

该命令也需要 GATEWAY_ADMIN_TOKEN 在环境里（任意 16 位以上占位值即可）。任何一行解不开就整体中止、不写入；报告只有数量，不含密钥。应用后去掉旧 key 时注意版本：密文带版本号，最终环境要写 `GATEWAY_MASTER_KEYS=2:<新hex>`（单写 `GATEWAY_MASTER_KEY` 会被当作 v1，v2 密文解不开，SSO 等会静默失效）。

### 测试

    cargo test --workspace

### 登录与 SSO

角色三级：首个注册用户为 superadmin（在 owner 之上，只有它能管理 owner/superadmin 账号和登录设置；admin token 视同 superadmin）；owner 可管全控制台和普通成员；member 只能看到自己的应用。配置 `OIDC_*`（见 `.env.example`）即启用 OIDC 授权码登录（PKCE），`LOCAL_LOGIN_ENABLED=0` 可关闭本地密码登录。控制台「设置 → SSO」可直接配置 OIDC（存库、secret 加密、保存前校验 IdP、立即生效），优先级高于 `OIDC_*` 环境变量。

---

## English

A WeCom (Enterprise WeChat) gateway in Rust: single binary + SQLite, hosting multiple WeCom channels in one instance with two-way messaging, media, callbacks, rate limiting, idempotency and encrypted credentials, plus a web console and a per-type setup wizard. See [DESIGN.md](DESIGN.md) for design details.

### Quickstart

**Prerequisites**: Docker + docker compose (recommended), or a current stable Rust toolchain to run locally. For two-way messaging you need a public URL WeCom can call back; send-only works on a private address.

**1. Get the code**

    git clone https://github.com/donma033x/WeNexus.git
    cd WeNexus

**2. Configure**

    cp .env.example .env

Only two variables are required; the rest have defaults:

| Variable | Purpose |
|---|---|
| `GATEWAY_MASTER_KEY` | 64 hex chars, master key for credential encryption. Generate: `openssl rand -hex 32` |
| `GATEWAY_ADMIN_TOKEN` | Admin API token, at least 16 chars |
| `PUBLIC_BASE_URL` | Public URL of the gateway, used for WeCom callbacks; keep the default for send-only |

**3. Run**

    docker compose up -d --build

Data lives in `./data`. The container listens on 8080; compose maps it to `127.0.0.1:18090` (override with the `HOST_PORT` env var). Without Docker: `set -a; . ./.env; set +a; cargo run --release -p gateway`.

**4. Verify it is up**

    curl http://127.0.0.1:18090/healthz    # ok
    curl http://127.0.0.1:18090/readyz     # {"ok":true,...} means the DB works too

**5. Add your first app (pick one)**

- **Console**: open `http://<host>:18090/` in a browser; the first registered user becomes the superadmin. Open the setup wizard, pick a channel type, and it marks which steps the gateway does for you and which need a click in the WeCom admin console. Callback URL / Token / EncodingAESKey are generated by the gateway for you to copy.
- **API**:

    A=http://127.0.0.1:18090; T="Authorization: Bearer $GATEWAY_ADMIN_TOKEN"
    # Add a self-built app (the gateway really calls WeCom to verify corpid/secret/agentid)
    curl -s $A/admin/v1/apps -H "$T" -H 'Content-Type: application/json' \
      -d '{"name":"notify","corp_id":"ww...","agent_id":1000002,"secret":"..."}'
    # Issue a caller API key for the app
    curl -s $A/admin/v1/apps/<app_id>/keys -H "$T" -d '{"name":"agent"}'

**6. Send a test message**

    curl -s "$A/v1/messages?wait=5" -H "Authorization: Bearer wk_live_..." -H "Idempotency-Key: demo-1" \
      -H 'Content-Type: application/json' -d '{"to":["userid"],"content":"hello"}'

`wait=5` waits synchronously for the terminal state; `sent` means delivered.

**7. Receive messages (optional)**

In the WeCom admin console, set the app's callback URL to `<PUBLIC_BASE_URL>/cb/<app_id>`; set the Token and EncodingAESKey via `PATCH /admin/v1/apps/<id>` fields `callback_token` / `callback_aes_key` (the wizard shows them).

**Useful endpoints**: console `/`; OpenAPI `/openapi.json`; health `/healthz`, `/readyz`; Prometheus `/metrics`; setup wizard API `GET /admin/v1/setup/guide`.

### Single-file run (no Docker)

The [Releases](https://github.com/donma033x/WeNexus/releases) page provides prebuilt artifacts for each platform (Linux binaries are statically linked musl with no libc dependency; the web console is embedded in every binary):

| Artifact | Platform | Notes |
| --- | --- | --- |
| `wenexus-x86_64-linux-musl` / `.tar.gz` | Linux x86_64 | single static binary / same binary in a tar |
| `wenexus-aarch64-linux-musl` / `.tar.gz` | Linux ARM64 | boots on a native ARM64 runner and checks `/healthz` |
| `wenexus_<version>_amd64.deb` | Debian/Ubuntu x86_64 | installs to `/usr/local/bin/wenexus` (no systemd unit) |
| `wenexus_<version>_arm64.deb` | Debian/Ubuntu ARM64 | same |
| `wenexus-<version>-1.x86_64.rpm` | RHEL/CentOS/Fedora x86_64 | same |
| `wenexus-<version>-1.aarch64.rpm` | RHEL/CentOS/Fedora ARM64 | same |
| `wenexus-x86_64-windows.exe` / `.zip` | Windows x86_64 | PE format verified, not boot-tested on Windows |

All artifacts are built and uploaded by GitHub Actions when a `v*` tag is pushed (`scripts/build-release.sh`); checksums are in the release's `SHA256SUMS.txt`.

x86_64 example:

    curl -fL -o wenexus \
      https://github.com/donma033x/WeNexus/releases/latest/download/wenexus-x86_64-linux-musl
    chmod +x wenexus
    export GATEWAY_MASTER_KEY=$(openssl rand -hex 32)
    export GATEWAY_ADMIN_TOKEN=$(openssl rand -hex 24)
    ./wenexus

Listens on `0.0.0.0:8080` by default (`LISTEN` to change), data in `./data` (created automatically). Verify: `curl http://127.0.0.1:8080/readyz`. To build the same static binary from source: `docker buildx build --target binary --output type=local,dest=out .`, artifact at `out/wenexus`.

### Channel types

- Self-built apps: two-way (callback signature check, decryption, dedup), text / markdown / card / media, recall, template-card update, custom menu pass-through
- Group robots: one-way webhook push, 8 message types
- AI bots (aibot): long-connection or URL-callback, welcome messages; override the long-connection URL with `AIBOT_WS_URL`
- WeChat Customer Service (kf): service messages, 5 messages / 48-hour window limits
- WeCom QR login, OIDC SSO
- Server酱 / Bark compatible entry points

### Key features

- Idempotent sending (`Idempotency-Key`), per-API-key and per-recipient rate limits, backoff retries, dead-letter replay, automatic splitting of over-length messages
- App credentials and callback keys encrypted at rest with AES-256-GCM; versioned master key with offline rotation
- Caller API keys (`wk_live_...`) stored as SHA-256 only
- Terminal inbox/outbox rows swept on `RETENTION_DAYS`
- Web console: app management, per-type setup wizard, per-app send settings (templates, recipient groups, quiet hours, default recipient), SSO settings

### Known status

- WeChat Customer Service (kf) has not been verified end to end with a real account. If you try it, please report successes or failures in [Issues](https://github.com/donma033x/WeNexus/issues) with the version, steps and redacted logs. Do not post credentials or personal information.
- AI bot: both the long-connection and URL-callback modes were verified live with real credentials (URL callback on a real client 2026-12-06: signature check, decryption, stream refresh, empty-ack fallback; every wizard curl example verified live 2026-12-11).
- Self-built apps, group robots and WeCom login have automated tests and production use.
- The Postgres path passed e2e against real PostgreSQL 16 (2026-12-11: 33 tests across the e2e and aibot suites, per-test schema isolation).

### Master key rotation

Offline tool; back up the database first. Put the old key and a higher-versioned new key in the environment (`GATEWAY_MASTER_KEYS=2:<new hex>,1:<old hex>`):

    wenexus rotate-keys            # check only, writes nothing
    wenexus rotate-keys --apply    # re-encrypts every ciphertext to the newest version

The command also needs GATEWAY_ADMIN_TOKEN in the environment (any 16+ char placeholder works). If any row fails to decrypt, it aborts and writes nothing; the report contains counts only, no key material. When removing the old key after --apply, mind the version: ciphertexts are versioned, so the final environment must be `GATEWAY_MASTER_KEYS=2:<new hex>` (a lone `GATEWAY_MASTER_KEY` is treated as v1 and cannot decrypt v2 ciphertexts; SSO and similar would silently stop working).

### Tests

    cargo test --workspace

### Login and SSO

Three roles: the first registered user is the superadmin (above owner; only it manages owner/superadmin accounts and login settings; the admin token counts as one); an owner administers the whole console and ordinary members; a member only sees their own apps. Set `OIDC_*` (see `.env.example`) to enable OIDC authorization-code login (PKCE); `LOCAL_LOGIN_ENABLED=0` disables local password login. The console (Settings → SSO) can also configure OIDC (stored in DB, secret encrypted, IdP validated before save, effective immediately), taking precedence over `OIDC_*` env vars.
