# Apex Gateway 项目指南

## 项目概述

Apex Gateway 是一个 Rust 编写的 AI API 网关，支持多提供商路由、负载均衡、认证鉴权、用量记录与计费统计，并自带一个 Web 控制面（Control Plane）。

## 技术栈

- **语言**: Rust (edition 2024)
- **Web 框架**: Axum
- **异步运行时**: Tokio
- **HTTP 客户端**: Reqwest
- **CLI**: clap (derive)
- **存储**: SQLite (rusqlite, bundled)
- **配置格式**: JSON
- **控制面**: React + Vite + TypeScript（`cp/`），构建产物经 rust-embed 打进二进制
- **其他主要依赖**: tower-http, tracing, prometheus, moka (缓存)

## 核心模块

| 模块 | 说明 |
|------|------|
| `src/config.rs` | 配置解析、校验与保存 |
| `src/server/` | HTTP 服务器：路由表、请求管线、admin/控制面 API（结构见下） |
| `src/router_selector.rs` | 路由选择、负载均衡、会话亲和与 failover |
| `src/providers.rs` | LLM 提供商客户端封装与协议适配 |
| `src/converters.rs` | OpenAI ↔ Anthropic 协议互转 |
| `src/gemini_compat.rs` | Gemini 原生入口兼容层 |
| `src/middleware/auth.rs` | API Key 认证 |
| `src/middleware/ratelimit.rs` | 速率限制 |
| `src/middleware/policy.rs` | 团队策略（允许的路由/模型）校验 |
| `src/middleware/compliance.rs` | 合规检查 |
| `src/database.rs` | SQLite 存储层（用量记录、rollup、保留策略）；`src/database/admin.rs` 为控制面管理员 / Passkey / 邀请 / 会话表 |
| `src/usage.rs` | 用量与成本统计 |
| `src/request_hash.rs` | 请求指纹（行为画像用） |
| `src/compliance.rs` | 合规规则实现 |
| `src/log_stream.rs` | 进程内日志环形缓冲 + SSE 推送 |
| `src/logs.rs` | `apex logs` 的文件日志读取 |
| `src/metrics.rs` | Prometheus 指标 |
| `src/service.rs` | systemd / launchd 服务安装与管理 |
| `src/upgrade.rs` | `apex upgrade` 自升级 |
| `src/web_assets.rs` | 控制面静态资源加载（嵌入或文件系统） |
| `cp/` | 控制面前端（React SPA） |


### `src/server/` 结构

`src/server.rs` 原本是单个 7000+ 行文件，现已按职责拆开。对 crate 外部只暴露
`AppState`、`build_app`、`build_state`、`run_server`、`MAX_REQUEST_BODY_BYTES`
和 `error_response` 六项（另向 crate 内部暴露 `authenticate_admin_with` 与 `invite_link`），其余都是模块内部实现。

| 模块 | 说明 |
|------|------|
| `mod.rs` | `AppState`、`build_app` 路由表、启动与热重载、静态资源 |
| `proxy.rs` | 协议入口（OpenAI / Anthropic / Gemini 原生）与 `/v1/models` |
| `pipeline.rs` | 共享请求管线：选通道、重试与 fallback、协议转换、流式转发、用量记账 |
| `gemini_route.rs` | Gemini 原生路径校验与路由键解析（仅有 e2e 覆盖，无单测） |
| `admin/` | `/admin/*` CRUD，按实体分文件：`teams` / `channels` / `routers` / `api_keys`；`admins` 为管理员与邀请管理（只认 Passkey 会话，除成员列表外均需 Owner，不走 `commit_config`） |
| `admin_auth/` | 控制面管理员 Passkey（WebAuthn）：`/api/cp/auth/*` 登录、首次初始化、邀请兑换、自助 Passkey；会话 Cookie 与 CSRF 校验 |
| `config_store.rs` | **admin/API** 配置改动的唯一入口：`commit_config` 校验 → 落盘 → 成功后才换内存。注意这不覆盖全部写入：热重载是反向的（磁盘 → 内存，见 `mod.rs` 的 `watch_config`，不落盘也不走 `commit_config`），CLI 子命令则直接调 `config::save_config` |
| `cp.rs` | 控制面专用接口：provider 模板、计价、info、日志流（平铺模块，内嵌 `providers.json` 的相对路径依赖此深度） |
| `api.rs` | `/api/usage`、`/api/metrics*` 读接口 |
| `dashboard/` | 看板聚合：`sections` / `cost` / `behavior`，基本是对用量记录的纯变换 |
| `auth.rs` | 管理面鉴权 `authenticate_admin`：Passkey 会话 Cookie → `global.auth_keys` admin key → 开放模式（无 key 且无管理员）；模型代理用的 `enforce_global_key` 只认 key（团队级 key 在 `middleware/auth.rs`） |
| `errors.rs` | 按上游协议成形的错误体 |
| `request_utils.rs` | 请求体检查、trace id 提取、超时解析等小工具 |
| `test_fixtures.rs` | `#[cfg(test)]` 共享夹具：配置/数据库/测试替身与 `AppState` 构造 |

## 核心概念

