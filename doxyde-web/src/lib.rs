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

pub mod action_registry;
pub mod analytics;
pub mod attribution;
pub mod auth;
pub mod autoreload_templates;
pub mod component_registry;
pub mod component_render;
pub mod config;
pub mod configuration;
pub mod content;
pub mod content_translate;
pub mod csrf;
pub mod db;
pub mod db_middleware;
pub mod db_router;
pub mod debug_middleware;
pub mod direct_human;
pub mod domain_utils;
pub mod draft;
pub mod error;
pub mod error_middleware;
pub mod handlers;
pub mod languages;
pub mod locale_middleware;
pub mod logo;
pub mod markdown;
pub mod path_security;
pub mod rate_limit;
pub mod request_logging;
pub mod rmcp;
pub mod routes;
pub mod security_headers;
pub mod services;
pub mod session;
pub mod session_activity;
pub mod site_config;
pub mod site_resolver;
pub mod site_template_engine;
pub mod state;
pub mod template_context;
pub mod template_utils;
pub mod templates;
pub mod ui_catalog;
pub mod ui_labels;
pub mod uploads;

#[cfg(test)]
mod template_tests;

#[cfg(any(test, feature = "test-utils"))]
pub mod test_helpers;

pub use config::Config;
pub use configuration::Configuration;
pub use state::AppState;
