//! Starts, stops and restarts process plugins in a registry. A package that changes on disk is
//! restarted here; nothing else in the core needs to know.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex as StdMutex},
};

use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

use crate::{CoreResult, PluginRegistry, ProcessPlugin, ProcessPluginSpec};

pub struct PluginHost {
    registry: Arc<RwLock<PluginRegistry>>,
    running: Mutex<BTreeMap<String, ProcessPluginSpec>>,
    handles: Mutex<BTreeMap<String, Arc<ProcessPlugin>>>,
    lifecycle_locks: StdMutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl PluginHost {
    pub fn new(registry: Arc<RwLock<PluginRegistry>>) -> Self {
        Self {
            registry,
            running: Mutex::new(BTreeMap::new()),
            handles: Mutex::new(BTreeMap::new()),
            lifecycle_locks: StdMutex::new(HashMap::new()),
        }
    }

    pub fn registry(&self) -> Arc<RwLock<PluginRegistry>> {
        self.registry.clone()
    }

    async fn lifecycle_guard(&self, id: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .lifecycle_locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            locks
                .entry(id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        lock.lock_owned().await
    }

    /// Start a plugin, replacing a running one with the same id.
    pub async fn start(&self, spec: ProcessPluginSpec) -> CoreResult<()> {
        let _guard = self.lifecycle_guard(&spec.id).await;
        self.start_locked(spec).await
    }

    async fn clear_tracked(&self, id: &str) -> (Option<Arc<ProcessPlugin>>, bool) {
        let handle = self.handles.lock().await.remove(id);
        let removed_running = self.running.lock().await.remove(id).is_some();
        self.registry.write().await.unregister(id);
        (handle, removed_running)
    }

    async fn start_locked(&self, spec: ProcessPluginSpec) -> CoreResult<()> {
        // Stop the old process before spawning so it releases package directory locks on Windows.
        let (old, _) = self.clear_tracked(&spec.id).await;
        if let Some(old) = old {
            old.shutdown().await;
        }
        let plugin = match ProcessPlugin::spawn_handle(spec.clone()).await {
            Ok(plugin) => plugin,
            Err(error) => {
                self.clear_tracked(&spec.id).await;
                return Err(error);
            }
        };
        let replaced = self.registry.write().await.replace(plugin.clone());
        if let Err(error) = replaced {
            self.clear_tracked(&spec.id).await;
            plugin.shutdown().await;
            return Err(error);
        }
        self.handles.lock().await.insert(spec.id.clone(), plugin);
        self.running.lock().await.insert(spec.id.clone(), spec);
        Ok(())
    }

    pub async fn stop(&self, id: &str) -> CoreResult<bool> {
        let _guard = self.lifecycle_guard(id).await;
        let (handle, removed) = self.clear_tracked(id).await;
        if let Some(handle) = &handle {
            handle.shutdown().await;
        }
        Ok(removed || handle.is_some())
    }

    pub async fn restart(&self, id: &str) -> CoreResult<()> {
        let _guard = self.lifecycle_guard(id).await;
        let spec = self
            .running
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| crate::CoreError::Plugin(format!("plugin `{id}` is not running")))?;
        self.start_locked(spec).await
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
        let alive: std::collections::BTreeSet<String> = self
            .handles
            .lock()
            .await
            .iter()
            .filter(|(_, handle)| handle.is_alive())
            .map(|(id, _)| id.clone())
            .collect();
        self.running
            .lock()
            .await
            .keys()
            .filter(|id| alive.contains(*id))
            .cloned()
            .collect()
    }

    /// Ids of tracked plugins whose child process has exited or closed its pipe.
    pub async fn dead_running(&self) -> Vec<String> {
        self.handles
            .lock()
            .await
            .iter()
            .filter(|(_, handle)| !handle.is_alive())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Ids of all plugins currently tracked by the host, whether alive or dead.
    pub async fn tracked_ids(&self) -> Vec<String> {
        let mut ids: std::collections::BTreeSet<String> =
            self.handles.lock().await.keys().cloned().collect();
        ids.extend(self.running.lock().await.keys().cloned());
        ids.into_iter().collect()
    }

    pub async fn stop_all(&self) {
        let ids = self.tracked_ids().await;
        let handles: Vec<Arc<ProcessPlugin>> = {
            let mut map = self.handles.lock().await;
            std::mem::take(&mut *map).into_values().collect()
        };
        self.running.lock().await.clear();
        {
            let mut registry = self.registry.write().await;
            for id in &ids {
                registry.unregister(id);
            }
        }
        let mut tasks = tokio::task::JoinSet::new();
        for handle in handles {
            tasks.spawn(async move {
                handle.shutdown().await;
            });
        }
        while tasks.join_next().await.is_some() {}
    }
}
