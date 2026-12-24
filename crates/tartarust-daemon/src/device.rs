use std::ops::ControlFlow;
use std::sync::mpsc::{Receiver, Sender};

use tartarust_hid::{ControlNode, KeypadControl, Transport};
use tartarust_ipc::model::{Effect, LightingState, Rgb};
use tartarust_protocol::RazerReport;
use tartarust_protocol::device::{self, DeviceMode};
use tartarust_protocol::lighting::{self, EffectId, EffectSpeed, with_speed};

use crate::ipc_server::EngineMessage;
use crate::link::Attachment;

/// Lighting works in both modes of the keypad (verified on hardware).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCommand {
    /// Writes all of it, because the keypad may show something else.
    ApplyLighting(LightingState),
    /// Writes only what was not written yet.
    UpdateLighting(LightingState),
    /// The input thread has the keys for itself.
    Grabbed,
    /// Does nothing if the keypad is in this mode already.
    SetMode(DeviceMode),
    /// Leaves DRIVER mode and ends the link.
    Stop,
}

/// The only owner of the keypad's control node. Nothing else in the daemon may wait for it, except at
/// the end: a command can block for seconds.
pub struct Owner<Node: ControlNode> {
    pub control: KeypadControl<Node>,
    /// Set once the keys are grabbed.
    mode: DeviceMode,
    /// Sent to the engine then.
    attachment: Option<Attachment>,
    engine_sender: Sender<EngineMessage>,
    /// What the keypad was told last. A `None` is written with the next command.
    written_effect: Option<Effect>,
    written_brightness: Option<u8>,
}

impl<Node: ControlNode> Owner<Node> {
    pub fn new(
        control: KeypadControl<Node>,
        mode: DeviceMode,
        attachment: Attachment,
        engine_sender: Sender<EngineMessage>,
    ) -> Self {
        Owner {
            control,
            mode,
            attachment: Some(attachment),
            engine_sender,
            written_effect: None,
            written_brightness: None,
        }
    }

    /// Returns when the keypad shows the newest wanted lighting. A slider produces values faster
    /// than the keypad takes them, about one in 16 ms, so older ones are skipped.
    pub fn handle(
        &mut self,
        command: DeviceCommand,
        newer_commands: &Receiver<DeviceCommand>,
    ) -> ControlFlow<()> {
        let mut commands = vec![command];
        let mut wanted = None;
        let mut is_uncertain = false;

        loop {
            for command in commands.drain(..).chain(newer_commands.try_iter()) {
                match command {
                    DeviceCommand::ApplyLighting(lighting) => {
                        self.forget_lighting();
                        wanted = Some(lighting);
                    }
                    DeviceCommand::UpdateLighting(lighting) => wanted = Some(lighting),
                    DeviceCommand::Grabbed => {
                        self.set_mode(self.mode);
                        if let Some(attachment) = self.attachment.take() {
                            let _ = self.engine_sender.send(EngineMessage::Attached(attachment));
                        }
                    }
                    DeviceCommand::SetMode(mode) => self.set_mode(mode),
                    DeviceCommand::Stop => return ControlFlow::Break(()),
                }
            }
            let Some(reports) = wanted.as_ref().and_then(|wanted| self.next_reports(wanted)) else {
                break;
            };

            for report in reports {
                if let Err(error) = self.control.transport.command(&report) {
                    tracing::warn!(%error, "the keypad did not confirm a lighting command");
                    is_uncertain |= !error.is_rejection();
                }
            }
        }

        if is_uncertain {
            self.forget_lighting();
        }
        ControlFlow::Continue(())
    }

    /// A failure is not the end: in analog mode the next grid key shows that the mode is wrong.
    fn set_mode(&mut self, mode: DeviceMode) {
        if let Err(error) = self.control.set_mode(mode) {
            tracing::warn!(%error, ?mode, "cannot set the keypad's mode");
        }
    }

