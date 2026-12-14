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

//! HTTP client for the per-site `sejours-api` microservice (lot 2).
//!
//! doxyde speaks this stable v1 contract and never touches Hostaway directly.
//! The service URL and shared secret are stored per-site in `booking_config`
//! (see `doxyde_db::repositories::BookingRepository`). Every call carries the
//! `X-Sejours-Secret` header. Response structs are `Serialize` so handlers can
//! drop them straight into the Tera context.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const SECRET_HEADER: &str = "X-Sejours-Secret";

fn required_optional_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<i64>::deserialize(deserializer)
}

/// Structured error returned by sejours-api for a non-success response.
///
/// Only the HTTP status and the optional machine-readable code are retained;
/// response bodies are deliberately not propagated to Doxyde templates or
/// JSON responses because they may contain service-specific detail.
#[derive(Debug, Clone)]
pub struct SejoursApiError {
    status: u16,
    code: Option<String>,
}

impl SejoursApiError {
    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }
}

impl std::fmt::Display for SejoursApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code.as_deref() {
            Some(code) => write!(f, "sejours-api returned HTTP {} ({code})", self.status),
            None => write!(f, "sejours-api returned HTTP {}", self.status),
        }
    }
}

impl std::error::Error for SejoursApiError {}

fn error_code_from_value(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(object) => object
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        serde_json::Value::String(value) => Some(value.clone()),
        _ => None,
    }
}

