//! Mutable managed text is owned by the heap. ToString returns an independent copy.
use super::{Fault, Machine, Object, Value};

const MAX_BUILDER_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn total_bytes(objects: &[Option<Object>]) -> Result<usize, String> {
    let mut total = 0usize;
    for object in objects.iter().flatten() {
        if let Object::StringBuilder(text) = object {
            total = total
                .checked_add(text.len())
                .filter(|n| *n <= MAX_BUILDER_BYTES)
                .ok_or("Managed text builder quota exceeded")?;
        }
    }
    Ok(total)
}

impl Machine {
    pub(crate) fn new_builder(&mut self, owner: Value) -> Result<(), Fault> {
        let Value::Reference(id) = owner else {
            return Err(Fault::Reference);
        };
        let slot = self.objects.get_mut(id).ok_or(Fault::Reference)?;
        if !matches!(slot, Some(Object::Instance { fields, .. }) if fields.is_empty()) {
            return Err(Fault::Reference);
        }
        *slot = Some(Object::StringBuilder(String::new()));
        Ok(())
    }

    pub(crate) fn append_builder(&mut self, owner: Value, text: &str) -> Result<(), Fault> {
        let Value::Reference(id) = owner else {
            return Err(Fault::Reference);
        };
        if text.len() > MAX_BUILDER_BYTES - self.builder_bytes {
            return Err(Fault::Budget);
        }
        self.charge(text.len())?;
        let Some(Some(Object::StringBuilder(out))) = self.objects.get_mut(id) else {
            return Err(Fault::Reference);
        };
        out.try_reserve(text.len()).map_err(|_| Fault::Budget)?;
        out.push_str(text);
        self.builder_bytes += text.len();
        Ok(())
    }

    pub(crate) fn builder_text(&mut self, owner: Value) -> Result<String, Fault> {
        let Value::Reference(id) = owner else {
            return Err(Fault::Reference);
        };
        let Some(Some(Object::StringBuilder(text))) = self.objects.get(id) else {
            return Err(Fault::Reference);
        };
        self.remaining = self
            .remaining
            .checked_sub(text.len())
            .ok_or(Fault::Budget)?;
        let mut copy = String::new();
        copy.try_reserve_exact(text.len())
            .map_err(|_| Fault::Budget)?;
        copy.push_str(text);
        Ok(copy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builder_aliases_survive_restore_without_mutating_previous_strings() {
        let mut m = Machine::new(100);
        let id = Value::Reference(m.service_identity().unwrap());
        m.new_builder(id).unwrap();
        m.append_builder(id, "Zoë").unwrap();
        let first = m.builder_text(id).unwrap();
        m.collect([id], |_, _| {});
        let mut bytes = Vec::new();
        pocket_snapshot::write_value(&mut bytes, &m.checkpoint().unwrap()).unwrap();
        let saved: super::super::MachineSnapshot =
            pocket_snapshot::read_value(&bytes[..], 1024).unwrap();
        let mut m = saved.restore().unwrap();
        assert_eq!(m.builder_bytes, first.len());
        assert_eq!(m.append_builder(id, "!"), Err(Fault::Budget));
        m.reset_budget(100);
        assert_eq!(m.builder_text(id).unwrap(), "Zoë");
        m.append_builder(id, "!").unwrap();
        assert_eq!(m.builder_text(id).unwrap(), "Zoë!");
        assert_eq!(first, "Zoë");
        m.collect([], |_, _| {});
        assert_eq!(m.builder_bytes, 0);
        assert_eq!(m.builder_text(id), Err(Fault::Reference));
    }
}
