// Doxyde - A modern, AI-native CMS built with Rust
// Copyright (C) 2025 Doxyde Project Contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License as
// published by the Free Software Foundation, either version 3 of the
// License, or (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU Affero General Public License for more details.
//
// You should have received a copy of the GNU Affero General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

//! Human verification for direct-booking discounts (`_dx_direct` cookie +
//! Cloudflare Turnstile invisible verification + crawler/header filtering).
//!
//! Policy: crawlers, scrapers, search/ad bots (Googlebot, AdsBot, Meta,
//! Booking/Airbnb parity bots, curl, headless) always receive `200 OK` at the
//! full calendar price (0% discount) with zero mention of a discount. Only real
//! human visitors who pass the invisible Turnstile check and present a valid
//! signed `_dx_direct` cookie receive the site's configured direct discount
//! (capped at 7%).

use std::time::Duration;

use axum::{
    http::{header, HeaderMap, HeaderValue},
    response::{IntoResponse, Response},
};
use axum_extra::extract::{cookie::CookieJar, Host};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Signed first-party cookie granting direct-booking discount eligibility.
pub const DIRECT_HUMAN_COOKIE: &str = "_dx_direct";

/// Cookie lifetime in seconds (2 hours).
pub const DIRECT_COOKIE_TTL_SECS: i64 = 7200;

const TURNSTILE_VERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

/// Known crawler, scraper, ad-bot, headless and parity-bot User-Agent tokens
/// (matched case-insensitively).
const BOT_UA_TOKENS: &[&str] = &[
    "bot",
    "crawler",
    "spider",
    "scraper",
    "curl/",
    "wget/",
    "python-requests",
    "python-urllib",
    "httpx",
    "aiohttp",
    "go-http-client",
    "java/",
    "scrapy",
    "headlesschrome",
    "phantomjs",
    "playwright",
    "puppeteer",
    "selenium",
    "google-read-aloud",
    "adsbot",
    "googlebot",
    "bingbot",
    "yandex",
    "baiduspider",
    "facebookexternalhit",
    "meta-external",
    "applebot",
    "semrush",
    "ahrefs",
    "mj12bot",
    "dotbot",
    "petalbot",
    "bytespider",
    "gptbot",
    "claudebot",
    "anthropic-ai",
    "oai-searchbot",
    "booking.com",
    "airbnb",
    "expedia",
    "trivago",
    "tripadvisor",
    "kayak",
    "skyscanner",
    "ratehawk",
    "otasight",
    "lighthouse",
    "pagespeed",
    "gtmetrix",
    "pingdom",
    "uptimerobot",
];

/// Runtime Turnstile & cookie-signing settings loaded from environment.
#[derive(Debug, Clone)]
pub struct TurnstileConfig {
    pub site_key: String,
    pub secret_key: String,
    pub cookie_secret: String,
}

impl TurnstileConfig {
    /// Load Turnstile settings from process environment variables.
    /// Returns `None` if `TURNSTILE_SITE_KEY` or `TURNSTILE_SECRET_KEY` is missing/empty.
    pub fn from_env() -> Option<Self> {
        let site_key = std::env::var("TURNSTILE_SITE_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let secret_key = std::env::var("TURNSTILE_SECRET_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let cookie_secret = std::env::var("DIRECT_COOKIE_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("dx-direct-v1:{secret_key}"));
        Some(Self {
            site_key,
            secret_key,
            cookie_secret,
        })
    }
}

/// Public Turnstile site key when configured, else `None`.
pub fn turnstile_site_key() -> Option<String> {
    TurnstileConfig::from_env().map(|c| c.site_key)
}

/// Normalize a Host header value by stripping any `:port` and lowercasing.
pub fn normalize_host(host: &str) -> String {
    host.trim()
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// True when HTTP headers indicate a bot, crawler, scraper, or headless client.
pub fn is_suspected_bot(headers: &HeaderMap) -> bool {
    let ua = match headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ua) => ua,
        None => return true,
    };

    let ua_lower = ua.to_ascii_lowercase();
    if BOT_UA_TOKENS.iter().any(|tok| ua_lower.contains(tok)) {
        return true;
    }

    // Real browsers always send Accept-Language; simple HTTP scrapers usually omit it.
    let has_accept_lang = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !has_accept_lang {
        return true;
    }

    false
}

/// Compute RFC 2104 HMAC-SHA256 using `sha2::Sha256`.
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        for (dst, src) in key_block.iter_mut().zip(hashed.iter()) {
            *dst = *src;
        }
    } else {
        for (dst, src) in key_block.iter_mut().zip(key.iter()) {
            *dst = *src;
        }
    }

    let mut o_key_pad = [0x5cu8; BLOCK_SIZE];
    let mut i_key_pad = [0x36u8; BLOCK_SIZE];
    for ((o, i), &k) in o_key_pad
        .iter_mut()
        .zip(i_key_pad.iter_mut())
        .zip(key_block.iter())
    {
        *o ^= k;
        *i ^= k;
    }

    let mut inner = Sha256::new();
    inner.update(i_key_pad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(o_key_pad);
    outer.update(inner_hash);
    let out = outer.finalize();

    let mut result = [0u8; 32];
    for (dst, src) in result.iter_mut().zip(out.iter()) {
        *dst = *src;
    }
    result
}

