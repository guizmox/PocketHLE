//! Guest-owned terminated copies of length-prefixed image string resources.
use std::collections::{HashMap, HashSet};
pub(crate) fn validate(
    copies: &HashMap<u32, u32>,
    allocation: impl Fn(u32) -> Option<u32>,
    source: impl Fn(u32) -> bool,
) -> Result<(), String> {
    if copies.len() > 4096 {
        return Err("Saved resource string quota exceeded".into());
    }
    let mut pointers = HashSet::new();
    let mut total = 0u64;
    for (&resource, &copy) in copies {
        let size = allocation(copy).ok_or("Saved resource string has no heap owner")?;
        if resource == 0
            || resource & 1 != 0
            || !source(resource)
            || !pointers.insert(copy)
            || !(2..=131072).contains(&size)
            || size & 1 != 0
        {
            return Err("Invalid saved resource string owner or extent".into());
        }
        total += u64::from(size);
    }
    if total > 8388608 {
        return Err("Saved resource string extent exceeded".into());
    }
    Ok(())
}
