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
        if name.contains(&0)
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
            if id & 0x80000000 != 0 {
                return Err(50);
            }
            if !(1..128).contains(&id) {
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
    pub fn validate_services(&self, s: &crate::ce_services::Snapshot) -> Result<(), String> {
        s.validate()?;
        let d = self.domain.lock().map_err(|_| "handle domain poisoned")?;
        if s.owners().any(|p| !d.active.contains(&p)) {
            return Err("CE service owner is not a live process".into());
        }
        for (key, _set) in s.api_sets() {
            if !d.entries.iter().any(|((pid, _), o)| {
                d.active.contains(pid) && *o == Some(HandleObject::ApiSet(key))
            }) {
                return Err("CE API provider has no owner handle".into());
            }
        }
        for object in d.entries.values().flatten() {
            if let HandleObject::ApiSet(key) = object {
                if !s.sets.contains_key(key) {
                    return Err("API-set handle has no provider".into());
                }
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
        let service = p.services.capture().unwrap();
        let handles = p.capture_snapshot().unwrap();
        let v = crate::vfs::Vfs::new();
        let out = handles
            .restore(&v, &crate::audio::AudioEngine::new())
            .unwrap();
        out.validate_services(&service).unwrap();
        out.services.restore(service).unwrap();
        let provider = out.api_set_provider(55).unwrap().unwrap();
        assert_eq!(provider.signature_bits, 64);
        assert_eq!(provider.signatures, [0x1234567887654321]);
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
