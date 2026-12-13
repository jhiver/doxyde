// UI-label resolution (layer 1 of i18n).
//
// Resolves the whole catalog (`ui_catalog::UI_LABELS`) into a map for the active
// language, injected into the Tera context as `labels` (referenced in templates
// as `labels["key"]`). Resolution happens here, in async Rust, because Tera
// functions are synchronous and cannot touch the DB during rendering.
//
// Non-source languages follow the same two policies as the page content. On the
// cookie-served bare URL (`Deferred`) a cached translation is served if present,
// otherwise the English source is returned and a background job is enqueued (the
// translation appears on a later load). On the canonical `/.fr` `/.en` URLs
// (`BoundedSync`) cache misses are translated synchronously in one batch
// round-trip per context so crawlers see them translated on the first hit.
// Because the cache key is the hash of the English source, changing a label's
// source text naturally invalidates its translation.

use std::collections::HashMap;

use sqlx::SqlitePool;

use crate::content_translate::TranslationPolicy;
use crate::services::deferred_translation::try_translate;
use crate::services::translation::translate_batch_sync_bounded;
use crate::state::AppState;
use crate::ui_catalog::UI_LABELS;

pub(crate) const LABEL_CONTEXT: &str = "Website UI label";
pub(crate) const BOOKING_LABEL_CONTEXT: &str = "Short travel/hospitality booking UI label";

/// Select the translation context hint for a UI-catalog key.
///
/// `booking.*` entries contain short isolated hospitality words (e.g. `"Book"`,
/// `"Stay"`, `"Guests"`) that need travel/hospitality disambiguation; general
/// chrome keys (`nav.*`, `lang.*`, etc.) use the domain-neutral label context.
pub(crate) fn label_context_for_key(key: &str) -> &'static str {
    if key.starts_with("booking.") {
        BOOKING_LABEL_CONTEXT
    } else {
        LABEL_CONTEXT
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LabelBatch<'a> {
    pub(crate) context: &'static str,
    pub(crate) entries: Vec<(&'a str, &'a str)>,
}

/// Partition `(key, source)` entries into per-context batches, preserving
/// first-seen context order and original entry order within each batch.
pub(crate) fn group_labels_by_context<'a>(entries: &[(&'a str, &'a str)]) -> Vec<LabelBatch<'a>> {
    let mut groups: Vec<LabelBatch<'a>> = Vec::new();
    for &(key, src) in entries {
        let context = label_context_for_key(key);
        if let Some(batch) = groups.iter_mut().find(|batch| batch.context == context) {
            batch.entries.push((key, src));
        } else {
            groups.push(LabelBatch {
                context,
                entries: vec![(key, src)],
            });
        }
    }
    groups
}

