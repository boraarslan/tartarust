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
    /// Does nothing if the keypad is in this mode already.
    SetMode(DeviceMode),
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
        engine_sender: Sender<EngineMessage>,
    ) -> Self {
        let (commands, command_receiver) = mpsc::channel();
        let (opened_sender, opened) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("tartarust-device".into())
            .spawn(
                move || match KeypadControl::open(open, DeviceMode::Normal) {
                    Ok(mut control) => {
                        let _ = opened_sender.send(Ok(()));
                        let device_info = read_info(&control.transport);
                        let _ = engine_sender.send(EngineMessage::DeviceInfo(device_info));

                        let mut writer = LightingWriter::default();
                        while let Ok(command) = command_receiver.recv()
                            && writer
                                .handle(command, &command_receiver, &mut control)
                                .is_continue()
                        {}
                    }
                    Err(error) => {
                        tracing::warn!(%error, "cannot control the keypad; lighting disabled");
                        let _ = opened_sender.send(Err(error));
                    }
                },
            )
            .expect("spawning device thread");

        DeviceThread {
            commands,
            opened,
            thread,
        }
    }

    /// Returns once the keypad is in NORMAL mode, in which it may not have been after a crash.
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
    fn handle<Node, Open>(
        &mut self,
        command: DeviceCommand,
        newer_commands: &Receiver<DeviceCommand>,
        control: &mut KeypadControl<Node, Open>,
    ) -> ControlFlow<()>
    where
        Node: ControlNode,
        Open: FnMut() -> Result<Transport<Node>, HidError>,
    {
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
                    DeviceCommand::SetMode(mode) => {
                        if let Err(error) = control.set_mode(mode) {
                            tracing::warn!(%error, ?mode, "cannot set the keypad's mode");
                        }
                    }
                    DeviceCommand::Stop => return ControlFlow::Break(()),
                }
            }
            let Some(reports) = wanted.as_ref().and_then(|wanted| self.next_reports(wanted)) else {
                break;
            };

            for report in reports {
                if let Err(error) = control.transport.command(&report) {
                    tracing::warn!(%error, "the keypad did not confirm a lighting command");
                    is_uncertain |= !error.is_rejection();
                }
            }
        }

        if is_uncertain {
            *self = LightingWriter::default();
        }
        ControlFlow::Continue(())
    }

    /// Counts a setting as written before the outcome is known, so that a value the keypad refuses
    /// is not sent again and again.
    fn next_reports(&mut self, wanted: &LightingState) -> Option<Vec<RazerReport>> {
        if self.written_effect.as_ref() != Some(&wanted.effect) {
            self.written_effect = Some(wanted.effect.clone());
            return Some(effect_reports(&wanted.effect));
        }
        if self.written_brightness != Some(wanted.brightness) {
            self.written_brightness = Some(wanted.brightness);
            return Some(vec![device::set_brightness(wanted.brightness)]);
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

fn effect_reports(effect: &Effect) -> Vec<RazerReport> {
    let report = match effect {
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
        Effect::Custom { frame } => {
            let mut colors = [lighting::Rgb::new(0, 0, 0); lighting::MATRIX_COLUMNS];
            for (column, color) in colors.iter_mut().zip(frame) {
                *column = to_protocol_color(*color);
            }
            let last_column = lighting::MATRIX_COLUMNS as u8 - 1;
            let upload = lighting::set_custom_frame(0, 0, last_column, &colors)
                .expect("one color for every column");
            return vec![upload, lighting::effect_custom_frame()];
        }
    };
    vec![report]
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
            for report in effect_reports(effect) {
                assert!(
                    report.verify_crc(),
                    "effect {effect:?} produced an invalid report"
                );
            }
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
            let report = &effect_reports(effect)[0];
            assert_eq!(report.command_class, 0x0F, "effect {effect:?}: wrong class");
            assert_eq!(report.command_id, 0x02, "effect {effect:?}: wrong id");
            assert_eq!(
                report.arguments[0], 0x00,
                "effect {effect:?}: arg0 != NOSTORE"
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
    fn painted_colors_are_uploaded_and_then_shown() {
        let frame = vec![Rgb::new(1, 2, 3), Rgb::new(4, 5, 6)];
        let mut colors = [lighting::Rgb::new(0, 0, 0); lighting::MATRIX_COLUMNS];
        colors[0] = lighting::Rgb::new(1, 2, 3);
        colors[1] = lighting::Rgb::new(4, 5, 6);
        assert_eq!(
            effect_reports(&Effect::Custom { frame }),
            [
                lighting::set_custom_frame(0, 0, 20, &colors).unwrap(),
                lighting::effect_custom_frame()
            ]
        );
    }

    #[test]
    fn brightness_command_carries_the_level() {
        // The arguments are [NOSTORE, ZERO_LED, level].
        let report = device::set_brightness(173);
        assert_eq!(report.arguments[2], 173, "brightness level byte mismatch");
    }

    fn lighting(effect: Effect, brightness: u8) -> LightingState {
        LightingState { effect, brightness }
    }

    type OpenFake = Box<dyn FnMut() -> Result<Transport<FakeKeypad>, HidError>>;

    struct Harness {
        keypad: FakeKeypad,
        control: KeypadControl<FakeKeypad, OpenFake>,
        writer: LightingWriter,
    }

    impl Harness {
        fn new() -> Self {
            let keypad = FakeKeypad::new(Duration::ZERO);
            let node = keypad.clone();
            let open: OpenFake = Box::new(move || Ok(Transport::over(node.clone())));
            Harness {
                keypad,
                control: KeypadControl::open(open, DeviceMode::Normal).unwrap(),
                writer: LightingWriter::default(),
            }
        }

        /// Handles `commands` as if all of them were waiting, and returns what reached the keypad.
        fn write(&mut self, commands: impl IntoIterator<Item = DeviceCommand>) -> Vec<RazerReport> {
            let earlier_writes = self.keypad.writes().len();
            let (command_sender, command_receiver) = mpsc::channel();
            for command in commands {
                command_sender.send(command).unwrap();
            }
            let first = command_receiver.recv().unwrap();
            let _ = self
                .writer
                .handle(first, &command_receiver, &mut self.control);
            self.keypad.writes().split_off(earlier_writes)
        }
    }

    #[test]
    fn only_the_newest_lighting_and_only_changes_are_written() {
        let mut harness = Harness::new();
        let waiting =
            (1..=50).map(|level| DeviceCommand::UpdateLighting(lighting(Effect::Spectrum, level)));
        assert_eq!(
            harness.write(waiting),
            [lighting::effect_spectrum(), device::set_brightness(50)]
        );

        let brighter = lighting(Effect::Spectrum, 60);
        let update = DeviceCommand::UpdateLighting(brighter.clone());
        assert_eq!(
            harness.write([update.clone()]),
            [device::set_brightness(60)]
        );
        assert!(harness.write([update]).is_empty());
        assert_eq!(
            harness.write([DeviceCommand::ApplyLighting(brighter)]),
            [lighting::effect_spectrum(), device::set_brightness(60)]
        );
    }

    #[test]
    fn a_refused_value_is_not_repeated_but_a_lost_one_is() {
        let mut harness = Harness::new();
        let update = |level| DeviceCommand::UpdateLighting(lighting(Effect::Spectrum, level));

        harness.keypad.fail_next([Fault::Rejected]);
        assert_eq!(harness.write([update(1)]), [device::set_brightness(1)]);
        assert_eq!(harness.write([update(2)]), [device::set_brightness(2)]);

        harness.keypad.set_condition(Condition::Gone);
        assert!(harness.write([update(3)]).is_empty());
        harness.keypad.set_condition(Condition::Answering);
        assert_eq!(
            harness.write([update(3)]),
            [lighting::effect_spectrum(), device::set_brightness(3)]
        );
    }

    #[test]
    fn stopping_leaves_driver_mode() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let (engine_sender, engine_receiver) = mpsc::channel();
        let node = keypad.clone();
        let device_thread =
            DeviceThread::spawn(move || Ok(Transport::over(node.clone())), engine_sender);

        device_thread.wait_until_open().unwrap();
        let Ok(EngineMessage::DeviceInfo(device_info)) = engine_receiver.recv() else {
            panic!("expected the device report");
        };
        assert_eq!(device_info.serial.as_deref(), Some(SERIAL));

        let driver_mode = DeviceCommand::SetMode(DeviceMode::Driver);
        device_thread.commands.send(driver_mode).unwrap();
        device_thread.stop();
        let modes = [DeviceMode::Driver, DeviceMode::Normal].map(device::set_device_mode);
        assert_eq!(keypad.writes(), modes);
    }
}
