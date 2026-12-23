use std::ops::ControlFlow;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use tartarust_hid::{ControlNode, HidError, KeypadControl, Transport};
use tartarust_ipc::DeviceInfo;
use tartarust_ipc::model::{Effect, LightingState, Rgb, WaveDirection};
use tartarust_protocol::device::{self, DeviceMode};
use tartarust_protocol::{RazerReport, lighting};

use crate::ipc_server::EngineMessage;

/// Lighting works in both modes of the keypad (verified on hardware).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCommand {
    /// Writes all of it, because the keypad may show something else.
    ApplyLighting(LightingState),
    /// Writes only what was not written yet.
    UpdateLighting(LightingState),
    /// Leaves DRIVER mode and ends the thread.
    Stop,
}

/// The only owner of the keypad's control node. Nothing else in the daemon may wait for it, except
/// at start and exit: a command can block for seconds. What it learns about the device goes to the
/// engine as a message.
pub struct DeviceThread {
    pub commands: Sender<DeviceCommand>,
    opened: Receiver<Result<(), HidError>>,
    thread: JoinHandle<()>,
}

impl DeviceThread {
    pub fn spawn<Node: ControlNode + 'static>(
        open: impl FnMut() -> Result<Transport<Node>, HidError> + Send + 'static,
        mode: DeviceMode,
        engine_sender: Sender<EngineMessage>,
    ) -> Self {
        let (commands, command_receiver) = mpsc::channel();
        let (opened_sender, opened) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("tartarust-device".into())
            .spawn(move || match KeypadControl::open(open, mode) {
                Ok(control) => {
                    let _ = opened_sender.send(Ok(()));
                    let device_info = read_info(&control.transport);
                    let _ = engine_sender.send(EngineMessage::DeviceInfo(device_info));

                    let mut writer = LightingWriter::default();
                    while let Ok(command) = command_receiver.recv()
                        && writer
                            .handle(command, &command_receiver, &control.transport)
                            .is_continue()
                    {}
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot control the keypad; lighting disabled");
                    let _ = opened_sender.send(Err(error));
                }
            })
            .expect("spawning device thread");

        DeviceThread {
            commands,
            opened,
            thread,
        }
    }

    /// Returns once the keypad has confirmed its mode.
    pub fn wait_until_open(&self) -> Result<(), HidError> {
        self.opened.recv().expect("the device thread reports once")
    }

    pub fn stop(self) {
        let _ = self.commands.send(DeviceCommand::Stop);
        let _ = self.thread.join();
    }
}

/// Knows what the keypad was told last. A `None` is written with the next command.
#[derive(Default)]
struct LightingWriter {
    written_effect: Option<Effect>,
    written_brightness: Option<u8>,
}

impl LightingWriter {
    /// Returns when the keypad shows the newest wanted lighting. A slider produces values faster
    /// than the keypad takes them, about one in 16 ms, so older ones are skipped.
    fn handle<Node: ControlNode>(
        &mut self,
        command: DeviceCommand,
        newer_commands: &Receiver<DeviceCommand>,
        transport: &Transport<Node>,
    ) -> ControlFlow<()> {
        let mut commands = vec![command];
        let mut wanted = None;
        let mut is_uncertain = false;

        loop {
            for command in commands.drain(..).chain(newer_commands.try_iter()) {
                match command {
                    DeviceCommand::ApplyLighting(lighting) => {
                        *self = LightingWriter::default();
                        wanted = Some(lighting);
                    }
                    DeviceCommand::UpdateLighting(lighting) => wanted = Some(lighting),
                    DeviceCommand::Stop => return ControlFlow::Break(()),
                }
            }
            let Some(report) = wanted.as_ref().and_then(|wanted| self.next_report(wanted)) else {
                break;
            };

            if let Err(error) = transport.command(&report) {
                tracing::warn!(%error, "the keypad did not confirm a lighting command");
                is_uncertain |= !error.is_rejection();
            }
        }

        if is_uncertain {
            *self = LightingWriter::default();
        }
        ControlFlow::Continue(())
    }

