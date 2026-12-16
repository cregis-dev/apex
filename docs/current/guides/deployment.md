# Apex Gateway - Deployment Guide

**Generated:** 2026-03-10
**Scope:** 部署流程和运维指南

---

## 部署方式

### 1. Docker 部署 (推荐)

#### 使用 Docker Compose

```yaml
# docker-compose.yml
version: '3.8'
services:
  apex:
    image: apex-gateway:latest
    container_name: apex-gateway
    ports:
      - "12356:12356"
    volumes:
      - ./config.json:/app/config.json:ro
      - apex-data:/root/.apex/data
      - ./logs:/root/.apex/logs
    restart: unless-stopped
    environment:
      - RUST_LOG=info

volumes:
  apex-data:
```

**启动服务**:
```bash
docker-compose up -d
```

**查看日志**:
```bash
docker-compose logs -f apex
```

**停止服务**:
```bash
docker-compose down
```

#### 使用 Docker 命令

```bash
# 构建镜像
docker build -t apex-gateway:latest .

# 运行容器
docker run -d \
  --name apex \
  -p 12356:12356 \
  -v $(pwd)/config.json:/app/config.json:ro \
  -v apex-data:/root/.apex/data \
  apex-gateway:latest
```

---

### 2. 手动部署

#### 系统要求

| 要求 | 说明 |
|------|------|
| OS | Linux (Ubuntu 20.04+), macOS |
| CPU | 2+ cores |
| Memory | 512MB+ |
| Disk | 1GB+ |

#### 安装路径默认值

| 平台 | 默认 install dir | 服务管理 | 是否需要 sudo |
|------|-----------------|----------|---------------|
| Linux | `/opt/apex` | systemd 系统服务 | 是 |
| macOS | `~/.apex` | launchd user agent | **否** |

> macOS 上服务以普通用户身份运行，安装目录、配置、日志都必须对该用户可写。如果硬把 macOS 装到 `/opt/apex` 这种 root 目录，user agent 启动后会因为无法写入 `logs/` 而被 launchd 反复重启。

可通过 `--install-dir <path>` 或 `APEX_INSTALL_DIR` 环境变量覆盖。

#### 安装步骤（Linux）

**1. 下载二进制文件并安装服务**:
```bash
curl -fsSL https://raw.githubusercontent.com/cregis-dev/apex/main/install-release.sh | \
  sudo bash -s -- --service --config-path /opt/apex/config.json

# 安装指定版本
curl -fsSL https://raw.githubusercontent.com/cregis-dev/apex/main/install-release.sh | \
  sudo bash -s -- --service --version v0.1.1 --config-path /opt/apex/config.json
```

安装脚本会创建：

- `/opt/apex/releases/<version>/apex`
- `/opt/apex/current -> releases/<version>`
- `/opt/apex/apex -> current/apex`
- `/opt/apex/config.json`
- `/opt/apex/install.json`
- `/opt/apex/data` 和 `/opt/apex/logs`

**2. 可选：移动到系统路径**:
```bash
sudo ln -sf /opt/apex/apex /usr/local/bin/apex
```

**3. 启动并验证**:
```bash
sudo vi /opt/apex/config.json
sudo /opt/apex/apex service start --install-dir /opt/apex
sudo /opt/apex/apex service status --install-dir /opt/apex
curl http://localhost:12356/metrics
```

systemd unit 执行 `/opt/apex/current/apex gateway run`，并通过 `APEX_CONFIG=/opt/apex/config.json` 传入配置。

#### 安装步骤（macOS）

> 全程不要使用 sudo。

**1. 下载二进制文件并安装服务**:
```bash
curl -fsSL https://raw.githubusercontent.com/cregis-dev/apex/main/install-release.sh | \
  bash -s -- --service
```

安装脚本会创建：

- `~/.apex/releases/<version>/apex`
- `~/.apex/current -> releases/<version>`
- `~/.apex/apex -> current/apex`
- `~/.apex/config.json`
- `~/.apex/install.json`
- `~/.apex/data` 和 `~/.apex/logs`

**2. 可选：移动到 PATH**:
```bash
ln -sf ~/.apex/apex /usr/local/bin/apex   # /usr/local/bin 写不进时改用 ~/bin
```

