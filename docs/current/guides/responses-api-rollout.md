# OpenAI Responses API 上线与运维配置指南

本文档面向线上运维，说明 Apex 网关新增 **OpenAI Responses API 同协议透传（含完整有状态子端点）** 与 **Channel 简化配置** 后的升级步骤、存量渠道调整建议、验证命令与回滚方案。

> 本次改造**不做跨协议转换**。`config.json` 完全向后兼容（仅新增可选字段 `channel.responses_base_url`），SQLite 启动时自动创建 `response_routes` 表（无需手动迁移）。

---

## 一、变更摘要

1. **新增一等协议 `openai_responses`（同协议转发）**
   - `POST /v1/responses`（兼容 `/responses`）
   - `POST /v1/responses/input_tokens`（兼容 `/responses/input_tokens`）
   - 有状态子端点（按 `(team_id, response_id)` 隔离并路由到源渠道）：
     - `GET /v1/responses/:response_id`
     - `DELETE /v1/responses/:response_id`（上游 2xx 后自动清理路由缓存）
     - `POST /v1/responses/:response_id/cancel`
     - `GET /v1/responses/:response_id/input_items`
   - 不再对 Responses 流式请求注入 `stream_options.include_usage`（避免上游返回 400）。
   - 流式 `response.completed` 与非流式 JSON 正确记录 `input_tokens`、`output_tokens` 与 `cache_read_tokens`（自动从 `input_tokens` 中剥离 `input_tokens_details.cached_tokens`）。
   - 多轮 `previous_response_id` 自动粘性回到生成该响应的源渠道；`session_key` 支持 `instructions` / `input` / `previous_response_id` / `conversation`。
   - 对纯原生不支持 Responses 的通道（`anthropic` / `gemini` / `jina` 且未配置 `responses_base_url`）直接返回 `400`，不做静默转换。

2. **新增 Channel 字段与控制面简化配置**
   - 可选字段 `responses_base_url`：留空时自动复用 `base_url`；仅当上游 Responses 路径与 Chat 不同（例如 Z.AI）时填写。
   - 预设菜单（下拉分组 `Global` / `China Cloud` / `Local & Custom`）覆盖常见厂商，支持完整端点 URL 粘贴自动清洗及最终路径实时预览。
   - `/admin/channel-test` 支持 `responses_base_url` 与 `test_responses: true`（使用 `max_output_tokens: 16` 最小探针，并复用相同的 `known_origins` 防密钥泄露校验）。

---

## 二、线上升级步骤（示例）

1. **备份配置与数据库**
   ```bash
   TS=$(date +%Y%m%d-%H%M%S)
   cp /etc/apex/config.json "/etc/apex/config.json.bak-${TS}"
   cp /etc/apex/data/apex.db "/etc/apex/data/apex.db.bak-${TS}"
   ```
2. **部署新版本二进制并重启服务**
   - 按现有发布流程（`apex upgrade` 或替换 `/etc/apex/current` 软链指向新 release）。
   - 重启并检查状态：
     ```bash
     systemctl restart apex
     systemctl status apex --no-pager
     journalctl -u apex -n 50 --no-pager
     ```
   - 确认启动日志无 SQLite 或配置报错（新版本会自动执行 `CREATE TABLE IF NOT EXISTS response_routes`）。

---

## 三、存量渠道 `responses_base_url` 配置建议

升级后先**无需修改**任何渠道即可保持现有 Chat/Anthropic 流量正常运行。需要开启 Responses API 时，按渠道逐一确认：

| 示例渠道 | `provider_type` | `base_url` 示例 | 建议配置 |
| :--- | :--- | :--- | :--- |
| **`zai-coding`** | `zai` | `https://api.z.ai/api/coding/paas/v4` | **必须配置** `responses_base_url`: `https://api.z.ai/api/v1`（`/v4/responses` 和 `/v4/v1/responses` 会返回 404） |
| **`openrouter`** | `openrouter` | `https://openrouter.ai/api/v1` | 无需额外字段，自动复用 `base_url`（注意：OpenRouter 为无状态模式，不支持 `store` / `previous_response_id`） |
| **`deepseek`** | `deepseek` | `https://api.deepseek.com` | 无需额外字段，Apex `deepseek` 适配器自动映射 `/v1/responses` → `/responses`（注意：DeepSeek 为无状态模式） |
| **`bailian-intl`** | `custom_dual` | `https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1` | 默认复用 `base_url`；建议先用控制面「Probe Responses」实测对应套餐域名是否开放 `/responses` |
| **`tencent-tokenhub`** | `custom_dual` | `https://tokenhub-intl.tencentcloudmaas.com/plan/v3` | 默认复用 `base_url`（版本去重为 `/plan/v3/responses`）；建议先实测确认上游是否支持 |
| **`self-hosted-vllm`** | `openai` | `https://internal-gateway.example.com/v1` | 默认复用 `base_url`；取决于内部网关/vLLM 是否支持 `/v1/responses` |

