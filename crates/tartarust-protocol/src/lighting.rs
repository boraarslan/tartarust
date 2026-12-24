//! Argument layouts are transcribed from `razer_chroma_extended_matrix_*` in OpenRazer
//! `razerchromacommon.c`.

use serde::{Deserialize, Serialize};

use crate::{
    command::{Command, TransactionId},
    error::ProtocolError,
    report::RazerReport,
};

/// Shows a setting without saving it on the keypad. While the keypad saves (storage 0x01, as OpenRazer
/// sends it), it reports no key for about 40 ms (measured with firmware v1.02).
pub const NOSTORE: u8 = 0x00;
pub const ZERO_LED: u8 = 0x00;
pub const BACKLIGHT_LED: u8 = 0x05;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EffectId {
    None = 0x00,
    Static = 0x01,
    Breathing = 0x02,
    Spectrum = 0x03,
    Wave = 0x04,
    Reactive = 0x05,
    Starlight = 0x07,
    CustomFrame = 0x08,
}

impl EffectId {
    const ALL: [EffectId; 8] = [
        EffectId::None,
        EffectId::Static,
        EffectId::Breathing,
        EffectId::Spectrum,
        EffectId::Wave,
        EffectId::Reactive,
        EffectId::Starlight,
        EffectId::CustomFrame,
    ];
}

/// What a device tells about an effect. Fields that the effect does not use can hold anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectAnswer {
    pub id: EffectId,
    pub direction: Option<WaveDirection>,
    pub speed: u8,
    pub colors: Vec<Rgb>,
}

/// `None` for an effect that this driver does not know.
pub fn parse_effect(answer: &RazerReport) -> Option<EffectAnswer> {
    let arguments = &answer.arguments;
    let id = EffectId::ALL
        .into_iter()
        .find(|id| *id as u8 == arguments[2])?;
    let direction = [WaveDirection::Left, WaveDirection::Right]
        .into_iter()
        .find(|direction| *direction as u8 == arguments[3]);
    let (colors, _) = arguments[6..].as_chunks::<3>();
    let count = usize::from(arguments[5]).min(2);
    Some(EffectAnswer {
        id,
        direction,
        speed: arguments[4],
        colors: colors[..count]
            .iter()
            .map(|[red, green, blue]| Rgb::new(*red, *green, *blue))
            .collect(),
    })
}

const EXTENDED_MATRIX_CLASS: u8 = 0x0F;
const EXTENDED_MATRIX_EFFECT_COMMAND_ID: u8 = 0x02;
const EXTENDED_MATRIX_FRAME_COMMAND_ID: u8 = 0x03;

pub const MATRIX_ROWS: usize = 1;
/// Columns 0 to 18 light the keys 01 to 19, column 19 the wheel and column 20 the key 20 (recorded with
/// firmware v1.02).
pub const MATRIX_COLUMNS: usize = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb {
    #[serde(rename = "r")]
    pub red: u8,
    #[serde(rename = "g")]
    pub green: u8,
    #[serde(rename = "b")]
    pub blue: u8,
}

impl Rgb {
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }
}

/// Values are OpenRazer's `WAVE_LEFT` and `WAVE_RIGHT`. There is no wire capture for this device, so
/// they are not verified on hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum WaveDirection {
    Left = 0x01,
    Right = 0x02,
}

/// How fast an effect moves, from 1 to 9. Two steps up are twice as fast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct EffectSpeed(u8);

impl EffectSpeed {
    pub const SLOWEST: EffectSpeed = EffectSpeed(1);
    pub const FASTEST: EffectSpeed = EffectSpeed(9);
    const NORMAL: EffectSpeed = EffectSpeed(5);
    /// What a device is told for the normal speed. A lower number is faster.
    const NORMAL_BYTE: f32 = 40.;

    pub fn is_normal(&self) -> bool {
        *self == Self::NORMAL
    }

