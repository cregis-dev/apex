use axum::http::HeaderMap;

/// Constant-time byte comparison for API keys to avoid timing side channels.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Format a request URI for structured logging with sensitive query parameters
/// redacted so API keys passed via query strings never land in logs.
pub fn redact_uri_query(uri: &axum::http::Uri) -> String {
    let Some(query) = uri.query() else {
        return uri.path().to_string();
    };
    let redacted = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((k, _))
                if matches!(
                    k.to_ascii_lowercase().as_str(),
                    "api_key" | "auth_token" | "token" | "key" | "access_token"
                ) =>
            {
                format!("{k}=[REDACTED]")
            }
            _ => pair.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&");
    format!("{}?{redacted}", uri.path())
}

/// Produce a compact, display-friendly masked form of a secret.
///
/// The output keeps the leading 3 and trailing 4 characters so an operator can
/// recognize the key at a glance, while the middle is collapsed to a fixed
/// ellipsis. The middle never reveals how long the original was, because doing
/// so leaks bits of entropy.
///
/// IMPORTANT: the prefix+suffix preview reveals 7 characters, so for anything
/// short enough that those 7 would expose most/all of the secret we fall back
/// to a fully-starred string. We never return the raw value — even short
/// user-supplied keys must not round-trip in plaintext through the masked
/// list/reveal endpoints.
///
/// Examples:
///   ""                    -> ""
///   "abc"                 -> "***"
///   "1234567"             -> "*******"
///   "12345678"            -> "********"
///   "sk-1234567890abcdef" -> "sk-…cdef"
const MASK_PREVIEW_PREFIX: usize = 3;
const MASK_PREVIEW_SUFFIX: usize = 4;
/// Minimum hidden characters required before we show the prefix/suffix preview.
const MASK_MIN_HIDDEN: usize = 4;

pub fn mask_secret(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();

    if len == 0 {
        return String::new();
    }

    // Only reveal the prefix/suffix preview when enough of the secret stays
    // hidden; otherwise fully star it. This guarantees short secrets are never
    // returned in (near-)plaintext.
    let preview_len = MASK_PREVIEW_PREFIX + MASK_PREVIEW_SUFFIX;
    if len < preview_len + MASK_MIN_HIDDEN {
        return "*".repeat(len);
    }

    let prefix: String = chars.iter().take(MASK_PREVIEW_PREFIX).collect();
    let suffix: String = chars.iter().skip(len - MASK_PREVIEW_SUFFIX).collect();
    format!("{prefix}…{suffix}")
}

/// A normalized label for the calling tool/client, plus the raw User-Agent.
///
/// Derived from request headers so the dashboard can break usage down by tool
/// (Claude Code, Codex, SDKs, scripts, …). The raw UA is kept (truncated) so the
/// "Other" bucket can be refined later without guessing.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct ClientInfo {
    pub client: Option<String>,
    pub user_agent: Option<String>,
}

fn header_lower(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
}

/// Best-effort classification of the calling tool from request headers.
///
/// Only tools pointed directly at this gateway's base URL expose a real
/// User-Agent here (e.g. Claude Code via `ANTHROPIC_BASE_URL`, Codex via
/// `OPENAI_BASE_URL`). Signatures vary by version, so unknown UAs fall back to
/// "Other" while the raw UA is retained for later refinement.
pub fn classify_client(headers: &HeaderMap) -> ClientInfo {
    let ua_raw = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();
    let ua = ua_raw.to_lowercase();
    let originator = header_lower(headers, "originator").unwrap_or_default();
    let x_app = header_lower(headers, "x-app").unwrap_or_default();
    let x_title = headers
        .get("x-title")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let stainless_lang = header_lower(headers, "x-stainless-lang");

    let label: Option<String> = if ua.contains("claude-cli") || ua.contains("claude-code") {
        Some("Claude Code".to_string())
    } else if originator.contains("codex") || ua.contains("codex") {
        Some("Codex".to_string())
    } else if ua.contains("geminicli") || ua.contains("gemini-cli") {
        Some("Gemini CLI".to_string())
    } else if ua.contains("aider") {
        Some("Aider".to_string())
    } else if ua.contains("cursor") {
        Some("Cursor".to_string())
    } else if ua.contains("langchain") {
        Some("LangChain".to_string())
    } else if ua.contains("llama-index") || ua.contains("llamaindex") {
        Some("LlamaIndex".to_string())
    } else if let Some(title) = x_title {
        // OpenRouter-style apps (Cline, Roo Code, Kilo, …) self-identify here.
        Some(title)
    } else if x_app == "cli" {
        Some("CLI".to_string())
    } else if let Some(lang) = stainless_lang {
        // Official Stainless-generated SDK (openai/anthropic/…) used directly.
        Some(format!("SDK ({lang})"))
    } else if ua.starts_with("openai") {
        Some("OpenAI SDK".to_string())
    } else if ua.starts_with("anthropic") {
        Some("Anthropic SDK".to_string())
    } else if ua.starts_with("curl/") {
        Some("curl".to_string())
    } else if ua.contains("python-requests") || ua.contains("httpx") || ua.contains("aiohttp") {
        Some("Python script".to_string())
    } else if ua.contains("go-http-client") {
        Some("Go client".to_string())
    } else if ua.contains("okhttp")
        || ua.contains("undici")
        || ua.contains("axios")
        || ua.contains("node-fetch")
    {
        Some("Node client".to_string())
    } else if ua.is_empty() {
        None
    } else {
        Some("Other".to_string())
    };

    ClientInfo {
        client: label,
        user_agent: if ua_raw.is_empty() {
            None
        } else {
            Some(ua_raw.chars().take(256).collect())
        },
    }
}