### 1. Channels (通道)
定义上游 LLM 提供商连接配置。`provider_type` 支持：
`openai`, `anthropic`, `gemini`, `custom_dual`, `deepseek`, `moonshot`,
`minimax`, `ollama`, `jina`, `openrouter`, `zai`

常用可选字段：`anthropic_base_url`（同时提供 Anthropic 协议入口）、
`model_map`（请求模型名 → 上游模型名，精确匹配）、`headers`、`timeouts`、`pricing`。

### 2. Routers (路由)
基于模型名匹配规则，将请求路由到不同通道：
- 匹配模式: 通配符 `*` (如 `gpt-4*`)
- 负载策略: `round_robin`（按 weight 加权随机）、`random`、`priority`（总是选第一个）
- weight 为 0 的通道会被排除；但**当规则内所有通道 weight 都为 0 时会回退到全部通道**，
  所以把权重全清零并不能停掉一条规则（见 `order_channels`），要停用请移除规则或通道
- 支持规则内 failover 与 `session_affinity`（同一会话粘到同一通道）

### 3. Teams (团队)
多租户支持，可配置:
- API Key 认证
- 允许的路由和模型
- 速率限制 (RPM/TPM)

### 4. 控制面 (Control Plane)
`cp/` 下的 React SPA，由网关在 `/cp/` 提供。涵盖总览、Live Tail、用量记录、
日志、通道/路由/计费/限流配置与团队管理。配置的增删改全部走 `/admin/*`；
`/api/cp/*` 除只读接口（`provider-templates`、`info`、`logs/stream`）外，还有
`/api/cp/auth/*` 管理员 Passkey 登录接口。

控制面登录使用**邮箱 + Passkey**（Owner / Admin 两种角色，存于 SQLite，不在
`config.json`）。系统无管理员时用 admin key 在网页上绑定第一个 Owner，或用
`apex admin invite` 生成链接；之后由 Owner 在 Administrators 页面生成一次性邀请链接。
admin key 仍可调用 `/admin/*` 等机器接口，但不能管理管理员。
写入会落盘到 `config.json` 并被热重载接管。

> 注：MCP (Model Context Protocol) 相关能力已下线，代码中不再有 `src/mcp/`。
> v0.2.0 仍包含该模块，第一个不含 MCP 的版本是 v0.2.1。

## 运行方式

`apex` 需要子命令，`--config` 是全局参数，要放在子命令之前。仓库里有两个
bin（`apex` 和 `apex-e2e-config`），所以 `cargo run` 必须指定 `--bin apex`。

```bash
# 前台运行
cargo run --bin apex -- --config config.json gateway run

# 调试日志
RUST_LOG=debug cargo run --bin apex -- --config config.json gateway run

# 后台启动 / 停止（发布后的二进制同理）
apex --config config.json gateway start -d
apex --config config.json gateway stop
```

其他常用子命令：`init`、`config`、`channel`、`router`、`team`、`admin`、`status`、
`logs`、`service`、`upgrade`。

## 测试

```bash
# 默认离线回归
cargo test

# 本地确定性黑盒
./scripts/test-local-e2e.sh

# 真实 provider 冒烟（需要 .env.e2e）
./scripts/test-real-smoke.sh

# 全套（本地 + 真实）
./scripts/test-all.sh --real
```

### 提交前测试约定

- 日常开发中，至少运行 `cargo test`
- 准备提交分支或开 PR 前，运行 `cargo test` 和 `./scripts/test-local-e2e.sh`
- 如果改动涉及 `src/providers.rs`、`src/server.rs`、`src/router_selector.rs`、`src/config.rs`、`src/e2e.rs`、`tests/e2e/` 或真实上游接入逻辑，并且本地存在 `.env.e2e`，在提交前额外运行 `./scripts/test-real-smoke.sh`
- 准备合并到 `main` 前，优先运行 `./scripts/test-all.sh --real`
- Codex 在准备提交、创建 PR、或交付需要“可合并”状态的改动时，应主动遵循以上规则；如果缺少 `.env.e2e` 或真实凭据，应明确说明只能完成离线层验证

## 配置示例

配置文件为 JSON 格式，主要结构:
```json
{
  "version": "1.0",
  "global": {
    "listen": "0.0.0.0:12356",
    "auth_keys": ["..."],
    "timeouts": { "connect_ms": 1000, "request_ms": 10000, "response_ms": 30000 },
    "retries": { "max_attempts": 3, "backoff_ms": 100, "retry_on_status": [500, 502, 503, 504] }
  },
  "channels": [...],
  "routers": [...],
  "teams": [...],
  "metrics": { "enabled": true, "path": "/metrics" },
  "hot_reload": { "config_path": "config.json", "watch": true },
  "data_dir": "~/.apex/data",
  "logging": { "level": "info" },
  "retention": {...},
  "pricing": {...},
  "compliance": {...},
  "profiling": {...}
}
```

详细配置说明见 [docs/current/reference/config-reference.md](docs/current/reference/config-reference.md)

## 代码规范

- 使用 `tracing` 进行结构化日志
- 错误处理使用 `anyhow`
- 配置使用 `serde` 序列化
- 中间件遵循 tower 模式