/// Constant-time byte slice comparison.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Sign a `_dx_direct` cookie value bound to `host` and expiry `exp_unix`.
pub fn sign_direct_token(secret: &str, host: &str, exp_unix: i64) -> String {
    let norm_host = normalize_host(host);
    let payload = format!("{norm_host}|{exp_unix}");
    let mac = hmac_sha256(secret.as_bytes(), payload.as_bytes());
    format!("{exp_unix}.{}", hex::encode(mac))
}

/// Verify a `_dx_direct` cookie value against `secret`, `host`, and `now_unix`.
pub fn verify_direct_token(secret: &str, host: &str, value: &str, now_unix: i64) -> bool {
    let Some((exp_str, sig_hex)) = value.split_once('.') else {
        return false;
    };
    let Ok(exp_unix) = exp_str.parse::<i64>() else {
        return false;
    };
    if exp_unix <= now_unix {
        return false;
    }
    // Reject absurdly distant expiries (defensive bound).
    if exp_unix > now_unix.saturating_add(DIRECT_COOKIE_TTL_SECS * 2) {
        return false;
    }
    let Ok(provided_mac) = hex::decode(sig_hex) else {
        return false;
    };
    let norm_host = normalize_host(host);
    let payload = format!("{norm_host}|{exp_unix}");
    let expected_mac = hmac_sha256(secret.as_bytes(), payload.as_bytes());
    constant_time_eq(&provided_mac, &expected_mac)
}

/// True when the incoming request is from a non-bot visitor carrying a valid,
/// unexpired `_dx_direct` cookie for `host`.
pub fn is_verified_human(headers: &HeaderMap, jar: &CookieJar, host: &str) -> bool {
    if is_suspected_bot(headers) {
        return false;
    }
    let Some(cfg) = TurnstileConfig::from_env() else {
        return false;
    };
    let Some(cookie) = jar.get(DIRECT_HUMAN_COOKIE) else {
        return false;
    };
    let now = chrono::Utc::now().timestamp();
    verify_direct_token(&cfg.cookie_secret, host, cookie.value(), now)
}

/// Extract visitor IP for Turnstile `siteverify` (Cloudflare `CF-Connecting-IP`
/// preferred, falling back to `X-Real-IP`).
fn client_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_https_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

#[derive(Debug, Deserialize)]
pub struct DirectVerifyPayload {
    pub token: String,
}

#[derive(Debug, Deserialize)]
struct TurnstileVerifyResponse {
    success: bool,
    #[serde(default)]
    hostname: Option<String>,
    #[serde(default, rename = "error-codes")]
    error_codes: Vec<String>,
}

#[derive(Debug, Serialize)]
struct DirectVerifyResult {
    verified: bool,
}

