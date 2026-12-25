//! The settings that the Naga V3 Pro keeps itself, on every computer. This is the only place that builds
//! commands which change them. They are only sent when the user saves, except the scroll mode: the mouse
//! has a single value for it, so a key that is bound to it changes the stored one, as the button of the
//! mouse does.
//!
//! The bytes are those that Synapse writes, except the polling rate and the time until sleep, which are
//! from OpenRazer.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::mouse_link::{Address, READ, Store, command};
use crate::report::RazerReport;

pub const MAX_DPI_STAGES: usize = 5;
pub const DPI_RANGE: RangeInclusive<u16> = 100..=50_000;
pub const SLEEP_SECONDS: RangeInclusive<u16> = 60..=900;
pub const LOW_BATTERY_PERCENT: RangeInclusive<u8> = 5..=25;
/// In hertz. How many of them the mouse takes depends on its connection.
pub const POLLING_RATES: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
/// The mouse divides this by the number that it is given.
const HIGHEST_POLLING_RATE: u16 = 8000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollMode {
    Tactile,
    FreeSpin,
    PrecisionTactile,
}

impl ScrollMode {
    const ALL: [ScrollMode; 3] = [
        ScrollMode::Tactile,
        ScrollMode::FreeSpin,
        ScrollMode::PrecisionTactile,
    ];

    pub fn from_byte(byte: u8) -> Option<Self> {
        Self::ALL.get(usize::from(byte)).copied()
    }