**3. 启动并验证**:
```bash
vi ~/.apex/config.json
~/.apex/apex service start
~/.apex/apex service status
curl http://localhost:12356/metrics
```

launchd plist 位于 `~/Library/LaunchAgents/dev.cregis.apex.plist`，日志写入 `~/.apex/logs/stdout.log` 和 `~/.apex/logs/stderr.log`。

---

### 3. 升级 release 安装

```bash
# Linux
sudo /opt/apex/apex upgrade --dry-run --install-dir /opt/apex
sudo /opt/apex/apex upgrade --restart --install-dir /opt/apex

# macOS
~/.apex/apex upgrade --dry-run
~/.apex/apex upgrade --restart
```

---

## 配置说明

### 生产环境配置示例

```json
{
  "version": "1.0",
  "global": {
    "listen": "0.0.0.0:12356",
    "auth_keys": ["sk-prod-global-key"],
    "admin_auth": {
      "rp_id": "gw.example.com",
      "rp_origins": ["https://gw.example.com"]
    },
    "timeouts": {
      "connect_ms": 2000,
      "request_ms": 30000,
      "response_ms": 60000
    },
    "retries": {
      "max_attempts": 3,
      "backoff_ms": 500,
      "retry_on_status": [429, 500, 502, 503, 504]
    },
    "cors_allowed_origins": ["https://dashboard.example.com"]
  },
  "logging": {
    "level": "info",
    "dir": "/var/log/apex"
  },
  "data_dir": "/var/lib/apex/data",
  "channels": [
    {
      "name": "openai-prod",
      "provider": "openai",
      "base_url": "https://api.openai.com",
      "api_key": "sk-prod-key"
    },
    {
      "name": "openai-backup",
      "provider": "openai",
      "base_url": "https://api.openai.com",
      "api_key": "sk-backup-key"
    }
  ],
  "routers": [
    {
      "name": "main-router",
      "rules": [
        {
          "match": { "model": "gpt-4*" },
          "strategy": "priority",
          "channels": [
            { "name": "openai-prod", "weight": 1 },
            { "name": "openai-backup", "weight": 1 }
          ]
        }
      ]
    }
  ],
  "teams": [
    {
      "id": "prod-team",
      "api_key": "sk-ap-prod-key",
      "policy": {
        "allowed_routers": ["main-router"],
        "rate_limit": {
          "rpm": 1000,
          "tpm": 500000
        }
      }
    }
  ],
  "metrics": {
    "enabled": true,
    "path": "/metrics"
  },
  "hot_reload": {
    "config_path": "/opt/apex/config.json",
    "watch": true
  }
}
```

说明：

- 发布二进制应使用 `embedded-web` feature 构建
- 发布产物不再需要额外携带 `web/` 静态目录
- 未启用 `embedded-web` 时，后端默认从 `target/web` 读取静态资源；`web_dir` 已退役

---

## 控制面管理员（Passkey）

控制面用 **邮箱 + Passkey** 登录，系统只有唯一一个初始 **Owner**，后续由 Owner 邀请添加的人员均为 **Admin**（Admin 无添加或移除管理员权限）。
`global.auth_keys` 里的 admin key 继续供 API / CLI / 脚本使用，但不能管理管理员。

### 1. 配置域名（生产环境必做）

Passkey 只能在 HTTPS 或 `http://localhost` 下使用，并且与域名绑定。把网关放在 HTTPS 反代后，
并在 `config.json` 中声明浏览器实际访问的地址：

```json
"global": {
  "admin_auth": {
    "rp_id": "gw.example.com",
    "rp_origins": ["https://gw.example.com"]
  }
}
```

> ⚠️ `rp_id` 确定后不要再改：修改会使所有已注册的 Passkey 失效（只能用 CLI 重新邀请）。

Nginx 反代示例（请保留 `Host`，并传递 `X-Forwarded-Proto` 以便会话 Cookie 带上 `Secure`）：

```nginx
location / {
    proxy_pass http://127.0.0.1:12356;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_buffering off;   # Live Tail / 日志 SSE
}
```

### 2. 初始化第一个 Owner

- **配置了 admin key**：打开 `https://gw.example.com/cp/`，输入 admin key，再填邮箱并创建 Passkey。
- **没有 admin key**：在网关主机上运行 CLI 生成一次性链接，在浏览器中打开完成绑定：

