# WeNexus 设计

企业微信自建应用网关：推送、接收回调（双向）、各类媒体收发、一个实例多应用。单二进制 + SQLite，保留完整 Postgres 路径。

状态图例：✅ 已实现并有测试 ｜ 🟡 已设计未实现 ｜ ⛔ 暂不做

## 1. 能力概览

| 能力 | 状态 | 说明 |
|---|---|---|
| 幂等键 + request_hash，同键异体返回 409 | ✅ | `Idempotency-Key`，`UNIQUE(app_id, idem_key)`，重放返回 200 + `Idempotent-Replayed` |
| 每 Key 每分钟限流 | ✅ | 按 outbox 计数，持久化，429 + Retry-After |
| 每接收人限流（企业微信超频静默丢消息） | ✅ | 内存滑动窗口，默认 20/分钟/人 |
| 队列：租约领取 + 租约回收 | ✅ | PG 加 `FOR UPDATE SKIP LOCKED`；SQLite 靠单条原子 `UPDATE ... RETURNING`；reaper 回收过期租约 |
| 状态机 queued/sending/sent/partial/failed/dead | ✅ | 终态写入带 `(state, attempts)` 守卫，租约过期后旧 worker 不会覆盖 |
| 每次尝试记录 (attempt_log) | ✅ | |
| 退避 2/5/15/60/300s，最多 5 次 | ✅ | 可配 |
| `enable_duplicate_check` + 间隔 | ✅ | 默认 900s，覆盖自身重试跨度 |
| partial：invaliduser / unlicenseduser | ✅ | 不会把部分送达报成 sent；81013 记录 invalid 接收人 |
| token：提前 5 分钟刷新、串行刷新、key 含 secret 指纹、40014/42001 只丢失效那一枚 | ✅ | 进程内缓存 |
| Secret AES-256-GCM，AAD 绑定行 id，主密钥版本轮换 | ✅ | `GATEWAY_MASTER_KEYS=2:hex,1:hex`；批量轮换见 `rotate-keys` 离线命令 |
| API Key 只存 SHA-256，prefix，过期，last_used，撤销 | ✅ | Key 绑定单个应用 |
| 错误码目录，每条带 message + fix | ✅ | `errors.rs`，API 与控制台共用 |
| 内容超 2048 字节直接拒绝不截断 | ✅ | |
| `wait` 同步等待终态 | ✅ | `?wait=N`，最长 30s |
| 通道验证：gettoken + agent/get 读可见范围，成员列表 | ✅ | `POST /admin/v1/apps/{id}/verify`、`GET .../users` |
| 凭据错误自动把通道标 invalid | ✅ | 40001/40013/40056 |
| 群机器人 Webhook 通道（URL 前缀白名单校验） | ✅ | 单向、只发文本/markdown |
| 注册/登录/会话/控制台（含 SSO） | ✅ | 见第 8、9 节 |
| Docker / compose / .env.example | ✅ | |
| 假企业微信服务 + 验收脚本 | ✅ | `tests/e2e.rs` 自带 fake WeCom 与 fake webhook 接收端 |

另有：回调接收（验签、解密、去重）、事件 webhook 转发（HMAC 签名、重试、死信重放）、媒体上下行（校验、缓存 media_id、TTL 清理）、多应用隔离、死信重放（出站与入站）、拉取模式事件接口、Prometheus metrics、智能机器人（长连接/URL 回调）、微信客服通道、接入向导。

## 2. 技术选型

tokio + axum 0.7；reqwest (rustls)；sqlx `Any`（SQLite 默认，Postgres 同一份 SQL，`?` 自动改写成 `$n`，两套 DDL 仅 BLOB/BYTEA 不同）；aes-gcm / aes+cbc / sha1 / sha2 / hmac / subtle；quick-xml（回调 XML）；tracing。

工作区：`wecom-crypto`（纯函数，回调加解密）、`wecom-client`（企业微信 API，base URL 可注入）、`gateway`（服务）。

