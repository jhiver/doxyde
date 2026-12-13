// Background translation pre-warmer.
//
// At startup, for every known site DB, translate all published page content
// (titles, descriptions, component text) plus the UI-label catalog into each
// enabled non-source language, so a translated page is served warm on the first
// visit instead of flashing the English source.
//
// It reuses the deferred worker: each string goes through `try_translate`, which
// returns immediately and enqueues a job only on a cache miss. This is
// idempotent (cache hits are skipped, the store is ON CONFLICT) and naturally
// throttled by the worker semaphore and the bounded job channel.

use std::collections::HashSet;

use sqlx::SqlitePool;

use crate::content_translate::{collect_warmable_sources, CONTENT_CONTEXT};
use crate::locale_middleware::{load_site_i18n, I18nSiteConfig};
use crate::services::deferred_translation::try_translate;
use crate::state::AppState;
use crate::ui_catalog::UI_LABELS;
use crate::ui_labels::label_context_for_key;
use doxyde_db::repositories::{ComponentRepository, PageRepository, PageVersionRepository};

/// Spawn the background pre-warm over every known site (no-op if disabled).
/// `site_pools_snapshot` already contains every existing site after startup
/// migrations, so no filesystem walk is needed here.
pub fn spawn_prewarm(state: AppState) {
    if !state.config.i18n_prewarm {
        return;
    }
    tokio::spawn(async move {
        let sites = state.db_router.site_pools_snapshot().await;
        tracing::info!(sites = sites.len(), "i18n pre-warm: starting");
        for (site_key, pool) in sites {
            warm_site(&state, &site_key, &pool).await;
        }
        tracing::info!("i18n pre-warm: all sites enqueued");
    });
}

/// Collect every unique editorial source string across a site's published pages.
async fn collect_site_sources(pool: &SqlitePool) -> HashSet<String> {
    let page_repo = PageRepository::new(pool.clone());
    let version_repo = PageVersionRepository::new(pool.clone());
    let component_repo = ComponentRepository::new(pool.clone());

    let mut sources = HashSet::new();
    let pages = page_repo.list_all().await.unwrap_or_default();
    for page in &pages {
        let Some(page_id) = page.id else { continue };
        let components = published_components(&version_repo, &component_repo, page_id).await;
        for s in collect_warmable_sources(page, &components) {
            sources.insert(s);
        }
    }
    sources
}

