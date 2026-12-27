//! Dedicated SDL3 controller worker. HIDAPI initializes the Switch Pro protocol;
//! only input subsystems are used, leaving egui's window and CPAL audio alone.
use sdl3::{
    event::Event as SdlEvent,
    gamepad::{Axis, Button, Gamepad},
    joystick::{HatState, Joystick},
    sensor::{Sensor, SensorData, SensorType},
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        mpsc::SyncSender,
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub enum Event {
    SteeringAxis {
        device: usize,
        horizontal: bool,
        value: f32,
    },
    AimAxis {
        device: usize,
        horizontal: bool,
        value: f32,
    },
    Devices(Vec<(usize, String)>),
    Input {
        device: usize,
        control: String,
        down: bool,
    },
    Error(String),
}
fn button_name(button: Button) -> String {
    match button {
        Button::South => "South",
        Button::East => "East",
        Button::West => "West",
        Button::North => "North",
        Button::Back => "Select",
        Button::Guide => "Mode",
        Button::Start => "Start",
        Button::LeftShoulder => "LeftTrigger",
        Button::RightShoulder => "RightTrigger",
        Button::LeftStick => "LeftThumb",
        Button::RightStick => "RightThumb",
        Button::DPadUp => "DPadUp",
        Button::DPadDown => "DPadDown",
        Button::DPadLeft => "DPadLeft",
        Button::DPadRight => "DPadRight",
        Button::RightPaddle1 => "Paddle1",
        Button::LeftPaddle1 => "Paddle2",
        Button::RightPaddle2 => "Paddle3",
        Button::LeftPaddle2 => "Paddle4",
        _ => return format!("{button:?}"),
    }
    .into()
}
fn axis_down(value: f32, held: bool) -> bool {
    value >= if held { 0.35 } else { 0.60 }
}
struct Transitions {
    deadzone: pocket_library::DpadDeadzone,
    held: HashSet<(usize, String)>,
    steering: BTreeMap<(usize, bool), i16>,
}
impl Default for Transitions {
    fn default() -> Self {
        Self {
            deadzone: pocket_library::DpadDeadzone::Medium,
            held: HashSet::new(),
            steering: BTreeMap::new(),
        }
    }
}
impl Transitions {
    fn change(&mut self, id: usize, control: String, down: bool) -> Option<Event> {
        let key = (id, control.clone());
        let changed = if down {
            self.held.insert(key)
        } else {
            self.held.remove(&key)
        };
        changed.then_some(Event::Input {
            device: id,
            control,
            down,
        })
    }
    fn axis(&mut self, id: usize, negative: &str, positive: &str, value: f32) -> Vec<Event> {
        let mut values = vec![
            (
                negative,
                -value
                    >= self
                        .deadzone
                        .stick_threshold(self.held.contains(&(id, negative.into()))),
            ),
            (
                positive,
                value
                    >= self
                        .deadzone
                        .stick_threshold(self.held.contains(&(id, positive.into()))),
            ),
        ];
        values.sort_by_key(|(_, down)| *down);
        values
            .into_iter()
            .filter_map(|(name, down)| self.change(id, name.into(), down))
            .collect()
    }
    fn disconnect(&mut self, id: usize) -> Vec<Event> {
        self.steering.retain(|(device, _), _| *device != id);
        let names: Vec<_> = self
            .held
            .iter()
            .filter(|(device, _)| *device == id)
            .map(|(_, name)| name.clone())
            .collect();
        names
            .into_iter()
            .filter_map(|name| self.change(id, name, false))
            .collect()
    }
    fn steering_axis(&mut self, device: usize, axis: Axis, value: i16) -> Option<Event> {
        let horizontal = match axis {
            Axis::LeftX => true,
            Axis::LeftY => false,
            _ => return None,
        };
        let previous = self.steering.entry((device, horizontal)).or_default();
        if *previous == value {
            return None;
        }
        *previous = value;
        Some(Event::SteeringAxis {
            device,
            horizontal,
            value: (f32::from(value) / 32767.0).clamp(-1.0, 1.0),
        })
    }

    fn controller_axis(&mut self, id: usize, axis: Axis, value: i16) -> Vec<Event> {
        let value = value as f32 / 32767.0;
        match axis {
            Axis::LeftX => self.axis(id, "LeftStickLeft", "LeftStickRight", value),
            Axis::LeftY => self.axis(id, "LeftStickDown", "LeftStickUp", -value),
            Axis::RightX => self.axis(id, "RightStickLeft", "RightStickRight", value),
            Axis::RightY => self.axis(id, "RightStickDown", "RightStickUp", -value),
            Axis::TriggerLeft | Axis::TriggerRight => {
                let name = if axis == Axis::TriggerLeft {
                    "LeftTrigger2"
                } else {
                    "RightTrigger2"
                };
                let down = axis_down(value, self.held.contains(&(id, name.into())));
                self.change(id, name.into(), down).into_iter().collect()
            }
        }
    }
    fn hat(&mut self, id: usize, index: u8, hat: HatState) -> Vec<Event> {
        let bits = hat.to_raw();
        let mut changes: Vec<_> = [("Up", 1), ("Right", 2), ("Down", 4), ("Left", 8)]
            .into_iter()
            .map(|(dir, bit)| {
                (
                    if index == 0 {
                        format!("DPad{dir}")
                    } else {
                        format!("SdlHat{index}{dir}")
                    },
                    bits & bit != 0,
                )
            })
            .collect();
        changes.sort_by_key(|(_, down)| *down);
        changes
            .into_iter()
            .filter_map(|(name, down)| self.change(id, name, down))
            .collect()
    }
}
// Poll the same normalized controls used by SDL events. Dolphin likewise
// refreshes gamepad state explicitly; keep events as well for short presses.
const POLLED_BUTTONS: [Button; 21] = [
    Button::South,
    Button::East,
    Button::West,
    Button::North,
    Button::Back,
    Button::Guide,
    Button::Start,
    Button::LeftStick,
    Button::RightStick,
    Button::LeftShoulder,
    Button::RightShoulder,
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
    Button::Misc1,
    Button::RightPaddle1,
    Button::LeftPaddle1,
    Button::RightPaddle2,
    Button::LeftPaddle2,
    Button::Touchpad,
];
const POLLED_AXES: [Axis; 6] = [
    Axis::LeftX,
    Axis::LeftY,
    Axis::RightX,
    Axis::RightY,
    Axis::TriggerLeft,
    Axis::TriggerRight,
];
fn poll_controller(controller: &Gamepad, state: &mut Transitions) -> Vec<Event> {
    let Ok(id) = controller.id() else {
        return Vec::new();
    };
    let id = id.raw() as usize;
    let mut changes = Vec::new();
    for button in POLLED_BUTTONS {
        changes.extend(state.change(id, button_name(button), controller.button(button)));
    }
    for axis in POLLED_AXES {
        let value = controller.axis(axis);
        changes.extend(state.controller_axis(id, axis, value));
        changes.extend(state.steering_axis(id, axis, value));
    }
    changes
}
enum Device {
    Controller(Gamepad),
    Raw(Joystick),
}
impl Device {
    fn id(&self) -> Option<u32> {
        match self {
            Self::Controller(d) => d.id().ok().map(|id| id.raw()),
            Self::Raw(d) => Some(d.id().raw()),
        }
    }
    fn name(&self) -> String {
        match self {
            Self::Controller(d) => d.name().unwrap_or_else(|| "Controller".into()),
            Self::Raw(d) => d.name(),
        }
    }
    fn attached(&self) -> bool {
        match self {
            Self::Controller(d) => d.connected(),
            Self::Raw(d) => d.connected(),
        }
    }
    fn has_rumble(&self) -> bool {
        match self {
            Self::Controller(d) => unsafe { d.has_rumble() },
            Self::Raw(d) => unsafe { d.has_rumble() },
        }
    }
    fn rumble(&mut self, on: bool) -> Result<(), String> {
        let strength = if on { 32768 } else { 0 };
        match self {
            Self::Controller(d) => d
                .set_rumble(strength, strength, 100)
                .map_err(|e| e.to_string()),
            Self::Raw(d) => {
                if d.set_rumble(strength, strength, 100) {
                    Ok(())
                } else {
                    Err(sdl3::get_error().to_string())
                }
            }
        }
    }
    fn raw(&self) -> bool {
        matches!(self, Self::Raw(_))
    }
}
fn open_host_accelerometer(subsystem: &sdl3::SensorSubsystem) -> Option<Sensor> {
    subsystem
        .num_sensors()
        .ok()?
        .into_iter()
        .filter_map(|id| subsystem.open(id).ok())
        .find(|sensor| sensor.sensor_type() == SensorType::Accelerometer)
}

fn sample_controller_accelerometer(device: &Device) -> Option<[f32; 3]> {
    let Device::Controller(controller) = device else {
        return None;
    };
    let sensor = SensorType::Accelerometer;
    if !controller.connected() || !unsafe { controller.has_sensor(sensor) } {
        return None;
    }
    if !controller.sensor_enabled(sensor) {
        controller.sensor_set_enabled(sensor, true).ok()?;
    }
    let mut axes = [0.0; 3];
    controller.sensor_get_data(sensor, &mut axes).ok()?;
    Some(axes)
}

fn scan(
    controllers: &sdl3::GamepadSubsystem,
    joysticks: &sdl3::JoystickSubsystem,
    devices: &mut BTreeMap<u32, Device>,
) -> Result<bool, String> {
    let mut changed = false;
    for index in joysticks.joysticks().map_err(|e| e.to_string())? {
        let device = if controllers.is_gamepad(index) {
            Device::Controller(controllers.open(index).map_err(|e| e.to_string())?)
        } else {
            Device::Raw(joysticks.open(index).map_err(|e| e.to_string())?)
        };
        let Some(id) = device.id() else {
            continue;
        };
        if let std::collections::btree_map::Entry::Vacant(entry) = devices.entry(id) {
            entry.insert(device);
            changed = true;
        }
    }
    Ok(changed)
}
fn publish(
    tx: &Sender<Event>,
    ctx: &egui::Context,
    event: Event,
    gameplay: bool,
) -> Result<(), String> {
    let analog = matches!(&event, Event::SteeringAxis { .. } | Event::AimAxis { .. });
    tx.send(event)
        .map_err(|_| "controller receiver closed".to_owned())?;
    // Small idle stick variations may arrive continuously over HID. Keep every
    // event, but do not turn each analog report into a redundant game redraw.
    // Incoming images and the Run fallback already service the input queue.
    if gameplay && analog {
        return Ok(());
    }
    if gameplay {
        let native_wake = ctx.data(|data| {
            data.get_temp::<Arc<dyn Fn() + Send + Sync>>(egui::Id::new(
                "pockethle.native_image_wake",
            ))
        });
        if let Some(wake) = native_wake {
            wake();
            return Ok(());
        }
    }
    // Menus and button events without a native wake retain egui scheduling.
    ctx.request_repaint();
    Ok(())
}
fn face_labels(
    label: impl Fn(Button) -> sdl3::gamepad::ButtonLabel,
) -> [sdl3::gamepad::ButtonLabel; 4] {
    [Button::South, Button::East, Button::West, Button::North].map(label)
}

fn list(devices: &BTreeMap<u32, Device>, ctx: &egui::Context) -> Event {
    crate::controller_labels::replace(
        ctx,
        devices.iter().map(|(id, device)| {
            let labels = match device {
                Device::Controller(pad) => {
                    face_labels(|button| pad.button_label_for_gamepad_type(button))
                }
                Device::Raw(_) => [sdl3::gamepad::ButtonLabel::Unknown; 4],
            };
            (*id as usize, labels)
        }),
    );
    Event::Devices(
        devices
            .iter()
            .map(|(id, d)| (*id as usize, d.name()))
            .collect(),
    )
}
struct RumbleState {
    motors: BTreeMap<u64, Option<crate::rumble::Pattern>>,
    playing: Option<u32>,
    rumble_on: bool,
    last_rumble: Instant,
}
impl RumbleState {
    fn new() -> Self {
        Self {
            motors: BTreeMap::new(),
            playing: None,
            rumble_on: false,
            last_rumble: Instant::now() - Duration::from_secs(1),
        }
    }
    fn update(
        &mut self,
        commands: &Receiver<crate::rumble::Command>,
        devices: &mut BTreeMap<u32, Device>,
        selected: usize,
        enabled: &AtomicBool,
    ) {
        while let Ok(command) = commands.try_recv() {
            use crate::rumble::Command;
            match command {
                Command::Open(id, reply) => {
                    let result = if self.motors.len() >= 64 {
                        Err(8)
                    } else if devices
                        .get(&(selected as u32))
                        .is_some_and(Device::has_rumble)
                    {
                        Ok(())
                    } else {
                        Err(50)
                    };
                    if reply.send(result).is_ok() && result.is_ok() {
                        self.motors.insert(id, None);
                    }
                }
                Command::Apply(id, timings, submitted, reply) => {
                    let result = if submitted.elapsed() >= Duration::from_secs(1) {
                        Err(21)
                    } else if !self.motors.contains_key(&id) {
                        Err(6)
                    } else if timings.is_empty() {
                        Ok(())
                    } else if let Some(device) = devices.get_mut(&(selected as u32)) {
                        if !device.has_rumble() {
                            Err(50)
                        } else {
                            device
                                .rumble(
                                    enabled.load(Ordering::Relaxed)
                                        && crate::rumble::Pattern {
                                            timings: timings.clone(),
                                            started: Instant::now(),
                                        }
                                        .active(),
                                )
                                .map_err(|_| 21)
                        }
                    } else {
                        Err(21)
                    };
                    if result.is_ok() {
                        self.motors.insert(
                            id,
                            if timings.is_empty() {
                                None
                            } else {
                                Some(crate::rumble::Pattern {
                                    timings,
                                    started: Instant::now(),
                                })
                            },
                        );
                        // Force the owner loop to apply/stop immediately below.
                        self.last_rumble = Instant::now() - Duration::from_secs(1);
                    }
                    let _ = reply.send(result);
                }
                Command::Close(id) => {
                    self.motors.remove(&id);
                }
            }
        }
        let target = devices
            .get(&(selected as u32))
            .filter(|d| d.has_rumble())
            .map(|_| selected as u32);
        let on =
            enabled.load(Ordering::Relaxed) && self.motors.values().flatten().any(|p| p.active());
        if target != self.playing {
            if let Some(id) = self.playing {
                if let Some(d) = devices.get_mut(&id) {
                    let _ = d.rumble(false);
                }
            }
            self.playing = target;
            self.rumble_on = !on; // force the new device into the current state
        }
        if on != self.rumble_on || (on && self.last_rumble.elapsed() >= Duration::from_millis(40)) {
            if let Some(id) = self.playing {
                if let Some(d) = devices.get_mut(&id) {
                    let _ = d.rumble(on);
                }
            }
            self.rumble_on = on;
            self.last_rumble = Instant::now();
        }
    }
}

/// SDL handles stay on the worker thread. Both polling paths must feed
/// the same transition history and apply the same guest input gate.
struct InputPump<'a> {
    controllers: &'a sdl3::GamepadSubsystem,
    joysticks: &'a sdl3::JoystickSubsystem,
    tx: &'a Sender<Event>,
    ctx: &'a egui::Context,
    enabled: &'a AtomicBool,
}
impl InputPump<'_> {
    fn publish_change(&self, change: Event) -> Result<(), String> {
        publish(
            self.tx,
            self.ctx,
            change,
            self.enabled.load(Ordering::Relaxed),
        )
    }
    fn publish_devices(&self, devices: &BTreeMap<u32, Device>) -> Result<(), String> {
        self.publish_change(list(devices, self.ctx))
    }
    fn event(
        &self,
        event: SdlEvent,
        devices: &mut BTreeMap<u32, Device>,
        state: &mut Transitions,
    ) -> Result<(), String> {
        let mut changes = Vec::new();
        match event {
            SdlEvent::JoyDeviceAdded { .. } | SdlEvent::GamepadAdded { .. } => {
                if scan(self.controllers, self.joysticks, devices)? {
                    self.publish_devices(devices)?;
                }
            }
            SdlEvent::JoyDeviceRemoved { which, .. } | SdlEvent::GamepadRemoved { which, .. } => {
                if devices.remove(&which.raw()).is_some() {
                    changes = state.disconnect(which.raw() as usize);
                    self.publish_devices(devices)?;
                }
            }
            SdlEvent::GamepadRemapped { .. } => {
                self.publish_devices(devices)?;
            }
            SdlEvent::GamepadButtonDown { which, button, .. } => {
                changes.extend(state.change(which.raw() as usize, button_name(button), true));
            }
            SdlEvent::GamepadButtonUp { which, button, .. } => {
                changes.extend(state.change(which.raw() as usize, button_name(button), false));
            }
            SdlEvent::GamepadAxisMotion {
                which, axis, value, ..
            } => {
                changes = state.controller_axis(which.raw() as usize, axis, value);
                changes.extend(state.steering_axis(which.raw() as usize, axis, value));
                if matches!(axis, Axis::RightX | Axis::RightY) {
                    changes.push(Event::AimAxis {
                        device: which.raw() as usize,
                        horizontal: axis == Axis::RightX,
                        value: (value as f32 / 32767.0).clamp(-1.0, 1.0),
                    });
                }
            }
            SdlEvent::JoyButtonDown {
                which, button_idx, ..
            }
            | SdlEvent::JoyButtonUp {
                which, button_idx, ..
            } if devices.get(&which.raw()).is_some_and(Device::raw) => {
                changes.extend(state.change(
                    which.raw() as usize,
                    format!("SdlRawButton:{button_idx}"),
                    matches!(event, SdlEvent::JoyButtonDown { .. }),
                ));
            }
            SdlEvent::JoyAxisMotion {
                which,
                axis_idx,
                value,
                ..
            } if devices.get(&which.raw()).is_some_and(Device::raw) => {
                changes = state.axis(
                    which.raw() as usize,
                    &format!("SdlRawAxis:{axis_idx}-"),
                    &format!("SdlRawAxis:{axis_idx}+"),
                    value as f32 / 32767.0,
                );
            }
            SdlEvent::JoyHatMotion {
                which,
                hat_idx,
                state: hat,
                ..
            } if devices.get(&which.raw()).is_some_and(Device::raw) => {
                changes = state.hat(which.raw() as usize, hat_idx, hat);
            }
            _ => {}
        }
        for change in changes {
            self.publish_change(change)?;
        }
        Ok(())
    }
    fn poll(&self, devices: &BTreeMap<u32, Device>, state: &mut Transitions) -> Result<(), String> {
        for device in devices.values() {
            if !device.attached() {
                continue;
            }
            let changes = match device {
                Device::Controller(controller) => poll_controller(controller, state),
                Device::Raw(joystick) => {
                    let id = joystick.id().raw() as usize;
                    let mut changes = Vec::new();
                    for button in 0..joystick.num_buttons().min(256) {
                        if let Ok(down) = joystick.button(button) {
                            changes.extend(state.change(
                                id,
                                format!("SdlRawButton:{button}"),
                                down,
                            ));
                        }
                    }
                    for axis in 0..joystick.num_axes().min(256) {
                        if let Ok(value) = joystick.axis(axis) {
                            changes.extend(state.axis(
                                id,
                                &format!("SdlRawAxis:{axis}-"),
                                &format!("SdlRawAxis:{axis}+"),
                                value as f32 / 32767.0,
                            ));
                        }
                    }
                    for hat in 0..joystick.num_hats().min(256) {
                        if let Ok(value) = joystick.hat(hat) {
                            changes.extend(state.hat(id, hat as u8, value));
                        }
                    }
                    changes
                }
            };
            for change in changes {
                self.publish_change(change)?;
            }
        }
        Ok(())
    }
    fn rescan(
        &self,
        devices: &mut BTreeMap<u32, Device>,
        state: &mut Transitions,
    ) -> Result<(), String> {
        let gone: Vec<_> = devices
            .iter()
            .filter(|(_, d)| !d.attached())
            .map(|(id, _)| *id)
            .collect();
        let mut changed = false;
        for id in gone {
            devices.remove(&id);
            for change in state.disconnect(id as usize) {
                self.publish_change(change)?;
            }
            changed = true;
        }
        changed |= scan(self.controllers, self.joysticks, devices)?;
        if changed {
            self.publish_devices(devices)?;
        }
        Ok(())
    }
}

