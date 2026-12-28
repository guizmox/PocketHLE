//! GLES throughput and submission costs. Driver capabilities stay in the renderer.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Compatibility {
    Generic,
    Intel2700G,
    GoForce5500,
    GoForce4500,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: String,
    pub vendor: String,
    #[serde(default)]
    pub vendor_id: u32,
    #[serde(default)]
    pub device_id: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Pipeline {
    #[default]
    Overlap,
    Serial,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub identity: Identity,
    pub compatibility: Compatibility,
    #[serde(default)]
    pub pipeline: Pipeline,
    pub triangles_per_second: u32,
    pub pixels_per_second: u32,
    pub strip_triangles_per_second: Option<u32>,
    pub indexed_triangles_per_second: Option<u32>,
    pub float_triangles_per_second: Option<u32>,
    pub one_light_triangles_per_second: Option<u32>,
    pub multi_light_triangles_per_second: Option<u32>,
    pub blended_pixels_per_second: Option<u32>,
    pub upload_kib_per_second: Option<u32>,
    pub dxt1_kib_per_second: Option<u32>,
    #[serde(default)]
    pub draw_us: u32,
    #[serde(default)]
    pub texture_switch_us: u32,
    /// Pixel count of the reference workload for clear and extra texture costs.
    #[serde(default)]
    pub reference_pixels: u32,
    #[serde(default)]
    pub clear_us: u32,
    #[serde(default)]
    pub extra_texture_us: u32,
    #[serde(default)]
    pub sync_to_lcd: bool,
}

impl Model {
    pub fn validate(&self) -> Result<(), String> {
        // GL strings are ASCII. D3DM reserves one of 512 WCHARs for NUL.
        for (field, text) in [
            ("name", &self.identity.name),
            ("vendor", &self.identity.vendor),
        ] {
            if text.trim().is_empty()
                || text.len() > 511
                || !text.bytes().all(|c| (b' '..=b'~').contains(&c))
            {
                return Err(format!(
                    "GPU identity.{field} must contain 1–511 printable ASCII characters"
                ));
            }
        }
        if self.triangles_per_second == 0
            || self.pixels_per_second == 0
            || [
                self.strip_triangles_per_second,
                self.indexed_triangles_per_second,
                self.float_triangles_per_second,
                self.one_light_triangles_per_second,
                self.multi_light_triangles_per_second,
                self.blended_pixels_per_second,
                self.upload_kib_per_second,
                self.dxt1_kib_per_second,
            ]
            .contains(&Some(0))
        {
            return Err("GPU rates must be positive. Omit unmeasured rates.".into());
        }
        if self.reference_pixels == 0 && (self.clear_us != 0 || self.extra_texture_us != 0) {
            return Err("clear_us and extra_texture_us require a positive reference_pixels".into());
        }
        if self.sync_to_lcd && self.compatibility != Compatibility::GoForce4500 {
            return Err("sync_to_lcd requires the Gizmondo driver".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_gpu_identity_does_not_select_driver_extensions() {
        let mut model = crate::catalog().gpu("intel2700g").unwrap().clone();
        model.compatibility = Compatibility::Generic;
        model.identity.name = "NVIDIA GoForce 5500".into();
        model.identity.vendor = "v".repeat(511);
        model.validate().unwrap();
        assert_eq!(model.compatibility, Compatibility::Generic);
        for bad in ["", " ", "name\0", "é", "line\nbreak", &"x".repeat(512)] {
            model.identity.name = bad.into();
            assert!(model.validate().is_err());
        }
    }

    #[test]
    fn gpu_costs_require_valid_denominators_and_compatible_sync() {
        let base = crate::catalog().gpu("intel2700g").unwrap();
        let mut model = base.clone();
        model.upload_kib_per_second = Some(0);
        assert!(model.validate().is_err());
        model.upload_kib_per_second = None;
        model.extra_texture_us = 5;
        assert!(model.validate().is_err());
        model.reference_pixels = 64;
        model.validate().unwrap();
        model.sync_to_lcd = true;
        assert!(model.validate().is_err());
        model.compatibility = Compatibility::GoForce4500;
        model.validate().unwrap();
    }
}
