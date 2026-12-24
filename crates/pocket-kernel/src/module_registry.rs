//! Published guest modules. Only the kernel may mutate resident DLLs.
//! Handles identify public resources, bases identify loader callbacks.
use crate::{KernelError, KernelState, LoadedModule, ModuleSlots};
/// The rollback token is consumed together with the set of new mappings.
pub struct ModuleCheckpoint(ModuleSlots);

impl KernelState {
    pub fn loaded_modules(&self) -> &[LoadedModule] {
        &self.modules
    }

    pub fn module_slots(&self) -> &ModuleSlots {
        &self.module_slots
    }
    pub fn module_checkpoint(&self) -> ModuleCheckpoint {
        ModuleCheckpoint(self.module_slots.clone())
    }
    pub fn rollback_modules(
        &mut self,
        cpu: &mut dyn pocket_cpu::Cpu,
        checkpoint: ModuleCheckpoint,
        new: &[u32],
    ) -> Result<(), KernelError> {
        for base in new.iter().rev() {
            self.unload_runtime_module(cpu, *base)?;
        }
        self.module_slots = checkpoint.0;
        Ok(())
    }
    /// Validate before touching guest memory. Repeat the check at publication
    /// so an old reservation cannot replace a live image or consume a slot.
    pub fn check_module_identity(&self, base: u32, handle: u32) -> Result<(), KernelError> {
        if self
            .modules
            .iter()
            .any(|m| m.base == base || m.handle == handle)
        {
            return Err(KernelError::Loader(format!(
                "duplicate DLL base {base:#x} or handle {handle:#x}"
            )));
        }
        Ok(())
    }
    pub fn publish_mapping(&mut self, slot: u32, module: LoadedModule) -> Result<(), KernelError> {
        self.check_module_identity(module.base, module.handle)?;
        if !self.module_slots.commit(slot) {
            return Err(KernelError::Loader("stale DLL mapping plan".into()));
        }
        self.modules.push(module);
        Ok(())
    }
    /// Fixtures can model system modules that do not occupy runtime slots.
    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_module(&mut self, module: LoadedModule) {
        self.check_module_identity(module.base, module.handle)
            .expect("unique fixture module");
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
