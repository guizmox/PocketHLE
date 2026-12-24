//! Published guest modules. Only the kernel may mutate resident DLLs.
//! Handles identify public resources, bases identify loader callbacks.
use crate::{KernelState, LoadedModule};

impl KernelState {
    pub fn loaded_modules(&self) -> &[LoadedModule] {
        &self.modules
    }
    pub fn publish_module(&mut self, module: LoadedModule) {
        self.modules.push(module);
    }

    /// Finish a graph transaction without changing pre-existing module order.
    pub fn order_new_modules(&mut self, new: &[u32], order: &[u32]) {
        let mut pending = std::collections::HashMap::new();
        for module in std::mem::take(&mut self.modules) {
            if new.contains(&module.base) {
                pending.insert(module.base, module);
            } else {
                self.modules.push(module);
            }
        }
        // Preserve unlisted mappings if a caller supplies a partial order.
        for base in order.iter().chain(new) {
            if let Some(module) = pending.remove(base) {
                self.modules.push(module);
            }
        }
    }

    fn module_at_mut(&mut self, base: u32) -> Option<&mut LoadedModule> {
        self.modules.iter_mut().find(|module| module.base == base)
    }
    fn module_handle_mut(&mut self, handle: u32) -> Option<&mut LoadedModule> {
        self.modules
            .iter_mut()
            .find(|module| module.handle == handle)
    }
    pub fn retain_module(&mut self, handle: u32) {
        if let Some(module) = self.module_handle_mut(handle) {
            module.retain();
        }
    }
    pub fn try_retain_module(&mut self, handle: u32) -> bool {
        self.module_handle_mut(handle)
            .is_some_and(LoadedModule::try_retain)
    }
    /// Missing modules may still be synthetic exports. A zero count is an invalid release.
    pub fn release_module_reference(&mut self, base: u32) -> Option<bool> {
        self.module_at_mut(base)
            .map(LoadedModule::release_reference)
    }
    /// A static import is rooted by its importer, not an explicit LoadLibrary.
    pub fn mark_static_dependency(&mut self, base: u32) {
        if let Some(module) = self.module_at_mut(base) {
            module.refcount = 0;
        }
    }
    pub fn set_module_attached(&mut self, base: u32, attached: bool) {
        if let Some(module) = self.module_at_mut(base) {
            module.attached = attached;
        }
    }
    pub fn link_satellite(&mut self, owner: u32, handle: u32) {
        if let Some(module) = self.module_handle_mut(owner) {
            module.satellites.push(handle);
        }
    }
    /// Preserve first-seen order across repeated name and ordinal imports.
    pub fn record_module_dependency(&mut self, base: u32, dependency: u32) {
        let module = self
            .module_at_mut(base)
            .expect("published module owns this import");
        if !module.dependencies.contains(&dependency) {
            module.dependencies.push(dependency);
        }
    }
    /// Promote a data file to an HLE resource provider without executing ROM code.
    pub fn activate_resource_provider(&mut self, handle: u32) {
        let module = self
            .module_handle_mut(handle)
            .expect("mapped resource provider");
        module.attached = true;
        module.image_entry = 0;
        self.image_metadata.datafiles.remove(&handle);
    }
}