    /// Counts a setting as written before the outcome is known, so that a value the keypad refuses
    /// is not sent again and again.
    fn next_report(&mut self, wanted: &LightingState) -> Option<RazerReport> {
        if self.written_effect.as_ref() != Some(&wanted.effect) {
            self.written_effect = Some(wanted.effect.clone());
            return Some(effect_report(&wanted.effect));
        }
        if self.written_brightness != Some(wanted.brightness) {
            self.written_brightness = Some(wanted.brightness);
            return Some(device::set_brightness(wanted.brightness));
        }
        None
    }
}

fn read_info<Node: ControlNode>(transport: &Transport<Node>) -> DeviceInfo {
    // An unplugged device keeps its fd open, so `connected` has to come from a
    // command that succeeds now.
    let firmware = transport
        .command(&device::get_firmware_version())
        .ok()
        .map(|response| device::parse_firmware_version(&response).to_string());
    let connected = firmware.is_some();
    let serial = transport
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tartarust_hid::fake::{Condition, FakeKeypad, Fault, SERIAL};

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

    fn lighting(effect: Effect, brightness: u8) -> LightingState {
        LightingState { effect, brightness }
    }

    /// Handles `commands` as if all of them were waiting, and returns what reached the keypad.
    fn write(
        writer: &mut LightingWriter,
        keypad: &FakeKeypad,
        commands: impl IntoIterator<Item = DeviceCommand>,
    ) -> Vec<RazerReport> {
        let earlier_writes = keypad.writes().len();
        let (command_sender, command_receiver) = mpsc::channel();
        for command in commands {
            command_sender.send(command).unwrap();
        }
        let first = command_receiver.recv().unwrap();
        let transport = Transport::over(keypad.clone());
        let _ = writer.handle(first, &command_receiver, &transport);
        keypad.writes().split_off(earlier_writes)
    }

    #[test]
    fn only_the_newest_lighting_and_only_changes_are_written() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let mut writer = LightingWriter::default();
        let waiting =
            (1..=50).map(|level| DeviceCommand::UpdateLighting(lighting(Effect::Spectrum, level)));
        assert_eq!(
            write(&mut writer, &keypad, waiting),
            [lighting::effect_spectrum(), device::set_brightness(50)]
        );

        let brighter = lighting(Effect::Spectrum, 60);
        let update = DeviceCommand::UpdateLighting(brighter.clone());
        assert_eq!(
            write(&mut writer, &keypad, [update.clone()]),
            [device::set_brightness(60)]
        );
        assert!(write(&mut writer, &keypad, [update]).is_empty());
        assert_eq!(
            write(
                &mut writer,
                &keypad,
                [DeviceCommand::ApplyLighting(brighter)]
            ),
            [lighting::effect_spectrum(), device::set_brightness(60)]
        );
    }

    #[test]
    fn a_refused_value_is_not_repeated_but_a_lost_one_is() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let mut writer = LightingWriter::default();
        let update = |level| DeviceCommand::UpdateLighting(lighting(Effect::Spectrum, level));

        keypad.fail_next([Fault::Rejected]);
        assert_eq!(
            write(&mut writer, &keypad, [update(1)]),
            [device::set_brightness(1)]
        );
        assert_eq!(
            write(&mut writer, &keypad, [update(2)]),
            [device::set_brightness(2)]
        );

        keypad.set_condition(Condition::Gone);
        assert!(write(&mut writer, &keypad, [update(3)]).is_empty());
        keypad.set_condition(Condition::Answering);
        assert_eq!(
            write(&mut writer, &keypad, [update(3)]),
            [lighting::effect_spectrum(), device::set_brightness(3)]
        );
    }

    #[test]
    fn stopping_leaves_driver_mode() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let (engine_sender, engine_receiver) = mpsc::channel();
        let node = keypad.clone();
        let device_thread = DeviceThread::spawn(
            move || Ok(Transport::over(node.clone())),
            DeviceMode::Driver,
            engine_sender,
        );

        device_thread.wait_until_open().unwrap();
        assert_eq!(keypad.mode(), DeviceMode::Driver);
        let Ok(EngineMessage::DeviceInfo(device_info)) = engine_receiver.recv() else {
            panic!("expected the device report");
        };
        assert_eq!(device_info.serial.as_deref(), Some(SERIAL));

        device_thread.stop();
        assert_eq!(keypad.mode(), DeviceMode::Normal);
    }
}
