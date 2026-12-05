//! CE service metadata is shared, but every API-set reference is a real handle.
use super::*;
impl HandleTable {
    pub fn create_api_set(
        &mut self,
        name: [u8; 4],
        methods: Vec<u32>,
        signatures: Vec<u64>,
        signature_bits: u8,
    ) -> Result<u32, u32> {
        if !crate::ce_services::valid_api_set_name(&name)
            || methods.is_empty()
            || methods.len() > 256
            || methods.len() != signatures.len()
        {
            return Err(87);
        }
        let mut d = self.domain.lock().map_err(|_| 29u32)?;
        self.services.with(|s| {
            if signature_bits != s.api_set_signature_bits() {
                return Err(87);
            }
            if s.sets.len() >= 128 {
                return Err(8);
            }
            let handle = d.next;
            let next = handle.checked_add(1).ok_or(8u32)?;
            if d.entries.keys().any(|(_, h)| *h == handle) {
                return Err(8);
            }
            s.sets.insert(
                handle,
                crate::ce_services::ApiSet {
                    owner: self.pid,
                    name,
                    methods,
                    direct_methods: None,
                    error_handler: None,
                    signatures,
                    signature_bits,
                    id: None,
                },
            );
            d.next = next;
            d.entries
                .insert((self.pid, handle), Some(HandleObject::ApiSet(handle)));
            Ok(handle)
        })
    }
    pub fn register_api_set(&self, handle: u32, id: u32) -> Result<(), u32> {
        let d = self.domain.lock().map_err(|_| 29u32)?;
        let Some(Some(HandleObject::ApiSet(key))) = d.entries.get(&(self.pid, handle)) else {
            return Err(6);
        };
        self.services.with(|s| {
            let set = s
                .sets
                .get(key)
                .filter(|s| s.owner == self.pid)
                .ok_or(5u32)?;
            if !crate::ce_services::valid_api_set_id(id) {
                return Err(87);
            }
            if set.id == Some(id) {
                return Ok(());
            }
            if set.id.is_some() {
                return Err(87);
            }
            if s.sets
                .values()
                .any(|other| other.id == Some(id) || (other.id.is_some() && other.name == set.name))
            {
                return Err(183);
            }
            s.sets.get_mut(key).unwrap().id = Some(id);
            Ok(())
        })
    }
    pub fn query_api_set(&self, name: [u8; 4]) -> Result<Option<u32>, u32> {
        self.services.with(|s| {
            Ok(s.sets
                .values()
                .find(|s| s.name == name && s.id.is_some())
                .and_then(|s| s.id))
        })
    }
    pub fn api_set_provider(&self, id: u32) -> Result<Option<crate::ce_services::ApiSet>, u32> {
        self.services
            .with(|s| Ok(s.sets.values().find(|s| s.id == Some(id)).cloned()))
    }

    pub fn api_set_method_count(&self, handle: u32) -> Result<usize, u32> {
        self.with_owned_api_set(handle, |set| Ok(set.methods.len()))
    }

    pub fn register_direct_api_methods(&self, handle: u32, methods: Vec<u32>) -> Result<(), u32> {
        self.with_owned_api_set(handle, |set| {
            if methods.len() != set.methods.len() || methods.iter().any(|m| *m != 0 && *m < 0x1000)
            {
                return Err(87);
            }
            set.direct_methods = Some(methods);
            Ok(())
        })
    }

    pub fn set_api_error_handler(&self, handle: u32, handler: Option<u32>) -> Result<(), u32> {
        self.with_owned_api_set(handle, |set| {
            if handler.is_some_and(|entry| entry < 0x1000) {
                return Err(87);
            }
            set.error_handler = handler;
            Ok(())
        })
    }