fn response_error_code(body: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(body).ok()?;
    value
        .get("detail")
        .and_then(error_code_from_value)
        .or_else(|| error_code_from_value(&value))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Listing {
    pub listing_id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub internal_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub person_capacity: Option<i64>,
    pub children_allowed: bool,
    pub infants_allowed: bool,
    #[serde(deserialize_with = "required_optional_i64")]
    pub max_children_allowed: Option<i64>,
    #[serde(deserialize_with = "required_optional_i64")]
    pub max_infants_allowed: Option<i64>,
    #[serde(default)]
    pub guests_included: Option<i64>,
    #[serde(default)]
    pub bedrooms: Option<i64>,
    #[serde(default)]
    pub bathrooms: Option<f64>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub min_nights: Option<i64>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StayLeg {
    pub listing_id: i64,
    #[serde(default)]
    pub name: Option<String>,
    pub check_in: String,
    pub check_out: String,
    pub nights: i64,
    #[serde(default)]
    pub price: Option<f64>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub images: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvailabilityResult {
    #[serde(default)]
    pub stay_id: Option<String>,
    pub name: String,
    pub is_multi_stay: bool,
    pub leg_count: i64,
    pub check_in: String,
    pub check_out: String,
    pub nights: i64,
    #[serde(default)]
    pub person_capacity: Option<i64>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub total_price: Option<f64>,
    #[serde(default)]
    pub price_is_estimate: bool,
    #[serde(default)]
    pub images: Vec<String>,
    pub legs: Vec<StayLeg>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StayLegRequest {
    pub listing_id: i64,
    pub check_in: String,
    pub check_out: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchQuoteItem {
    pub stay_id: String,
    pub legs: Vec<StayLegRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StayQuoteResult {
    #[serde(default)]
    pub total_price: Option<f64>,
    #[serde(default)]
    pub original_price: Option<f64>,
    #[serde(default)]
    pub discount_pct: Option<f64>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchQuotesResponse {
    #[serde(default)]
    pub quotes: std::collections::HashMap<String, StayQuoteResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvailabilityResponse {
    pub check_in: String,
    pub check_out: String,
    pub nights: i64,
    pub adults: i64,
    pub children: i64,
    pub infants: i64,
    pub results: Vec<AvailabilityResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteResponse {
    pub listing_id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub person_capacity: Option<i64>,
    pub children_allowed: bool,
    pub infants_allowed: bool,
    #[serde(deserialize_with = "required_optional_i64")]
    pub max_children_allowed: Option<i64>,
    #[serde(deserialize_with = "required_optional_i64")]
    pub max_infants_allowed: Option<i64>,
    #[serde(default)]
    pub images: Vec<String>,
    pub check_in: String,
    pub check_out: String,
    pub nights: i64,
    pub available: bool,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub total_price: Option<f64>,
    #[serde(default)]
    pub original_price: Option<f64>,
    #[serde(default)]
    pub discount_pct: Option<f64>,
    #[serde(default)]
    pub components: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReservationResponse {
    #[serde(default)]
    pub reservation_id: Option<i64>,
    #[serde(default)]
    pub confirmation_code: Option<String>,
    pub listing_id: i64,
    pub check_in: String,
    pub check_out: String,
    pub nights: i64,
    #[serde(default)]
    pub total_price: Option<f64>,
    #[serde(default)]
    pub original_price: Option<f64>,
    #[serde(default)]
    pub discount_pct: Option<f64>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub payment_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarResponse {
    pub listing_id: i64,
    pub min_date: String,
    pub max_date: String,
    #[serde(default)]
    pub blocked: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuggestedStay {
    pub listing_id: i64,
    pub listing_name: String,
    pub check_in: String,
    pub check_out: String,
    pub nights: i64,
    #[serde(default)]
    pub price_total: Option<f64>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub person_capacity: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuggestedStaysResponse {
    #[serde(default)]
    pub suggestions: Vec<SuggestedStay>,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub degraded: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Contact {
    pub first_name: String,
    pub last_name: String,
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
}

pub struct SejoursClient {
    client: reqwest::Client,
    base_url: String,
    secret: String,
}

impl SejoursClient {
    /// Build a client for a site's configured service. `base_url` is the service
    /// root (e.g. `http://127.0.0.1:8200`); a trailing slash is tolerated.
    pub fn new(base_url: &str, secret: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            secret: secret.to_string(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    pub async fn listings(&self) -> Result<Vec<Listing>> {
        let resp = self
            .client
            .get(self.url("/v1/listings"))
            .header(SECRET_HEADER, &self.secret)
            .send()
            .await
            .context("sejours-api /v1/listings request failed")?;
        Self::json(resp).await
    }

    pub async fn availability(
        &self,
        check_in: &str,
        check_out: &str,
        adults: i64,
        children: i64,
        infants: i64,
        listing_ids: &[i64],
    ) -> Result<AvailabilityResponse> {
        let body = serde_json::json!({
            "from": check_in,
            "to": check_out,
            "adults": adults,
            "children": children,
            "infants": infants,
            "listing_ids": listing_ids,
        });
        let resp = self
            .client
            .post(self.url("/v1/availability"))
            .header(SECRET_HEADER, &self.secret)
            .json(&body)
            .send()
            .await
            .context("sejours-api /v1/availability request failed")?;
        Self::json(resp).await
    }

    pub async fn suggested_stays(
        &self,
        listing_ids: &[i64],
        adults: i64,
        children: i64,
    ) -> Result<SuggestedStaysResponse> {
        let body = serde_json::json!({
            "listing_ids": listing_ids,
            "horizon_days": 30,
            "min_nights": 1,
            "max_nights": 7,
            "limit": 6,
            "adults": adults,
            "children": children,
        });
        let resp = self
            .client
            .post(self.url("/v1/suggested-stays"))
            .header(SECRET_HEADER, &self.secret)
            .json(&body)
            .send()
            .await
            .context("sejours-api /v1/suggested-stays request failed")?;
        Self::json(resp).await
    }

    pub async fn calendar(&self, listing_id: i64) -> Result<CalendarResponse> {
        let resp = self
            .client
            .get(self.url(&format!("/v1/calendar/{listing_id}")))
            .header(SECRET_HEADER, &self.secret)
            .send()
            .await
            .context("sejours-api /v1/calendar request failed")?;
        Self::json(resp).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn quote(
        &self,
        listing_id: i64,
        check_in: &str,
        check_out: &str,
        adults: i64,
        children: i64,
        infants: i64,
        direct_discount_pct: f64,
    ) -> Result<QuoteResponse> {
        let mut body = serde_json::json!({
            "listing_id": listing_id,
            "from": check_in,
            "to": check_out,
            "adults": adults,
            "children": children,
            "infants": infants,
        });
        if direct_discount_pct > 0.0 {
            if let Some(map) = body.as_object_mut() {
                map.insert(
                    "direct_discount_pct".to_string(),
                    serde_json::json!(direct_discount_pct),
                );
            }
        }
        let resp = self
            .client
            .post(self.url("/v1/quote"))
            .header(SECRET_HEADER, &self.secret)
            .json(&body)
            .send()
            .await
            .context("sejours-api /v1/quote request failed")?;
        Self::json(resp).await
    }

    pub async fn batch_quotes(
        &self,
        stays: &[BatchQuoteItem],
        adults: i64,
        children: i64,
        infants: i64,
        direct_discount_pct: f64,
    ) -> Result<BatchQuotesResponse> {
        let mut body = serde_json::json!({
            "adults": adults,
            "children": children,
            "infants": infants,
            "stays": stays,
        });
        if direct_discount_pct > 0.0 {
            if let Some(map) = body.as_object_mut() {
                map.insert(
                    "direct_discount_pct".to_string(),
                    serde_json::json!(direct_discount_pct),
                );
            }
        }
        let resp = self
            .client
            .post(self.url("/v1/quotes"))
            .header(SECRET_HEADER, &self.secret)
            .json(&body)
            .send()
            .await
            .context("sejours-api /v1/quotes request failed")?;
        Self::json(resp).await
    }

    /// Create a reservation. `attribution` is the optional structured marketing
    /// attribution object (gclid/fbclid/ttclid/utm_*) forwarded verbatim under
    /// the `attribution` key; the key is omitted entirely when `None`.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_reservation(
        &self,
        listing_id: i64,
        check_in: &str,
        check_out: &str,
        adults: i64,
        children: i64,
        infants: i64,
        contact: &Contact,
        note: Option<&str>,
        attribution: Option<&serde_json::Value>,
        direct_discount_pct: f64,
    ) -> Result<ReservationResponse> {
        let mut body = serde_json::json!({
            "listing_id": listing_id,
            "from": check_in,
            "to": check_out,
            "adults": adults,
            "children": children,
            "infants": infants,
            "contact": contact,
            "note": note,
        });
        if let Some(map) = body.as_object_mut() {
            if let Some(attr) = attribution {
                map.insert("attribution".to_string(), attr.clone());
            }
            if direct_discount_pct > 0.0 {
                map.insert(
                    "direct_discount_pct".to_string(),
                    serde_json::json!(direct_discount_pct),
                );
            }
        }
        let resp = self
            .client
            .post(self.url("/v1/reservations"))
            .header(SECRET_HEADER, &self.secret)
            .json(&body)
            .send()
            .await
            .context("sejours-api /v1/reservations request failed")?;
        Self::json(resp).await
    }

    async fn json<T: for<'de> Deserialize<'de>>(resp: reqwest::Response) -> Result<T> {
        let status = resp.status();
        let text = resp
            .text()
            .await
            .context("read sejours-api response body")?;
        if !status.is_success() {
            return Err(anyhow!(SejoursApiError {
                status: status.as_u16(),
                code: response_error_code(&text),
            }));
        }
        serde_json::from_str(&text).with_context(|| format!("decode sejours-api response: {text}"))
    }
}