```bash
apex --config /opt/apex/config.json admin invite --email you@example.com
```

在第一个管理员出现之前，如果既没有 admin key 也没有管理员，管理接口对所有人开放（控制面显示红色警告）。

### 3. 邀请其他管理员

Owner 在控制面 **Platform → Administrators** 点击 *Invite admin*，输入邮箱，
把生成的链接发给对方（网关不发邮件，角色固定为 `admin`）。链接一次性、默认 24 小时过期，可在同一页面撤销。

### 4. 丢失 Passkey / 恢复

每位管理员都可以在左下角账号菜单 **Profile** 里维护自己的 Passkey（每人最多 3 个，至少保留 1 个）。如果 Owner 无法登录：

```bash
apex admin list
apex admin remove --email lost-owner@example.com      # 移除丢失凭据的旧 Owner
apex admin invite --email new-owner@example.com       # 系统无 Owner 时自动生成新的 Owner 邀请链接
```

CLI 直接读写 `data_dir` 下的 `apex.db`，网关运行中也可以执行；可用 `--base-url` 指定链接前缀。

---

## 监控和告警

### Prometheus 配置

```yaml
# prometheus.yml
scrape_configs:
  - job_name: 'apex'
    static_configs:
      - targets: ['localhost:12356']
    metrics_path: '/metrics'
    scrape_interval: 15s
```

### Grafana Dashboard

导入以下 Panel:

| Panel | Query |
|-------|-------|
| 请求总量 | `sum(apex_requests_total)` |
| 错误率 | `sum(apex_errors_total) / sum(apex_requests_total) * 100` |
| P95 延迟 | `histogram_quantile(0.95, apex_upstream_latency_ms_bucket)` |
| Fallback 次数 | `sum(apex_fallbacks_total)` |

### 告警规则

```yaml
# alerting.yml
groups:
  - name: apex
    rules:
      - alert: HighErrorRate
        expr: sum(rate(apex_errors_total[5m])) / sum(rate(apex_requests_total[5m])) > 0.05
        for: 5m
        annotations:
          summary: "Apex 错误率超过 5%"

      - alert: HighLatency
        expr: histogram_quantile(0.95, apex_upstream_latency_ms_bucket) > 5000
        for: 5m
        annotations:
          summary: "Apex P95 延迟超过 5 秒"
```

---

## 备份和恢复

### 备份数据库

```bash
# 备份 SQLite 数据库
cp /var/lib/apex/data/apex.db /var/lib/apex/data/apex.db.backup.$(date +%Y%m%d)

# 压缩备份
tar -czf /backup/apex-data-$(date +%Y%m%d).tar.gz /var/lib/apex/data/
```

### 恢复数据库

```bash
# 停止服务
sudo systemctl stop apex

# 恢复数据库
cp /var/lib/apex/data/apex.db.backup.20240101 /var/lib/apex/data/apex.db

# 启动服务
sudo systemctl start apex
```

---

## 升级流程

### 1. 备份当前配置

```bash
cp -r /opt/apex /opt/apex.backup.$(date +%Y%m%d)
```

### 2. 下载新版本

```bash
wget https://github.com/cregis-dev/apex/releases/download/v0.2.0/apex-x86_64-unknown-linux-musl.tar.gz
tar -xzf apex-*.tar.gz
```

### 3. 替换二进制文件

```bash
sudo systemctl stop apex
sudo mv apex /usr/local/bin/apex
sudo systemctl start apex
```

### 4. 验证升级

```bash
apex --version
curl http://localhost:12356/metrics
sudo systemctl status apex
```

---

## 故障排查

### 常见问题

**Q: 服务无法启动？**

A: 检查日志：
```bash
sudo journalctl -u apex -f
```

**Q: API 请求超时？**

A: 检查上游 Provider 状态和网络连接：
```bash
curl -I https://api.openai.com
```

**Q: Dashboard 无法访问？**

A: 发布环境优先确认是否使用 `embedded-web` 构建；文件系统模式下确认 `target/web` 已生成且进程工作目录正确：
```bash
cargo build --release --features embedded-web
```

---

_Generated using BMAD Method `document-project` workflow_
