# Apex Gateway - API Contracts

**Generated:** 2026-03-10
**Scope:** Backend API 端点文档

## API 概览

Apex Gateway 提供以下 API 端点：

| 端点 | 方法 | 说明 | 认证 |
|------|------|------|------|
| `/v1/chat/completions` | POST | OpenAI 兼容聊天接口 | Required |
| `/v1/responses` | POST | OpenAI Responses API 同协议转发（含 `/responses`） | Required |
| `/v1/responses/input_tokens` | POST | Responses API 输入 token 计算（含 `/responses/input_tokens`） | Required |
| `/v1/responses/:response_id` | GET/DELETE | 查询/删除已存储响应（按团队隔离，路由至源渠道） | Required |
| `/v1/responses/:response_id/cancel` | POST | 取消后台响应（路由至源渠道） | Required |
| `/v1/responses/:response_id/input_items` | GET | 查询响应输入项（路由至源渠道） | Required |
| `/v1/messages` | POST | Anthropic 兼容接口 | Required |
| `/v1/models` | GET | 可用模型列表 | Required |
| `/api/usage` | GET | Usage 记录查询 | Required |
| `/api/metrics` | GET | Metrics 汇总 | Required |
| `/api/metrics/trends` | GET | 趋势数据 | Required |
| `/api/metrics/rankings` | GET | 排行榜数据 | Required |
| `/metrics` | GET | Prometheus 指标 | Optional |
| `/api/dashboard/analytics` | GET | 控制台分析数据 | Required |
| `/api/dashboard/records` | GET | 控制台明细记录 | Required |
| `/api/cp/logs/stream` | GET | 网关日志实时流 (SSE) | Required |
| `/api/cp/auth/*` | GET/POST/DELETE | 控制面管理员 Passkey 登录/初始化/邀请 | 见下文 |
| `/admin/admins/*` | GET/POST/DELETE | 管理员与邀请管理 | Passkey 会话（仅 `GET /admin/admins` 对 Admin 开放，其余需 Owner） |
| `/cp` | GET | 控制台 (Control Plane) | Public |

---

## LLM Proxy API

### POST /v1/chat/completions

OpenAI 兼容的聊天补全接口。

**Request Headers:**
```
Authorization: Bearer sk-ap-xxx
Content-Type: application/json
```

**Request Body:**
```json
{
  "model": "gpt-4",
  "messages": [
    {"role": "system", "content": "You are a helpful assistant."},
    {"role": "user", "content": "Hello!"}
  ],
  "temperature": 0.7,
  "max_tokens": 1000,
  "stream": false
}
```

**Response (Success 200):**
```json
{
  "id": "chatcmpl-xxx",
  "object": "chat.completion",
  "created": 1709999999,
  "model": "gpt-4",
  "choices": [{
    "index": 0,
    "message": {
      "role": "assistant",
      "content": "Hello! How can I help you?"
    },
    "finish_reason": "stop"
  }],
  "usage": {
    "prompt_tokens": 10,
    "completion_tokens": 8,
    "total_tokens": 18
  }
}
```

**Response (Error 429 Rate Limit):**
```json
{
  "error": {
    "message": "Rate limit exceeded",
    "type": "rate_limit_error",
    "code": "too_many_requests"
  }
}
```

**Response (Error 502 Bad Gateway):**
```json
{
  "error": {
    "message": "Upstream provider error",
    "type": "upstream_error",
    "code": "bad_gateway"
  }
}
```

**Query Parameters:**
| 参数 | 类型 | 说明 |
|------|------|------|
| `stream` | boolean | 是否流式输出 (也可以在 body 中指定) |

---

### POST /v1/responses（及子端点）

OpenAI Responses API 同协议透传入口（同时提供无 `/v1` 前缀兼容路径）。