    pub fn create_api_object(&mut self, handle: u32, data: u32) -> Result<u32, u32> {
        let Some(HandleObject::ApiSet(provider)) = self.get(handle) else {
            return Err(6);
        };
        self.with_owned_api_set(handle, |set| {
            if !set.id.is_some_and(|id| id & 0x8000_0000 != 0) {
                return Err(6);
            }
            Ok(())
        })?;
        let key = self.reserve().ok_or(8u32)?;
        self.bind(
            key,
            HandleObject::ApiObject {
                key,
                provider,
                data,
            },
        );
        Ok(key)
    }

    pub fn verify_api_object(&self, class: u32, handle: u32) -> Result<u32, u32> {
        let Some(HandleObject::ApiSet(expected)) = self.get(class) else {
            return Err(6);
        };
        let Some(HandleObject::ApiObject { provider, data, .. }) = self.get(handle) else {
            return Err(6);
        };
        if provider != expected {
            return Err(6);
        }
        self.with_owned_api_set(class, |_| Ok(data))
    }

    pub fn local_api_object_entry(
        &self,
        handle: u32,
        class: Option<u32>,
        method: usize,
    ) -> Result<Option<(Option<u32>, Option<u32>, u32)>, u32> {
        let Some(HandleObject::ApiObject { provider, data, .. }) = self.get(handle) else {
            return Ok(None);
        };
        self.services.with(|state| {
            Ok(state
                .sets
                .get(&provider)
                .filter(|set| {
                    set.owner == self.pid
                        && class.is_none_or(|class| set.id == Some(0x8000_0000 | class))
                })
                .map(|set| {
                    let entry = set.methods.get(method).copied().filter(|entry| *entry != 0);
                    (entry, set.error_handler, data)
                }))
        })
    }

    pub(crate) fn local_api_set_entry(
        &self,
        id: u32,
        method: usize,
    ) -> Result<Option<(Option<u32>, Option<u32>)>, u32> {
        self.services.with(|state| {
            Ok(state
                .sets
                .values()
                .find(|set| set.id == Some(id) && set.owner == self.pid)
                .map(|set| {
                    let entry = set.methods.get(method).copied().filter(|entry| *entry != 0);
                    (entry, set.error_handler)
                }))
        })
    }