/// Components of a page's published version (empty if none/error).
async fn published_components(
    version_repo: &PageVersionRepository,
    component_repo: &ComponentRepository,
    page_id: i64,
) -> Vec<doxyde_core::models::component::Component> {
    match version_repo.get_published(page_id).await {
        Ok(Some(version)) => match version.id {
            Some(vid) => component_repo
                .list_by_page_version(vid)
                .await
                .unwrap_or_default(),
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Pre-warm one site: translate all content + UI labels into each enabled
/// non-source language by enqueueing cache misses to the deferred worker.
async fn warm_site(state: &AppState, site_key: &str, pool: &SqlitePool) {
    let cfg: I18nSiteConfig = load_site_i18n(pool).await;
    let targets: Vec<String> = cfg
        .enabled
        .iter()
        .map(|l| l.code.clone())
        .filter(|c| *c != cfg.source_lang)
        .collect();
    if targets.is_empty() {
        return;
    }

    let content = collect_site_sources(pool).await;
    tracing::info!(
        site = %site_key,
        langs = ?targets,
        content = content.len(),
        labels = UI_LABELS.len(),
        "i18n pre-warm: site"
    );

    for lang in &targets {
        for src in &content {
            warm_one(state, pool, site_key, src, lang, CONTENT_CONTEXT).await;
        }
        for &(key, src) in UI_LABELS {
            warm_one(state, pool, site_key, src, lang, label_context_for_key(key)).await;
        }
    }
}

/// Enqueue a single (string, lang) for translation if not already cached.
async fn warm_one(
    state: &AppState,
    pool: &SqlitePool,
    site_key: &str,
    source: &str,
    lang: &str,
    context: &str,
) {
    let _ = try_translate(
        pool,
        &state.translation.in_flight,
        &state.translation.tx,
        site_key,
        source,
        lang,
        Some(context),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use sqlx::sqlite::SqlitePoolOptions;
    use tokio::sync::mpsc;

    use super::*;
    use crate::content_translate::TITLE_CONTEXT;
    use crate::services::deferred_translation::{content_hash, store_success, TranslationJob};
    use crate::test_helpers::{create_test_app_state, setup_test_schema};
    use crate::ui_labels::{BOOKING_LABEL_CONTEXT, LABEL_CONTEXT};

    #[test]
    fn prewarm_general_contexts_are_domain_neutral() {
        for ctx in [CONTENT_CONTEXT, TITLE_CONTEXT, LABEL_CONTEXT] {
            let lower = ctx.to_lowercase();
            assert!(!ctx.trim().is_empty());
            assert!(!lower.contains("travel"));
            assert!(!lower.contains("hospitality"));
            assert!(!lower.contains("booking"));
        }
    }

    #[test]
    fn prewarm_ui_label_contexts_scope_booking_keys() {
        let booking_lower = BOOKING_LABEL_CONTEXT.to_lowercase();
        assert!(booking_lower.contains("hospitality"));
        assert!(booking_lower.contains("booking"));

        let mut booking_count = 0usize;
        let mut general_count = 0usize;
        for &(key, _) in UI_LABELS {
            let ctx = label_context_for_key(key);
            if key.starts_with("booking.") {
                booking_count += 1;
                assert_eq!(ctx, BOOKING_LABEL_CONTEXT);
            } else {
                general_count += 1;
                assert_eq!(ctx, LABEL_CONTEXT);
            }
        }
        assert!(booking_count > 0);
        assert!(general_count > 0);
    }

    #[tokio::test]
    async fn warm_site_enqueues_content_and_scoped_label_contexts() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("create single-connection in-memory sqlite pool");
        setup_test_schema(&pool)
            .await
            .expect("setup base test schema");
        sqlx::query(
            "CREATE TABLE translation_cache (\
             lang TEXT NOT NULL, \
             content_hash TEXT NOT NULL, \
             translated_content TEXT NOT NULL, \
             is_manual_override INTEGER NOT NULL DEFAULT 0, \
             is_failed INTEGER NOT NULL DEFAULT 0, \
             cached_at TEXT NOT NULL DEFAULT (datetime('now')), \
             PRIMARY KEY (lang, content_hash)); \
             CREATE TABLE i18n_config (\
             id INTEGER PRIMARY KEY CHECK (id = 1), \
             default_lang TEXT NOT NULL DEFAULT 'en', \
             source_lang TEXT NOT NULL DEFAULT 'en'); \
             INSERT INTO i18n_config (id, default_lang, source_lang) VALUES (1, 'en', 'en'); \
             CREATE TABLE i18n_enabled_lang (\
             lang TEXT PRIMARY KEY, \
             position INTEGER NOT NULL DEFAULT 0); \
             INSERT INTO i18n_enabled_lang (lang, position) VALUES ('en', 0), ('fr', 1);",
        )
        .execute(&pool)
        .await
        .expect("create i18n tables");

        sqlx::query(
            "INSERT INTO pages (id, parent_page_id, slug, title, description, position) \
             VALUES (1, NULL, '', 'Ceramic Studio', 'Handmade stoneware objects', 0); \
             INSERT INTO page_versions (id, page_id, version_number, is_published) \
             VALUES (1, 1, 1, 1); \
             INSERT INTO components (page_version_id, component_type, position, content) \
             VALUES (1, 'text', 0, '{\"text\":\"Wheel-thrown bowls\"}');",
        )
        .execute(&pool)
        .await
        .expect("seed published page");

        store_success(&pool, "fr", &content_hash("Home"), "Accueil").await;

        let mut state = create_test_app_state()
            .await
            .expect("create test app state");
        let (tx, mut rx) = mpsc::channel::<TranslationJob>(256);
        state.translation.tx = tx;

        warm_site(&state, "studio.example", &pool).await;

        let mut jobs: HashMap<String, Option<String>> = HashMap::new();
        while let Ok(job) = rx.try_recv() {
            assert_eq!(job.target_lang, "fr");
            let prev = jobs.insert(job.content, job.context);
            assert!(prev.is_none(), "each uncached string must enqueue once");
        }

        // 3 editorial strings + (UI_LABELS.len() - 1 pre-cached "Home")
        assert_eq!(jobs.len(), 3 + UI_LABELS.len() - 1);
        assert!(!jobs.contains_key("Home"));

        for editorial in [
            "Ceramic Studio",
            "Handmade stoneware objects",
            "Wheel-thrown bowls",
        ] {
            assert_eq!(
                jobs.get(editorial).and_then(|c| c.as_deref()),
                Some(CONTENT_CONTEXT),
                "editorial string {editorial:?} must use CONTENT_CONTEXT"
            );
        }

        for &(key, src) in UI_LABELS {
            if src == "Home" {
                continue;
            }
            assert_eq!(
                jobs.get(src).and_then(|c| c.as_deref()),
                Some(label_context_for_key(key)),
                "pre-warmed label {key} must use scoped context"
            );
        }
    }
}
