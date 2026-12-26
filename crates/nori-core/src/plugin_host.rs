//! Starts, stops and restarts process plugins in a registry. A package that changes on disk is
//! restarted here; nothing else in the core needs to know.

use std::{collections::BTreeMap, sync::Arc};

use tokio::sync::{Mutex, RwLock};

use crate::{CoreResult, PluginRegistry, ProcessPlugin, ProcessPluginSpec};

pub struct PluginHost {
    registry: Arc<RwLock<PluginRegistry>>,
    running: Mutex<BTreeMap<String, ProcessPluginSpec>>,
    handles: Mutex<BTreeMap<String, Arc<ProcessPlugin>>>,
    lifecycle: Mutex<()>,
}

impl PluginHost {
    pub fn new(registry: Arc<RwLock<PluginRegistry>>) -> Self {
        Self {
            registry,
            running: Mutex::new(BTreeMap::new()),
            handles: Mutex::new(BTreeMap::new()),
            lifecycle: Mutex::new(()),
        }
    }

    pub fn registry(&self) -> Arc<RwLock<PluginRegistry>> {
        self.registry.clone()
    }

    /// Start a plugin, replacing a running one with the same id.
    pub async fn start(&self, spec: ProcessPluginSpec) -> CoreResult<()> {
        let _guard = self.lifecycle.lock().await;
        // Stop the old process before spawning so it releases package directory locks on Windows.
        let old = self.handles.lock().await.get(&spec.id).cloned();
        if let Some(old) = &old {
            old.shutdown().await;
        }
        let plugin = match ProcessPlugin::spawn_handle(spec.clone()).await {
            Ok(plugin) => plugin,
            Err(error) => return Err(error),
        };
        if let Err(error) = self.registry.write().await.replace(plugin.clone()) {
            plugin.shutdown().await;
            return Err(error);
        }
        self.handles.lock().await.insert(spec.id.clone(), plugin);
        self.running.lock().await.insert(spec.id.clone(), spec);
        Ok(())
    }

    pub async fn stop(&self, id: &str) -> CoreResult<bool> {
        let _guard = self.lifecycle.lock().await;
        let handle = self.handles.lock().await.remove(id);
        let removed = self.running.lock().await.remove(id).is_some();
        self.registry.write().await.unregister(id);
        if let Some(handle) = &handle {
            handle.shutdown().await;
        }
        Ok(removed || handle.is_some())
    }

    pub async fn restart(&self, id: &str) -> CoreResult<()> {
        let spec = self
            .running
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| crate::CoreError::Plugin(format!("plugin `{id}` is not running")))?;
        self.start(spec).await
    }

    /// Make the running plugins match `wanted`: start or replace what is missing or different, stop
    /// what is no longer wanted. Returns the ids that were started.
    pub async fn sync(&self, wanted: Vec<ProcessPluginSpec>) -> CoreResult<Vec<String>> {
        let mut started = Vec::new();
        let wanted_ids: Vec<String> = wanted.iter().map(|spec| spec.id.clone()).collect();
        let current: Vec<String> = self.running.lock().await.keys().cloned().collect();
        for id in current {
            if !wanted_ids.contains(&id) {
                self.stop(&id).await?;
            }
        }
        for spec in wanted {
            let unchanged = self.running.lock().await.get(&spec.id) == Some(&spec);
            if !unchanged {
                self.start(spec.clone()).await?;
                started.push(spec.id);
            }
        }
        Ok(started)
    }

    pub async fn running(&self) -> Vec<String> {
        self.running.lock().await.keys().cloned().collect()
    }

    /// Ids of running entries whose child process has exited or closed its pipe.
    pub async fn dead_running(&self) -> Vec<String> {
        let handles = self.handles.lock().await;
        let running = self.running.lock().await;
        running
            .keys()
            .filter(|id| handles.get(*id).is_some_and(|handle| !handle.is_alive()))
            .cloned()
            .collect()
    }

    pub async fn stop_all(&self) {
        for id in self.running().await {
            let _ = self.stop(&id).await;
        }
    }
}