    /// Compared with the normal speed.
    pub fn factor(self) -> f32 {
        2_f32.powf((f32::from(self.0) - f32::from(Self::NORMAL.0)) / 2.)
    }

    fn to_byte(self) -> u8 {
        (Self::NORMAL_BYTE / self.factor()).round() as u8
    }

    /// The nearest one. Devices tell 0 if nobody has given them a speed.
    pub fn from_byte(byte: u8) -> Self {
        if byte == 0 {
            return Self::NORMAL;
        }
        let steps = (Self::NORMAL_BYTE / f32::from(byte)).log2() * 2.;
        let speed = f32::from(Self::NORMAL.0) + steps.round();
        EffectSpeed(speed.clamp(1., 9.) as u8)
    }
}

impl Default for EffectSpeed {
    fn default() -> Self {
        Self::NORMAL
    }
}

impl From<EffectSpeed> for u8 {
    fn from(speed: EffectSpeed) -> u8 {
        speed.0
    }
}

impl TryFrom<u8> for EffectSpeed {
    type Error = ProtocolError;

    fn try_from(speed: u8) -> Result<Self, ProtocolError> {
        match speed {
            1..=9 => Ok(EffectSpeed(speed)),
            _ => Err(ProtocolError::InvalidArgument(
                "the speed of an effect is from 1 to 9",
            )),
        }
    }
}

/// For breathing, spectrum and wave. OpenRazer knows the place of the speed from the wave. That the other
/// two use it as well is a guess: the dock had 40 stored there for its spectrum. At the normal speed the
/// command stays as OpenRazer sends it.
pub fn with_speed(mut effect: RazerReport, speed: EffectSpeed) -> RazerReport {
    if !speed.is_normal() {
        effect.arguments[4] = speed.to_byte();
        effect.update_crc();
    }
    effect
}

fn effect_base(transaction_id: TransactionId, argument_size: u8, effect_id: EffectId) -> Command {
    Command::new(
        transaction_id,
        EXTENDED_MATRIX_CLASS,
        EXTENDED_MATRIX_EFFECT_COMMAND_ID,
        argument_size,
        &[NOSTORE, BACKLIGHT_LED, effect_id as u8],
    )
}

pub fn effect_none() -> RazerReport {
    effect_base(TransactionId::Lighting, 0x06, EffectId::None).to_report()
}

pub fn effect_spectrum() -> RazerReport {
    effect_base(TransactionId::Lighting, 0x06, EffectId::Spectrum).to_report()
}

pub fn effect_static(color: Rgb) -> RazerReport {
    let mut command = effect_base(TransactionId::Lighting, 0x09, EffectId::Static);
    command.arguments[5] = 0x01;
    command.arguments[6] = color.red;
    command.arguments[7] = color.green;
    command.arguments[8] = color.blue;
    command.to_report()
}

pub fn effect_wave(direction: WaveDirection) -> RazerReport {
    let mut command = effect_base(TransactionId::Lighting, 0x06, EffectId::Wave);
    command.arguments[3] = direction as u8;
    command.arguments[4] = 0x28; // speed, lower is faster (OpenRazer's default)
    command.to_report()
}

pub fn effect_reactive(speed: u8, color: Rgb) -> RazerReport {
    let mut command = effect_base(TransactionId::Lighting, 0x09, EffectId::Reactive);
    command.arguments[4] = speed.clamp(0x01, 0x04);
    command.arguments[5] = 0x01;
    command.arguments[6] = color.red;
    command.arguments[7] = color.green;
    command.arguments[8] = color.blue;
    command.to_report()
}

pub fn effect_breathing_single(color: Rgb) -> RazerReport {
    let mut command = effect_base(TransactionId::Breathing, 0x09, EffectId::Breathing);
    command.arguments[3] = 0x01;
    command.arguments[5] = 0x01;
    command.arguments[6] = color.red;
    command.arguments[7] = color.green;
    command.arguments[8] = color.blue;
    command.to_report()
}