Postgres 说明：代码路径完整（占位符改写、BYTEA DDL、SKIP LOCKED）。2026-12-11 已用真实 PostgreSQL 16 跑通 e2e（GATEWAY_TEST_DB 指向 PG，e2e + aibot 共 33 项测试全过，每测试独立 schema）。生产用 SQLite。

## 3. 数据模型

见 `crates/gateway/migrations/schema.sql`。`apps`（Secret / EncodingAESKey / 事件 webhook 密钥均加密）、`api_keys`、`outbox`、`attempt_log`、`inbox`、`media`、`audit_log`、`users`、`sessions`。时间戳统一 BIGINT 毫秒，布尔 0/1，id 为带前缀随机串。

## 4. 调用方 API（Bearer wk_live_...，绑定一个应用）

- `POST /v1/messages[?wait=N]`：`{to[], to_party[], to_tag[], type, content | media_id | title/description/url/btntxt}`，type ∈ text / markdown / textcard / image / voice / video / file。202 返回消息；`Idempotency-Key` 头。
- `GET /v1/messages`、`GET /v1/messages/{id}`（含 attempt_log）、`POST /v1/messages/{id}/retry`（failed/dead 重放）
- `POST /v1/messages/{id}/recall`：撤回 24 小时内发出的应用消息（按企业微信 msgid），返回后 `recalled_at` 落库
- `POST /v1/cards/update`：更新已发出的模板卡片（`{card, response_code? , to?[], event_id?}`；event_id 可从按钮点击事件自动取 response_code 和点击人）
- `POST /v1/media`（multipart：file，可选 type）→ 网关 media id；首次发送时才上传企业微信并缓存 media_id（3 天有效，提前 1 小时视为过期重传）
- `GET /v1/media/{id}`：下载（上行和入站媒体都走这里）
- `GET /v1/events?since=&limit=`：拉取入站事件；`POST /v1/events/{id}/replay`

错误格式统一 `{"error":{"code","message","fix","detail"}}`。

控制台侧的应用管理移植（2026-12-06）：`GET /admin/v1/apps/{id}/wecom-agent`（agent/get + agent/list，看企业微信侧真实配置）、`POST /admin/v1/apps/{id}/wecom-set`（agent/set：name/description/logo_media_id/allow_users）、`GET /admin/v1/apps/{id}/wecom-ips`（getcallbackip + get_api_domain_ip；回调来源 IP 缓存后用于 /cb 的 X-Forwarded-For 来源告警，只告警不拦截）。45009 频率限制明确走可重试，等待退避序列的最长一档。

## 5. 回调（公开，签名保护）

- `GET /cb/{app_id}`：URL 验证，验签 → 解密 echostr → 明文返回
- `POST /cb/{app_id}`：验签 → AES-256-CBC 解密并校验 receiveid（须等于 corp_id）→ 按 MsgId（事件类用 用户+时间+事件+EventKey）去重入库 → 立即回 `success`
- 加解密细节：签名 `sha1(sort(token,timestamp,nonce,encrypt))`；key = base64(EncodingAESKey+"=")；iv = key[..16]；PKCS#7 块长 32；明文 = 16 随机 + 4 字节长度 + 消息 + receiveid。`wecom-crypto` 已有往返、篡改、串应用测试；官方示例向量未内置（待补）。
- 被动回复：加密函数 `encrypt_reply` 已实现，第一版网关不走同步被动回复，需要回复时调 `POST /v1/messages` 主动发（不受 5 秒限制）。🟡 可选同步模式。
- 加固（2026-12-06）：`/cb/*` 请求体限 1MB（媒体走 `/v1/media` 单独放宽）；验签通过后校验回调时间戳在 ±10 分钟内，挡住重放的旧签名包；验签/解密失败记 warn，成功入站记 info（应用、类型、是否重复，不含报文内容）；发送退避加 ±20% 抖动；企业微信返回 60020（出口 IP 不在可信列表）时把应用 `error_code` 标为 `IP_NOT_TRUSTED`，控制台横幅展示并在「设置」页给出当前出口 IP（api.ipify.org，缓存 10 分钟），同时尽力用登录应用通知已绑定的 superadmin，发送成功后自动消除标记。