    /// After the last one comes the first again.
    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    /// The one that the button of the mouse sets, which goes up to the last one and back down.
    pub fn after_button(self, previous: ScrollMode) -> Self {
        match (self, previous) {
            (ScrollMode::FreeSpin, ScrollMode::PrecisionTactile) => ScrollMode::Tactile,
            (ScrollMode::FreeSpin, _) => ScrollMode::PrecisionTactile,
            _ => ScrollMode::FreeSpin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "setting", rename_all = "snake_case", deny_unknown_fields)]
pub enum StoredSetting {
    DpiStages {
        /// Counted from 1.
        active: u8,
        stages: Vec<u16>,
    },
    /// The mouse tells it over the dock, but not over its cable.
    PollingRate {
        hertz: u16,
    },
    /// The mouse also changes it with every press of its scroll mode button.
    ScrollMode {
        mode: ScrollMode,
    },
    ScrollAcceleration {
        enabled: bool,
    },
    /// Changes to free spin by itself while the wheel turns fast.
    SmartReel {
        enabled: bool,
    },
    SleepAfter {
        seconds: u16,
    },
    LowBattery {
        percent: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredKind {
    DpiStages,
    PollingRate,
    ScrollMode,
    ScrollAcceleration,
    SmartReel,
    SleepAfter,
    LowBattery,
}

impl StoredKind {
    pub const ALL: [StoredKind; 7] = [
        StoredKind::DpiStages,
        StoredKind::PollingRate,
        StoredKind::ScrollMode,
        StoredKind::ScrollAcceleration,
        StoredKind::SmartReel,
        StoredKind::SleepAfter,
        StoredKind::LowBattery,
    ];

    /// The class and the number of the write command. The read command has another bit set.
    fn command(self) -> (u8, u8) {
        match self {
            StoredKind::DpiStages => (0x04, 0x06),
            StoredKind::PollingRate => (0x00, 0x40),
            StoredKind::ScrollMode => (0x02, 0x30),
            StoredKind::ScrollAcceleration => (0x02, 0x16),
            StoredKind::SmartReel => (0x02, 0x17),
            StoredKind::SleepAfter => (0x07, 0x03),
            StoredKind::LowBattery => (0x07, 0x01),
        }
    }

    pub fn get(self, address: Address) -> RazerReport {
        let (class, id) = self.command();
        let (size, arguments) = match self {
            StoredKind::DpiStages => (0x26, &[Store::Stored as u8][..]),
            StoredKind::SleepAfter => (0x02, &[][..]),
            StoredKind::LowBattery => (0x01, &[][..]),
            StoredKind::PollingRate
            | StoredKind::ScrollMode
            | StoredKind::ScrollAcceleration
            | StoredKind::SmartReel => (0x02, &[Store::Stored as u8][..]),
        };
        command(address, class, READ | id, size, arguments)
    }

    /// Reads the answer to [`StoredKind::get`].
    pub fn parse(self, answer: &RazerReport) -> Option<StoredSetting> {
        let arguments = &answer.arguments;
        Some(match self {
            StoredKind::DpiStages => {
                let count = usize::from(arguments[2]).min(MAX_DPI_STAGES);
                let (stages, _) = arguments[3..].as_chunks::<7>();
                // A number, the DPI of both axes, and two zeros. Both axes are the same for all that
                // this driver writes.
                let stages = stages[..count].iter();
                StoredSetting::DpiStages {
                    active: arguments[1],
                    stages: stages
                        .map(|stage| u16::from_be_bytes([stage[1], stage[2]]))
                        .collect(),
                }
            }
            StoredKind::PollingRate => StoredSetting::PollingRate {
                hertz: HIGHEST_POLLING_RATE.checked_div(arguments[1].into())?,
            },
            StoredKind::ScrollMode => StoredSetting::ScrollMode {
                mode: ScrollMode::from_byte(arguments[1])?,
            },
            StoredKind::ScrollAcceleration => StoredSetting::ScrollAcceleration {
                enabled: arguments[1] == 1,
            },
            StoredKind::SmartReel => StoredSetting::SmartReel {
                enabled: arguments[1] == 1,
            },
            StoredKind::SleepAfter => StoredSetting::SleepAfter {
                seconds: u16::from_be_bytes([arguments[0], arguments[1]]),
            },
            StoredKind::LowBattery => {
                let level = u16::from(arguments[0]);
                StoredSetting::LowBattery {
                    percent: ((level * 100 + 127) / 255) as u8,
                }
            }
        })
    }
}

impl StoredSetting {
    pub fn kind(&self) -> StoredKind {
        match self {
            StoredSetting::DpiStages { .. } => StoredKind::DpiStages,
            StoredSetting::PollingRate { .. } => StoredKind::PollingRate,
            StoredSetting::ScrollMode { .. } => StoredKind::ScrollMode,
            StoredSetting::ScrollAcceleration { .. } => StoredKind::ScrollAcceleration,
            StoredSetting::SmartReel { .. } => StoredKind::SmartReel,
            StoredSetting::SleepAfter { .. } => StoredKind::SleepAfter,
            StoredSetting::LowBattery { .. } => StoredKind::LowBattery,
        }
    }

    /// Whether the mouse knows such a value.
    pub fn is_valid(&self) -> bool {
        match self {
            StoredSetting::DpiStages { active, stages } => {
                (1..=MAX_DPI_STAGES).contains(&stages.len())
                    && (1..=stages.len()).contains(&usize::from(*active))
                    && stages.iter().all(|dpi| DPI_RANGE.contains(dpi))
            }
            StoredSetting::PollingRate { hertz } => POLLING_RATES.contains(hertz),
            StoredSetting::ScrollMode { .. }
            | StoredSetting::ScrollAcceleration { .. }
            | StoredSetting::SmartReel { .. } => true,
            StoredSetting::SleepAfter { seconds } => SLEEP_SECONDS.contains(seconds),
            StoredSetting::LowBattery { percent } => LOW_BATTERY_PERCENT.contains(percent),
        }
    }

    /// Writes it into the mouse, and where that is something else, makes the mouse use it now.
    pub fn store(&self, address: Address) -> Vec<RazerReport> {
        let (class, id) = self.kind().command();
        let in_both = |size, value: &[u8]| {
            [Store::Stored, Store::Live]
                .map(|store| command(address, class, id, size, &[&[store as u8], value].concat()))
                .to_vec()
        };
        match self {
            StoredSetting::DpiStages { active, stages } => {
                let start = stages[usize::from(*active) - 1];
                vec![
                    write_stages(address, Store::Stored, *active, stages),
                    write_stages(address, Store::Live, *active, stages),
                    set_dpi(address, start),
                ]
            }
            StoredSetting::PollingRate { hertz } => {
                in_both(0x02, &[(HIGHEST_POLLING_RATE / hertz) as u8])
            }
            // The mouse has only one value for it, whichever store is written.
            StoredSetting::ScrollMode { mode } => {
                let arguments = [Store::Stored as u8, *mode as u8];
                vec![command(address, class, id, 0x02, &arguments)]
            }
            StoredSetting::ScrollAcceleration { enabled }
            | StoredSetting::SmartReel { enabled } => in_both(0x02, &[u8::from(*enabled)]),
            StoredSetting::SleepAfter { seconds } => {
                vec![command(address, class, id, 0x02, &seconds.to_be_bytes())]
            }
            StoredSetting::LowBattery { percent } => {
                let level = (u16::from(*percent) * 255 + 50) / 100;
                vec![command(address, class, id, 0x01, &[level as u8])]
            }
        }
    }
}

fn write_stages(address: Address, store: Store, active: u8, stages: &[u16]) -> RazerReport {
    let mut arguments = vec![store as u8, active, stages.len() as u8];
    // Written from 0, but the mouse reads them back from 1.
    for (number, dpi) in (0..).zip(stages) {
        let [high, low] = dpi.to_be_bytes();
        arguments.extend([number, high, low, high, low, 0, 0]);
    }
    command(address, 0x04, 0x06, 0x26, &arguments)
}

/// Until the mouse sleeps. What it has stored stays.
pub fn set_dpi(address: Address, dpi: u16) -> RazerReport {
    let [high, low] = dpi.to_be_bytes();
    let arguments = [Store::Live as u8, high, low, high, low, 0, 0];
    command(address, 0x04, 0x05, 0x07, &arguments)
}

pub fn get_dpi(address: Address) -> RazerReport {
    command(address, 0x04, READ | 0x05, 0x07, &[Store::Live as u8])
}

pub fn parse_dpi(answer: &RazerReport) -> u16 {
    u16::from_be_bytes([answer.arguments[1], answer.arguments[2]])
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUSE: Address = Address::FirstMouse;

    fn answer(kind: StoredKind, arguments: &[u8]) -> RazerReport {
        let mut answer = kind.get(MOUSE);
        answer.arguments[..arguments.len()].copy_from_slice(arguments);
        answer
    }

    fn examples() -> [StoredSetting; 7] {
        [
            StoredSetting::DpiStages {
                active: 3,
                stages: vec![400, 800, 1600, 3200, 6400],
            },
            StoredSetting::PollingRate { hertz: 500 },
            StoredSetting::ScrollMode {
                mode: ScrollMode::PrecisionTactile,
            },
            StoredSetting::ScrollAcceleration { enabled: true },
            StoredSetting::SmartReel { enabled: true },
            StoredSetting::SleepAfter { seconds: 300 },
            StoredSetting::LowBattery { percent: 5 },
        ]
    }

    /// The answers of the user's mouse, and after Synapse had written its own stages.
    #[test]
    fn what_the_mouse_has_stored_is_read() {
        let read = |kind: StoredKind, arguments: &[u8]| kind.parse(&answer(kind, arguments));
        let one_stage = [1, 1, 1, 1, 0x03, 0x20, 0x03, 0x20, 0, 0];
        assert_eq!(
            read(StoredKind::DpiStages, &one_stage),
            Some(StoredSetting::DpiStages {
                active: 1,
                stages: vec![800]
            })
        );
        let two_of_five = [
            1, 2, 5, 1, 0x01, 0x90, 0x01, 0x90, 0, 0, 2, 0x03, 0x20, 0x03, 0x20, 0, 0, 3, 0x06,
            0x40, 0x06, 0x40, 0, 0, 4, 0x0C, 0x80, 0x0C, 0x80, 0, 0, 5, 0x19, 0, 0x19, 0, 0, 0,
        ];
        assert_eq!(
            read(StoredKind::DpiStages, &two_of_five),
            Some(StoredSetting::DpiStages {
                active: 2,
                stages: vec![400, 800, 1600, 3200, 6400]
            })
        );
        assert_eq!(
            read(StoredKind::PollingRate, &[1, 8]),
            Some(StoredSetting::PollingRate { hertz: 1000 })
        );
        assert_eq!(read(StoredKind::PollingRate, &[1, 0]), None);
        assert_eq!(
            read(StoredKind::ScrollMode, &[1, 0]),
            Some(StoredSetting::ScrollMode {
                mode: ScrollMode::Tactile
            })
        );
        assert_eq!(
            read(StoredKind::SleepAfter, &[0x01, 0x2C]),
            Some(StoredSetting::SleepAfter { seconds: 300 })
        );
        assert_eq!(
            read(StoredKind::LowBattery, &[0x0D]),
            Some(StoredSetting::LowBattery { percent: 5 })
        );
    }

    /// The first two are the bytes in the capture of Synapse.
    #[test]
    fn settings_are_written_like_synapse_does() {
        let [stages, _, _, _, _, sleep, battery] = examples();
        let written = &stages.store(MOUSE)[0];
        assert_eq!((written.command_class, written.command_id), (0x04, 0x06));
        assert_eq!(written.data_size, 0x26);
        assert_eq!(
            written.arguments[..0x26],
            [
                1, 3, 5, 0, 0x01, 0x90, 0x01, 0x90, 0, 0, 1, 0x03, 0x20, 0x03, 0x20, 0, 0, 2, 0x06,
                0x40, 0x06, 0x40, 0, 0, 3, 0x0C, 0x80, 0x0C, 0x80, 0, 0, 4, 0x19, 0, 0x19, 0, 0, 0
            ]
        );
        assert_eq!(battery.store(MOUSE)[0].arguments[0], 0x0D);
        assert_eq!(sleep.store(MOUSE)[0].arguments[..2], [0x01, 0x2C]);
    }

    #[test]
    fn a_dpi_is_not_stored() {
        let report = set_dpi(MOUSE, 1600);
        assert_eq!(report.arguments[..5], [0, 0x06, 0x40, 0x06, 0x40]);
        assert_eq!(parse_dpi(&report), 1600);
    }

    /// As in the recording of four presses, and once more.
    #[test]
    fn the_scroll_mode_button_goes_up_and_down() {
        let (mut mode, mut previous) = (ScrollMode::Tactile, ScrollMode::Tactile);
        let presses = [(); 5].map(|()| {
            (mode, previous) = (mode.after_button(previous), mode);
            mode as u8
        });
        assert_eq!(presses, [1, 2, 1, 0, 1]);
    }

    #[test]
    fn every_kind_is_written_with_its_own_command() {
        for (setting, kind) in examples().iter().zip(StoredKind::ALL) {
            assert_eq!(setting.kind(), kind);
            assert!(setting.is_valid());
            let read = kind.get(MOUSE);
            let written = &setting.store(MOUSE)[0];
            assert_eq!(read.command_class, written.command_class);
            assert_eq!(read.command_id, READ | written.command_id);
        }
    }

    #[test]
    fn values_that_the_mouse_does_not_know_are_invalid() {
        let stages = |active, stages: &[u16]| StoredSetting::DpiStages {
            active,
            stages: stages.to_vec(),
        };
        let invalid = [
            stages(1, &[]),
            stages(0, &[800]),
            stages(2, &[800]),
            stages(1, &[50]),
            stages(1, &[800; MAX_DPI_STAGES + 1]),
            StoredSetting::PollingRate { hertz: 0 },
            StoredSetting::PollingRate { hertz: 3000 },
            StoredSetting::SleepAfter { seconds: 10 },
            StoredSetting::LowBattery { percent: 50 },
        ];
        for setting in invalid {
            assert!(!setting.is_valid(), "{setting:?}");
        }
    }
}
