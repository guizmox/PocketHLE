use super::*;
#[derive(Default)]
pub(in crate::app) struct ImportQueue {
    names: std::collections::VecDeque<(String, String)>,
    pending: Option<PreparedImport>,
    setups: std::collections::VecDeque<pocket_library::import_setup::Platform>,
    current_setup: Option<import_setup_ui::ImportSetupDraft>,
    options: std::collections::VecDeque<(String, pocket_library::gpu_profile::ImportAdvice)>,
    updating: bool,
    demo: Option<(String, String)>,
}
impl ImportQueue {
    pub(in crate::app) fn review(&mut self, pending: PreparedImport) {
        self.pending = Some(pending);
    }
    pub(in crate::app) fn pending(&self) -> Option<&PreparedImport> {
        self.pending.as_ref()
    }
    pub(in crate::app) fn selection(&mut self) -> Option<&mut PreparedImport> {
        self.pending.as_mut()
    }
    pub(in crate::app) fn cancel(&mut self) {
        self.pending = None;
    }
    pub(in crate::app) fn take_review(&mut self) -> Option<PreparedImport> {
        self.pending.take()
    }
    pub(in crate::app) fn begin_commit(&mut self, updates: bool) -> Option<PreparedImport> {
        let pending = self.pending.take()?;
        self.updating = updates;
        Some(pending)
    }
    pub(in crate::app) fn complete(&mut self, games: ImportedGames) -> (Vec<GameEntry>, bool) {
        self.setups.extend(games.first_import_setups);
        self.options.extend(games.pocketpc_import_options);
        (games.entries, std::mem::take(&mut self.updating))
    }
    pub(in crate::app) fn commit_failed(&mut self) {
        self.updating = false;
    }
    pub(in crate::app) fn queue_names(&mut self, entries: &[GameEntry]) {
        self.names.extend(
            entries
                .iter()
                .map(|e| (e.id.clone(), e.display_name.clone())),
        );
    }
    pub(in crate::app) fn next_name(&mut self) -> Option<(String, String, bool)> {
        self.names.pop_front().map(|(id, name)| (id, name, true))
    }
    pub(in crate::app) fn next_setup(
        &mut self,
        config: &LauncherConfig,
    ) -> Option<import_setup_ui::ImportSetupDraft> {
        use pocket_library::import_setup::Platform;
        self.current_setup.take().or_else(|| {
            let kind = loop {
                let next = self.setups.pop_front()?;
                if matches!(next, Platform::Gizmondo | Platform::WindowsCe)
                    && !config.first_import_setup.contains(next)
                {
                    break next;
                }
            };
            Some(import_setup_ui::ImportSetupDraft::new(config, kind))
        })
    }
    pub(in crate::app) fn setup_active(&self) -> bool {
        self.current_setup.is_some()
    }
    pub(in crate::app) fn setup_mut(&mut self) -> Option<&mut import_setup_ui::ImportSetupDraft> {
        self.current_setup.as_mut()
    }
    pub(in crate::app) fn defer_setup(&mut self, draft: import_setup_ui::ImportSetupDraft) {
        self.current_setup = Some(draft);
    }
    pub(in crate::app) fn offer_demo(&mut self, id: String, name: String) {
        self.demo = Some((id, name));
    }
    pub(in crate::app) fn dismiss_demo(&mut self) {
        self.demo = None;
    }
    pub(in crate::app) fn demo(&self) -> Option<&(String, String)> {
        self.demo.as_ref()
    }
    pub(in crate::app) fn offer_options(
        &mut self,
        id: String,
        advice: pocket_library::gpu_profile::ImportAdvice,
    ) {
        self.options.push_back((id, advice));
    }
    pub(in crate::app) fn options(
        &self,
    ) -> Option<&(String, pocket_library::gpu_profile::ImportAdvice)> {
        self.options.front()
    }
    pub(in crate::app) fn dismiss_options(&mut self) {
        self.options.pop_front();
    }
}
#[test]
fn post_import_prompts_preserve_order_and_skip_unsupported_setups() {
    use pocket_library::import_setup::Platform;
    let mut queue = ImportQueue::default();
    let config = LauncherConfig::default();
    assert!(queue.begin_commit(true).is_none());
    let (_, updated) = queue.complete(ImportedGames {
        entries: vec![],
        first_import_setups: vec![Platform::PocketPc, Platform::WindowsCe],
        pocketpc_import_options: vec![],
    });
    assert!(!updated);
    let setup = queue.next_setup(&config).unwrap();
    queue.defer_setup(setup);
    assert!(queue.setup_active());
    assert!(queue.next_setup(&config).is_some());
    assert!(queue.next_setup(&config).is_none());
}