pub fn effect_breathing_dual(first_color: Rgb, second_color: Rgb) -> RazerReport {
    let mut command = effect_base(TransactionId::Breathing, 0x0C, EffectId::Breathing);
    command.arguments[3] = 0x02;
    command.arguments[5] = 0x02;
    command.arguments[6] = first_color.red;
    command.arguments[7] = first_color.green;
    command.arguments[8] = first_color.blue;
    command.arguments[9] = second_color.red;
    command.arguments[10] = second_color.green;
    command.arguments[11] = second_color.blue;
    command.to_report()
}

pub fn effect_breathing_random() -> RazerReport {
    effect_base(TransactionId::Breathing, 0x06, EffectId::Breathing).to_report()
}

pub fn effect_starlight_random(speed: u8) -> RazerReport {
    let mut command = effect_base(TransactionId::Lighting, 0x06, EffectId::Starlight);
    command.arguments[4] = speed.clamp(0x01, 0x03);
    command.to_report()
}

pub fn effect_starlight_single(speed: u8, color: Rgb) -> RazerReport {
    let mut command = effect_base(TransactionId::Lighting, 0x09, EffectId::Starlight);
    command.arguments[4] = speed.clamp(0x01, 0x03);
    command.arguments[5] = 0x01;
    command.arguments[6] = color.red;
    command.arguments[7] = color.green;
    command.arguments[8] = color.blue;
    command.to_report()
}

pub fn effect_starlight_dual(speed: u8, first_color: Rgb, second_color: Rgb) -> RazerReport {
    let mut command = effect_base(TransactionId::Lighting, 0x0C, EffectId::Starlight);
    command.arguments[4] = speed.clamp(0x01, 0x03);
    command.arguments[5] = 0x02;
    command.arguments[6] = first_color.red;
    command.arguments[7] = first_color.green;
    command.arguments[8] = first_color.blue;
    command.arguments[9] = second_color.red;
    command.arguments[10] = second_color.green;
    command.arguments[11] = second_color.blue;
    command.to_report()
}

/// Makes the device show the frame uploaded with [`set_custom_frame`]. Unlike the other effects, it
/// names no LED.
pub fn effect_custom_frame() -> RazerReport {
    Command::new(
        TransactionId::Lighting,
        EXTENDED_MATRIX_CLASS,
        EXTENDED_MATRIX_EFFECT_COMMAND_ID,
        0x0C,
        &[NOSTORE, ZERO_LED, EffectId::CustomFrame as u8],
    )
    .to_report()
}

/// `data_size` of the Pro's custom-frame command (`packetLength` in
/// `razer_chroma_extended_matrix_set_custom_frame2`).
const CUSTOM_FRAME_PACKET_LENGTH: u8 = 0x47;