/// Shared switches only. SDL resources belong exclusively to the worker.
struct WorkerControls {
    alive: AtomicBool,
    profile: AtomicU8,
    selected: AtomicUsize,
    enabled: AtomicBool,
    accelerometer_enabled: AtomicBool,
}
impl Default for WorkerControls {
    fn default() -> Self {
        Self {
            alive: AtomicBool::new(true),
            profile: AtomicU8::new(1),
            selected: AtomicUsize::new(usize::MAX),
            enabled: AtomicBool::new(false),
            accelerometer_enabled: AtomicBool::new(true),
        }
    }
}
fn worker(
    ctx: &egui::Context,
    tx: &Sender<Event>,
    controls: &WorkerControls,
    commands: &Receiver<crate::rumble::Command>,
    steam_deck: bool,
) -> Result<(), String> {
    let WorkerControls {
        alive,
        profile,
        selected,
        enabled,
        accelerometer_enabled,
    } = controls;
    // egui's window is not an SDL window. SDL must receive reports even with
    // no SDL keyboard focus; guest input is still gated by egui's real focus.
    sdl3::hint::set("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1");
    sdl3::hint::set("SDL_JOYSTICK_HIDAPI", "1");
    sdl3::hint::set("SDL_JOYSTICK_HIDAPI_SWITCH", "1");
    if steam_deck && crate::gamepad_host::is_wine() {
        // Apply after normal defaults and before opening any SDL device.
        // Explicit environment overrides remain available for advanced setups.
        for (name, value) in crate::gamepad_host::PROTON_HINTS {
            sdl3::hint::set(name, value);
        }
        log::info!("Controller profile: Wine/Proton XInput");
    }
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let controllers = sdl.gamepad().map_err(|e| e.to_string())?;
    let joysticks = sdl.joystick().map_err(|e| e.to_string())?;
    let mut events = sdl.event_pump().map_err(|e| e.to_string())?;
    let mut devices = BTreeMap::new();
    let mut state = Transitions::default();
    scan(&controllers, &joysticks, &mut devices)?;
    let pump = InputPump {
        controllers: &controllers,
        joysticks: &joysticks,
        tx,
        ctx,
        enabled,
    };
    pump.publish_devices(&devices)?;
    let mut rumble = RumbleState::new();
    let mut next_scan = Instant::now() + Duration::from_secs(1);
    let sensors = sdl.sensor().ok();
    let mut physical_sensor = accelerometer_enabled.load(Ordering::Relaxed);
    let mut host_accelerometer = sensors
        .as_ref()
        .filter(|_| physical_sensor)
        .and_then(open_host_accelerometer);
    let mut next_acceleration = Instant::now();
    let mut acceleration_controller = None;
    let publish_acceleration = pocket_core::kernel::accelerometer::publish;
    struct ClearAcceleration;
    impl Drop for ClearAcceleration {
        fn drop(&mut self) {
            pocket_core::kernel::accelerometer::publish(false, None);
        }
    }
    let _clear_acceleration = ClearAcceleration;
    while alive.load(Ordering::Relaxed) {
        state.deadzone = match profile.load(Ordering::Relaxed) {
            0 => pocket_library::DpadDeadzone::Small,
            1 => pocket_library::DpadDeadzone::Medium,
            _ => pocket_library::DpadDeadzone::Large,
        };
        let selected = selected.load(Ordering::Relaxed);
        rumble.update(commands, &mut devices, selected, enabled);
        joysticks.update();
        for event in events.poll_iter() {
            pump.event(event, &mut devices, &mut state)?;
        }
        // Explicit refresh also works when SDL's automatic event update is
        // disabled. Drain queued transitions first so a short down/up pair is
        // never replaced by its final snapshot. Transitions deduplicates both
        // paths, including releases, and egui still owns the focus policy.
        pump.poll(&devices, &mut state)?;
        if Instant::now() >= next_acceleration {
            let requested = accelerometer_enabled.load(Ordering::Relaxed);
            if requested != physical_sensor {
                physical_sensor = requested;
                host_accelerometer = sensors
                    .as_ref()
                    .filter(|_| physical_sensor)
                    .and_then(open_host_accelerometer);
            }
            let active = physical_sensor && enabled.load(Ordering::Relaxed);
            let current = active.then_some(selected as u32);
            if current != acceleration_controller {
                if let Some(Device::Controller(controller)) =
                    acceleration_controller.and_then(|id| devices.get(&id))
                {
                    if controller.sensor_enabled(SensorType::Accelerometer) {
                        let _ = controller.sensor_set_enabled(SensorType::Accelerometer, false);
                    }
                }
                acceleration_controller = current;
            }
            let sample = if active {
                let sample =
                    host_accelerometer
                        .as_ref()
                        .and_then(|sensor| match sensor.get_data() {
                            Ok(SensorData::Accel(axes)) => Some(axes),
                            _ => None,
                        });
                if sample.is_none() {
                    host_accelerometer = None;
                }
                sample.or_else(|| {
                    current
                        .and_then(|id| devices.get(&id))
                        .and_then(sample_controller_accelerometer)
                })
            } else {
                None
            };
            publish_acceleration(sample.is_some(), sample);
            next_acceleration = Instant::now() + Duration::from_millis(16);
        }
        if Instant::now() >= next_scan {
            if accelerometer_enabled.load(Ordering::Relaxed) && host_accelerometer.is_none() {
                host_accelerometer = sensors.as_ref().and_then(open_host_accelerometer);
            }
            pump.rescan(&mut devices, &mut state)?;
            next_scan = Instant::now() + Duration::from_secs(1);
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    for device in devices.values_mut() {
        if device.has_rumble() {
            let _ = device.rumble(false);
        }
    }
    Ok(())
}
pub struct Monitor {
    pub rx: Receiver<Event>,
    controls: Arc<WorkerControls>,
    thread: Option<JoinHandle<()>>,
    _commands: SyncSender<crate::rumble::Command>,
}
impl Monitor {
    pub fn set_deadzone(&self, value: pocket_library::DpadDeadzone) {
        self.controls.profile.store(
            match value {
                pocket_library::DpadDeadzone::Small => 0,
                pocket_library::DpadDeadzone::Medium => 1,
                pocket_library::DpadDeadzone::Large => 2,
            },
            Ordering::Relaxed,
        );
    }
    pub fn set_accelerometer_enabled(&self, enabled: bool) {
        self.controls
            .accelerometer_enabled
            .store(enabled, Ordering::Relaxed);
    }

    pub fn set_output(&self, device: Option<usize>, enabled: bool) {
        self.controls
            .selected
            .store(device.unwrap_or(usize::MAX), Ordering::Relaxed);
        self.controls.enabled.store(enabled, Ordering::Relaxed);
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        self.controls.alive.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
pub fn start(ctx: egui::Context, steam_deck: bool) -> Monitor {
    let (tx, rx) = mpsc::channel();
    let controls = Arc::new(WorkerControls::default());
    let worker_controls = Arc::clone(&controls);
    let (command_tx, command_rx) = mpsc::sync_channel(32);
    pocket_core::kernel::vibration::install_host(Arc::new(crate::rumble::Bridge::new(
        command_tx.clone(),
    )));
    let thread = std::thread::Builder::new()
        .name("gamepad-input".into())
        .spawn(move || {
            if let Err(error) = worker(&ctx, &tx, &worker_controls, &command_rx, steam_deck) {
                let _ = publish(&tx, &ctx, Event::Error(error), false);
            }
        })
        .expect("spawn controller worker");
    Monitor {
        rx,
        controls,
        thread: Some(thread),
        _commands: command_tx,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn monitor_updates_the_worker_and_signals_shutdown_on_drop() {
        let controls = Arc::new(WorkerControls::default());
        let (_, rx) = mpsc::channel();
        let (commands, _) = mpsc::sync_channel(1);
        let monitor = Monitor {
            rx,
            controls: Arc::clone(&controls),
            thread: None,
            _commands: commands,
        };
        assert!(controls.alive.load(Ordering::Relaxed));
        assert_eq!(controls.selected.load(Ordering::Relaxed), usize::MAX);
        monitor.set_output(Some(42), true);
        monitor.set_deadzone(pocket_library::DpadDeadzone::Large);
        monitor.set_accelerometer_enabled(false);
        assert_eq!(controls.selected.load(Ordering::Relaxed), 42);
        assert!(controls.enabled.load(Ordering::Relaxed));
        assert_eq!(controls.profile.load(Ordering::Relaxed), 2);
        assert!(!controls.accelerometer_enabled.load(Ordering::Relaxed));
        drop(monitor);
        assert!(!controls.alive.load(Ordering::Relaxed));
    }
    #[test]
    fn rumble_rejects_stale_requests_and_releases_closed_motors() {
        use crate::rumble::Command;
        use std::sync::mpsc::channel;
        let (tx, rx) = channel();
        let (reply, answers) = channel();
        let mut state = RumbleState::new();
        state.motors.insert(7, None);
        tx.send(Command::Apply(
            7,
            vec![10],
            Instant::now() - Duration::from_secs(2),
            reply.clone(),
        ))
        .unwrap();
        tx.send(Command::Apply(7, vec![], Instant::now(), reply.clone()))
            .unwrap();
        tx.send(Command::Close(7)).unwrap();
        tx.send(Command::Apply(7, vec![], Instant::now(), reply.clone()))
            .unwrap();
        tx.send(Command::Open(8, reply)).unwrap();
        state.update(&rx, &mut BTreeMap::new(), 0, &AtomicBool::new(true));
        assert_eq!(
            answers.try_iter().collect::<Vec<_>>(),
            [Err(21), Ok(()), Err(6), Err(50)]
        );
        assert!(state.motors.is_empty());
    }
    fn context(native: bool) -> (egui::Context, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let c = egui::Context::default();
        let normal = Arc::new(AtomicUsize::new(0));
        let n = normal.clone();
        c.set_request_repaint_callback(move |i| {
            if i.delay.is_zero() {
                n.fetch_add(1, Ordering::SeqCst);
            }
        });
        let _ = c.run(Default::default(), |_| {});
        let _ = c.run(Default::default(), |_| {});
        normal.store(0, Ordering::SeqCst);
        let wakes = Arc::new(AtomicUsize::new(0));
        if native {
            let n = wakes.clone();
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
            });
            c.data_mut(|d| d.insert_temp(egui::Id::new("pockethle.native_image_wake"), wake));
        }
        (c, normal, wakes)
    }
    #[test]
    fn idle_axis_burst_keeps_all_values_without_requesting_redraw() {
        let (c, normal, native) = context(true);
        let (tx, rx) = mpsc::channel();
        for i in 0..1000 {
            publish(
                &tx,
                &c,
                Event::SteeringAxis {
                    device: 1,
                    horizontal: true,
                    value: i as f32 / 32767.0,
                },
                true,
            )
            .unwrap();
        }
        for i in 0..1000 {
            let Event::SteeringAxis { value, .. } = rx.recv().unwrap() else {
                panic!()
            };
            assert_eq!(value, i as f32 / 32767.0);
        }
        assert!(rx.try_recv().is_err());
        assert_eq!(normal.load(Ordering::SeqCst), 0);
        assert_eq!(native.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn press_and_release_keep_order_and_wake_native_immediately() {
        let (c, normal, native) = context(true);
        let (tx, rx) = mpsc::channel();
        for down in [true, false] {
            publish(
                &tx,
                &c,
                Event::Input {
                    device: 1,
                    control: "South".into(),
                    down,
                },
                true,
            )
            .unwrap();
        }
        for expected in [true, false] {
            assert!(matches!(rx.recv().unwrap(),Event::Input{down,..}if down==expected));
        }
        assert_eq!(native.load(Ordering::SeqCst), 2);
        assert_eq!(normal.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn menu_axes_keep_normal_egui_repaint() {
        let (c, normal, native) = context(true);
        let (tx, rx) = mpsc::channel();
        publish(
            &tx,
            &c,
            Event::AimAxis {
                device: 1,
                horizontal: false,
                value: 0.001,
            },
            false,
        )
        .unwrap();
        assert!(matches!(rx.recv().unwrap(),Event::AimAxis{value,..}if value==0.001));
        assert!(normal.load(Ordering::SeqCst) > 0);
        assert_eq!(native.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn missing_native_bridge_keeps_button_fallback() {
        let (c, normal, _) = context(false);
        let (tx, _rx) = mpsc::channel();
        publish(
            &tx,
            &c,
            Event::Input {
                device: 1,
                control: "South".into(),
                down: false,
            },
            true,
        )
        .unwrap();
        assert!(normal.load(Ordering::SeqCst) > 0);
    }
    #[test]
    fn closed_receiver_does_not_wake_ui() {
        let (c, normal, native) = context(true);
        let (tx, rx) = mpsc::channel();
        drop(rx);
        assert!(publish(&tx, &c, Event::Error("closed".into()), true).is_err());
        assert_eq!(normal.load(Ordering::SeqCst), 0);
        assert_eq!(native.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn directional_presets_leave_digital_hat_contacts_direct() {
        for zone in pocket_library::DpadDeadzone::ALL {
            let mut state = Transitions {
                deadzone: zone,
                ..Transitions::default()
            };
            assert_eq!(state.hat(1, 0, HatState::RightUp).len(), 2);
            assert_eq!(state.hat(1, 0, HatState::Centered).len(), 2);
            assert!(state.controller_axis(1, Axis::LeftX, 0).is_empty());
        }
        let mut small = Transitions {
            deadzone: pocket_library::DpadDeadzone::Small,
            ..Transitions::default()
        };
        let mut large = Transitions {
            deadzone: pocket_library::DpadDeadzone::Large,
            ..Transitions::default()
        };
        assert_eq!(small.controller_axis(1, Axis::LeftX, 16000).len(), 1);
        assert!(large.controller_axis(1, Axis::LeftX, 16000).is_empty());
        assert_eq!(large.controller_axis(1, Axis::LeftX, 26000).len(), 1);
        assert!(large.controller_axis(1, Axis::LeftX, 20000).is_empty());
        assert_eq!(large.controller_axis(1, Axis::LeftX, 0).len(), 1);
    }
    #[test]
    fn stick_hysteresis_and_crossing_release_before_press() {
        let mut state = Transitions::default();
        assert!(state.controller_axis(1, Axis::LeftX, 19000).is_empty());
        let down = state.controller_axis(1, Axis::LeftX, 25000);
        assert!(
            matches!(&down[..],[Event::Input{control,down:true,..}] if control=="LeftStickRight")
        );
        assert!(state.controller_axis(1, Axis::LeftX, 15000).is_empty());
        let cross = state.controller_axis(1, Axis::LeftX, -25000);
        assert!(
            matches!(&cross[..],[Event::Input{control:a,down:false,..},Event::Input{control:b,down:true,..}] if a=="LeftStickRight"&&b=="LeftStickLeft")
        );
        assert_eq!(state.disconnect(1).len(), 1);
        assert!(state.disconnect(1).is_empty());
    }
    #[test]
    fn position_buttons_y_direction_triggers_and_diagonal_hats() {
        assert_eq!(button_name(Button::South), "South");
        assert_eq!(button_name(Button::East), "East");
        assert_eq!(button_name(Button::West), "West");
        assert_eq!(button_name(Button::North), "North");
        let mut state = Transitions::default();
        assert!(
            matches!(&state.controller_axis(1,Axis::LeftY,-25000)[..],[Event::Input{control,down:true,..}] if control=="LeftStickUp")
        );
        assert!(
            matches!(&state.controller_axis(1,Axis::TriggerLeft,30000)[..],[Event::Input{control,down:true,..}] if control=="LeftTrigger2")
        );
        assert_eq!(state.hat(2, 0, HatState::RightUp).len(), 2);
        assert_eq!(state.hat(2, 0, HatState::Centered).len(), 2);
        assert!(state.change(1, "South".into(), true).is_some());
        assert!(state.change(1, "South".into(), true).is_none());
    }
    #[test]
    fn native_sdl_virtual_controller_queues_short_press_and_release() {
        use sdl3::joystick::{JoystickType, VirtualJoystickDescription};
        sdl3::hint::set("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1");
        let sdl = sdl3::init().unwrap();
        let joysticks = sdl.joystick().unwrap();
        let controllers = sdl.gamepad().unwrap();
        // Exercise SDL's own layout data and the legend shown by the launcher.
        use sdl3::gamepad::GamepadType;
        let labels = egui::Context::default();
        for (kind, open, back, options) in [
            (GamepadType::NintendoSwitchPro, "B", "X", "A"),
            (GamepadType::XboxOne, "A", "Y", "B"),
            (GamepadType::PS5, "×", "△", "○"),
        ] {
            let face =
                face_labels(|button| controllers.button_label_for_gamepad_type(kind, button));
            crate::controller_labels::replace(&labels, [(1, face)].into_iter());
            let hint = crate::controller_labels::text(&labels, crate::toolbar_ui::NAV_HINT);
            assert!(hint.contains(&format!("{open}: open")), "{hint}");
            assert!(hint.contains(&format!("{back}: back")), "{hint}");
            assert_eq!(crate::controller_labels::text(&labels, "{East}"), options);
        }

        let connection = joysticks
            .attach_virtual_joystick(
                VirtualJoystickDescription::new()
                    .joystick_type(JoystickType::Gamepad)
                    .with_axes(POLLED_AXES)
                    .with_buttons(POLLED_BUTTONS),
            )
            .unwrap();
        let id = connection.id();
        let joystick = joysticks.open(id).unwrap();
        let controller = controllers.open(id).unwrap();
        let mut events = sdl.event_pump().unwrap();
        events.poll_iter().for_each(drop);
        joystick.set_virtual_button(0, true).unwrap();
        joysticks.update();
        joystick.set_virtual_button(0, false).unwrap();
        joysticks.update();
        let queued: Vec<_> = events
            .poll_iter()
            .filter_map(|e| match e {
                SdlEvent::GamepadButtonDown { which, button, .. } if which == id => {
                    Some((button_name(button), true))
                }
                SdlEvent::GamepadButtonUp { which, button, .. } if which == id => {
                    Some((button_name(button), false))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            queued,
            vec![("South".into(), true), ("South".into(), false)]
        );
        let mut state = Transitions::default();
        joystick.set_virtual_button(0, true).unwrap();
        joysticks.update();
        events.poll_iter().for_each(drop);
        assert!(
            matches!(&poll_controller(&controller,&mut state)[..],[Event::Input{control,down:true,..}] if control=="South")
        );
        assert!(poll_controller(&controller, &mut state).is_empty());
        joystick.set_virtual_button(0, false).unwrap();
        joysticks.update();
        events.poll_iter().for_each(drop);
        assert!(
            matches!(&poll_controller(&controller,&mut state)[..],[Event::Input{control,down:false,..}] if control=="South")
        );
        let ctx = egui::Context::default();
        let devices = BTreeMap::from([(id.raw(), Device::Controller(controller))]);
        list(&devices, &ctx);
        crate::controller_labels::activate(&ctx, id.raw() as usize);
        let reported = match devices.get(&id.raw()).unwrap() {
            Device::Controller(pad) => pad.button_label_for_gamepad_type(Button::South),
            _ => unreachable!(),
        };
        assert_eq!(reported, sdl3::gamepad::ButtonLabel::A);
        assert_eq!(crate::controller_labels::text(&ctx, "{South}"), "A");
        drop(devices);
        drop(joystick);
        drop(connection);
        assert!(!joysticks.joysticks().unwrap().contains(&id));
    }
}