- **请求体转换边界**：仅执行 `model_map` 替换，**不注入** `stream_options.include_usage`；不对 `anthropic` / `gemini` / `jina`（未配置 `responses_base_url`）执行隐式跨协议转换，直接返回 `400`。
- **上游地址选择**：优先使用 `channel.responses_base_url`，否则复用 `channel.base_url`（`deepseek` 无版本后缀时自动映射为 `/responses`；含版本后缀如 `/v3` 时自动去重为 `/v3/responses`）。
- **状态与租户隔离**：成功响应后在 SQLite `response_routes` 表（+ 内存缓存，默认 7 天滑动 TTL）记录 `(team_id, response_id) -> (router, channel, model, session_key)`。
  - 后续 `POST /v1/responses` 若携带 `previous_response_id`，自动粘性置顶源渠道并继承 `session_key`。
  - `GET/DELETE /v1/responses/:response_id`、`POST /v1/responses/:response_id/cancel`、`GET /v1/responses/:response_id/input_items` 按当前团队归属校验后直达源渠道；其他团队访问或缓存过期返回 `404`。
  - `DELETE` 上游返回 2xx 后自动清除路由缓存。
- **用量与缓存记账**：解析非流式 `usage` 与流式 `response.completed` / `response.incomplete` / `response.failed` 的 `response.usage`，并将 `input_tokens_details.cached_tokens` 从 `input_tokens` 中剥离计入 `cache_read_tokens`。

### Admin Channel 接口扩展

- `GET/POST/PATCH /admin/channels` 新增可选字段 `responses_base_url`（校验规则同 `anthropic_base_url`；`PATCH` 传 `null` 可清除）。
- `POST /admin/channel-test` 新增可选字段 `responses_base_url` 与 `test_responses: boolean`；携带 `model` 且配置了 `responses_base_url` 或 `test_responses: true` 时，并发发送最小 `POST /v1/responses` 探针（`max_output_tokens: 16`），返回 `protocol: "responses"`、`kind: "responses"` 结果。复用 `known_origins` 校验，防止已保存 API Key 外发到未授权域名。

---

### POST /v1/messages

Anthropic 兼容的消息接口。

**Request Headers:**
```
Authorization: Bearer sk-ap-xxx
Content-Type: application/json
x-api-key: sk-ap-xxx (alternative)
```

**Request Body:**
```json
{
  "model": "claude-3-opus-20240229",
  "max_tokens": 1024,
  "messages": [
    {"role": "user", "content": "Hello!"}
  ]
}
```

**Response (Success 200):**
```json
{
  "id": "msg_xxx",
  "type": "message",
  "role": "assistant",
  "content": [{
    "type": "text",
    "text": "Hello! How can I help you?"
  }],
  "model": "claude-3-opus-20240229",
  "usage": {
    "input_tokens": 10,
    "output_tokens": 8
  }
}
```

---

### GET /v1/models

获取可用模型列表。

**Response (Success 200):**
```json
{
  "object": "list",
  "data": [
    {
      "id": "gpt-4",
      "object": "model",
      "created": 1709999999,
      "owned_by": "openai"
    },
    {
      "id": "claude-3-opus-20240229",
      "object": "model",
      "created": 1709999999,
      "owned_by": "anthropic"
    }
  ]
}
```

---

## Observability API

### GET /api/usage

获取 Usage 使用记录。

**Query Parameters:**
| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `team_id` | string | 否 | - | 按团队筛选 |
| `router` | string | 否 | - | 按路由筛选 |
| `channel` | string | 否 | - | 按渠道筛选 |
| `model` | string | 否 | - | 按模型筛选 |
| `limit` | integer | 否 | 50 | 每页数量 (max 100) |
| `offset` | integer | 否 | 0 | 偏移量 |

**Request Example:**
```
GET /api/usage?team_id=demo-team&limit=20&offset=0
```