    fn forget_lighting(&mut self) {
        self.written_effect = None;
        self.written_brightness = None;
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

/// The firmware version and the serial number, as far as the keypad tells them.
pub fn read_identity<Node: ControlNode>(
    transport: &Transport<Node>,
) -> (Option<String>, Option<String>) {
    let firmware = transport
        .command(&device::get_firmware_version())
        .map(|response| device::parse_firmware_version(&response).to_string());
    let serial = transport
        .command(&device::get_serial())
        .ok()
        .and_then(|response| device::parse_serial(&response).ok());
    (firmware.ok(), serial)
}

pub fn effect_reports(effect: &Effect) -> Vec<RazerReport> {
    let report = match effect {
        Effect::None => lighting::effect_none(),
        Effect::Spectrum { speed } => with_speed(lighting::effect_spectrum(), *speed),
        Effect::Static { color } => lighting::effect_static(*color),
        Effect::Wave { direction, speed } => with_speed(lighting::effect_wave(*direction), *speed),
        Effect::Reactive { speed, color } => lighting::effect_reactive(*speed, *color),
        Effect::Breathing { colors, speed } => {
            let breathing = match colors.as_slice() {
                [] => lighting::effect_breathing_random(),
                [color] => lighting::effect_breathing_single(*color),
                [first, second, ..] => lighting::effect_breathing_dual(*first, *second),
            };
            with_speed(breathing, *speed)
        }
        Effect::Starlight { speed, colors } => match colors.as_slice() {
            [] => lighting::effect_starlight_random(*speed),
            [color] => lighting::effect_starlight_single(*speed, *color),
            [first, second, ..] => lighting::effect_starlight_dual(*speed, *first, *second),
        },
        Effect::Custom { frame } => {
            let mut colors = [Rgb::new(0, 0, 0); lighting::MATRIX_COLUMNS];
            for (column, color) in colors.iter_mut().zip(frame) {
                *column = *color;
            }
            let last_column = lighting::MATRIX_COLUMNS as u8 - 1;
            let upload = lighting::set_custom_frame(0, 0, last_column, &colors)
                .expect("one color for every column");
            return vec![upload, lighting::effect_custom_frame()];
        }
    };
    vec![report]
}

/// Reads what the mouse or the dock tells about its effect. `None` if the settings have no such effect.
pub fn effect_of(answer: &RazerReport) -> Option<Effect> {
    let told = lighting::parse_effect(answer)?;
    let first_color = told.colors.first().copied();
    Some(match told.id {
        EffectId::None => Effect::None,
        EffectId::Static => Effect::Static {
            color: first_color?,
        },
        EffectId::Breathing => Effect::Breathing {
            colors: told.colors,
            speed: EffectSpeed::from_byte(told.speed),
        },
        EffectId::Spectrum => Effect::Spectrum {
            speed: EffectSpeed::from_byte(told.speed),
        },
        EffectId::Wave => Effect::Wave {
            direction: told.direction?,
            speed: EffectSpeed::from_byte(told.speed),
        },
        EffectId::Reactive => Effect::Reactive {
            speed: told.speed.clamp(1, 4),
            color: first_color?,
        },
        EffectId::Starlight => Effect::Starlight {
            speed: told.speed.clamp(1, 3),
            colors: told.colors,
        },
        EffectId::CustomFrame => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use tartarust_hid::fake::{Condition, FakeKeypad, Fault, SERIAL};
    use tartarust_ipc::WaveDirection;

    #[test]
    fn every_effect_maps_to_a_report() {
        let effects = [
            Effect::None,
            Effect::default(),
            Effect::Spectrum {
                speed: EffectSpeed::SLOWEST,
            },
            Effect::Static {
                color: Rgb::new(1, 2, 3),
            },
            Effect::Wave {
                direction: WaveDirection::Left,
                speed: EffectSpeed::FASTEST,
            },
            Effect::Reactive {
                speed: 2,
                color: Rgb::new(4, 5, 6),
            },
            Effect::Breathing {
                colors: vec![],
                speed: EffectSpeed::FASTEST,
            },
            Effect::Breathing {
                colors: vec![Rgb::new(1, 1, 1)],
                speed: EffectSpeed::SLOWEST,
            },
            Effect::Breathing {
                colors: vec![Rgb::new(1, 1, 1), Rgb::new(2, 2, 2)],
                speed: EffectSpeed::default(),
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
            // A device answers with the same arguments.
            let read = effect_of(effect_reports(effect).last().unwrap());
            match effect {
                Effect::Custom { .. } => assert_eq!(read, None),
                _ => assert_eq!(read.as_ref(), Some(effect)),
            }
        }
    }

    /// What the user's mouse and dock had stored, and the dock while it charged the mouse.
    #[test]
    fn stored_effects_are_read() {
        let read = |arguments: &[u8]| {
            let mut answer = RazerReport::new();
            answer.arguments[..arguments.len()].copy_from_slice(arguments);
            effect_of(&answer)
        };
        let dock = [1, 0x0F, 3, 1, 0x28, 1, 255, 255, 255, 255, 255, 255];
        assert_eq!(read(&dock), Some(Effect::default()));
        assert_eq!(read(&[0, 1, 3, 0, 0, 0]), Some(Effect::default()));
        let charging = [0, 0x0F, 1, 1, 0x28, 1, 0, 255, 0, 0, 255, 0];
        let color = Rgb::new(0, 255, 0);
        assert_eq!(read(&charging), Some(Effect::Static { color }));
        assert_eq!(read(&[1, 0x0F, 0x0A, 1, 0x28]), None, "a wheel effect");
    }

    #[test]
    fn matrix_effect_maps_to_correct_command_bytes() {
        let cases: &[(Effect, u8, Option<[u8; 3]>)] = &[
            (Effect::None, 0x00, None),
            (Effect::default(), 0x03, None),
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
                    speed: EffectSpeed::default(),
                },
                0x04,
                None,
            ),
            (
                Effect::Breathing {
                    colors: vec![Rgb::new(7, 8, 9)],
                    speed: EffectSpeed::default(),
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
        let mut colors = [Rgb::new(0, 0, 0); lighting::MATRIX_COLUMNS];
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

    struct Harness {
        keypad: FakeKeypad,
        owner: Owner<FakeKeypad>,
        engine_receiver: Receiver<EngineMessage>,
    }

    impl Harness {
        fn new(mode: DeviceMode) -> Self {
            let keypad = FakeKeypad::new(Duration::ZERO);
            let transport = Transport::over(keypad.clone());
            let control = KeypadControl::open(transport, DeviceMode::Normal).unwrap();
            let (firmware, serial) = read_identity(&control.transport);
            let attachment = Attachment {
                firmware,
                serial,
                commands: mpsc::channel().0,
                analog: None,
            };
            let (engine_sender, engine_receiver) = mpsc::channel();
            Harness {
                keypad,
                owner: Owner::new(control, mode, attachment, engine_sender),
                engine_receiver,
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
            let _ = self.owner.handle(first, &command_receiver);
            self.keypad.writes().split_off(earlier_writes)
        }
    }

    #[test]
    fn only_the_newest_lighting_and_only_changes_are_written() {
        let mut harness = Harness::new(DeviceMode::Normal);
        let waiting =
            (1..=50).map(|level| DeviceCommand::UpdateLighting(lighting(Effect::default(), level)));
        assert_eq!(
            harness.write(waiting),
            [lighting::effect_spectrum(), device::set_brightness(50)]
        );

        let brighter = lighting(Effect::default(), 60);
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
        let mut harness = Harness::new(DeviceMode::Normal);
        let update = |level| DeviceCommand::UpdateLighting(lighting(Effect::default(), level));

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
    fn the_engine_gets_the_keypad_after_the_grab_and_in_the_right_mode() {
        let mut harness = Harness::new(DeviceMode::Driver);
        assert!(harness.engine_receiver.try_recv().is_err());

        harness.write([DeviceCommand::Grabbed]);
        assert_eq!(harness.keypad.mode(), DeviceMode::Driver);
        let Ok(EngineMessage::Attached(attachment)) = harness.engine_receiver.try_recv() else {
            panic!("expected the keypad");
        };
        assert_eq!(attachment.firmware.as_deref(), Some("v1.02"));
        assert_eq!(attachment.serial.as_deref(), Some(SERIAL));

        drop(harness.owner);
        assert_eq!(harness.keypad.mode(), DeviceMode::Normal);
    }
}