### 修改方式（二选一）

**方式 A：Control Plane（推荐）**
1. 打开 `/cp/` → `Configure` → `Channels` → 编辑目标渠道（如 `z.ai`）。
2. 展开 `Protocol-specific URLs (optional)`。
3. 在 `Responses base URL` 填入 `https://api.z.ai/api/v1`。
4. 勾选 `Probe Responses`，点击模型行的测试图标验证返回 `200 OK`，确认无误后保存。

**方式 B：Admin API**
```bash
curl -sS -X PATCH "https://<APEX_DOMAIN>/admin/channels/z.ai" \
  -H "Authorization: Bearer <ADMIN_KEY>" \
  -H "Content-Type: application/json" \
  -d '{"responses_base_url": "https://api.z.ai/api/v1"}'
```

> 如需清除某个渠道的 `responses_base_url`，PATCH 传 `{"responses_base_url": null}` 或在 CLI 执行 `apex channel update --name <NAME> --clear-responses-base-url`。

---

## 四、上线后验证清单

以下 `<TEAM_KEY>` 与 `<MODEL>` 替换为已授权的测试团队 Key 与支持 Responses 的模型名。

1. **非流式 `POST /v1/responses`**
   ```bash
   curl -sS "https://<APEX_DOMAIN>/v1/responses" \
     -H "Authorization: Bearer <TEAM_KEY>" \
     -H "Content-Type: application/json" \
     -d '{"model":"<MODEL>","input":"ping","max_output_tokens":16}'
   ```
   期望：HTTP `200`，响应含 `object: "response"`、`id: "resp_..."`、`usage.input_tokens` / `output_tokens`。

2. **流式 SSE `POST /v1/responses`（确认不触发 `stream_options` 400）**
   ```bash
   curl -N -sS "https://<APEX_DOMAIN>/v1/responses" \
     -H "Authorization: Bearer <TEAM_KEY>" \
     -H "Content-Type: application/json" \
     -d '{"model":"<MODEL>","input":"say hi","max_output_tokens":16,"stream":true}'
   ```
   期望：HTTP `200`，依次返回 `response.created`、`response.output_text.delta`、`response.completed`。

3. **有状态子端点验证（仅对支持服务端存储的上游，如 OpenAI / Z.AI / 火山方舟）**
   ```bash
   RESP_ID="<上一步返回的 resp_...>"
   # 查询
   curl -sS "https://<APEX_DOMAIN>/v1/responses/${RESP_ID}" -H "Authorization: Bearer <TEAM_KEY>"
   # 多轮续接
   curl -sS "https://<APEX_DOMAIN>/v1/responses" \
     -H "Authorization: Bearer <TEAM_KEY>" \
     -H "Content-Type: application/json" \
     -d "{\"model\":\"<MODEL>\",\"previous_response_id\":\"${RESP_ID}\",\"input\":\"repeat\",\"max_output_tokens\":16}"
   # 删除（成功后再次 GET 应返回 404）
   curl -sS -X DELETE "https://<APEX_DOMAIN>/v1/responses/${RESP_ID}" -H "Authorization: Bearer <TEAM_KEY>"
   ```

4. **核对 SQLite 用量与缓存记账**
   ```bash
   sqlite3 /etc/apex/data/apex.db "
     SELECT id, timestamp, endpoint, protocol, channel, model, is_stream,
            status_code, input_tokens, output_tokens, cache_read_tokens, ttft_ms
     FROM usage_records
     WHERE protocol = 'openai_responses'
     ORDER BY id DESC
     LIMIT 10;
   "
   ```
   期望：`protocol = 'openai_responses'`，流式与非流式 `input_tokens` / `output_tokens` 均非 0（如命中缓存则 `cache_read_tokens > 0`），流式记录有 `ttft_ms`。

5. **跨租户隔离检查**
   - 用**另一个团队**的 Key 请求 `GET /v1/responses/${RESP_ID}`，期望返回 `404`。

---

## 五、回滚方案

如果升级后出现异常：

1. 将 `/etc/apex/current` 切回上一版本目录（如 `/etc/apex/releases/v0.17.1`）。
2. 如已给 `config.json` 添加过 `responses_base_url`：旧版本反序列化会忽略未知字段，但为彻底一致可还原备份：
   ```bash
   cp "/etc/apex/config.json.bak-${TS}" /etc/apex/config.json
   ```
3. 重启服务：`systemctl restart apex`。
4. SQLite 中新增的 `response_routes` 表对旧版本完全无害，无需回滚数据库（保留历史用量记录）。
