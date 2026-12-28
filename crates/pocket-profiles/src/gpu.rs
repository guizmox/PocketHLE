//! GLES throughput and submission costs. Driver capabilities stay in the renderer.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    Intel2700G,
    GoForce5500,
    GoForce4500,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub driver: Driver,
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
        if self.sync_to_lcd && self.driver != Driver::GoForce4500 {
            return Err("sync_to_lcd requires the Gizmondo driver".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        model.driver = Driver::GoForce4500;
        model.validate().unwrap();
    }
}