## 6. 事件转发

入站事件异步投递到应用的 `event_webhook_url`：JSON `{event_id, app_id, msg_type, event, from_user, create_time, msg_id, agent_id, content, fields, media}`；头 `X-Wecom-Gateway-Signature: t=<秒>,v1=<hmac_sha256(secret, "t.body")>`、`X-Wecom-Gateway-Event`。2xx 成功；否则退避 5/15/60/300/900/3600s，默认 8 次后 dead，可重放。含 MediaId 的消息先 `media/get` 落盘，再带 `media.download_url` 投递。没配 webhook 的应用进入拉取模式（state=stored）。

## 7. 媒体

限制：图片 10MB、语音 2MB(amr)、视频 10MB、文件 20MB；超限 413 `MEDIA_TOO_LARGE`，发送前拒绝。本地文件 `MEDIA_DIR/<app>/<id>`，不使用用户文件名做路径；保留 `MEDIA_RETENTION_DAYS`（默认 7）后清理。

## 8. 控制台设计（M5 实现，设计先行）

### 8.1 选型与理由

调研参考：shadcn/ui 系列 admin 模板 (https://github.com/shadcnstore/shadcn-dashboard-landing-template/ )，Rust 嵌入前端的做法 (rust-embed / axum-frontend：https://docs.rs/axum-frontend/latest/axum_frontend/ )，htmx 与 React 的内部工具取舍 (https://oleg.is/blog/htmx-react-internal-tools )。

结论：**React + Vite + TypeScript + Tailwind + shadcn/ui（Radix 无头组件），TanStack Query 管数据，构建产物 `web/dist` 用 rust-embed 打进二进制**。

- 为什么不是 htmx + 服务端模板：本控制台有实时状态（队列、重试倒计时）、过滤/排序大表、媒体预览、事件 JSON 对比，交互密度高；htmx 更适合表单型后台。代价是多一步前端构建，但只在开发和 CI 需要，运行时仍是单二进制。
- 为什么 shadcn/ui：组件源码进仓库，可以自己改皮肤，不会是"脚手架默认外观"；Radix 保证键盘与无障碍；Tailwind 变量化主题，暗色优先很容易做对。
- 嵌入：`rust-embed` 嵌 `web/dist`，axum 提供静态资源 + SPA fallback；API 与控制台同源，cookie 会话无需 CORS。开发模式 Vite 代理到本地网关。
- 备选：Svelte/Solid 更轻，但组件生态不如 shadcn 成熟，不选。

### 8.2 设计原则

1. 暗色优先，亮色可切换；中性灰底 + 一个强调色；状态色只用于状态（sent 绿、partial 琥珀、failed/dead 红、queued/sending 蓝、delivered/stored 灰绿）。
2. 状态一目了然：每个列表行首是状态点 + 文字，不靠颜色单独表达；失败行直接显示 `error.code` 和 `fix` 的第一句。
3. 信息密度适中：表格行高 36px，等宽字体显示 id/时间戳/JSON，时间默认相对时间，悬停显示绝对时间。
4. 可操作的错误：任何失败都带"怎么修"，来自同一份错误目录。
5. 键盘优先：`⌘K` 命令面板（跳转应用、搜索消息 id）。
6. 危险操作二次确认（删除应用、撤销 Key），密钥类只显示一次并提示复制。

### 8.3 页面

- **总览**：今日发送/失败/重试、队列深度、入站事件、死信数；每应用健康卡片（token 状态、最后验证时间、可信 IP 是否通）。
- **应用**：列表 + 详情。详情分「凭据」「回调」「事件转发」「可见范围」「API Keys」。回调页显示要填进企业微信后台的 URL、Token、EncodingAESKey（可一键生成），并有「发送测试回调」自检；凭据页有「验证连通」按钮，失败时展示错误目录里的 fix。
- **消息**：出站流水，按应用/状态/时间过滤；详情抽屉含请求体、attempt_log 时间线、错误与修复建议；failed/dead 一键重放。
- **事件**：入站流水，含媒体缩略图/下载，webhook 投递状态与最近错误，dead 一键重放。
- **媒体**：网格/列表，类型与大小，过期时间，预览与下载。
- **发送测试（Playground）**：选应用 + 类型 + 接收人 + 内容/文件，生成等价 curl。
- **设置/账户**：用户与角色、SSO、会话、审计日志。

### 8.4 账号与会话

- 本地账号：邮箱 + 密码（argon2id），注册开关 `ALLOW_REGISTRATION`；首个注册用户为 superadmin。
- 会话：随机 token，库里只存 SHA-256，Cookie `HttpOnly; SameSite=Lax; Secure`（HTTPS 下），变更类请求要求自定义头防 CSRF。
- 权限：superadmin / owner 看全部；member 只看自己名下的应用（`apps.owner_id`）。`GATEWAY_ADMIN_TOKEN` 保留给自动化与应急。

## 9. 单点登录 (OIDC)

标准 OIDC Authorization Code + PKCE，可接 Authentik、Keycloak、Pocket ID 等。实现用 `openidconnect` crate (https://docs.rs/openidconnect/latest/openidconnect/ )。

配置项（环境变量，也可在控制台设置页填写，env 优先）：

| 项 | 说明 |
|---|---|
| `OIDC_ISSUER` | Issuer URL，启动时走 `.well-known/openid-configuration` 发现 |
| `OIDC_CLIENT_ID` / `OIDC_CLIENT_SECRET` | IdP 里为本网关创建的客户端 |
| `OIDC_REDIRECT_URL` | 默认 `${PUBLIC_BASE_URL}/auth/oidc/callback`，需在 IdP 登记 |
| `OIDC_SCOPES` | 默认 `openid email profile`，要用组映射再加 `groups` |
| `OIDC_PROVIDER_NAME` | 登录按钮文案，如「用 Authentik 登录」 |
| `OIDC_ALLOWED_EMAIL_DOMAINS` | 可选白名单 |
| `OIDC_ADMIN_EMAILS` | 可选：逗号分隔邮箱，命中者为 owner（已实现，未用 groups claim） |
| `OIDC_AUTO_CREATE` | 首次登录是否自动建档，默认开 |
| `OIDC_LINK_BY_EMAIL` | 是否按邮箱绑定已有本地账号，默认关 |
| `LOCAL_LOGIN_ENABLED` | 是否允许账号密码登录，默认开 |

流程：`GET /auth/oidc/login` 生成 state / nonce / PKCE verifier（放入短时效签名 Cookie）→ 跳转 IdP → `GET /auth/oidc/callback` 校验 state，换 token，校验 id_token 签名、issuer、audience、nonce → 取 `sub`、`email`、`email_verified`、`name`。

账号绑定策略（按顺序）：
1. 表 `identities(issuer, sub) → user_id` 命中：直接登录。
2. 未命中且 `OIDC_LINK_BY_EMAIL=1` 且 `email_verified=true` 且邮箱匹配已有用户：绑定并登录（防止 IdP 里未验证邮箱接管本地账号，所以默认关）。
3. 否则 `OIDC_AUTO_CREATE=1`：自动建档（首个用户为 superadmin，邮箱在 `OIDC_ADMIN_EMAILS` 中则为 owner，其余 member）。
4. 否则拒绝，页面提示联系管理员。

禁用本地登录：`LOCAL_LOGIN_ENABLED=0` 仅在 OIDC 已配置且发现成功时生效，否则忽略并告警，避免把自己锁在门外；应急通道是 `GATEWAY_ADMIN_TOKEN` 的管理 API（视同 superadmin，可改角色/停用账号）；没有独立的重置密码 CLI。登出只清本地会话，可选 RP-initiated logout。

## 10. 部署

静态二进制 + SQLite 文件；回调必须公网 HTTPS（前置 Caddy/Nginx）；出口 IP 要加进企业微信应用的企业可信 IP。环境变量见 `.env.example`。`/healthz`、`/readyz`、`/metrics`。

## 11. 里程碑

- M1 ✅ crypto + client
- M2 ✅ 多应用 / Key / 队列 / 幂等 / 限流 / 状态机
- M3 ✅ 回调 + 事件转发 + 死信重放
- M4 ✅ 媒体上下行 + 清理
- M5 🟡 控制台（含注册登录、OIDC）、群机器人通道、Docker、批量主密钥轮换、官方加解密向量测试（真实 PG 验证 2026-12-11 已完成）

## 实现状态（M5 后端）

已实现并有 e2e 测试：用户注册/登录（argon2id）、`wg_session` Cookie 会话（库内存 sha256）、CSRF 头、登录限速、
多用户按 owner 隔离、OIDC（PKCE + state/nonce 签名 cookie，绑定策略 identity → 已验证邮箱绑定 → 自动建档 → 拒绝，
用 fake IdP 测试）、群机器人通道（`kind=robot`，仅 text/markdown，Webhook 地址加密存储，errcode 93000 → INVALID_WEBHOOK）、
Dockerfile + docker-compose。`apps.kind` / `owner_id` 已在初始 schema 中。

未验证：真实 IdP（Authentik/Keycloak/Pocket ID）。（Postgres 2026-12-11 已用真实 PG 16 跑通 e2e。）控制台前端：原生 JS + CSS（无构建步骤），rust-embed 编进二进制，路径 `/`（页面）与 `/console/*`（静态资源）；页面：概览、应用（含群机器人）、消息、回调事件、发送测试、设置，深色优先。登录页已截图核对，登录后各页未做视觉核对。媒体上传/下载页暂无（API 已有）。


## 12. 应用类型补全：智能机器人 / 群机器人 8 类 / 自建应用发送补全

> 设计增补稿（/downloads 里的 addendum）作者没读到 Rust 源码，以下以代码为准。与增补稿不一致处见 12.6。

### 12.1 应用类型
| kind | 接入 | 出站 | 入站 |
|---|---|---|---|
| app | 自建应用（CorpID/AgentId/Secret） | text / markdown / textcard / news / mpnews / miniprogram_notice / template_card / image / voice / video / file | `/cb/{id}`（XML） |
| robot | 群机器人 webhook | text(含 @) / markdown / markdown_v2 / image / news / file / voice / template_card | 无 |
| aibot | 智能机器人，`aibot_mode` = long_conn 或 url_cb | long_conn: 回复/主动推送 markdown、template_card、image/file/voice/video、流式；url_cb: 只能用入站消息的一次性 response_url 或被动回包 | long_conn: WebSocket；url_cb: `/cb/aibot/{id}`（JSON） |

aibot 行用 `corp_id = "aibot:{id}"`、`agent_id = 0`，沿用 `UNIQUE(corp_id, agent_id)`，不改索引（与 robot 的 `robot:{id}` 同一做法）。入站事件进同一张 inbox 表，`raw_xml` 列存原始 JSON。

### 12.2 长连接（long_conn）
每个启用的应用一个 supervisor 任务：连 `AIBOT_WS_URL`（默认 wss://openws.work.weixin.qq.com）→ 每条连接只发一次 `aibot_subscribe` → 30 秒 `ping`，连续 2 次无响应重连 → 断线按 1/2/5/10/30/60 秒退避重连。订阅被拒（BotID/Secret 错）进入 `auth_failed`，每 5 分钟才重试一次，不会反复敲。收到 `disconnected_event`（别处建了同 BotID 的连接）进入 `kicked`，等 60 秒再连，连续 3 次被踢就停下，需要在控制台点「重连」。回复入站消息时原样带回 `req_id`；入站上下文 24 小时内可回复，流式 10 分钟；单个会话 30 条/分钟、1000 条/小时（网关侧拦截，返回 AIBOT_RATE_LIMIT）。入站媒体按 aeskey 解密后落盘，下载未完成的事件 120 秒后放行（不带媒体）。

### 12.3 URL 回调（url_cb）
`GET /cb/aibot/{id}` 验签并解密 echostr（receiveid 为空串），返回明文；`POST` 验签解密后入库、按 msgid 去重。被动回包（加密 JSON）：进入会话事件回欢迎语；开启 `auto_stream` 时对每条新消息回一个流，初始内容为应用的 `stream_placeholder`（留空则开空流），调用方用 `PATCH /v1/aibot/streams/{id}` 往里写，企业微信来拉取时网关按库里内容回包；距硬超时 20 秒时流按已有内容自动结束（finish=1），避免客户端撞到超时显示平台兑底文案。主动回复只能走入站消息带的 `response_url`（一次性，网关标记已用，超时不自动重试以免重复发送）。控制台有「回调自检」按钮，用已存凭据自己签一遍 GET 和 POST。

### 12.4 API 增补
- `POST /v1/messages` 增加 `data`（news/mpnews/miniprogram_notice/template_card 的原样对象）、`mentioned_list` / `mentioned_mobile_list`（群机器人 text）、`reply_to`（入站 event id）、`chat_id` / `chat_type`（aibot 主动推送）、`safe` / `enable_id_trans` / `enable_duplicate_check` / `duplicate_check_interval`（自建应用）。
- `POST /v1/aibot/streams`、`PATCH /v1/aibot/streams/{id}`、`POST /v1/aibot/cards/update`（仅 aibot Key）。
- 管理：`POST /admin/v1/apps`（kind=aibot）、`/admin/v1/apps/{id}/aibot/{reconnect,selftest}`、`GET /admin/v1/apps/{id}/chats`、`POST /admin/v1/apps/{id}/media`（控制台发送测试上传媒体）。
- 新错误码：AIBOT_NOT_CONNECTED / AIBOT_KICKED / AIBOT_AUTH_FAILED / AIBOT_CTX_EXPIRED / AIBOT_RESPONSE_URL_USED / AIBOT_RATE_LIMIT / AIBOT_STREAM_TIMEOUT / AIBOT_NO_ROUTE / AIBOT_UPSTREAM。

### 12.5 群机器人限制（官方文档 99110 核对）
text ≤2048 字节；markdown / markdown_v2 ≤4096 字节（v2 不支持 `<@userid>`）；image ≤2MB、jpg/png；news 1–8 条，title ≤128 字节、description ≤512 字节（超出企业微信自动截断）、url 必填；file ≤20MB、voice ≤2MB amr ≤60 秒，二者先走 `webhook/upload_media`（字段名 media，文件需大于 5 字节），media_id 缓存约 3 天；每个机器人 20 条/分钟（网关侧拦截）。

### 12.6 与增补稿的差异（以代码为准）
- 增补稿说 wecom-crypto 写死了 receiveid 校验：不对，`Crypto::new(token, key, receive_id)` 本来就带参数，aibot 传空串即可，加密侧新增 `encrypt_reply_json`、媒体加解密 `decrypt_media` / `encrypt_media`。
- 唯一索引不用改（见 12.1）。
- 原有 robot 只发 text / markdown 且不支持 @；自建应用原本已有 text / markdown / textcard / image / voice / video / file，这次补 news / mpnews / miniprogram_notice / template_card。
- 数据库迁移：启动时探测列并 ALTER（apps 新增 aibot_mode、bot_id、conn_state、conn_since、last_ping_at、last_error、welcome_text、auto_stream），新增表 aibot_ctx、aibot_stream；旧库无需手工迁移。

### 12.7 [待实测] 清单（按最合理假设实现，均可在代码里改）
已实测（2026-12-06，真机 URL 回调）：流式刷新回调确为 `{"msgtype":"stream","stream":{"id":...}}`，客户端约 1 秒拉一次；空应答即 HTTP 200 空体，被接受；流一直空着，客户端到点显示企业微信兑底文案「抱歉，我暂时无法回答你的问题」（平台生成，不在网关）。
1. 长连接 aeskey 的编码（base64 带/不带 padding、64 位 hex 都接受）。
2. 上传初始化/结束响应里字段在 body 下还是顶层（两处都取）。
3. 欢迎语是否能回 template_card（目前只实现 text）。
4. userid 加密转换（原样透传，事件里标 `userid_encrypted: "unknown"`）。
5. URL 模式下卡片更新只能在回调的返回包里做，未实现，返回 AIBOT_NO_ROUTE。
6. 流式刷新是否计入 30 条/分钟（目前不计）。
7. compat_info 与事件字段名。

### 12.8 真机联调结论（长连接，企业微信真实报文）
- aeskey 是 43 位 base64（无 padding），图片/视频解密后是合法 JPEG/MP4。现有实现正确。
- 入站：text.content、image/video 的 {url, aeskey}，外层有 aibotid、chattype(single/group)、from.userid（明文）、msgid、msgtype、response_url；群聊多一个 chatid，文本里带"@机器人名"，没有单独的 @ 结构。req_id 在帧头。
- template_card_event：event.template_card_event 带 card_type、event_key、task_id；外层 create_time、msgid。
- 回复/推送/流式/分片上传/卡片均被企业微信接受。主动推送只支持 markdown 和 template_card，媒体只能作为回复发。
- 卡片更新必须在点击事件回调后几秒内发出，过了约 30 秒返回 846604（websocket request expired）。
- enter_chat 只在"用户当天首次进入单聊会话"触发，回欢迎语要在收到后 5 秒内。同一用户当天再进不会再触发。
- 修复：长连接会话用连接时的应用快照，连接后改欢迎语不生效；现在每个入站回调都重新读应用配置。

## 13. 企业微信扫码登录 / 审批 / superadmin

- 登录：自建应用 corpid+agentid+secret（secret 加密存 settings.wecom_login，不回显）。流程：`/auth/wecom/login` 设签名 state cookie → 跳 `login.work.weixin.qq.com/wwlogin/sso/login?login_type=CorpApp…` → 回 `/auth/wecom/callback?code&state` → `auth/getuserinfo` 换 userid（external_userid 一律拒绝）→ identities(issuer=`wecom:<corpid>`, sub=userid)。
- 登录不会带来企业微信管理后台登录态（管理后台是独立的管理员鉴权）。机器人创建/模式切换/回调配置没有管理 API，只能在后台点。
- 未绑定的成员：开审批 → users.approval=pending（等待审批页，superadmin 收到企业微信通知）；关审批 → 直接建 member 账号。企业外的人在扫码关就被挡住。rejected 的人再扫码提示被拒绝。
- 角色：superadmin > owner > member。只有 superadmin 能增删改 owner/superadmin、授予这两种角色、改登录配置；owner 只能管 member 与审批为 member。不能删除/降级/停用最后一个启用的 superadmin。首个注册用户为 superadmin；admin token 视同 superadmin。
- `?bind=1`：已登录账号把自己的企业微信绑上（superadmin 收通知、以后扫码进同一账号）。

## 极简发送 URL、排障页、流式降级（A/B/C）

- `GET|POST /send?key=<Key>&to=a,b&text=...`：给只能调用 URL 的工具用。Key 可放 query 的 `key`，也可用 Bearer 头。POST 体可以是纯文本（当作 text）、表单或 SendReq JSON。type 默认：自建应用/群机器人 `text`，智能机器人 `markdown`；`wait=N` 同步等结果。query 里的 Key 会进浏览器历史和上游代理日志，所以只建议给无法设头的场景用；网关自己的日志只记首尾 4 位（`mask_key`），不记请求 URL。Caddy 站点块没有 access log。
- `GET /admin/v1/diagnose` + 控制台「排障」页：逐应用检查凭据、长连接、回调、auto_stream、近 24 小时发送失败（按错误码给修复建议）、排队卡住、事件转发失败、无 Key；只读本地数据，不调企业微信。
- 智能机器人 URL 回调 + auto_stream：`/v1/messages` 带 reply_to 的 markdown 回复，若该消息的流还没结束就直接写进流并结束（一条消息，无重复）；流已结束或超时再走 response_url 一次性推送。