    fn with_owned_api_set<T>(
        &self,
        handle: u32,
        apply: impl FnOnce(&mut crate::ce_services::ApiSet) -> Result<T, u32>,
    ) -> Result<T, u32> {
        let domain = self.domain.lock().map_err(|_| 29u32)?;
        let Some(Some(HandleObject::ApiSet(key))) = domain.entries.get(&(self.pid, handle)) else {
            return Err(6);
        };
        self.services.with(|state| {
            let set = state
                .sets
                .get_mut(key)
                .filter(|set| set.owner == self.pid)
                .ok_or(5u32)?;
            apply(set)
        })
    }
    pub fn validate_services(&self, s: &crate::ce_services::Snapshot) -> Result<(), String> {
        s.validate()?;
        let d = self.domain.lock().map_err(|_| "handle domain poisoned")?;
        if s.owners().any(|p| !d.active.contains(&p)) {
            return Err("CE service owner is not a live process".into());
        }
        for (key, _set) in s.api_sets() {
            if !d.entries.iter().any(|((pid, _), o)| {
                d.active.contains(pid)
                    && matches!(o, Some(HandleObject::ApiSet(provider) | HandleObject::ApiObject { provider, .. }) if *provider == key)
            }) {
                return Err("CE API provider has no owner handle".into());
            }
        }
        for object in d.entries.values().flatten() {
            let provider = match object {
                HandleObject::ApiSet(key) => s.sets.get(key),
                HandleObject::ApiObject { provider, .. } => s
                    .sets
                    .get(provider)
                    .filter(|set| set.id.is_some_and(|id| id & 0x8000_0000 != 0)),
                _ => continue,
            };
            if provider.is_none() {
                return Err("API-set handle has no provider".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_aliases_keep_metadata_until_last_close_but_never_outlive_owner() {
        let mut p = HandleTable::default();
        let h = p
            .create_api_set(*b"TEST", vec![0x10000], vec![0], 32)
            .unwrap();
        p.register_api_set(h, 55).unwrap();
        let (_, mut child) = p.new_child().unwrap();
        let a = child.duplicate(HandleObject::ApiSet(h)).unwrap();
        assert_eq!(child.register_api_set(a, 55), Err(5));
        assert_eq!(child.register_direct_api_methods(a, vec![0x20000]), Err(5));
        p.close(h).unwrap();
        assert_eq!(child.query_api_set(*b"TEST").unwrap(), Some(55));
        child.close(a).unwrap();
        assert_eq!(p.query_api_set(*b"TEST").unwrap(), None);
        let h = p
            .create_api_set(*b"TEST", vec![0x10000], vec![0], 32)
            .unwrap();
        p.register_api_set(h, 55).unwrap();
        let a = child.duplicate(HandleObject::ApiSet(h)).unwrap();
        p.set_exit(None, 0);
        assert_eq!(child.get(a), None);
        assert_eq!(child.query_api_set(*b"TEST").unwrap(), None);
    }
    #[test]
    fn provider_tables_restore_with_owned_handles_and_validate_before_adoption() {
        let mut p = HandleTable::default();
        p.services
            .configure_api_set_abi(crate::ce_services::ApiSetAbi::Ce6)
            .unwrap();
        let h = p
            .create_api_set(*b"TEST", vec![0x10000], vec![0x1234567887654321], 64)
            .unwrap();
        p.register_api_set(h, 55).unwrap();
        assert_eq!(p.register_direct_api_methods(h, vec![0x400]), Err(87));
        p.register_direct_api_methods(h, vec![0x20001]).unwrap();
        p.set_api_error_handler(h, Some(0x23001)).unwrap();
        let service = p.services.capture().unwrap();
        let handles = p.capture_snapshot().unwrap();
        let v = crate::vfs::Vfs::new();
        let out = handles
            .restore(&v, &crate::audio::AudioEngine::new())
            .unwrap();
        out.validate_services(&service).unwrap();
        out.services.restore(service).unwrap();
        let provider = out.api_set_provider(55).unwrap().unwrap();
        assert_eq!(
            out.local_api_set_entry(55, 0),
            Ok(Some((Some(0x10000), Some(0x23001))))
        );
        assert_eq!(
            out.local_api_set_entry(55, 1),
            Ok(Some((None, Some(0x23001))))
        );
        assert_eq!(provider.signature_bits, 64);
        assert_eq!(provider.signatures, [0x1234567887654321]);
        assert_eq!(
            provider.direct_methods.as_deref(),
            Some([0x20001].as_slice())
        );
    }

    #[test]
    fn ce6_handle_class_is_distinct_from_implicit_service_and_process_scoped() {
        let mut table = HandleTable::default();
        table
            .services
            .configure_api_set_abi(crate::ce_services::ApiSetAbi::Ce6)
            .unwrap();
        let class = table
            .create_api_set(*b"SOCK", vec![0x10000], vec![0], 64)
            .unwrap();
        let implicit = table
            .create_api_set(*b"NET\0", vec![0x20000], vec![0], 64)
            .unwrap();
        table.register_api_set(class, 0x8000_000b).unwrap();
        table.register_api_set(implicit, 11).unwrap();
        assert_eq!(
            table.local_api_set_entry(11, 0),
            Ok(Some((Some(0x20000), None)))
        );
        assert_eq!(
            table.local_api_set_entry(0x8000_000b, 0),
            Ok(Some((Some(0x10000), None)))
        );
        let (_, child) = table.new_child().unwrap();
        assert_eq!(child.local_api_set_entry(11, 0), Ok(None));
        table.services.capture().unwrap().validate().unwrap();
    }

    #[test]
    fn api_objects_retain_their_provider_and_are_independent_even_with_equal_data() {
        let mut table = HandleTable::default();
        table
            .services
            .configure_api_set_abi(crate::ce_services::ApiSetAbi::Ce6)
            .unwrap();
        let class = table
            .create_api_set(*b"SOCK", vec![0x10000], vec![0], 64)
            .unwrap();
        table.register_api_set(class, 0x8000_000b).unwrap();
        let first = table.create_api_object(class, 1).unwrap();
        let second = table.create_api_object(class, 1).unwrap();
        assert_ne!(table.get(first), table.get(second));
        let alias = table.duplicate(table.get(first).unwrap()).unwrap();
        assert_eq!(table.local_api_object_entry(first, Some(12), 0), Ok(None));
        assert_eq!(
            table.local_api_object_entry(alias, Some(11), 0),
            Ok(Some((Some(0x10000), None, 1)))
        );
        assert!(table.close(class).unwrap().1);
        assert!(!table.close(first).unwrap().1);
        assert!(table.close(alias).unwrap().1);
        assert!(table.api_set_provider(0x8000_000b).unwrap().is_some());
        assert!(table.close(second).unwrap().1);
        assert!(table.api_set_provider(0x8000_000b).unwrap().is_none());
    }

    #[test]
    fn legacy_handle_class_accepts_32_bit_signatures_and_rejects_foreign_objects() {
        let mut table = HandleTable::default();
        let class = table
            .create_api_set(*b"SOC\0", vec![0x10000], vec![0], 32)
            .unwrap();
        table.register_api_set(class, 0x8000_000b).unwrap();
        let handle = table.create_api_object(class, 0x1234).unwrap();
        let (_, mut child) = table.new_child().unwrap();
        let alias = child.duplicate(table.get(handle).unwrap()).unwrap();
        assert_eq!(child.local_api_object_entry(alias, Some(11), 0), Ok(None));
        assert_eq!(table.verify_api_object(class, handle), Ok(0x1234));
        assert_eq!(table.verify_api_object(class, class), Err(6));
        let foreign_class = child.duplicate(table.get(class).unwrap()).unwrap();
        assert_eq!(child.verify_api_object(foreign_class, alias), Err(5));
        assert_eq!(
            table.local_api_object_entry(handle, Some(11), 0),
            Ok(Some((Some(0x10000), None, 0x1234))),
        );
        table.services.capture().unwrap().validate().unwrap();
    }

    #[test]
    fn padded_provider_name_remains_queryable_after_restore() {
        let mut table = HandleTable::default();
        let name = *b"AFD\0";
        assert_eq!(
            table.create_api_set(*b"A\0FD", vec![0x10000], vec![0], 32),
            Err(87),
        );
        let handle = table
            .create_api_set(name, vec![0x10000], vec![0], 32)
            .unwrap();
        table.register_api_set(handle, 10).unwrap();
        let services = table.services.capture().unwrap();
        let restored = table
            .capture_snapshot()
            .unwrap()
            .restore(&crate::vfs::Vfs::new(), &crate::audio::AudioEngine::new())
            .unwrap();
        restored.validate_services(&services).unwrap();
        restored.services.restore(services).unwrap();
        assert_eq!(restored.query_api_set(name).unwrap(), Some(10));
        assert_eq!(restored.query_api_set(*b"AFD ").unwrap(), None);
    }

    #[test]
    fn poisoned_provider_metadata_cannot_report_successful_close_or_consume_the_handle() {
        let mut p = HandleTable::default();
        let h = p
            .create_api_set(*b"TEST", vec![0x10000], vec![0], 32)
            .unwrap();
        let context = p.services.clone();
        assert!(std::thread::spawn(move || {
            let _: Result<(), u32> = context.with(|_| panic!("probe"));
        })
        .join()
        .is_err());
        assert_eq!(p.close_checked(h), Err(29));
        assert_eq!(p.get(h), Some(HandleObject::ApiSet(h)));
    }
}
