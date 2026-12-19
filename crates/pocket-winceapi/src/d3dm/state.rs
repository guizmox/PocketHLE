//! D3DM uses the same matrix order as the shared renderer. The format
//! parameter selects IEEE float (30) or signed 16.16 (31).
use super::*;
use pocket_d3dm::{Argument, Cull, Material, Operation};
pub(super) fn fixed(word: u32) -> f32 {
    word as i32 as f32 / 65536.
}
fn values<const N: usize>(words: [u32; N], format: u32) -> Result<[f32; N]> {
    let v = match format {
        30 => words.map(f32::from_bits),
        31 => words.map(fixed),
        _ => return Err(INVALID),
    };
    require(v.iter().all(|n| n.is_finite()))?;
    Ok(v)
}
fn slice<const N: usize>(v: &[f32], start: usize) -> [f32; N] {
    std::array::from_fn(|i| v[start + i])
}
impl Display {
    pub(super) fn state(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<()> {
        let i = a[0] as usize;
        let dev = &mut self.device;
        match name {
            "SetTransform" | "GetTransform" => {
                let matrix = match i {
                    0 => &mut dev.world,
                    1 => &mut dev.view,
                    2 => &mut dev.projection,
                    _ => return Err(UNAVAILABLE),
                };
                if name == "SetTransform" {
                    *matrix = values(read(c, a[1])?, a[2])?
                } else {
                    write(c, a[1], &matrix.map(f32::to_bits))?;
                    write(c, a[2], &[30])?
                }
            }
            "GetMaterial" => {
                let m = &dev.material;
                let mut v = [0.; 13];
                v[..4].copy_from_slice(&m.diffuse);
                v[4..8].copy_from_slice(&m.ambient);
                v[8..12].copy_from_slice(&m.specular);
                v[12] = m.sharpness;
                write(c, a[0], &v.map(f32::to_bits))?;
                write(c, a[1], &[30])?;
            }
            "GetLight" => {
                use pocket_d3dm::LightSource;
                let l = dev.lights.get(i).ok_or(INVALID)?;
                let mut v = [0.; 23];
                v[1..5].copy_from_slice(&l.diffuse);
                v[5..9].copy_from_slice(&l.specular);
                v[9..13].copy_from_slice(&l.ambient);
                let ty = match l.source() {
                    LightSource::Directional(dir) => {
                        v[16..19].copy_from_slice(&dir);
                        3
                    }
                    LightSource::Point {
                        position,
                        range,
                        attenuation,
                    } => {
                        v[13..16].copy_from_slice(&position);
                        v[19] = range;
                        v[20..].copy_from_slice(&attenuation);
                        1
                    }
                };
                let mut words = v.map(f32::to_bits);
                words[0] = ty;
                write(c, a[1], &words)?;
                write(c, a[2], &[30])?;
            }
            "SetMaterial" => {
                let v = values(read::<13>(c, a[0])?, a[1])?;
                dev.material = Material {
                    diffuse: slice(&v, 0),
                    ambient: slice(&v, 4),
                    specular: slice(&v, 8),
                    sharpness: v[12],
                };
            }
            "SetLight" => {
                let slot = dev.lights.get_mut(i).ok_or(INVALID)?;
                let [ty] = read(c, a[1])?;
                let v = values(read::<22>(c, a[1].checked_add(4).ok_or(INVALID)?)?, a[2])?;
                let mut l = *slot;
                l.diffuse = slice(&v, 0);
                l.specular = slice(&v, 4);
                l.ambient = slice(&v, 8);
                match ty {
                    1 => l.set_point(slice(&v, 12), v[18], slice(&v, 19)),
                    3 => l.set_direction(slice(&v, 15)),
                    _ => return Err(INVALID),
                }
                .map_err(status)?;
                *slot = l;
            }
            "LightEnable" => dev.lights.get_mut(i).ok_or(INVALID)?.enabled = a[1] != 0,
            "GetLightEnable" => {
                write(c, a[1], &[dev.lights.get(i).ok_or(INVALID)?.enabled as u32])?
            }
            "SetRenderState" | "GetRenderState" => self.render(c, name, i, a[1])?,
            "SetTextureStageState" | "GetTextureStageState" => {
                if matches!(a[1], 14 | 15) {
                    let set = name == "SetTextureStageState";
                    let value = if a[1] == 14 {
                        dev.stage_bias(i, set.then(|| f32::from_bits(a[2])))
                            .map_err(status)?
                            .to_bits()
                    } else {
                        let max = dev.max_mip.get_mut(i).ok_or(INVALID)?;
                        if set {
                            *max = a[2]
                        }
                        *max
                    };
                    return if set {
                        Ok(())
                    } else {
                        write(c, a[2], &[value])
                    };
                }
                let s = dev.stages.get_mut(i).ok_or(INVALID)?;
                let set = name == "SetTextureStageState";
                let v = a[2];
                let channel = if a[1] <= 3 {
                    &mut s.color
                } else {
                    &mut s.alpha
                };
                let current = match a[1] {
                    1 | 4 => {
                        if set {
                            channel.operation = Operation::try_from(v as i32).map_err(status)?
                        }
                        channel.operation as u32
                    }
                    2 | 5 | 3 | 6 => {
                        let arg = if matches!(a[1], 2 | 5) {
                            &mut channel.first
                        } else {
                            &mut channel.second
                        };
                        if set {
                            *arg = Argument::try_from(v as i32).map_err(status)?
                        }
                        *arg as u32
                    }
                    7 => {
                        if set {
                            require((v as usize) < MAX_STAGES)?;
                            s.coordinate = v as usize
                        }
                        s.coordinate as u32
                    }
                    8 | 9 => {
                        let clamp = if a[1] == 8 {
                            &mut s.sampler.clamp_u
                        } else {
                            &mut s.sampler.clamp_v
                        };
                        if set {
                            require(matches!(v, 1 | 3))?;
                            *clamp = v == 3
                        }
                        if *clamp {
                            3
                        } else {
                            1
                        }
                    }
                    11 | 12 => {
                        let linear = if a[1] == 11 {
                            &mut s.sampler.linear_mag
                        } else {
                            &mut s.sampler.linear_min
                        };
                        if set {
                            require(matches!(v, 1 | 2))?;
                            *linear = v == 2
                        }
                        1 + u32::from(*linear)
                    }
                    13 => {
                        if set {
                            require(v <= 2)?;
                            s.sampler.linear_mip = v == 2;
                            s.sampler.point_mip = v == 1;
                        }
                        if s.sampler.linear_mip {
                            2
                        } else {
                            u32::from(s.sampler.point_mip)
                        }
                    }
                    _ => return Err(UNAVAILABLE),
                };
                if !set {
                    write(c, v, &[current])?
                }
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok(())
    }
    fn render(&mut self, c: &mut CallCtx, name: &str, i: usize, v: u32) -> Result<()> {
        if !matches!(i, 2 | 3 | 5..=15 | 21..=29 | 37 | 38 | 41 | 48) {
            return Err(UNAVAILABLE);
        }
        if name == "GetRenderState" {
            return write(c, v, &[self.states[i]]);
        }
        let mut next: [u32; 50] = self.states.as_slice().try_into().map_err(|_| INVALID)?;
        next[i] = v;
        let d = &mut self.device;
        match i {
            2 => d.set_depth_write(v != 0),
            3 | 9 | 10 => d
                .set_alpha_test(next[3] != 0, next[9] as u8, next[10])
                .map_err(status)?,
            5 | 6 | 12 => d
                .set_blend(next[12] != 0, next[5], next[6])
                .map_err(status)?,
            7 => {
                d.cull = match v {
                    1 => Cull::None,
                    2 => Cull::Clockwise,
                    3 => Cull::CounterClockwise,
                    _ => return Err(INVALID),
                }
            }
            8 => d.set_depth_comparison(v).map_err(status)?,
            11 => d.set_dither(v != 0).map_err(status)?,
            13 => d.fog.enabled = v != 0,
            14 => d.specular_enabled = v != 0,
            15 => d.fog.color = v,
            21 => d.fog.range = v != 0,
            22 => require(v <= 1)?,
            23..=26 => require((1..=8).contains(&v))?,
            27..=29 => {}
            37 => d.lighting = v != 0,
            38 => d.ambient = v,
            41 => d.local_viewer = v != 0,
            48 => require(v <= 1)?,
            _ => return Err(UNAVAILABLE),
        }
        self.states[i] = v;
        Ok(())
    }
}
