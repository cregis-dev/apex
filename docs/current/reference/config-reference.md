# Apex Gateway 配置示例

本文档详细说明 Apex Gateway 的所有配置选项。JSON 版本见 [config.example.json](../config.example.json)。

## 目录

- [顶层配置](#顶层配置)
- [Global 全局设置](#global-全局设置)
- [Logging 日志配置](#logging-日志配置)
- [Channels 通道定义](#channels-通道定义)
- [Routers 路由规则](#routers-路由规则)
- [Teams 团队配置](#teams-团队配置)
- [Metrics 指标配置](#metrics-指标配置)
- [Hot Reload 热重载](#hot-reload-热重载)

---

## 顶层配置

```json
{
  "version": "1.0",
  "global": { ... },
  "logging": { ... },
  "data_dir": "...",
  "channels": [ ... ],
  "routers": [ ... ],
  "teams": [ ... ],
  "metrics": { ... },
  "hot_reload": { ... },
  "retention": { ... }
}
```

| 字段 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `version` | string | 是 | 配置文件版本，当前为 "1.0" |
| `global` | object | 是 | 全局服务器设置 |
| `logging` | object | 否 | 日志配置，默认为 info 级别 |
| `data_dir` | string | 否 | 运行数据目录，默认 `~/.apex/data` |
| `channels` | array | 否 | 通道列表，默认为空 |
| `routers` | array | 否 | 路由规则列表，默认为空 |
| `teams` | array | 否 | 团队列表，默认为空 |
| `metrics` | object | 是 | 指标配置 |
| `hot_reload` | object | 是 | 热重载配置 |
| `retention` | object | 否 | 历史数据保留策略 |

---

## Retention 数据保留

控制 SQLite 中使用记录(`usage_records`)与请求/错误/回退/延迟指标的保留期，避免 `apex.db` 无限增长。后台任务会在启动后不久执行一次，之后按 `interval_hours` 周期运行，删除超过 `days` 的旧数据并把释放的页归还给操作系统(依赖 `auto_vacuum=INCREMENTAL`)。

```json
"retention": {
  "days": 90,
  "interval_hours": 24
}
```

| 字段 | 类型 | 默认 | 说明 |
|------|------|------|------|
| `days` | number | 90 | 保留天数，超过即清理；设为 `0` 关闭清理(永久保留) |
| `interval_hours` | number | 24 | 清理任务运行周期(小时) |

> 注:对升级前已存在的库，增量回收需先做一次性 `VACUUM` 来激活 `auto_vacuum=INCREMENTAL`(见下方运维说明)。

---

## Web 静态资源目录

控制台 (Control Plane) 静态导出目录固定为 `target/web`（资源位于 `target/web/cp`）。

使用规则：

- 未启用 `embedded-web` 时，后端按约定从 `target/web` 读取静态资源
- 启用 `embedded-web` 时，发布二进制从内嵌资源读取控制台资源
- 旧配置中的 `web_dir` 会被兼容读取，但它已经不是正式配置项，也不会再写回配置文件

---

## Global 全局设置

```json
"global": {
  "listen": "0.0.0.0:12356",
  "auth_keys": [ ... ],
  "admin_auth": { ... },
  "timeouts": { ... },
  "retries": { ... },
  "gemini_replay": { ... }
}
```

### listen

| 类型 | 默认值 | 说明 |
|------|--------|------|
| string | "0.0.0.0:12356" | 服务器监听地址和端口 |

### auth_keys

```json
"auth_keys": ["sk-admin-key1", "sk-admin-key2"]
```

| 类型 | 默认值 | 说明 |
|------|--------|------|
| array | `[]` | Admin key 列表，通过 `Authorization: Bearer <key>` 或 `x-api-key` 传递 |

Admin key 是**机器凭据**：CLI、脚本、e2e 用它调用 `/admin/*`、`/api/*`、`/metrics`，
也用于控制面的**首次初始化**（绑定第一个 Owner）。系统初始化后：

- 控制面登录只接受邮箱 + Passkey（见下方 `admin_auth`）；
- admin key 仍可访问配置与观测接口，但**不能**访问 `/admin/admins/*`（邀请或删除管理员）。

若 `auth_keys` 为空且尚无任何管理员或邀请记录，管理接口保持历史的“开放”行为（控制面显示红色警告）；
一旦创建过任何管理员或邀请即必须登录。此时初始化请用 CLI：`apex admin invite --email you@example.com`。

### admin_auth

控制面管理员的 Passkey（WebAuthn）设置。管理员本身存放在 `data_dir` 下的 SQLite
（`admin_users` 等表），不在配置文件里。

```json
"admin_auth": {
  "rp_id": "gw.example.com",
  "rp_name": "Apex Gateway",
  "rp_origins": ["https://gw.example.com"],
  "session_ttl_hours": 12,
  "invite_ttl_hours": 24
}
```

| 字段 | 类型 | 默认值 | 说明 |
|------|------|--------|------|
| `rp_id` | string | `"localhost"` | WebAuthn RP ID：浏览器访问控制面的域名，或其可注册后缀。**Passkey 与此值绑定，事后修改会使已注册的 Passkey 全部失效** |
| `rp_name` | string | `"Apex Gateway"` | 在浏览器 Passkey 弹窗中显示的名称 |
| `rp_origins` | array | `["http://localhost:<listen 端口>"]` | 允许的完整 Origin（协议 + 主机 + 端口）；主机必须等于 `rp_id` 或是其子域名。也用于生成邀请链接和 CSRF 校验 |
| `session_ttl_hours` | integer | `12` | 登录会话时长；剩余不足一半时自动续期（滑动过期） |
| `invite_ttl_hours` | integer | `24` | 邀请链接有效期；链接一次性使用 |

> ⚠️ 浏览器只在安全上下文（HTTPS 或 `http://localhost`）中提供 Passkey。通过
> `http://<内网IP>:12356` 访问控制面时无法使用 Passkey，需要套 HTTPS 反代并配置 `rp_id` / `rp_origins`。

会话以 `apex_cp_session` Cookie 下发（`HttpOnly; SameSite=Strict`，HTTPS 下加 `Secure`）。
携带 Cookie 的非 GET 请求还必须带有属于 `rp_origins` 的 `Origin` 头。

### timeouts

```json
"timeouts": {
  "connect_ms": 1000,
  "request_ms": 10000,
  "response_ms": 30000
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `connect_ms` | number | 与上游建立连接的超时（毫秒） |
| `request_ms` | number | **非流式**响应的响应体总时长预算（毫秒） |
| `response_ms` | number | **流式**响应两个数据块之间的最大空闲间隔（毫秒） |

两者不能混用，因为流式和非流式的失败方式不同：

- **流式（SSE）** 响应会持续吐块，所以"长时间没有新块"就意味着连接已死 —— `response_ms`
  用来快速发现这种情况，设小一点（如 30s）是合理的。
- **非流式** 响应相反：上游通常在**开始生成之前**就返回 `200 OK` 响应头，然后等整段
  生成完毕才一次性下发响应体。在模型思考期间响应体本来就是"空闲"的，用空闲超时去卡它
  会误杀正常请求。它需要的是 `request_ms` —— 覆盖整个响应体的总预算，推理模型请留足
  余量（如 300s）。

> 实际生效的非流式预算取 `max(request_ms, response_ms)`。历史上 `response_ms` 也兼管
> 非流式响应体，为兼容那些靠调大 `response_ms` 来适配慢模型的配置，升级后不会因为
> `request_ms` 偏小而突然开始超时。

### retries

```json
"retries": {
  "max_attempts": 3,
  "backoff_ms": 100,
  "retry_on_status": [500, 502, 503, 504]
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `max_attempts` | number | 最大重试次数 |
| `backoff_ms` | number | 重试间隔（毫秒） |
| `retry_on_status` | array | 需要重试的 HTTP 状态码 |

### gemini_replay

```json
"gemini_replay": {
  "ttl_hours": 24
}
```

| 字段 | 类型 | 默认值 | 说明 |
|------|------|--------|------|
| `ttl_hours` | number | `24` | Gemini Claude Code 兼容层持久化 replay state 的 TTL，单位为小时。用于恢复 `thought_signature` 和缺失的 tool turn 历史 |

---

## Logging 日志配置

```json
"logging": {
  "level": "info",
  "dir": "logs"
}
```

| 字段 | 类型 | 默认值 | 说明 |
|------|------|--------|------|
| `level` | string | "info" | 日志级别：`trace`, `debug`, `info`, `warn`, `error` |
| `dir` | string | null | 日志目录，支持 `~` 表示 home 目录 |

---

## Channels 通道定义

Channels 定义上游 LLM 提供商的连接配置。

```json
"channels": [
  {
    "name": "openai-coding",
    "provider_type": "openai",
    "base_url": "https://api.openai.com/v1",
    "api_key": "${OPENAI_API_KEY}",
    "headers": { "X-Custom": "value" },
    "model_map": { "gpt-4": "gpt-4-turbo" },
    "timeouts": { "connect_ms": 2000, "request_ms": 60000, "response_ms": 60000 }
  }
]
```

| 字段 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `name` | string | 是 | 通道名称（供路由引用） |
| `provider_type` | string | 是 | 提供商类型：`openai`, `anthropic`, `gemini`, `deepseek`, `moonshot`, `minimax`, `ollama`, `jina`, `openrouter`, `zai` |
| `base_url` | string | 是 | API 基础 URL |
| `api_key` | string | 是 | API Key，支持环境变量 `${VAR_NAME}` |
| `anthropic_base_url` | string | 否 | 该 provider 在 Anthropic 协议下使用的基础 URL。适用于原生同时支持 OpenAI / Anthropic 协议的 provider，如 `deepseek`, `moonshot`, `minimax`, `ollama`, `openrouter`, `zai`。`zai` 推荐使用 OpenAI URL `https://api.z.ai/api/coding/paas/v4` 和 Anthropic URL `https://api.z.ai/api/anthropic` |
| `responses_base_url` | string | 否 | 该 provider 在 OpenAI Responses API（`/v1/responses*`）下使用的基础 URL。留空时复用 `base_url`。当上游 Responses 路径与 Chat 不同（例如 Z.AI Coding Plan 的 Chat 在 `/api/coding/paas/v4`，而 Responses 在 `https://api.z.ai/api/v1`）时配置；同时显式配置后可为原生不支持的 `provider_type` 开启同协议转发 |
| `headers` | object | 否 | 自定义 HTTP 头 |
| `model_map` | object | 否 | 模型映射：key = 请求模型名，value = 实际提供商模型 |
| `timeouts` | object | 否 | 通道级别超时覆盖 |

### Gemini native pass-through

`provider_type: "gemini"` 同时支持两类入口：

- OpenAI/Anthropic 兼容入口：`/v1/chat/completions`, `/v1/messages` 等，仍使用 Gemini 的 OpenAI compatibility surface。
- Gemini 原生入口：`/gemini/v1beta/...` 和 `/gemini/upload/v1beta/...`，Apex 只做鉴权、路由、观测、重试和上游 `x-goog-api-key` 注入，不改写 Gemini 原生 JSON 字段。

原生入口会从路径模型名路由，例如 `/gemini/v1beta/models/gemini-3-flash-preview:generateContent` 使用 `gemini-3-flash-preview` 做 router/team policy 匹配。模型列表和 File Search Store 这类无模型资源使用合成路由键 `gemini-native`；严格配置 `allowed_models` 的团队需要加入 `gemini-native` 或使用通配符。

Gemini channel 的 `base_url` 可以是 `https://generativelanguage.googleapis.com/v1beta`，也可以保留旧的 `https://generativelanguage.googleapis.com/v1beta/openai`；原生入口会在转发前去掉末尾 `/openai`。

---

## Routers 路由规则

Routers 决定如何将请求路由到不同的通道。

```json
"routers": [
  {
    "name": "default",
    "rules": [
      {
        "match": {
          "models": ["gpt-4*", "claude-3-opus"]
        },
        "channels": [
          { "name": "openai-coding", "weight": 1 }
        ],
        "strategy": "round_robin"
      }
    ],
    "fallback_channels": ["minimax-coding"]
  }
]
```

### Router 字段

| 字段 | 类型 | 说明 |
|------|------|------|
| `name` | string | 路由名称 |
| `rules` | array | 路由规则列表，按顺序匹配 |
| `fallback_channels` | array | 备用通道列表（主通道全部失败时使用） |

### Rule 字段

| 字段 | 类型 | 说明 |
|------|------|------|
| `match.models` | array | 匹配的模型模式，支持通配符 `*` |
| `channels` | array | 目标通道列表（带权重、按顺序） |
| `strategy` | string | 负载策略：`round_robin`（默认）, `random`, `priority` |
| `session_affinity` | bool | 会话粘性，默认 `false`；仅对 `random` / `priority` 之外的策略生效 |

### 负载策略与规则内故障转移

一条 rule 的 `channels` 现在既是**候选列表**也是**规则内故障转移链**：先按策略选出主通道，主通道失败后按顺序尝试同 rule 内的其余通道，全部失败才使用路由级的 `fallback_channels`。

| 策略 | 主通道选择 | 故障转移顺序 |
|------|-----------|-------------|
| `priority` | 永远是列表**第一个** | 按配置顺序依次向下 |
| `round_robin` | 按 `weight` 加权随机（`weight: 0` 表示禁用该通道） | 其余通道按配置顺序 |
| `random` | 均匀随机（忽略 `weight`） | 剩余通道随机顺序 |

### Channel 权重

```json
{ "name": "channel-name", "weight": 1 }
```

权重用于 `round_robin` 的加权分流（`weight: 2` 是 `weight: 1` 的两倍流量）；`weight: 0` 表示禁用该通道。`priority` 与 `random` 忽略权重。

### 会话粘性（session_affinity）

开启后，同一多轮会话的每一轮请求都会落在**同一个通道**上，从而对齐上游的 prompt 缓存（各家 provider 的 KV 缓存是各自独立的，跨通道跳变会导致缓存 miss）。

- 会话身份由请求的**稳定前缀**推导：顶层 `system`（Anthropic）+ 会话数组（`messages` / `contents`）的第一条消息，追加新一轮不会改变它。
- 通过对该前缀做一致性哈希选择主通道，`weight` 仍会影响不同会话在通道间的分布。
- 主通道故障时仍会按上面的故障转移链切换，不会因粘性而卡死。
- 对 `priority` 无意义（本就确定性），配置了也会被忽略。

```json
{
  "match": { "models": ["*"] },
  "channels": [
    { "name": "qwen", "weight": 1 },
    { "name": "qwen_seat_2", "weight": 1 }
  ],
  "strategy": "round_robin",
  "session_affinity": true
}
```

---

## Teams 团队配置

Teams 实现多租户路由和策略控制。

```json
"teams": [
  {
    "id": "demo-team",
    "api_key": "sk-team-key",
    "policy": {
      "allowed_routers": ["default"],
      "allowed_models": ["gpt-4", "claude-3-5-sonnet"],
      "rate_limit": { "rpm": 100, "tpm": 50000 }
    }
  }
]
```

### Team 字段

| 字段 | 类型 | 说明 |
|------|------|------|
| `id` | string | 团队 ID |
| `api_key` | string | 团队 API Key（通过 `X-API-Key` header 传递） |
| `policy` | object | 团队策略 |

### Policy 字段

| 字段 | 类型 | 说明 |
|------|------|------|
| `allowed_routers` | array | 允许使用的路由 |
| `allowed_models` | array | 允许使用的模型（null = 允许所有） |
| `rate_limit` | object | 速率限制 |

---

## Metrics 指标配置

```json
"metrics": {
  "enabled": true,
  "path": "/metrics"
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `enabled` | boolean | 是否启用 Prometheus 指标 |
| `path` | string | 指标端点路径 |

### 可用指标

- `apex_requests_total` - 总请求数（按路由分组）
- `apex_errors_total` - 错误总数
- `apex_token_total` - Token 消耗（按模型/通道分组）
- `apex_upstream_latency_ms` - 上游延迟

---

## Hot Reload 热重载

```json
"hot_reload": {
  "config_path": "config.json",
  "watch": true
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `config_path` | string | 配置文件路径 |
| `watch` | boolean | 是否监听文件变化自动重载 |

启用后，修改配置文件无需重启服务器即可生效。
