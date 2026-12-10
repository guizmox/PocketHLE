use super::{no_sample, sms::Transport, Radio, Sample, Status};
use std::sync::atomic::Ordering;
#[path = "linux_sms.rs"]
mod sms;
use serde_json::Value;
use std::process::Command;

const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const CELL: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";

const SERVICE: &str = "org.freedesktop.ModemManager1";
const MODEM_PREFIX: &str = "/org/freedesktop/ModemManager1/Modem/";

fn busctl(args: &[&str]) -> Option<String> {
    let output = Command::new("/usr/bin/busctl")
        .args(["--system", "--auto-start=no", "--timeout=1s"])
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then_some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn properties<const N: usize>(path: &str, interface: &str, names: [&str; N]) -> Option<[Value; N]> {
    let mut args = vec!["--json=short", "get-property", SERVICE, path, interface];
    args.extend(names);
    let response = busctl(&args)?;
    let fields = response
        .lines()
        .map(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|mut value| value.get_mut("data").map(Value::take))
        })
        .collect::<Option<Vec<_>>>()?;
    fields.try_into().ok()
}

pub(super) fn read() -> Option<Sample> {
    let Some(paths) = busctl(&["--list", "tree", SERVICE]) else {
        return Some(no_sample());
    };
    let sample = paths
        .lines()
        .filter(|path| {
            path.strip_prefix(MODEM_PREFIX)
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .filter_map(|path| {
            let device = properties(
                path,
                MODEM,
                [
                    "State",
                    "PowerState",
                    "Sim",
                    "UnlockRequired",
                    "SignalQuality",
                    "Model",
                    "Revision",
                ],
            )?;
            let network = properties(
                path,
                CELL,
                [
                    "RegistrationState",
                    "OperatorName",
                    "OperatorCode",
                    "EnabledFacilityLocks",
                ],
            )?;
            let (status, radio) = modem(&device, &network)?;
            let modem = (status.sim == 5
                && status.cellular == 0
                && properties(path, sms::MESSAGING, ["SupportedStorages"]).is_some())
            .then(|| {
                (
                    path.to_owned(),
                    device[2].as_str().unwrap_or_default().to_owned(),
                )
            });
            Some(Sample {
                status,
                radio,
                modem,
            })
        })
        .max_by_key(|Sample { status, radio, .. }| {
            (
                radio.data_connected == Some(true),
                status.cellular == 0,
                status.sim == 5,
            )
        });
    Some(sample.unwrap_or_else(no_sample))
}

pub(super) fn sms_transport(sample: &Sample) -> Option<Transport> {
    let (path, sim) = sample.modem.clone()?;
    Some(Box::new(move |message, active| {
        let Some([current_sim]) = properties(&path, MODEM, ["Sim"]) else {
            return false;
        };
        if current_sim.as_str() != Some(&sim) || !active.load(Ordering::Acquire) {
            return false;
        }
        sms::send(&path, message, active).unwrap_or(false)
    }))
}

fn modem(
    [state, power, sim_path, unlock, quality, model, revision]: &[Value; 7],
    [registration, name, code, facilities]: &[Value; 4],
) -> Option<(Status, Radio)> {
    let state = state.as_i64()?;
    let power = power.as_u64()?;
    let registration = registration.as_u64();
    let service = match (power, registration) {
        (1 | 2, _) => 3,
        (_, Some(1 | 5 | 6 | 7)) => 0,
        (_, Some(8)) => 2,
        (_, Some(_)) => 1,
        _ => u8::MAX,
    };
    let sim = match unlock.as_u64() {
        Some(2) => 2,
        Some(4) => 3,
        _ if sim_path.as_str() == Some("/") => 1,
        Some(1) => 5,
        _ => 0,
    };
    let signal = quality.as_array().and_then(|quality| {
        (quality.get(1)?.as_bool()?)
            .then(|| quality.first()?.as_u64())
            .flatten()
    });
    Some((
        Status {
            airplane: match power {
                1 | 2 => Some(true),
                3 => Some(false),
                _ => None,
            },
            sim,
            cellular: service,
            ..Status::UNKNOWN
        },
        Radio {
            operator: name.as_str().map(str::to_owned),
            operator_code: code.as_str().map(str::to_owned),
            modem_model: model.as_str().map(str::to_owned),
            modem_revision: revision.as_str().map(str::to_owned),
            signal_percent: signal
                .and_then(|value| u8::try_from(value).ok())
                .filter(|value| *value <= 100),
            data_connected: Some(state == 11),
            pin_lock_enabled: facilities.as_u64().map(|mask| mask & 1 != 0),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_current_operator_signal_and_facility_from_one_modem() {
        let device = [
            json!(11),
            json!(3),
            json!("/org/freedesktop/ModemManager1/SIM/0"),
            json!(1),
            json!([76, true]),
            json!("Example GSM"),
            json!("Rev 1.0"),
        ];
        let network = [json!(5), json!("Example Mobile"), json!("20801"), json!(1)];
        let (status, radio) = modem(&device, &network).unwrap();
        assert_eq!(
            (status.airplane, status.sim, status.cellular),
            (Some(false), 5, 0)
        );
        assert_eq!(radio.signal_percent, Some(76));
        assert_eq!(radio.operator.as_deref(), Some("Example Mobile"));
        assert_eq!(radio.operator_code.as_deref(), Some("20801"));
        assert_eq!(radio.modem_model.as_deref(), Some("Example GSM"));
        assert_eq!(radio.modem_revision.as_deref(), Some("Rev 1.0"));
        assert_eq!(radio.data_connected, Some(true));
        assert_eq!(radio.pin_lock_enabled, Some(true));
    }
}
