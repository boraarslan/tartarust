use std::sync::mpsc::{Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tartarust_hid::Transport;
use tartarust_ipc::DeviceInfo;
use tartarust_ipc::model::{Effect, LightingState, Rgb, WaveDirection};
use tartarust_protocol::{RazerReport, device, lighting};

const EPIPE_RETRY_DELAY: Duration = Duration::from_millis(20);

/// The device accepts these directly; no driver-mode "acquire" step is needed
/// first (verified on hardware).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCommand {
    ApplyLighting(LightingState),
    SetBrightness(u8),
}

pub struct DeviceHandle {
    job_sender: Sender<Job>,
    join: Option<JoinHandle<()>>,
}

enum Job {
    Command(DeviceCommand),
    Query(std::sync::mpsc::Sender<DeviceInfo>),
}

impl DeviceHandle {
    pub fn send(&self, command: DeviceCommand) {
        let _ = self.job_sender.send(Job::Command(command));
    }

    pub fn query_info(&self) -> DeviceInfo {
        let (reply_sender, reply_receiver) = std::sync::mpsc::channel();
        if self.job_sender.send(Job::Query(reply_sender)).is_err() {
            return DeviceInfo {
                firmware: None,
                serial: None,
                connected: false,
            };
        }
        reply_receiver.recv().unwrap_or(DeviceInfo {
            firmware: None,
            serial: None,
            connected: false,
        })
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        // Dropping the real sender ends the thread's loop, so the join returns.
        let (disconnected_sender, _unused_receiver) = std::sync::mpsc::channel();
        self.job_sender = disconnected_sender;
        if let Some(thread_handle) = self.join.take() {
            let _ = thread_handle.join();
        }
    }
}

impl Drop for DeviceHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn spawn() -> DeviceHandle {
    let (job_sender, job_receiver) = std::sync::mpsc::channel::<Job>();
    let join = thread::Builder::new()
        .name("tartarust-device".into())
        .spawn(move || device_loop(job_receiver))
        .expect("spawning device thread");
    DeviceHandle {
        job_sender,
        join: Some(join),
    }
}

fn device_loop(job_receiver: Receiver<Job>) {
    let mut transport = match Transport::open() {
        Ok(opened) => {
            tracing::info!(path = %opened.path().display(), "opened device control interface");
            Some(opened)
        }
        Err(error) => {
            tracing::warn!(
                ?error,
                "device control interface unavailable; lighting disabled"
            );
            None
        }
    };

    for queued_job in job_receiver {
        match queued_job {
            Job::Command(DeviceCommand::ApplyLighting(state)) => {
                if let Some(open_transport) = transport.as_mut() {
                    apply_lighting(open_transport, &state);
                }
            }
            Job::Command(DeviceCommand::SetBrightness(level)) => {
                if let Some(open_transport) = transport.as_mut() {
                    send(open_transport, device::set_brightness(level), "brightness");
                }
            }
            Job::Query(reply) => {
                let device_info = read_info(transport.as_ref());
                let _ = reply.send(device_info);
            }
        }
    }
    tracing::debug!("device thread exiting; transport closed");
}

fn apply_lighting(transport: &Transport, state: &LightingState) {
    send(transport, effect_report(&state.effect), "effect");
    send(
        transport,
        device::set_brightness(state.brightness),
        "brightness",
    );
}

fn read_info(transport: Option<&Transport>) -> DeviceInfo {
    let Some(open_transport) = transport else {
        return DeviceInfo {
            firmware: None,
            serial: None,
            connected: false,
        };
    };

    // An unplugged device keeps its fd open, so `connected` has to come from a
    // command that succeeds now.
    let firmware = open_transport
        .command(&device::get_firmware_version())
        .ok()
        .map(|response| device::parse_firmware_version(&response).to_string());
    let connected = firmware.is_some();
    let serial = open_transport
        .command(&device::get_serial())
        .ok()
        .and_then(|response| device::parse_serial(&response).ok());

    DeviceInfo {
        firmware,
        serial,
        connected,
    }
}

fn effect_report(effect: &Effect) -> RazerReport {
    match effect {
        Effect::None => lighting::effect_none(),
        Effect::Spectrum => lighting::effect_spectrum(),
        Effect::Static { color } => lighting::effect_static(to_protocol_color(*color)),
        Effect::Wave { direction } => lighting::effect_wave(to_protocol_direction(*direction)),
        Effect::Reactive { speed, color } => {
            lighting::effect_reactive(*speed, to_protocol_color(*color))
        }
        Effect::Breathing { colors } => match colors.as_slice() {
            [] => lighting::effect_breathing_random(),
            [color] => lighting::effect_breathing_single(to_protocol_color(*color)),
            [first, second, ..] => lighting::effect_breathing_dual(
                to_protocol_color(*first),
                to_protocol_color(*second),
            ),
        },
        Effect::Starlight { speed, colors } => match colors.as_slice() {
            [] => lighting::effect_starlight_random(*speed),
            [color] => lighting::effect_starlight_single(*speed, to_protocol_color(*color)),
            [first, second, ..] => lighting::effect_starlight_dual(
                *speed,
                to_protocol_color(*first),
                to_protocol_color(*second),
            ),
        },
        // Per-key colors are not painted yet; only the custom-frame effect is set.
        Effect::Custom { .. } => lighting::effect_custom_frame(),
    }
}