/// The uploaded frame is shown only after [`effect_custom_frame`].
pub fn set_custom_frame(
    row_index: u8,
    start_column: u8,
    stop_column: u8,
    colors: &[Rgb],
) -> Result<RazerReport, ProtocolError> {
    if (row_index as usize) >= MATRIX_ROWS {
        return Err(ProtocolError::InvalidArgument(
            "custom frame row_index beyond matrix rows",
        ));
    }
    if stop_column < start_column {
        return Err(ProtocolError::InvalidArgument(
            "custom frame stop_col < start_col",
        ));
    }
    if (stop_column as usize) >= MATRIX_COLUMNS {
        return Err(ProtocolError::InvalidArgument(
            "custom frame stop_col beyond matrix width",
        ));
    }
    let span = (stop_column - start_column) as usize + 1;
    if colors.len() != span {
        return Err(ProtocolError::InvalidArgument(
            "custom frame colour count != column span",
        ));
    }
    if 5 + span * 3 > 80 {
        return Err(ProtocolError::InvalidArgument(
            "custom frame row too long for argument payload",
        ));
    }

    let mut arguments = [0u8; 80];
    arguments[2] = row_index;
    arguments[3] = start_column;
    arguments[4] = stop_column;
    for (column_offset, color) in colors.iter().enumerate() {
        let red_index = 5 + column_offset * 3;
        arguments[red_index] = color.red;
        arguments[red_index + 1] = color.green;
        arguments[red_index + 2] = color.blue;
    }

    Ok(Command::new(
        TransactionId::Lighting,
        EXTENDED_MATRIX_CLASS,
        EXTENDED_MATRIX_FRAME_COMMAND_ID,
        CUSTOM_FRAME_PACKET_LENGTH,
        &arguments,
    )
    .to_report())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(report: &RazerReport) -> (u8, u8, u8, u8) {
        (
            report.transaction_id,
            report.data_size,
            report.command_class,
            report.command_id,
        )
    }

    #[test]
    fn none_and_spectrum() {
        let none = effect_none();
        assert_eq!(header(&none), (0x1F, 0x06, 0x0F, 0x02));
        assert_eq!(&none.arguments[..3], &[NOSTORE, BACKLIGHT_LED, 0x00]);
        assert!(none.verify_crc());

        let spectrum = effect_spectrum();
        assert_eq!(&spectrum.arguments[..3], &[NOSTORE, BACKLIGHT_LED, 0x03]);
        assert_eq!(spectrum.data_size, 0x06);
    }

    #[test]
    fn static_layout() {
        let report = effect_static(Rgb::new(0xAA, 0xBB, 0xCC));
        assert_eq!(header(&report), (0x1F, 0x09, 0x0F, 0x02));
        assert_eq!(
            &report.arguments[..9],
            &[0x00, 0x05, 0x01, 0x00, 0x00, 0x01, 0xAA, 0xBB, 0xCC]
        );
        assert!(report.verify_crc());
    }

    #[test]
    fn wave_layout() {
        let left = effect_wave(WaveDirection::Left);
        assert_eq!(left.data_size, 0x06);
        assert_eq!(&left.arguments[..5], &[0x00, 0x05, 0x04, 0x01, 0x28]);

        let right = effect_wave(WaveDirection::Right);
        assert_eq!(&right.arguments[..5], &[0x00, 0x05, 0x04, 0x02, 0x28]);
    }

    #[test]
    fn a_speed_replaces_only_its_own_byte() {
        let wave = effect_wave(WaveDirection::Left);
        assert_eq!(with_speed(wave.clone(), EffectSpeed::default()), wave);
        let speeds: Vec<EffectSpeed> = (1..=9).map(|speed| speed.try_into().unwrap()).collect();
        let bytes: Vec<u8> = speeds.iter().map(|speed| speed.to_byte()).collect();
        assert_eq!(bytes, [160, 113, 80, 57, 40, 28, 20, 14, 10]);
        for (speed, byte) in speeds.iter().zip(bytes) {
            assert_eq!(EffectSpeed::from_byte(byte), *speed);
            let report = with_speed(wave.clone(), *speed);
            assert_eq!(&report.arguments[..5], &[0, 5, 4, 1, byte]);
            assert!(report.verify_crc());
        }
        assert!(EffectSpeed::from_byte(0).is_normal());
        assert_eq!(EffectSpeed::from_byte(1), EffectSpeed::FASTEST);
        assert_eq!(EffectSpeed::from_byte(255), EffectSpeed::SLOWEST);
        assert!(EffectSpeed::try_from(0).is_err());
        assert!(EffectSpeed::try_from(10).is_err());
    }

    #[test]
    fn reactive_clamps_speed() {
        let report = effect_reactive(0xFF, Rgb::new(1, 2, 3));
        assert_eq!(report.data_size, 0x09);
        assert_eq!(
            &report.arguments[..9],
            &[0x00, 0x05, 0x05, 0x00, 0x04, 0x01, 1, 2, 3]
        );
    }

    #[test]
    fn breathing_uses_3f_transaction() {
        let single = effect_breathing_single(Rgb::new(9, 8, 7));
        assert_eq!(single.transaction_id, 0x3F, "breathing single tid");
        assert_eq!(single.data_size, 0x09);
        assert_eq!(
            &single.arguments[..9],
            &[0x00, 0x05, 0x02, 0x01, 0x00, 0x01, 9, 8, 7]
        );

        let dual = effect_breathing_dual(Rgb::new(1, 2, 3), Rgb::new(4, 5, 6));
        assert_eq!(dual.transaction_id, 0x3F, "breathing dual tid");
        assert_eq!(dual.data_size, 0x0C);
        assert_eq!(
            &dual.arguments[..12],
            &[0x00, 0x05, 0x02, 0x02, 0x00, 0x02, 1, 2, 3, 4, 5, 6]
        );

        let random = effect_breathing_random();
        assert_eq!(random.transaction_id, 0x3F, "breathing random tid");
        assert_eq!(random.data_size, 0x06);
        assert_eq!(&random.arguments[..3], &[0x00, 0x05, 0x02]);
    }

    #[test]
    fn starlight_variants() {
        let random = effect_starlight_random(0xFF);
        assert_eq!(random.transaction_id, 0x1F);
        assert_eq!(random.data_size, 0x06);
        assert_eq!(&random.arguments[..5], &[0x00, 0x05, 0x07, 0x00, 0x03]);

        let single = effect_starlight_single(2, Rgb::new(10, 20, 30));
        assert_eq!(single.data_size, 0x09);
        assert_eq!(
            &single.arguments[..9],
            &[0x00, 0x05, 0x07, 0x00, 0x02, 0x01, 10, 20, 30]
        );

        let dual = effect_starlight_dual(1, Rgb::new(1, 2, 3), Rgb::new(4, 5, 6));
        assert_eq!(dual.data_size, 0x0C);
        assert_eq!(
            &dual.arguments[..12],
            &[0x00, 0x05, 0x07, 0x00, 0x01, 0x02, 1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn custom_frame_mode_switch() {
        let report = effect_custom_frame();
        assert_eq!(header(&report), (0x1F, 0x0C, 0x0F, 0x02));
        assert_eq!(&report.arguments[..3], &[0x00, 0x00, 0x08]);
    }

    #[test]
    fn set_custom_frame_layout() {
        let colors = [Rgb::new(0xFF, 0x00, 0x00), Rgb::new(0x00, 0xFF, 0x00)];
        let report = set_custom_frame(0, 3, 4, &colors).unwrap();
        assert_eq!(header(&report), (0x1F, 0x47, 0x0F, 0x03));
        assert_eq!(
            &report.arguments[..11],
            &[
                0x00, 0x00, 0x00, 0x03, 0x04, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00
            ]
        );
        assert!(report.verify_crc());
    }

    #[test]
    fn set_custom_frame_full_row() {
        let colors: Vec<Rgb> = (0..MATRIX_COLUMNS as u8)
            .map(|column| Rgb::new(column, column, column))
            .collect();
        let report = set_custom_frame(0, 0, (MATRIX_COLUMNS - 1) as u8, &colors).unwrap();
        assert_eq!(report.arguments[4], 20);
        assert_eq!(&report.arguments[5..8], &[0, 0, 0]);
        assert_eq!(&report.arguments[5 + 60..5 + 63], &[20, 20, 20]);
    }

    #[test]
    fn set_custom_frame_rejects_bad_spans() {
        assert!(
            set_custom_frame(1, 0, 0, &[Rgb::new(0, 0, 0)]).is_err(),
            "row beyond matrix rows"
        );
        assert!(set_custom_frame(0, 5, 4, &[]).is_err(), "stop < start");
        assert!(
            set_custom_frame(0, 0, 21, &[]).is_err(),
            "stop beyond matrix width"
        );
        assert!(
            set_custom_frame(0, 0, 1, &[Rgb::new(0, 0, 0)]).is_err(),
            "colour count mismatch"
        );
    }
}
