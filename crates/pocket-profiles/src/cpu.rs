//! ARM throughput coefficients and guest processor identity. Validate the
//! private Unicorn bounds before publishing a model to an emulation thread.
use serde::{Deserialize, Serialize};

/// Descriptive WinCE PROCESSOR_INFO fields. The guest ISA is selected by
/// the executable and CPU backend, independently of this metadata.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: String,
    pub vendor: String,
    pub core: String,
    pub revision: u16,
    #[serde(default = "strongarm_type")]
    pub processor_type: u32,
    #[serde(default)]
    pub silicon_revision: u16,
    #[serde(default)]
    pub catalog: String,
}

fn strongarm_type() -> u32 {
    2577 // WinCE PROCESSOR_STRONGARM
}

impl Default for Identity {
    fn default() -> Self {
        Self {
            name: "ARM".into(),
            vendor: String::new(),
            core: "ARM".into(),
            revision: 5,
            processor_type: strongarm_type(),
            silicon_revision: 0,
            catalog: String::new(),
        }
    }
}

impl Identity {
    /// Each fixed UTF-16 field reserves its last code unit for the terminator.
    pub fn validate(&self) -> Result<(), String> {
        for (field, text, limit) in [
            ("name", self.name.as_str(), 39),
            ("core", self.core.as_str(), 39),
            ("vendor", self.vendor.as_str(), 99),
            ("catalog", self.catalog.as_str(), 99),
        ] {
            if matches!(field, "vendor" | "catalog") && text.is_empty() {
                continue;
            }
            if text.trim().is_empty()
                || text.chars().any(char::is_control)
                || text.encode_utf16().count() > limit
            {
                return Err(format!(
                    "CPU identity.{field} must be a single line of 1–{limit} UTF-16 units"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MathCosts {
    pub transcendental: u16,
    pub single_sqrt: u16,
    pub single_divide: u16,
    pub double_arithmetic: u16,
    pub double_divide: u16,
    pub integer_divide: u16,
    pub signed_divide64: u16,
    pub unsigned_divide64: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DataCache {
    pub line_bytes: u32,
    pub sets: u32,
    pub ways: u32,
    pub random_replace: bool,
    pub write_slots: u32,
    pub multi_setup: u32,
    pub measured_miss_cycles: Option<(u32, u32)>,
    pub word_cycles: Option<u32>,
    pub page_switch_cycles: u32,
    pub mixed_pair_cycles: u32,
    pub window_cycles: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub identity: Identity,
    pub mhz: u32,
    pub units_per_cycle: u32,
    // These four JIT weights are in units, all other costs are in cycles.
    pub block: u8,
    pub instruction: u8,
    pub divide_extra: u8,
    pub float_extra: u8,
    // F32 add/sub, multiply, integer and precision conversion, compare.
    pub single_ops: [u8; 5],
    pub fill_mb_s: u32,
    pub copy_mb_s: u32,
    pub cache: DataCache,
    #[serde(default)]
    pub math: MathCosts,
}

impl Model {
    /// Scheduler quantum, shared by validation and the private JIT budget.
    pub const SLICE_US: u32 = 500;

    /// Fixed-point cache penalties. Measured values take priority over bulk estimates.
    pub fn miss_units(&self) -> Option<(u32, u32)> {
        if let Some((line, page)) = self.cache.measured_miss_cycles {
            return Some((
                line.checked_mul(self.units_per_cycle)?,
                page.checked_mul(self.units_per_cycle)?,
            ));
        }
        // One refill costs half a line copy. A page miss costs two refills.
        let bytes = u64::from(self.cache.line_bytes / 2);
        if self.copy_mb_s == 0 {
            return None;
        }
        let work = bytes * u64::from(self.mhz.checked_mul(self.units_per_cycle)?);
        let line = u32::try_from(work.div_ceil(u64::from(self.copy_mb_s))).ok()?;
        Some((line, line.checked_mul(2)?))
    }

    pub fn units_per_us(&self) -> u32 {
        self.mhz * self.units_per_cycle
    }

    pub fn validate(&self) -> Result<(), String> {
        self.identity.validate()?;
        if self.instruction == 0 || self.copy_mb_s == 0 || self.fill_mb_s == 0 {
            return Err("instruction, copy_mb_s and fill_mb_s must be positive".into());
        }
        let scale = self.units_per_cycle;
        if self.mhz == 0 || scale == 0 || self.mhz > u32::MAX / Self::SLICE_US / scale {
            return Err("mhz and units_per_cycle must yield a nonzero 32-bit slice budget".into());
        }
        let math = &self.math;
        let vfp = [
            math.single_divide,
            math.double_arithmetic,
            math.double_divide,
        ];
        if vfp.into_iter().any(|c| u32::from(c) > 1023 / scale) {
            return Err("scaled VFP divide and double arithmetic weights must fit 10 bits".into());
        }
        if self.single_ops.iter().any(|&c| u32::from(c) > 255 / scale) {
            return Err("scaled single_ops weights must fit 8 bits".into());
        }
        let c = &self.cache;
        // A buffered burst must fit in one line and a line in one guest page.
        if !c.line_bytes.is_power_of_two() || !(16..=4096).contains(&c.line_bytes) {
            return Err("cache.line_bytes must be a power of two from 16 to 4096".into());
        }
        // Match arm_memory_config and the fixed-size tag and write queues.
        if !c.sets.is_power_of_two()
            || c.sets > 32
            || !(1..=64).contains(&c.ways)
            || c.sets * c.ways > 1024
            || c.multi_setup > 2
            || c.write_slots > 8
        {
            return Err("invalid cache geometry, multi_setup or write_slots".into());
        }
        if c.word_cycles == Some(0) || (c.word_cycles.is_some() && c.write_slots == 0) {
            return Err("word_cycles requires a positive cost and a buffered write queue".into());
        }
        if (c.mixed_pair_cycles == 0) != (c.window_cycles == 0) {
            return Err(
                "window_cycles and mixed_pair_cycles must both be zero or both positive".into(),
            );
        }
        if self.miss_units().is_none()
            || [
                c.word_cycles.unwrap_or_default(),
                c.page_switch_cycles,
                c.mixed_pair_cycles,
                c.window_cycles,
            ]
            .into_iter()
            .any(|v| v > u32::MAX / scale)
        {
            return Err("scaled cache weights must fit 32 bits".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_fits_utf16_fields_without_truncating_surrogates() {
        let mut identity = Identity {
            name: format!("{}x", "🦀".repeat(19)),
            vendor: "v".repeat(99),
            core: "c".repeat(39),
            revision: u16::MAX,
            ..Identity::default()
        };
        identity.validate().unwrap();
        for field in [&mut identity.name, &mut identity.core, &mut identity.vendor] {
            field.push('x');
        }
        let base = crate::catalog().cpu("sa1110").unwrap();
        for change in [
            Identity {
                name: identity.name,
                ..base.identity.clone()
            },
            Identity {
                vendor: identity.vendor,
                ..base.identity.clone()
            },
            Identity {
                core: identity.core,
                ..base.identity.clone()
            },
            Identity {
                name: "x\0y".into(),
                ..base.identity.clone()
            },
            Identity {
                vendor: "  ".into(),
                ..base.identity.clone()
            },
            Identity {
                core: "".into(),
                ..base.identity.clone()
            },
        ] {
            assert!(change.validate().is_err());
        }
        Identity {
            vendor: String::new(),
            ..base.identity.clone()
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn estimated_miss_costs_must_fit_the_jit_even_for_page_sized_lines() {
        let mut cpu = crate::catalog().cpu("sa1110").unwrap().clone();
        cpu.cache.line_bytes = 4096;
        cpu.mhz = 300_000;
        cpu.copy_mb_s = 1;
        assert!(cpu.validate().is_err()); // Refill fits, twice the refill does not.
        cpu.cache.measured_miss_cycles = Some((11, 42));
        cpu.validate().unwrap();
        assert_eq!(cpu.miss_units(), Some((44, 168)));
    }

    #[test]
    fn reject_invalid_jit_lanes_and_memory_descriptors() {
        let original = crate::catalog().cpu("gizmondo").unwrap();
        let invalid: &[fn(&mut Model)] = &[
            |v| v.mhz = 0,
            |v| v.units_per_cycle = 0,
            |v| v.mhz = u32::MAX,
            |v| v.instruction = 0,
            |v| v.fill_mb_s = 0,
            |v| v.copy_mb_s = 0,
            |v| v.single_ops[0] = 128,
            |v| v.math.double_divide = 512,
            |v| v.cache.line_bytes = 0,
            |v| v.cache.line_bytes = 8,
            |v| v.cache.line_bytes = 48,
            |v| v.cache.line_bytes = 8192,
            |v| v.cache.sets = 0,
            |v| v.cache.sets = 3,
            |v| v.cache.sets = 32, // 32 sets × 64 ways exceeds the 1024 tags
            |v| v.cache.ways = 0,
            |v| v.cache.write_slots = 9,
            |v| v.cache.multi_setup = 3,
            |v| v.cache.page_switch_cycles = u32::MAX,
            |v| v.cache.word_cycles = Some(0),
            |v| v.cache.window_cycles = 100,
        ];
        for mutate in invalid {
            let mut model = original.clone();
            mutate(&mut model);
            assert!(model.validate().is_err(), "{model:?}");
        }
    }
}