/// Resolve every catalog label for `lang`. In the source language this is a pure
/// passthrough (no DB, no service). `site_key` is a per-site discriminator for
/// the background worker's in-flight dedup (the site domain works well). `policy`
/// selects bounded-synchronous (canonical URLs) vs deferred (bare URL) resolution.
pub async fn resolve_labels(
    state: &AppState,
    pool: &SqlitePool,
    lang: &str,
    source_lang: &str,
    site_key: &str,
    policy: TranslationPolicy,
) -> HashMap<String, String> {
    let mut out = HashMap::with_capacity(UI_LABELS.len());

    if lang == source_lang {
        for (key, src) in UI_LABELS {
            out.insert((*key).to_string(), (*src).to_string());
        }
        return out;
    }

    match policy {
        TranslationPolicy::BoundedSync => {
            for batch in group_labels_by_context(UI_LABELS) {
                let sources: Vec<String> = batch
                    .entries
                    .iter()
                    .map(|(_, src)| (*src).to_string())
                    .collect();
                let translated = translate_batch_sync_bounded(
                    state,
                    pool,
                    lang,
                    &sources,
                    Some(batch.context),
                    site_key,
                )
                .await;
                for ((key, _), value) in batch.entries.iter().zip(translated) {
                    out.insert((*key).to_string(), value);
                }
            }
        }
        TranslationPolicy::Deferred => {
            for (key, src) in UI_LABELS {
                let value = try_translate(
                    pool,
                    &state.translation.in_flight,
                    &state.translation.tx,
                    site_key,
                    src,
                    lang,
                    Some(label_context_for_key(key)),
                )
                .await;
                out.insert((*key).to_string(), value);
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sqlx::sqlite::SqlitePoolOptions;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    use super::*;
    use crate::services::deferred_translation::{content_hash, store_success, TranslationJob};
    use crate::services::i18n::I18nClient;
    use crate::test_helpers::create_test_app_state;

    async fn setup_translation_cache_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("create single-connection in-memory sqlite pool");
        sqlx::query(
            "CREATE TABLE translation_cache (\
             lang TEXT NOT NULL, \
             content_hash TEXT NOT NULL, \
             translated_content TEXT NOT NULL, \
             is_manual_override INTEGER NOT NULL DEFAULT 0, \
             is_failed INTEGER NOT NULL DEFAULT 0, \
             cached_at TEXT NOT NULL DEFAULT (datetime('now')), \
             PRIMARY KEY (lang, content_hash))",
        )
        .execute(&pool)
        .await
        .expect("create translation_cache table");
        pool
    }

    #[test]
    fn label_context_is_domain_neutral() {
        let lower = LABEL_CONTEXT.to_lowercase();
        assert!(!LABEL_CONTEXT.trim().is_empty());
        assert!(!lower.contains("travel"));
        assert!(!lower.contains("hospitality"));
        assert!(!lower.contains("booking"));
    }

    #[test]
    fn booking_label_context_has_hospitality_cue() {
        let lower = BOOKING_LABEL_CONTEXT.to_lowercase();
        assert!(!BOOKING_LABEL_CONTEXT.trim().is_empty());
        assert!(lower.contains("hospitality"));
        assert!(lower.contains("booking"));
    }

    #[test]
    fn label_context_for_key_scopes_catalog_entries() {
        assert_eq!(label_context_for_key("nav.home"), LABEL_CONTEXT);
        assert_eq!(label_context_for_key("lang.switch"), LABEL_CONTEXT);
        assert_eq!(label_context_for_key("booking.book"), BOOKING_LABEL_CONTEXT);
        // Dot separator is required so unrelated prefixes stay domain-neutral.
        assert_eq!(label_context_for_key("booking"), LABEL_CONTEXT);
        assert_eq!(label_context_for_key("booking_extra"), LABEL_CONTEXT);

        let mut booking_count = 0usize;
        let mut general_count = 0usize;
        for &(key, _) in UI_LABELS {
            let ctx = label_context_for_key(key);
            if key.starts_with("booking.") {
                booking_count += 1;
                assert_eq!(
                    ctx, BOOKING_LABEL_CONTEXT,
                    "booking key {key} must use BOOKING_LABEL_CONTEXT"
                );
            } else {
                general_count += 1;
                assert_eq!(
                    ctx, LABEL_CONTEXT,
                    "non-booking key {key} must use domain-neutral LABEL_CONTEXT"
                );
            }
        }
        assert!(booking_count > 0, "catalog should contain booking.* keys");
        assert!(
            general_count > 0,
            "catalog should contain non-booking chrome keys"
        );
    }

    #[test]
    fn group_labels_by_context_partitions_without_duplicates() {
        assert!(group_labels_by_context(&[]).is_empty());

        let batches = group_labels_by_context(UI_LABELS);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].context, LABEL_CONTEXT);
        assert_eq!(batches[1].context, BOOKING_LABEL_CONTEXT);

        let total: usize = batches.iter().map(|b| b.entries.len()).sum();
        assert_eq!(total, UI_LABELS.len());

        for batch in &batches {
            assert!(!batch.entries.is_empty());
            for &(key, _) in &batch.entries {
                assert_eq!(label_context_for_key(key), batch.context);
            }
        }
    }

    #[tokio::test]
    async fn resolve_labels_source_lang_is_passthrough() {
        let pool = setup_translation_cache_pool().await;
        let mut state = create_test_app_state()
            .await
            .expect("create test app state");
        let (tx, mut rx) = mpsc::channel::<TranslationJob>(256);
        state.translation.tx = tx;

        let resolved = resolve_labels(
            &state,
            &pool,
            "en",
            "en",
            "example.com",
            TranslationPolicy::Deferred,
        )
        .await;

        assert_eq!(resolved.len(), UI_LABELS.len());
        for &(key, src) in UI_LABELS {
            assert_eq!(resolved.get(key).map(String::as_str), Some(src));
        }
        assert!(rx.try_recv().is_err(), "source lang must enqueue no jobs");
    }

    #[tokio::test]
    async fn resolve_labels_deferred_enqueues_scoped_contexts_for_misses_only() {
        let pool = setup_translation_cache_pool().await;
        store_success(&pool, "fr", &content_hash("Home"), "Accueil").await;
        store_success(&pool, "fr", &content_hash("Book"), "Réserver").await;

        let mut state = create_test_app_state()
            .await
            .expect("create test app state");
        let (tx, mut rx) = mpsc::channel::<TranslationJob>(256);
        state.translation.tx = tx;

        let resolved = resolve_labels(
            &state,
            &pool,
            "fr",
            "en",
            "example.com",
            TranslationPolicy::Deferred,
        )
        .await;

        assert_eq!(
            resolved.get("nav.home").map(String::as_str),
            Some("Accueil")
        );
        assert_eq!(
            resolved.get("booking.book").map(String::as_str),
            Some("Réserver")
        );
        assert_eq!(
            resolved.get("lang.switch").map(String::as_str),
            Some("Language")
        );

        let mut jobs: HashMap<String, Option<String>> = HashMap::new();
        while let Ok(job) = rx.try_recv() {
            assert_eq!(job.target_lang, "fr");
            let prev = jobs.insert(job.content, job.context);
            assert!(prev.is_none(), "each missed label must enqueue once");
        }

        assert_eq!(jobs.len(), UI_LABELS.len() - 2);
        assert!(!jobs.contains_key("Home"));
        assert!(!jobs.contains_key("Book"));

        for &(key, src) in UI_LABELS {
            if src == "Home" || src == "Book" {
                continue;
            }
            assert_eq!(
                jobs.get(src).and_then(|c| c.as_deref()),
                Some(label_context_for_key(key)),
                "deferred job context mismatch for {key}"
            );
        }
    }

    #[tokio::test]
    async fn resolve_labels_bounded_sync_batches_misses_per_context() {
        let pool = setup_translation_cache_pool().await;
        store_success(&pool, "fr", &content_hash("Home"), "Accueil").await;
        store_success(&pool, "fr", &content_hash("Book"), "Réserver").await;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback mock i18n server");
        let addr = listener.local_addr().expect("mock server addr").to_string();

        let server = tokio::spawn(async move {
            let mut recorded: Vec<(Option<String>, Vec<String>)> = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) =
                    tokio::time::timeout(Duration::from_secs(5), listener.accept())
                        .await
                        .expect("mock accept timed out")
                        .expect("mock accept failed");
                let len = stream.read_u32().await.expect("read request len") as usize;
                let mut buf = vec![0u8; len];
                stream
                    .read_exact(&mut buf)
                    .await
                    .expect("read request body");
                let req: serde_json::Value =
                    serde_json::from_slice(&buf).expect("parse batch request json");

                assert_eq!(req["method"].as_str(), Some("translate_batch"));
                let sep = req["separator"].as_str().expect("separator").to_string();
                let context = req["context"].as_str().map(str::to_string);
                let items: Vec<String> = req["content"]
                    .as_str()
                    .expect("content")
                    .split(&format!("\n{sep}\n"))
                    .map(str::to_string)
                    .collect();

                let ctx_tag = context.as_deref().unwrap_or("");
                let translated = items
                    .iter()
                    .map(|item| format!("fr[{ctx_tag}]:{item}"))
                    .collect::<Vec<_>>()
                    .join(&format!("\n{sep}\n"));
                recorded.push((context, items));

                let resp = serde_json::json!({
                    "id": req["id"].as_str().expect("id"),
                    "status": "ok",
                    "separator": sep,
                    "translated": translated,
                    "cached": false,
                });
                let resp_bytes = serde_json::to_vec(&resp).expect("serialize response");
                stream
                    .write_u32(resp_bytes.len() as u32)
                    .await
                    .expect("write response len");
                stream
                    .write_all(&resp_bytes)
                    .await
                    .expect("write response body");
                stream.flush().await.expect("flush response");
            }
            recorded
        });

        let mut state = create_test_app_state()
            .await
            .expect("create test app state");
        state.i18n = I18nClient::new(&addr);
        let (tx, mut rx) = mpsc::channel::<TranslationJob>(256);
        state.translation.tx = tx;

        let resolved = resolve_labels(
            &state,
            &pool,
            "fr",
            "en",
            "example.com",
            TranslationPolicy::BoundedSync,
        )
        .await;

        let recorded = server.await.expect("mock i18n server task");
        assert_eq!(recorded.len(), 2, "expected one batch request per context");
        assert_eq!(recorded[0].0.as_deref(), Some(LABEL_CONTEXT));
        assert_eq!(recorded[0].1, vec!["Language".to_string()]);

        let expected_booking_misses: Vec<String> = UI_LABELS
            .iter()
            .filter(|&&(k, src)| k.starts_with("booking.") && src != "Book")
            .map(|&(_, src)| src.to_string())
            .collect();
        assert_eq!(recorded[1].0.as_deref(), Some(BOOKING_LABEL_CONTEXT));
        assert_eq!(recorded[1].1, expected_booking_misses);

        assert_eq!(resolved.len(), UI_LABELS.len());
        assert_eq!(
            resolved.get("nav.home").map(String::as_str),
            Some("Accueil")
        );
        assert_eq!(
            resolved.get("booking.book").map(String::as_str),
            Some("Réserver")
        );
        assert_eq!(
            resolved.get("lang.switch").map(String::as_str),
            Some(format!("fr[{LABEL_CONTEXT}]:Language").as_str())
        );
        assert_eq!(
            resolved.get("booking.checkin").map(String::as_str),
            Some(format!("fr[{BOOKING_LABEL_CONTEXT}]:Check-in").as_str())
        );
        assert!(
            rx.try_recv().is_err(),
            "successful sync batches must not enqueue deferred jobs"
        );

        // Second pass hits the SQLite cache for every label even though the mock server stopped.
        let cached_again = resolve_labels(
            &state,
            &pool,
            "fr",
            "en",
            "example.com",
            TranslationPolicy::BoundedSync,
        )
        .await;
        assert_eq!(cached_again, resolved);
    }
}
