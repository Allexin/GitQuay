//! Engine adapter registry and auto-detection orchestration.
//!
//! Specialized adapters (such as [`UnrealAdapter`]) are evaluated in registration order
//! before falling back to [`GenericGitAdapter`].

use std::path::Path;
use std::sync::Arc;

use crate::adapter::generic::{GenericGitAdapter, GENERIC_ADAPTER_ID};
use crate::adapter::unreal::UnrealAdapter;
use crate::adapter::{DetectedProject, EngineAdapter};
use crate::ue_plugin::UePluginService;

/// Ordered registry of available [`EngineAdapter`] implementations.
pub struct AdapterRegistry {
    adapters: Vec<Arc<dyn EngineAdapter>>,
    fallback: Arc<dyn EngineAdapter>,
    unreal_adapter: Option<Arc<UnrealAdapter>>,
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl AdapterRegistry {
    /// Creates a registry populated with the built-in adapters in priority order:
    /// 1. [`UnrealAdapter`] (`"unreal"`)
    /// 2. [`GenericGitAdapter`] (`"generic"`, fallback)
    pub fn with_defaults() -> Self {
        let generic: Arc<dyn EngineAdapter> = Arc::new(GenericGitAdapter::new());
        let unreal = Arc::new(UnrealAdapter::new());
        let unreal_dyn: Arc<dyn EngineAdapter> = Arc::clone(&unreal) as Arc<dyn EngineAdapter>;
        Self {
            adapters: vec![unreal_dyn, Arc::clone(&generic)],
            fallback: generic,
            unreal_adapter: Some(unreal),
        }
    }

    /// Creates a registry whose built-in [`UnrealAdapter`] is wired to the shared
    /// [`UePluginService`] started during desktop initialization.
    pub fn with_plugin_service(plugin_service: Arc<UePluginService>) -> Self {
        let generic: Arc<dyn EngineAdapter> = Arc::new(GenericGitAdapter::new());
        let unreal = Arc::new(UnrealAdapter::new().with_plugin_service(plugin_service));
        let unreal_dyn: Arc<dyn EngineAdapter> = Arc::clone(&unreal) as Arc<dyn EngineAdapter>;
        Self {
            adapters: vec![unreal_dyn, Arc::clone(&generic)],
            fallback: generic,
            unreal_adapter: Some(unreal),
        }
    }

    /// Creates a registry with a custom ordered list of adapters.
    ///
    /// If `adapters` does not include `"generic"`, a default [`GenericGitAdapter`] is appended
    /// as the guaranteed fallback.
    pub fn new(mut adapters: Vec<Arc<dyn EngineAdapter>>) -> Self {
        let fallback = adapters
            .iter()
            .find(|a| a.id() == GENERIC_ADAPTER_ID)
            .cloned()
            .unwrap_or_else(|| {
                let g: Arc<dyn EngineAdapter> = Arc::new(GenericGitAdapter::new());
                adapters.push(Arc::clone(&g));
                g
            });

        // Ensure `"generic"` is evaluated last during auto-detection so specialized adapters win.
        adapters.sort_by_key(|a| if a.id() == GENERIC_ADAPTER_ID { 1 } else { 0 });

        Self {
            adapters,
            fallback,
            unreal_adapter: None,
        }
    }

    /// Returns the registered concrete [`UnrealAdapter`] when constructed via
    /// [`Self::with_defaults`] or [`Self::with_plugin_service`].
    pub fn unreal_adapter(&self) -> Option<Arc<UnrealAdapter>> {
        self.unreal_adapter.as_ref().map(Arc::clone)
    }

    /// Returns all registered adapters in priority order.
    pub fn adapters(&self) -> &[Arc<dyn EngineAdapter>] {
        &self.adapters
    }

    /// Looks up an adapter by its stable ID (e.g. `"unreal"`, `"generic"`).
    pub fn get(&self, adapter_id: &str) -> Option<Arc<dyn EngineAdapter>> {
        let target = adapter_id.trim();
        self.adapters
            .iter()
            .find(|a| a.id().eq_ignore_ascii_case(target))
            .cloned()
    }

    /// Returns the fallback [`GenericGitAdapter`].
    pub fn fallback(&self) -> Arc<dyn EngineAdapter> {
        Arc::clone(&self.fallback)
    }

    /// Auto-detects the best matching adapter for `repo_path`.
    ///
    /// Evaluates specialized adapters (e.g. Unreal) before falling back to `GenericGitAdapter`.
    pub fn detect(&self, repo_path: &Path) -> Option<(Arc<dyn EngineAdapter>, DetectedProject)> {
        for adapter in &self.adapters {
            if let Some(detected) = adapter.detect(repo_path) {
                return Some((Arc::clone(adapter), detected));
            }
        }
        None
    }

    /// Runs detection across every registered adapter and returns all matching project candidates.
    pub fn detect_all(&self, repo_path: &Path) -> Vec<DetectedProject> {
        self.adapters
            .iter()
            .filter_map(|adapter| adapter.detect(repo_path))
            .collect()
    }

    /// Runs tree-based project root detection across every registered adapter in priority order
    /// (specialized adapters such as Unreal before the `GenericGitAdapter` repo-root fallback).
    pub fn detect_all_from_tree(
        &self,
        repo_name: &str,
        tree_paths: &[String],
    ) -> Vec<(Arc<dyn EngineAdapter>, DetectedProject)> {
        let mut results = Vec::new();
        for adapter in &self.adapters {
            for detected in adapter.detect_from_tree(repo_name, tree_paths) {
                results.push((Arc::clone(adapter), detected));
            }
        }
        results
    }

    /// Resolves the adapter to use for a project:
    /// 1. Explicit `adapter_id` if present in the registry and non-empty.
    /// 2. Auto-detection on `repo_path`.
    /// 3. Fallback to [`GenericGitAdapter`].
    pub fn resolve_for_project(
        &self,
        adapter_id: Option<&str>,
        repo_path: &Path,
    ) -> Arc<dyn EngineAdapter> {
        if let Some(id) = adapter_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(found) = self.get(id) {
                return found;
            }
        }
        if let Some((adapter, _)) = self.detect(repo_path) {
            return adapter;
        }
        self.fallback()
    }
}