**Response (Success 200):**
```json
{
  "data": [
    {
      "id": 1,
      "timestamp": "2024-01-01T10:00:00Z",
      "team_id": "demo-team",
      "router": "default-router",
      "channel": "openai-main",
      "model": "gpt-4",
      "input_tokens": 100,
      "output_tokens": 200
    }
  ],
  "total": 1000,
  "limit": 20,
  "offset": 0
}
```

---

### GET /api/metrics

获取 Metrics 汇总数据。

**Response (Success 200):**
```json
{
  "total_requests": 10000,
  "total_errors": 50,
  "total_fallbacks": 20,
  "avg_latency_ms": 150.5,
  "total_input_tokens": 500000,
  "total_output_tokens": 800000
}
```

---

### GET /api/metrics/trends

获取趋势数据。

**Query Parameters:**
| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `period` | string | 否 | daily | `daily`, `weekly`, `monthly` |
| `start_date` | string | 否 | - | 开始日期 (YYYY-MM-DD) |
| `end_date` | string | 否 | - | 结束日期 (YYYY-MM-DD) |
| `team_id` | string | 否 | - | 按团队筛选 |

**Request Example:**
```
GET /api/metrics/trends?period=daily&start_date=2024-01-01&end_date=2024-01-07
```

**Response (Success 200):**
```json
{
  "period": "daily",
  "data": [
    {
      "date": "2024-01-01",
      "requests": 1000,
      "errors": 5,
      "fallbacks": 2,
      "input_tokens": 50000,
      "output_tokens": 80000,
      "avg_latency_ms": 145.2
    },
    {
      "date": "2024-01-02",
      "requests": 1200,
      "errors": 6,
      "fallbacks": 3,
      "input_tokens": 60000,
      "output_tokens": 95000,
      "avg_latency_ms": 152.1
    }
  ]
}
```

---

### GET /api/metrics/rankings

获取排行榜数据。

**Query Parameters:**
| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `by` | string | 否 | team | `team`, `model`, `channel` |
| `limit` | integer | 否 | 10 | 返回数量 |
| `start_date` | string | 否 | - | 开始日期 |
| `end_date` | string | 否 | - | 结束日期 |

**Request Example:**
```
GET /api/metrics/rankings?by=team&limit=5
```

**Response by Team (Success 200):**
```json
{
  "by": "team",
  "data": [
    {
      "name": "team-a",
      "requests": 5000,
      "input_tokens": 250000,
      "output_tokens": 400000,
      "percentage": 40
    },
    {
      "name": "team-b",
      "requests": 3000,
      "input_tokens": 150000,
      "output_tokens": 250000,
      "percentage": 30
    }
  ]
}
```

**Response by Model (Success 200):**
```json
{
  "by": "model",
  "data": [
    {
      "name": "gpt-4",
      "requests": 3500,
      "input_tokens": 175000,
      "output_tokens": 280000,
      "percentage": 35
    },
    {
      "name": "claude-3-opus",
      "requests": 4500,
      "input_tokens": 225000,
      "output_tokens": 360000,
      "percentage": 45
    }
  ]
}
```

### GET /api/cp/logs/stream

网关自身日志的实时流 (SSE)，即控制台 Logs 页面的数据源，等价于命令行的 `apex logs`。
日志来自进程内环形缓冲，因此无论网关以何种方式启动 (`gateway run` / `gateway start -d` /
systemd / launchd) 都可用。

先回放最近的历史 (backlog)，随后持续推送新产生的日志。

**Query 参数**

| 参数 | 类型 | 默认 | 说明 |
|------|------|------|------|
| `level` | string | 无 | 最低级别 (`TRACE`/`DEBUG`/`INFO`/`WARN`/`ERROR`)，只做**收窄**；提高详细度需调 `logging.level` 或 `RUST_LOG` |
| `after_seq` | number | 无 | 断线重连游标，只返回 `seq` 更大的条目 |
| `limit` | number | 500 | 回放的历史条数，上限 2000 |

**响应** `Content-Type: text/event-stream`，每帧一条 JSON：

