//! Settings applied by the standard CE control panel. Registry values belong to the device.
pub const CPL_MODULES: &[(&str, u32)] = &[("cplmain.cpl", 0x10000020), ("power.cpl", 0x10000021)];
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub enabled: bool,
    pub key_repeat_delay_ms: u64,
    pub key_repeat_interval_ms: u64,
    pub(crate) audio: Option<(u32, u32)>,
    pub(crate) sip_visible: Option<bool>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            key_repeat_delay_ms: crate::KernelState::KEY_REPEAT_DELAY_MS,
            key_repeat_interval_ms: crate::KernelState::KEY_REPEAT_INTERVAL_MS,
            audio: None,
            sip_visible: None,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ControlPanel {
    pub hwnd: u32,
    pub thread: usize,
    pub thunk: u32,
    pub frame: crate::GuestCallFrame,
    pub applet: usize,
    pub previous_active: u32,
    pub previous_focus: u32,
    pub fields: Vec<u32>,
    pub sound_schemes: Vec<String>,
    pub tab: u32,
    pub pages: Vec<Vec<u32>>,
    pub selected_page: usize,
    pub status: u32,
}

impl crate::KernelState {
    pub(crate) fn refresh_double_click_time(&mut self) {
        let value = match self
            .registry
            .value(r"HKCU\ControlPanel\Pen", "DoubleTapTimeout")
        {
            Some(crate::registry::RegistryValue::Dword(value)) => value,
            _ => 500,
        };
        self.controls.double_click_time_ms = u64::from(value.clamp(1, 5000));
    }
    pub fn sync_device_settings(&mut self) {
        if !self.device_settings.enabled {
            return;
        }
        self.refresh_double_click_time();
        let number = |key: &str, name: &str, fallback: u32| match self.registry.value(key, name) {
            Some(crate::registry::RegistryValue::Dword(value)) => value,
            _ => fallback,
        };
        self.device_settings.key_repeat_delay_ms = u64::from(
            number(
                r"HKCU\ControlPanel\Keyboard",
                "InitialDelay",
                Self::KEY_REPEAT_DELAY_MS as u32,
            )
            .clamp(100, 2000),
        );
        self.device_settings.key_repeat_interval_ms = u64::from(
            number(
                r"HKCU\ControlPanel\Keyboard",
                "RepeatRate",
                Self::KEY_REPEAT_INTERVAL_MS as u32,
            )
            .clamp(10, 1000),
        );
        let audio = (
            number(r"HKCU\ControlPanel\Volume", "Volume", u32::MAX),
            number(r"HKCU\ControlPanel\Volume", "Mute", 7),
        );
        if self.device_settings.audio != Some(audio) {
            // Changing Explorer's event checkbox must not reset ceplayer's
            // per-stream volume. Device volume follows only its own enable bit.
            if self
                .device_settings
                .audio
                .map(|(volume, mute)| (volume, mute & 2))
                != Some((audio.0, audio.1 & 2))
            {
                self.audio
                    .set_wave_volume(0, if audio.1 & 2 != 0 { audio.0 } else { 0 });
            }
            self.audio.set_wave_volume(
                crate::system_sound::EVENT_SOUND_STREAM,
                crate::system_sound::SoundCategory::Event.volume(&self.registry),
            );
            self.audio.set_wave_volume(
                crate::system_sound::PLAY_SOUND_STREAM,
                self.system_sounds.category.volume(&self.registry),
            );
            self.device_settings.audio = Some(audio);
        }
        if let Some(crate::registry::RegistryValue::Dword(visible)) =
            self.registry.value(r"HKCU\ControlPanel\SIP", "Visible")
        {
            let visible = visible != 0;
            if self.device_settings.sip_visible != Some(visible) {
                self.device_settings.sip_visible = Some(visible);
                self.shell_keyboard.sip = true;
                self.shell_keyboard.requested = visible;
                if !visible && self.shell_keyboard.visible {
                    self.shell_keyboard.visible = false;
                    self.invalidate_presentation();
                }
            }
        }
    }
}

pub(crate) fn validate_checkpoint(
    settings: &Settings,
    panel: &Option<ControlPanel>,
    schedule: &crate::ScheduleSnapshot,
    controls: &crate::controls::Controls,
    windows: &std::collections::HashMap<u32, String>,
) -> Result<(), String> {
    if !(100..=2000).contains(&settings.key_repeat_delay_ms)
        || !(10..=1000).contains(&settings.key_repeat_interval_ms)
    {
        return Err("invalid saved keyboard repeat settings".into());
    }
    if let Some(p) = panel {
        let invalid = p.applet >= 7
            || !schedule.contains_thread(p.thread)
            || p.thunk == 0
            || p.frame.sp == 0
            || windows.get(&p.hwnd).is_none_or(|c| c != "#32770")
            || p.fields.len() > 128
            || p.pages.is_empty()
            || p.pages.len() > 3
            || p.selected_page >= p.pages.len()
            || p.pages.iter().any(|page| page.len() > 128)
            || p.sound_schemes.len() > 4096
            || p.sound_schemes.iter().any(|s| s.len() > 32768)
            || controls.get(p.tab).is_none_or(|c| {
                c.parent != p.hwnd || c.class != crate::controls::ControlClass::Tab
            })
            || controls.get(p.status).is_none_or(|c| c.parent != p.hwnd)
            || p.fields
                .iter()
                .chain(p.pages.iter().flatten())
                .any(|h| controls.get(*h).is_none_or(|c| c.parent != p.hwnd));
        if invalid {
            return Err("invalid control-panel window, form or continuation".into());
        }
    }
    Ok(())
}
