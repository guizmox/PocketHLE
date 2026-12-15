//! List<T> returns a value cursor. ArrayList returns a shared IEnumerator object.
use super::{Fault, Machine, Object, Value};
impl Machine {
    // Keep callbacks outside any borrow of the list. A failed comparison or
    // reentrant mutation must never publish a partially sorted permutation.
    pub(crate) fn sort_list<'image>(
        &mut self,
        environment: &mut impl super::Environment<'image>,
        depth: usize,
        list: usize,
        comparer: Value,
        method: u32,
    ) -> Result<(), Fault> {
        let Some(Some(Object::List { items, revision })) = self.objects.get(list) else {
            return Err(Fault::Reference);
        };
        let before = *revision;
        let n = items.len();
        if n > 65536 {
            return Err(Fault::Budget);
        }
        self.charge(n * 2)?;
        let Some(Some(Object::List { items, .. })) = self.objects.get(list) else {
            return Err(Fault::Reference);
        };
        let mut source = Vec::new();
        let mut scratch = Vec::new();
        source.try_reserve_exact(n).map_err(|_| Fault::Budget)?;
        scratch.try_reserve_exact(n).map_err(|_| Fault::Budget)?;
        source.extend_from_slice(items);
        scratch.resize(n, Value::Null);
        let mut width = 1;
        while width < n {
            for (input, output) in source.chunks(width * 2).zip(scratch.chunks_mut(width * 2)) {
                let (mut a, mut b) = input.split_at(width.min(input.len()));
                for dst in output {
                    let take_left = match (a.first(), b.first()) {
                        (None, _) => false,
                        (_, None) => true,
                        (Some(x), Some(y)) => {
                            let Some(Value::Int(order)) =
                                self.invoke(environment, method, &[comparer, *x, *y], depth + 1)?
                            else {
                                return Err(Fault::InvalidSignature);
                            };
                            order <= 0
                        }
                    };
                    let run = if take_left { &mut a } else { &mut b };
                    *dst = run[0];
                    *run = &run[1..];
                }
            }
            std::mem::swap(&mut source, &mut scratch);
            width *= 2;
        }
        let Some(Some(Object::List { items, revision })) = self.objects.get_mut(list) else {
            return Err(Fault::Reference);
        };
        if *revision != before {
            return Err(Fault::InvalidOperation);
        }
        *items = source;
        *revision = revision.wrapping_add(1);
        Ok(())
    }
    pub(crate) fn list_remove(
        &mut self,
        list: Value,
        value: Value,
        default: impl Fn(u32) -> Value,
        string: impl Fn(Value) -> Option<String>,
    ) -> Result<bool, Fault> {
        let Value::Reference(id) = list else {
            return Err(Fault::Reference);
        };
        let Some(Some(Object::List { items, .. })) = self.objects.get(id) else {
            return Err(Fault::Reference);
        };
        let mut equality = super::records::Equality {
            objects: &self.objects,
            remaining: &mut self.remaining,
            default: &default,
            string: &string,
        };
        for (index, &item) in items.iter().enumerate() {
            if equality.equal(item, value, 0)? {
                let Some(Object::List { items, revision }) = &mut self.objects[id] else {
                    return Err(Fault::Reference);
                };
                items.remove(index);
                *revision = revision.wrapping_add(1);
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn list(&mut self, name: &str, args: &[Value]) -> Option<Result<Option<Value>, Fault>> {
        self.list_call(name, args, false)
    }

    pub(crate) fn array_list(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        self.list_call(name, args, true)
            .ok_or(Fault::InvalidSignature)?
    }

    fn list_call(
        &mut self,
        name: &str,
        args: &[Value],
        array_list: bool,
    ) -> Option<Result<Option<Value>, Fault>> {
        let [Value::Reference(id), values @ ..] = args else {
            return None;
        };
        Some((|| {
            let object = self
                .objects
                .get_mut(*id)
                .and_then(Option::as_mut)
                .ok_or(Fault::Reference)?;
            if name == ".ctor" && values.is_empty() && matches!(object, Object::Instance { .. }) {
                *object = Object::List {
                    items: Vec::new(),
                    revision: 0,
                };
                return Ok(None);
            }
            let Object::List { items, revision } = object else {
                return Err(Fault::Reference);
            };
            match (name, values) {
                ("Add", [value]) => {
                    if items.len() >= 1_048_576 {
                        return Err(Fault::ArrayLength);
                    }
                    items.try_reserve(1).map_err(|_| Fault::Budget)?;
                    items.push(*value);
                    *revision = revision.wrapping_add(1);
                    Ok(array_list.then_some(Value::Int(items.len() as i32 - 1)))
                }
                ("Clear", []) => {
                    items.clear();
                    *revision = revision.wrapping_add(1);
                    Ok(None)
                }
                ("RemoveAt", [Value::Int(i)]) if array_list => {
                    let index = *i as usize;
                    if index >= items.len() {
                        return Err(Fault::ArgumentOutOfRange);
                    }
                    items.remove(index);
                    *revision = revision.wrapping_add(1);
                    Ok(None)
                }
                ("set_Item", [Value::Int(i), value]) if array_list => {
                    *items
                        .get_mut(*i as usize)
                        .ok_or(Fault::ArgumentOutOfRange)? = *value;
                    *revision = revision.wrapping_add(1);
                    Ok(None)
                }
                ("get_Count", []) => Ok(Some(Value::Int(items.len() as i32))),
                ("get_Item", [Value::Int(index)]) => items
                    .get(*index as usize)
                    .copied()
                    .map(Some)
                    .ok_or(if array_list {
                        Fault::ArgumentOutOfRange
                    } else {
                        Fault::ManagedException
                    }),
                ("GetEnumerator", []) => {
                    let list = *id;
                    let revision = *revision;
                    let cursor = if array_list {
                        self.allocate(Object::ArrayListEnumerator {
                            list,
                            revision,
                            position: 0,
                        })?
                    } else {
                        Value::ListEnumerator {
                            list,
                            revision,
                            position: 0,
                        }
                    };
                    Ok(Some(cursor))
                }
                _ => Err(Fault::InvalidSignature),
            }
        })())
    }

    pub(crate) fn array_list_cursor(&self, value: Value) -> Option<Value> {
        let Value::Reference(id) = value else {
            return None;
        };
        let Object::ArrayListEnumerator {
            list,
            revision,
            position,
        } = *self.objects.get(id)?.as_ref()?
        else {
            return None;
        };
        Some(Value::ListEnumerator {
            list,
            revision,
            position,
        })
    }

    pub fn list_enumerator(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> Option<Result<Option<Value>, Fault>> {
        let [value] = args else { return None };
        let shared = self.array_list_cursor(*value);
        let Value::ListEnumerator {
            list,
            revision,
            position,
        } = shared
            .or_else(|| self.read_address(*value))
            .unwrap_or(*value)
        else {
            return None;
        };
        let Some(Object::List {
            items,
            revision: current,
        }) = self.objects.get(list)?.as_ref()
        else {
            return Some(Err(Fault::Reference));
        };
        let invalid = if shared.is_some() {
            Fault::InvalidOperation
        } else {
            Fault::ManagedException
        };
        if revision != *current {
            return Some(Err(invalid));
        }
        match name {
            "get_Current" => Some(
                position
                    .checked_sub(1)
                    .and_then(|i| items.get(i))
                    .copied()
                    .map(Some)
                    .ok_or(invalid),
            ),
            "MoveNext" => {
                let more = position < items.len();
                let next = if more { position + 1 } else { items.len() + 1 };
                let result = if let (Some(_), Value::Reference(id)) = (shared, *value) {
                    self.objects[id] = Some(Object::ArrayListEnumerator {
                        list,
                        revision,
                        position: next,
                    });
                    Ok(())
                } else {
                    self.write_address(
                        *value,
                        Value::ListEnumerator {
                            list,
                            revision,
                            position: next,
                        },
                    )
                };
                Some(result.map(|()| Some(Value::Int(i32::from(more)))))
            }
            "Dispose" if shared.is_none() => Some(Ok(None)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{Int, Reference};

    #[test]
    fn array_list_cursor_aliases_survive_collection_and_restore() {
        let mut m = Machine::new(100);
        let list = Reference(m.service_identity().unwrap());
        m.array_list(".ctor", &[list]).unwrap();
        for i in 0..3 {
            assert_eq!(m.array_list("Add", &[list, Int(i + 10)]), Ok(Some(Int(i))));
        }
        let cursor = m.array_list("GetEnumerator", &[list]).unwrap().unwrap();
        let alias = cursor;
        assert_eq!(
            m.list_enumerator("MoveNext", &[cursor]),
            Some(Ok(Some(Int(1))))
        );
        m.collect([cursor], |_, _| {});
        let mut restored = m.checkpoint().unwrap().restore().unwrap();
        assert_eq!(
            restored.list_enumerator("get_Current", &[alias]),
            Some(Ok(Some(Int(10))))
        );
        assert_eq!(
            restored.array_list("RemoveAt", &[list, Int(-1)]),
            Err(Fault::ArgumentOutOfRange)
        );
        assert_eq!(
            restored.list_enumerator("MoveNext", &[alias]),
            Some(Ok(Some(Int(1))))
        );
        assert_eq!(
            restored.list_enumerator("get_Current", &[cursor]),
            Some(Ok(Some(Int(11))))
        );
        restored.array_list("RemoveAt", &[list, Int(0)]).unwrap();
        assert_eq!(
            restored.list_enumerator("MoveNext", &[cursor]),
            Some(Err(Fault::InvalidOperation))
        );
        restored.collect([], |_, _| {});
        assert_eq!(restored.object_count(), 0);
    }
}