/// Known cloud instance-metadata hostnames that resolve to internal IMDS endpoints.
const BLOCKED_METADATA_HOSTS: &[&str] = &[
    "metadata.google.internal",
    "metadata.goog",
    "metadata.azure.internal",
    "instance-data",
];

fn is_always_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            // 0.0.0.0/8 ("this" network — routes to localhost on Linux/macOS),
            // 169.254.0.0/16 (link-local & AWS/GCP/Azure IMDS 169.254.169.254),
            // 100.100.100.200 (Alibaba Cloud ECS IMDS),
            // multicast / broadcast.
            v4.is_unspecified()
                || octets[0] == 0
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || octets == [100, 100, 100, 200]
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                return is_always_blocked_ip(std::net::IpAddr::V4(mapped_v4));
            }
            // Unspecified (::), multicast (ff00::/8), unicast link-local (fe80::/10),
            // or AWS IPv6 IMDS (fd00:ec2::254).
            let segs = v6.segments();
            v6.is_unspecified()
                || v6.is_multicast()
                || (segs[0] & 0xffc0) == 0xfe80
                || (segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254])
        }
    }
}

fn is_private_or_loopback_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            // Loopback 127.0.0.0/8, RFC1918 (10/8, 172.16/12, 192.168/16),
            // CGNAT 100.64.0.0/10.
            v4.is_loopback() || v4.is_private() || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                return is_private_or_loopback_ip(std::net::IpAddr::V4(mapped_v4));
            }
            // Loopback (::1) or Unique Local Address (fc00::/7).
            v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

fn check_ip_allowed(ip: std::net::IpAddr, block_private: bool) -> Result<(), String> {
    if is_always_blocked_ip(ip) {
        return Err(format!(
            "upstream IP '{ip}' is blocked (link-local, metadata, or unspecified address)"
        ));
    }
    if block_private && is_private_or_loopback_ip(ip) {
        return Err(format!(
            "upstream IP '{ip}' is a loopback or private network address (blocked by global.block_private_upstreams)"
        ));
    }
    Ok(())
}

/// Static URL validation for channel `base_url` / `anthropic_base_url` (and
/// `/admin/channel-test`). Enforces `http`/`https`, rejects known cloud
/// metadata hostnames and link-local/metadata IP literals unconditionally, and
/// rejects loopback/RFC1918 private hosts when `block_private` is enabled.
pub fn validate_upstream_url(raw: &str, block_private: bool) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL must not be empty".to_string());
    }
    let parsed = url::Url::parse(trimmed).map_err(|e| format!("invalid URL '{trimmed}': {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "upstream URL must use http or https (got '{}')",
            parsed.scheme()
        ));
    }
    let Some(host) = parsed.host() else {
        return Err("upstream URL must include a host".to_string());
    };

    match host {
        url::Host::Ipv4(v4) => check_ip_allowed(std::net::IpAddr::V4(v4), block_private)?,
        url::Host::Ipv6(v6) => check_ip_allowed(std::net::IpAddr::V6(v6), block_private)?,
        url::Host::Domain(domain) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if BLOCKED_METADATA_HOSTS.contains(&lower.as_str()) {
                return Err(format!(
                    "upstream host '{domain}' is a blocked cloud metadata endpoint"
                ));
            }
            // Some URL parsers or DNS wildcards encode IPv4 in domain form; check if parseable.
            if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
                check_ip_allowed(ip, block_private)?;
            }
            if block_private
                && (lower == "localhost"
                    || lower.ends_with(".localhost")
                    || lower.ends_with(".local")
                    || lower.ends_with(".internal"))
            {
                return Err(format!(
                    "upstream host '{domain}' is a local/private hostname (blocked by global.block_private_upstreams)"
                ));
            }
        }
    }

    Ok(parsed)
}