fn to_protocol_color(color: Rgb) -> lighting::Rgb {
    lighting::Rgb::new(color.red, color.green, color.blue)
}

fn to_protocol_direction(direction: WaveDirection) -> lighting::WaveDirection {
    match direction {
        WaveDirection::Left => lighting::WaveDirection::Left,
        WaveDirection::Right => lighting::WaveDirection::Right,
    }
}

/// `Transport::command` does not retry an `EPIPE` stall in the send phase, which
/// USB contention (such as the OpenRazer kernel module) can cause.
fn send(transport: &Transport, report: RazerReport, what: &str) {
    match transport.command(&report) {
        Ok(_) => {}
        Err(error) if error.is_epipe_stall() => {
            tracing::debug!(%what, "EPIPE stall on send; retrying once after backoff");
            thread::sleep(EPIPE_RETRY_DELAY);
            if let Err(error) = transport.command(&report) {
                tracing::warn!(%what, ?error, "device command failed after EPIPE retry");
            }
        }
        Err(error) => tracing::warn!(%what, ?error, "device command failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_hid::HidError;

    #[test]
    fn every_effect_maps_to_a_report() {
        let effects = [
            Effect::None,
            Effect::Spectrum,
            Effect::Static {
                color: Rgb::new(1, 2, 3),
            },
            Effect::Wave {
                direction: WaveDirection::Left,
            },
            Effect::Reactive {
                speed: 2,
                color: Rgb::new(4, 5, 6),
            },
            Effect::Breathing { colors: vec![] },
            Effect::Breathing {
                colors: vec![Rgb::new(1, 1, 1)],
            },
            Effect::Breathing {
                colors: vec![Rgb::new(1, 1, 1), Rgb::new(2, 2, 2)],
            },
            Effect::Starlight {
                speed: 1,
                colors: vec![],
            },
            Effect::Starlight {
                speed: 1,
                colors: vec![Rgb::new(9, 9, 9)],
            },
            Effect::Custom {
                frame: vec![Rgb::new(0, 0, 0); 21],
            },
        ];
        for effect in &effects {
            let report = effect_report(effect);
            assert!(
                report.verify_crc(),
                "effect {effect:?} produced an invalid report"
            );
        }
    }

    #[test]
    fn matrix_effect_maps_to_correct_command_bytes() {
        let cases: &[(Effect, u8, Option<[u8; 3]>)] = &[
            (Effect::None, 0x00, None),
            (Effect::Spectrum, 0x03, None),
            (
                Effect::Static {
                    color: Rgb::new(10, 20, 30),
                },
                0x01,
                Some([10, 20, 30]),
            ),
            (
                Effect::Wave {
                    direction: WaveDirection::Right,
                },
                0x04,
                None,
            ),
            (
                Effect::Breathing {
                    colors: vec![Rgb::new(7, 8, 9)],
                },
                0x02,
                Some([7, 8, 9]),
            ),
            (
                Effect::Starlight {
                    speed: 3,
                    colors: vec![],
                },
                0x07,
                None,
            ),
        ];
        for (effect, expected_id, expected_color) in cases {
            let report = effect_report(effect);
            assert_eq!(report.command_class, 0x0F, "effect {effect:?}: wrong class");
            assert_eq!(report.command_id, 0x02, "effect {effect:?}: wrong id");
            assert_eq!(
                report.arguments[0], 0x01,
                "effect {effect:?}: arg0 != VARSTORE"
            );
            assert_eq!(
                report.arguments[1], 0x05,
                "effect {effect:?}: arg1 != BACKLIGHT_LED"
            );
            assert_eq!(
                report.arguments[2], *expected_id,
                "effect {effect:?}: wrong effect_id byte"
            );
            if let Some(color) = expected_color {
                // The color offset differs per effect.
                let found = report.arguments.windows(3).any(|window| window == color);
                assert!(
                    found,
                    "effect {effect:?}: color {color:?} not found in args {:?}",
                    &report.arguments[..12]
                );
            }
        }
    }

    #[test]
    fn custom_effect_maps_to_custom_frame_command() {
        let report = effect_report(&Effect::Custom {
            frame: vec![Rgb::new(0, 0, 0); 21],
        });
        assert!(report.verify_crc());
        assert_eq!(report.arguments[2], 0x08, "custom effect_id byte");
    }

    #[test]
    fn brightness_command_carries_the_level() {
        // The arguments are [VARSTORE, ZERO_LED, level].
        let report = device::set_brightness(173);
        assert_eq!(report.arguments[2], 173, "brightness level byte mismatch");
    }

    #[test]
    fn non_epipe_error_is_not_a_retriable_stall() {
        let io_error = HidError::Io {
            path: std::path::PathBuf::from("/dev/hidraw0"),
            source: std::io::Error::from(std::io::ErrorKind::BrokenPipe),
        };
        assert!(!io_error.is_epipe_stall());
    }
}