/// `POST /.direct-verify` — verifies a Cloudflare Turnstile token and sets the
/// signed `HttpOnly` `_dx_direct` cookie when valid. Always returns `200 OK`
/// so crawlers see no error surface.
pub async fn direct_verify_handler(
    Host(host): Host,
    headers: HeaderMap,
    axum::Json(payload): axum::Json<DirectVerifyPayload>,
) -> Response {
    if is_suspected_bot(&headers) {
        return axum::Json(DirectVerifyResult { verified: false }).into_response();
    }

    let token = payload.token.trim();
    if token.is_empty() || token.len() > 4096 {
        return axum::Json(DirectVerifyResult { verified: false }).into_response();
    }

    let Some(cfg) = TurnstileConfig::from_env() else {
        return axum::Json(DirectVerifyResult { verified: false }).into_response();
    };

    let mut form = vec![
        ("secret", cfg.secret_key.clone()),
        ("response", token.to_string()),
    ];
    if let Some(ip) = client_ip(&headers) {
        form.push(("remoteip", ip));
    }

    let http_client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("turnstile client build failed: {:?}", e);
            return axum::Json(DirectVerifyResult { verified: false }).into_response();
        }
    };

    let resp = match http_client
        .post(TURNSTILE_VERIFY_URL)
        .form(&form)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("turnstile siteverify request failed: {:?}", e);
            return axum::Json(DirectVerifyResult { verified: false }).into_response();
        }
    };

    let body: TurnstileVerifyResponse = match resp.json().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("turnstile siteverify decode failed: {:?}", e);
            return axum::Json(DirectVerifyResult { verified: false }).into_response();
        }
    };

    let norm_host = normalize_host(&host);
    let hostname_ok = match body.hostname.as_deref() {
        Some(h) if !h.trim().is_empty() => normalize_host(h) == norm_host,
        _ => true,
    };

    if !body.success || !hostname_ok {
        tracing::info!(
            target: "direct_human",
            host = %norm_host,
            success = body.success,
            hostname = ?body.hostname,
            error_codes = ?body.error_codes,
            "turnstile verification rejected"
        );
        return axum::Json(DirectVerifyResult { verified: false }).into_response();
    }

    let exp = chrono::Utc::now().timestamp() + DIRECT_COOKIE_TTL_SECS;
    let signed = sign_direct_token(&cfg.cookie_secret, &norm_host, exp);
    let secure_attr = if is_https_request(&headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie_header = format!(
        "{DIRECT_HUMAN_COOKIE}={signed}; Path=/; Max-Age={DIRECT_COOKIE_TTL_SECS}; HttpOnly; SameSite=Lax{secure_attr}"
    );

    let mut response = axum::Json(DirectVerifyResult { verified: true }).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie_header) {
        response.headers_mut().append(header::SET_COOKIE, val);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn browser_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::USER_AGENT,
            HeaderValue::from_static(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            ),
        );
        h.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("fr-FR,fr;q=0.9,en;q=0.8"),
        );
        h
    }

    #[test]
    fn bot_detection_flags_crawlers_and_empty_ua() {
        assert!(is_suspected_bot(&HeaderMap::new()));

        let mut google = browser_headers();
        google.insert(
            header::USER_AGENT,
            HeaderValue::from_static(
                "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
            ),
        );
        assert!(is_suspected_bot(&google));

        let mut read_aloud = browser_headers();
        read_aloud.insert(
            header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 Chrome/130.0 Google-Read-Aloud"),
        );
        assert!(is_suspected_bot(&read_aloud));

        let mut headless = browser_headers();
        headless.insert(
            header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 (X11; Linux x86_64) HeadlessChrome/130.0.0.0"),
        );
        assert!(is_suspected_bot(&headless));

        let mut no_lang = HeaderMap::new();
        no_lang.insert(
            header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"),
        );
        assert!(is_suspected_bot(&no_lang));
    }

    #[test]
    fn bot_detection_allows_real_browser() {
        assert!(!is_suspected_bot(&browser_headers()));
    }

    #[test]
    fn signed_token_roundtrip_and_tamper_rejection() {
        let secret = "super-secret-signing-key";
        let now = 1_800_000_000i64;
        let exp = now + 3600;
        let tok = sign_direct_token(secret, "twaki.la:443", exp);

        assert!(verify_direct_token(secret, "twaki.la", &tok, now));
        assert!(verify_direct_token(secret, "TWAKI.LA", &tok, now));
        // Wrong host rejected
        assert!(!verify_direct_token(secret, "rusty-pelican.com", &tok, now));
        // Expired rejected
        assert!(!verify_direct_token(secret, "twaki.la", &tok, exp));
        assert!(!verify_direct_token(secret, "twaki.la", &tok, exp + 1));
        // Wrong secret rejected
        assert!(!verify_direct_token("other-secret", "twaki.la", &tok, now));
        // Tampered signature rejected
        let tampered = format!("{tok}00");
        assert!(!verify_direct_token(secret, "twaki.la", &tampered, now));
    }
}