```
data: {"seq":42,"timestamp":"2026-08-03 14:44:49.318","level":"WARN","target":"apex::server","message":"Upstream Failed: 401 Unauthorized (95ms)","request_id":"aa1fcba4-...","team_id":"alice"}
```

| 字段 | 说明 |
|------|------|
| `seq` | 进程内单调递增序号，用作 `after_seq` 游标 |
| `request_id` | 所属请求 span 的 ID，可与 Live Tail / Records 的记录对应；非请求上下文的日志无此字段 |
| `team_id` | 同上，仅在已鉴权的请求上下文中出现 |

订阅者积压超出容量时会收到一条 `level=WARN`、`target=apex::log_stream` 的合成条目，
说明丢弃了多少行，避免静默丢日志。

> 注意：`EventSource` 无法自定义请求头，控制台改用 `fetch` + `ReadableStream` 消费该流，
> 以便携带 `Authorization`。

---

## Monitoring API

### GET /metrics

Prometheus 格式的性能指标。

**Response (Success 200):**
```
# HELP apex_requests_total Total number of requests
# TYPE apex_requests_total counter
apex_requests_total{route="/v1/chat/completions",router="default-router"} 1000

# HELP apex_errors_total Total number of errors
# TYPE apex_errors_total counter
apex_errors_total{route="/v1/chat/completions",router="default-router"} 5

# HELP apex_fallbacks_total Total number of fallbacks
# TYPE apex_fallbacks_total counter
apex_fallbacks_total{router="default-router",channel="openai-backup"} 2

# HELP apex_upstream_latency_ms Upstream latency in milliseconds
# TYPE apex_upstream_latency_ms histogram
apex_upstream_latency_ms_bucket{route="/v1/chat/completions",le="50"} 800
apex_upstream_latency_ms_bucket{route="/v1/chat/completions",le="100"} 950
apex_upstream_latency_ms_bucket{route="/v1/chat/completions",le="+Inf"} 1000
apex_upstream_latency_ms_sum{route="/v1/chat/completions"} 75000
apex_upstream_latency_ms_count{route="/v1/chat/completions"} 1000
```

---

## Control Plane Administrators API

控制面管理员使用 **邮箱 + Passkey (WebAuthn)** 登录。登录成功后网关下发
`apex_cp_session` Cookie（`HttpOnly; SameSite=Strict`，HTTPS 下加 `Secure`），之后所有
`/admin/*`、`/api/*`、`/metrics` 请求都可以用该 Cookie 代替 admin key。携带 Cookie 的非 GET
请求必须带有属于 `global.admin_auth.rp_origins` 的 `Origin` 头，否则 403。

每个 Passkey 仪式分两步：`start` 返回 `{ ceremony_id, options }`，其中 `options` 原样交给
`navigator.credentials.create/get`（二进制字段为 base64url）；`finish` 提交
`{ ceremony_id, credential, label? }`，`credential` 为 `PublicKeyCredential.toJSON()` 的形状。
`ceremony_id` 5 分钟内有效且只能用一次。

### 公开端点（登录前可访问）

| 端点 | 方法 | 说明 |
|------|------|------|
| `/api/cp/auth/status` | GET | `{ initialized, key_configured, open_mode, rp: {id, origins, configured}, me }`，控制面据此决定显示哪个页面；不会返回 401 |
| `/api/cp/auth/bootstrap/start` | POST | `{email}`。仅当**尚无管理员**且请求头带有效 admin key 时可用；未配置 admin key 时返回 403（请改用 CLI） |
| `/api/cp/auth/bootstrap/finish` | POST | 创建第一个 Owner 并登录；已有管理员时 409 |
| `/api/cp/auth/invite/:token` | GET | 校验邀请链接：`{email, role, expires_at}`；失效/已用/撤销时 410 |
| `/api/cp/auth/invite/:token/start` · `/finish` | POST | 为被邀请邮箱绑定 Passkey，成功即登录；链接同时失效 |
| `/api/cp/auth/login/start` | POST | `{email}`；无此管理员或无 Passkey 时 401 |
| `/api/cp/auth/login/finish` | POST | 校验签名并下发会话 Cookie |
| `/api/cp/auth/logout` | POST | 删除会话并清除 Cookie |