/// Async pre-connect guard for `/admin/channel-test` and upstream calls:
/// validates the URL syntax/scheme/host and resolves DNS hostnames to ensure a
/// public domain does not resolve (DNS rebinding / nip.io) to `169.254.169.254`
/// or a disallowed private IP.
pub async fn verify_upstream_target(url: &url::Url, block_private: bool) -> Result<(), String> {
    validate_upstream_url(url.as_str(), block_private)?;

    if let Some(url::Host::Domain(domain)) = url.host() {
        let port = url.port_or_known_default().unwrap_or(80);
        if let Ok(addrs) = tokio::net::lookup_host((domain, port)).await {
            for addr in addrs {
                check_ip_allowed(addr.ip(), block_private)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ua(value: &str) -> ClientInfo {
        let mut headers = HeaderMap::new();
        if !value.is_empty() {
            headers.insert(axum::http::header::USER_AGENT, value.parse().unwrap());
        }
        classify_client(&headers)
    }

    #[test]
    fn test_classify_client() {
        assert_eq!(
            ua("claude-cli/1.2.3 (external, cli)").client.as_deref(),
            Some("Claude Code")
        );
        assert_eq!(ua("codex_cli_rs/0.4.0").client.as_deref(), Some("Codex"));
        assert_eq!(ua("GeminiCLI/v1").client.as_deref(), Some("Gemini CLI"));
        assert_eq!(ua("curl/8.4.0").client.as_deref(), Some("curl"));
        assert_eq!(
            ua("OpenAI/Python 1.2").client.as_deref(),
            Some("OpenAI SDK")
        );
        assert_eq!(ua("Mozilla/5.0 weird").client.as_deref(), Some("Other"));
        assert_eq!(ua("").client, None);
        assert_eq!(
            ua("claude-cli/9").user_agent.as_deref(),
            Some("claude-cli/9")
        );

        // Header-based signals.
        let mut h = HeaderMap::new();
        h.insert("originator", "codex_cli_rs".parse().unwrap());
        assert_eq!(classify_client(&h).client.as_deref(), Some("Codex"));

        let mut h = HeaderMap::new();
        h.insert("user-agent", "node".parse().unwrap());
        h.insert("x-title", "Cline".parse().unwrap());
        assert_eq!(classify_client(&h).client.as_deref(), Some("Cline"));
    }

    #[test]
    fn test_mask_secret() {
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("abc"), "***");
        // Short secrets (< 11 chars) are fully starred — never plaintext.
        assert_eq!(mask_secret("1234567"), "*******");
        assert_eq!(mask_secret("12345678"), "********");
        assert_eq!(mask_secret("sk-abc12"), "********");
        assert_eq!(mask_secret("0123456789"), "**********");
        // 11+ chars: prefix(3)…suffix(4) preview, middle length hidden.
        assert_eq!(mask_secret("0123456789a"), "012…789a");
        assert_eq!(mask_secret("sk-1234567890abcdef"), "sk-…cdef");
        assert_eq!(
            mask_secret("sk-apex-0f45bc06fa770eb934e894f7b036ab0c"),
            "sk-…ab0c"
        );
    }

    #[test]
    fn test_validate_upstream_url_option_a_ssrf_rules() {
        // Cloud metadata & link-local are ALWAYS blocked, even with block_private=false.
        for bad in [
            "http://169.254.169.254/latest/meta-data/",
            "http://100.100.100.200/latest/meta-data/",
            "http://[fe80::1]:8080/v1",
            "http://[fd00:ec2::254]/latest",
            "http://0.0.0.0:11434/v1",
            "http://metadata.google.internal/computeMetadata/v1/",
            "file:///etc/passwd",
            "gopher://127.0.0.1:6379/_INFO",
        ] {
            assert!(
                validate_upstream_url(bad, false).is_err(),
                "must always block {bad}"
            );
        }

        // Local Ollama & private LAN vLLM are allowed by default (block_private=false).
        for local in [
            "http://127.0.0.1:11434/v1",
            "http://localhost:11434/v1",
            "http://192.168.1.50:8000/v1",
            "http://10.0.2.15:8000/v1",
            "https://api.openai.com/v1",
        ] {
            assert!(
                validate_upstream_url(local, false).is_ok(),
                "must allow {local} by default"
            );
        }

        // When global.block_private_upstreams = true, private & loopback are rejected,
        // while public HTTPS endpoints remain allowed.
        for private in [
            "http://127.0.0.1:11434/v1",
            "http://localhost:11434/v1",
            "http://192.168.1.50:8000/v1",
            "http://10.0.2.15:8000/v1",
            "http://172.16.5.4:8000/v1",
            "http://100.64.0.1:8000/v1",
            "http://[::1]:11434/v1",
        ] {
            assert!(
                validate_upstream_url(private, true).is_err(),
                "must block {private} when block_private=true"
            );
        }
        assert!(validate_upstream_url("https://api.openai.com/v1", true).is_ok());
    }

    #[test]
    fn test_constant_time_eq() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
    }

    #[test]
    fn test_redact_uri_query() {
        let plain: axum::http::Uri = "/v1/models".parse().unwrap();
        assert_eq!(redact_uri_query(&plain), "/v1/models");

        let mixed: axum::http::Uri =
            "/metrics?api_key=sk-secret&range=1h&Auth_Token=tok123&token=t&KEY=k&access_token=a&alt=sse"
                .parse()
                .unwrap();
        assert_eq!(
            redact_uri_query(&mixed),
            "/metrics?api_key=[REDACTED]&range=1h&Auth_Token=[REDACTED]&token=[REDACTED]&KEY=[REDACTED]&access_token=[REDACTED]&alt=sse"
        );
    }
}