成功登录的响应体为 `{ "me": { "id", "email", "role", "passkey_count" } }`。

### 自助 Passkey（需登录）

| 端点 | 方法 | 说明 |
|------|------|------|
| `/api/cp/auth/passkeys` | GET | 当前管理员的 Passkey 列表 |
| `/api/cp/auth/passkeys/start` · `/finish` | POST | 给自己追加一个 Passkey（每人最多 3 个，超限返回 409） |
| `/api/cp/auth/passkeys/:id` | DELETE | 删除自己的一个 Passkey（至少保留一个，否则 409） |

### 管理员管理

这些端点**不接受 admin key**（403），只接受 Passkey 会话；除列表外均要求 Owner。

| 端点 | 方法 | 权限 | 说明 |
|------|------|------|------|
| `/admin/admins` | GET | 任意管理员 | `{ object, data: AdminUser[], me }` |
| `/admin/admins/invites` | GET | Owner | 未使用且未过期的邀请 |
| `/admin/admins/invites` | POST | Owner | `{email}` → 201 `{id, email, role: "admin", expires_at, link}`；后续邀请固定为 `admin`（若传 `"role": "owner"` 返回 400），邮箱已是管理员时 409 |
| `/admin/admins/invites/:id` | DELETE | Owner | 撤销邀请 |
| `/admin/admins/:id` | DELETE | Owner | 删除 `admin` 及其 Passkey 和会话；不能删除自己（400）或 Owner（409） |

邀请链接形如 `<origin>/cp/#/invite/<token>`，`origin` 取发起请求的浏览器 Origin（须属于
`rp_origins`），否则取 `rp_origins[0]`。令牌只以 blake3 哈希入库。

---

## Static Files

### GET /cp, /cp/*

控制台 (Control Plane) 静态文件。

**Request Example:**
```
GET /cp/
GET /cp/index.html
GET /cp/assets/...
```

**Response:**
- HTML/JS/CSS 静态文件
- 静态资源公开可访问；管理员用 Passkey 登录后，控制台依靠会话 Cookie 调用受保护的接口

---

## 错误码说明

| HTTP 状态码 | 说明 |
|-------------|------|
| 200 | 成功 |
| 400 | 请求参数错误 |
| 401 | 未认证 (缺少或无效 API Key) |
| 403 | 无权限 (Team Policy 拒绝) |
| 429 | 速率限制 (RPM/TPM 超限) |
| 500 | 服务器内部错误 |
| 502 | 上游 Provider 错误 |

---

## 认证方式

### Header 认证 (推荐)

```
Authorization: Bearer sk-ap-xxx
```

或

```
x-api-key: sk-ap-xxx
```

*注意：推荐使用标准的 Authorization 头或 x-api-key 头进行认证*

### 管理面的三类调用方

`/admin/*`、`/api/*`、`/metrics` 按以下顺序识别调用方：

1. **Admin key**：当请求显式携带 `Authorization` / `x-api-key` 头或 `?api_key=` 参数时，按 `global.auth_keys` 校验（CLI、脚本、监控），不回退到会话 Cookie。
2. **管理员会话**：未携带 API Key 头时，校验 `apex_cp_session` Cookie（控制面浏览器）。
3. **开放模式**：仅当未配置 admin key **且**从未创建过任何管理员或邀请时放行匿名请求（兼容旧部署）。

模型代理接口（`/v1/*`、`/gemini/*` 及其无前缀兼容路由）绝不接受管理员 Cookie，只按 Team API Key（或未配 Team 时的全局 key）校验。

---

_Generated using BMAD Method `document-project` workflow_
