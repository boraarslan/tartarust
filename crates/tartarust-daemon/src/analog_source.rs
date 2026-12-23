//! Turns DRIVER-mode grid pressure into the same [`EngineMessage::Input`] events
//! the digital reader sends.
//!
//! DRIVER mode silences only the grid: the thumb keys still arrive as HID reports
//! on the boot interface, so the digital readers keep running beside this source
//! and drop the codes in [`ClaimedKeys`]. Closing the fd does not leave DRIVER
//! mode; only the [`AnalogReader`]'s Drop (or
//! [`tartarust_hid::restore_normal_best_effort`]) restores NORMAL.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use evdev::KeyCode;
use tartarust_hid::AnalogReader;
use tartarust_protocol::{ANALOG_KEY_COUNT, AnalogFrame};

use crate::engine::parse_key;
use crate::ipc_server::EngineMessage;
use crate::state::{AnalogConfig, AnalogKey};

pub struct ActuationUpdate {
    pub index: usize,
    pub settings: AnalogKey,
}

/// Codes the analog source can synthesize right now, which the digital readers
/// drop so a key emitting on both paths is not fed to the engine twice. It
/// changes with `SetActuation`, and this module is its only writer. Readers
/// consult it on key-down only, so a key held across a change still releases.
pub type ClaimedKeys = Arc<RwLock<HashSet<u16>>>;

/// The codes the thumb keys emit in DRIVER mode. They are never claimed: a grid
/// binding that reused one would silence the physical thumb key.
const THUMB_AREA_CODES: [KeyCode; 5] = [
    KeyCode::KEY_LEFTALT,
    KeyCode::KEY_UP,
    KeyCode::KEY_DOWN,
    KeyCode::KEY_LEFT,
    KeyCode::KEY_RIGHT,
];

/// Known limitation: holding both a colliding grid key and the thumb key aliases
/// them, so the first release ends both.
fn publish_claimed(actuator: &Actuator, claimed: &ClaimedKeys) {
    let mut codes = actuator.claimed_codes();
    for thumb in THUMB_AREA_CODES {
        if codes.remove(&thumb.0) {
            tracing::warn!(
                key = ?thumb,
                "analog config claims a thumb-area key code; the physical thumb \
                 key's digital events will still flow (holding both keys at once \
                 aliases: the first release ends the pair)"
            );
        }
    }
    if let Ok(mut claimed_codes) = claimed.write() {
        *claimed_codes = codes;
    }
}

/// `active` means the source holds DRIVER mode, not that a frame arrived
/// recently: the device is silent while pressure is steady.
#[derive(Debug, Default)]
pub struct AnalogSnapshot {
    active: AtomicBool,
    pressures: Mutex<[u8; ANALOG_KEY_COUNT]>,
}

impl AnalogSnapshot {
    pub fn new() -> Arc<Self> {
        Arc::new(AnalogSnapshot::default())
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub fn pressures(&self) -> Vec<u8> {
        self.pressures
            .lock()
            .map(|pressures| pressures.to_vec())
            .unwrap_or_default()
    }

    fn store_frame(&self, frame: &AnalogFrame) {
        if let Ok(mut pressures) = self.pressures.lock() {
            *pressures = frame.pressures;
        }
    }

    #[cfg(test)]
    pub fn mark_active_for_test(&self) {
        self.active.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn store_frame_for_test(&self, index: usize, pressure: u8) {
        if let Ok(mut pressures) = self.pressures.lock() {
            pressures[index] = pressure;
        }
    }
}

const VALUE_DOWN: i32 = 1;
const VALUE_UP: i32 = 0;

struct KeyActuator {
    primary: KeyCode,
    actuation_point: u8,
    release_point: u8,
    second: Option<SecondStep>,

    primary_down: bool,
    second_down: bool,
}

struct SecondStep {
    key_code: KeyCode,
    actuation_point: u8,
    release_point: u8,
}

impl KeyActuator {
    fn apply(&mut self, pressure: u8, transitions: &mut Vec<(KeyCode, i32)>) {
        if self.primary_down {
            if pressure < self.release_point {
                self.primary_down = false;
                transitions.push((self.primary, VALUE_UP));
            }
        } else if pressure >= self.actuation_point {
            self.primary_down = true;
            transitions.push((self.primary, VALUE_DOWN));
        }

        if let Some(second) = &self.second {
            if self.second_down {
                if pressure < second.release_point {
                    self.second_down = false;
                    transitions.push((second.key_code, VALUE_UP));
                }
            } else if pressure >= second.actuation_point {
                self.second_down = true;
                transitions.push((second.key_code, VALUE_DOWN));
            }
        }
    }

    fn held_keys(&self) -> impl Iterator<Item = KeyCode> + '_ {
        let primary = self.primary_down.then_some(self.primary);
        let second = self
            .second
            .as_ref()
            .filter(|_| self.second_down)
            .map(|second| second.key_code);
        primary.into_iter().chain(second)
    }
}

/// The device only sends frames on change, so held state persists between them.
pub struct Actuator {
    /// Sorted by byte index, which fixes the order of same-frame events.
    keys: Vec<(usize, KeyActuator)>,
}

fn resolve_actuator(index: usize, settings: &AnalogKey) -> Option<KeyActuator> {
    if index >= ANALOG_KEY_COUNT {
        tracing::warn!(
            index,
            max = ANALOG_KEY_COUNT,
            "analog key index out of range; skipping"
        );
        return None;
    }
    let primary = parse_key(&settings.key_name).or_else(|| {
        tracing::warn!(name = %settings.key_name, index, "analog key has unknown evdev name; skipping");
        None
    })?;

    // Release fires on `pressure < release_point`, so a release point of 0 would
    // latch the key down, and one at or above actuation breaks hysteresis.
    let actuation_point = settings.actuation_point.max(1);
    let release_point = settings
        .release_point
        .min(actuation_point.saturating_sub(1))
        .max(1);

    let second = match (
        settings.second_actuation_point,
        settings.second_action.as_deref(),
    ) {
        (Some(point), Some(name)) => match parse_key(name) {
            Some(second_key) => {
                let point = point.max(1);
                let hysteresis = actuation_point.saturating_sub(release_point);
                Some(SecondStep {
                    key_code: second_key,
                    actuation_point: point,
                    release_point: point.saturating_sub(hysteresis).max(1),
                })
            }
            None => {
                tracing::warn!(
                    name,
                    index,
                    "analog second_action has unknown evdev name; ignoring second step"
                );
                None
            }
        },
        (Some(_), None) => {
            tracing::warn!(
                index,
                "analog key sets second_actuation_point without second_action; ignoring second step"
            );
            None
        }
        _ => None,
    };

    Some(KeyActuator {
        primary,
        actuation_point,
        release_point,
        second,
        primary_down: false,
        second_down: false,
    })
}

impl Actuator {
    pub fn from_config(config: &AnalogConfig) -> Self {
        let mut keys = Vec::new();
        for (index_text, settings) in &config.keys {
            let Ok(index) = index_text.parse::<usize>() else {
                tracing::warn!(key = %index_text, "analog key index is not a number; skipping");
                continue;
            };
            if let Some(actuator) = resolve_actuator(index, settings) {
                keys.push((index, actuator));
            }
        }
        // The config's string keys iterate with "10" before "2".
        keys.sort_by_key(|&(index, _)| index);
        tracing::info!(configured = keys.len(), "analog actuator built");
        Actuator { keys }
    }

    /// Keeps held state, so a key held during an edit does not glitch. Returns
    /// key-ups for held steps that the update removes or remaps.
    pub fn apply_update(&mut self, index: usize, settings: &AnalogKey) -> Vec<(KeyCode, i32)> {
        let Some(mut replacement) = resolve_actuator(index, settings) else {
            return Vec::new();
        };
        let mut releases = Vec::new();
        if let Some(slot) = self
            .keys
            .iter_mut()
            .find(|(existing_index, _)| *existing_index == index)
        {
            let previous = &mut slot.1;
            replacement.primary_down = previous.primary_down;
            if previous.primary_down && previous.primary != replacement.primary {
                releases.push((previous.primary, VALUE_UP));
                replacement.primary_down = false;
            }
            match (&previous.second, &replacement.second) {
                (Some(previous_step), Some(replacement_step))
                    if previous.second_down
                        && previous_step.key_code == replacement_step.key_code =>
                {
                    replacement.second_down = true;
                }
                (Some(previous_step), _) if previous.second_down => {
                    releases.push((previous_step.key_code, VALUE_UP));
                }
                _ => {}
            }
            *previous = replacement;
        } else {
            let insert_at = self
                .keys
                .partition_point(|(existing_index, _)| *existing_index < index);
            self.keys.insert(insert_at, (index, replacement));
        }
        releases
    }

    /// Derived from the built actuator, not the raw config: a claimed code that
    /// nothing synthesizes is a dead key.
    pub fn claimed_codes(&self) -> HashSet<u16> {
        self.keys
            .iter()
            .flat_map(|(_, actuator)| {
                std::iter::once(actuator.primary.0)
                    .chain(actuator.second.as_ref().map(|second| second.key_code.0))
            })
            .collect()
    }

    pub fn on_frame(&mut self, frame: &AnalogFrame) -> Vec<(KeyCode, i32)> {
        let mut transitions = Vec::new();
        for (index, actuator) in &mut self.keys {
            actuator.apply(frame.pressures[*index], &mut transitions);
        }
        transitions
    }

    pub fn release_all(&mut self) -> Vec<(KeyCode, i32)> {
        let mut releases = Vec::new();
        for (_, actuator) in &mut self.keys {
            for code in actuator.held_keys() {
                releases.push((code, VALUE_UP));
            }
            actuator.primary_down = false;
            actuator.second_down = false;
        }
        releases
    }
}

/// Call [`AnalogSource::stop_and_join`] before `process::exit`, which skips the
/// Drop that restores NORMAL.
pub struct AnalogSource {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AnalogSource {
    pub fn stop_and_join(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for AnalogSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// The reader is opened on the worker thread, which owns it, so its Drop restores
/// NORMAL there. `claimed` is seeded before this returns, so no digital reader
/// started afterwards sees an unseeded set.
pub fn spawn(
    config: AnalogConfig,
    engine_sender: Sender<EngineMessage>,
    armed: &'static AtomicBool,
    snapshot: Arc<AnalogSnapshot>,
    updates: Receiver<ActuationUpdate>,
    claimed: ClaimedKeys,
) -> Result<AnalogSource, tartarust_hid::HidError> {
    let stop = Arc::new(AtomicBool::new(false));
    let poll_timeout = Duration::from_millis(config.poll_interval_ms.max(1));

    let mut actuator = Actuator::from_config(&config);
    publish_claimed(&actuator, &claimed);

    let (ready_sender, ready_receiver) =
        std::sync::mpsc::channel::<Result<(), tartarust_hid::HidError>>();
    let thread_stop = stop.clone();
    let thread_armed = armed;
    let thread_snapshot = snapshot;

    let join = thread::Builder::new()
        .name("tartarust-analog".into())
        .spawn(move || {
            // Armed before `open`, which sends the DRIVER command: a panic in
            // between must still restore NORMAL. Over-arming is harmless.
            thread_armed.store(true, Ordering::SeqCst);
            let mut reader = match AnalogReader::open() {
                Ok(opened) => {
                    thread_snapshot.active.store(true, Ordering::SeqCst);
                    let _ = ready_sender.send(Ok(()));
                    opened
                }
                Err(error) => {
                    // `open` restores NORMAL itself when it fails.
                    thread_armed.store(false, Ordering::SeqCst);
                    let _ = ready_sender.send(Err(error));
                    return;
                }
            };
            tracing::info!(node = %reader.input_path().display(), "analog source running (DRIVER mode)");

            run_loop(
                &mut reader,
                &mut actuator,
                &engine_sender,
                &thread_stop,
                poll_timeout,
                &thread_snapshot,
                &updates,
                &claimed,
            );

            // Un-claimed before the reader drops: after a hidraw error the daemon
            // keeps running and the grid resumes digital reports, which a stale
            // set would swallow.
            if let Ok(mut claimed_codes) = claimed.write() {
                claimed_codes.clear();
            }
            thread_snapshot.active.store(false, Ordering::SeqCst);

            // Disarmed only after the drop, so the panic hook still covers the
            // NORMAL send.
            drop(reader);
            thread_armed.store(false, Ordering::SeqCst);
            tracing::debug!("analog source thread exiting");
        })
        .expect("spawning analog source thread");

    match ready_receiver.recv() {
        Ok(Ok(())) => Ok(AnalogSource {
            stop,
            join: Some(join),
        }),
        Ok(Err(error)) => {
            let _ = join.join();
            Err(error)
        }
        Err(_) => {
            let _ = join.join();
            Err(tartarust_hid::HidError::DeviceNotFound)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_loop(
    reader: &mut AnalogReader,
    actuator: &mut Actuator,
    engine_sender: &Sender<EngineMessage>,
    stop: &AtomicBool,
    poll_timeout: Duration,
    snapshot: &AnalogSnapshot,
    updates: &Receiver<ActuationUpdate>,
    claimed: &ClaimedKeys,
) {
    while !stop.load(Ordering::SeqCst) {
        let mut applied_any = false;
        while let Ok(update) = updates.try_recv() {
            let read_at = Instant::now();
            for (code, value) in actuator.apply_update(update.index, &update.settings) {
                if engine_sender
                    .send(EngineMessage::Input {
                        code,
                        value,
                        read_at,
                    })
                    .is_err()
                {
                    return;
                }
            }
            applied_any = true;
        }
        if applied_any {
            publish_claimed(actuator, claimed);
        }

        match reader.poll(poll_timeout) {
            Ok(Some(frame)) => {
                let read_at = Instant::now();
                snapshot.store_frame(&frame);
                for (code, value) in actuator.on_frame(&frame) {
                    if engine_sender
                        .send(EngineMessage::Input {
                            code,
                            value,
                            read_at,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(?error, "analog read error; source stopping");
                let read_at = Instant::now();
                for (code, value) in actuator.release_all() {
                    let _ = engine_sender.send(EngineMessage::Input {
                        code,
                        value,
                        read_at,
                    });
                }
                let _ = engine_sender.send(EngineMessage::InputLost);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AnalogKey, DEFAULT_ACTUATION_POINT, DEFAULT_HYSTERESIS};
    use std::collections::BTreeMap;

    fn frame_at(index: usize, pressure: u8) -> AnalogFrame {
        let mut pressures = [0u8; ANALOG_KEY_COUNT];
        pressures[index] = pressure;
        AnalogFrame { pressures }
    }

    #[test]
    fn builtin_map_resolves_every_actuator() {
        let keys = crate::state::default_analog_keys();
        assert_eq!(keys.len(), 20);
        for (index_text, settings) in &keys {
            let index: usize = index_text.parse().expect("built-in index is numeric");
            assert!(
                resolve_actuator(index, settings).is_some(),
                "built-in map entry {index} ({}) must resolve",
                settings.key_name
            );
        }
    }

    fn one_key(index: u8, key_name: &str) -> AnalogConfig {
        let mut keys = BTreeMap::new();
        keys.insert(
            index.to_string(),
            AnalogKey {
                key_name: key_name.into(),
                actuation_point: DEFAULT_ACTUATION_POINT,
                release_point: DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS,
                second_actuation_point: None,
                second_action: None,
            },
        );
        AnalogConfig {
            poll_interval_ms: 50,
            keys,
        }
    }

    fn dual_step(index: u8, primary_name: &str, second_name: &str) -> AnalogConfig {
        let mut keys = BTreeMap::new();
        keys.insert(
            index.to_string(),
            AnalogKey {
                key_name: primary_name.into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: Some(0xC0),
                second_action: Some(second_name.into()),
            },
        );
        AnalogConfig {
            poll_interval_ms: 50,
            keys,
        }
    }

    #[test]
    fn rising_across_actuation_emits_down() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert!(actuator.on_frame(&frame_at(5, 0x40)).is_empty());
        assert_eq!(
            actuator.on_frame(&frame_at(5, DEFAULT_ACTUATION_POINT)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
    }

    #[test]
    fn falling_below_release_emits_up_with_hysteresis() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        actuator.on_frame(&frame_at(5, 0xFF));
        let between = DEFAULT_ACTUATION_POINT - 1;
        assert!(
            actuator.on_frame(&frame_at(5, between)).is_empty(),
            "between release and actuation must NOT release (hysteresis)"
        );
        let below = DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS - 1;
        assert_eq!(
            actuator.on_frame(&frame_at(5, below)),
            vec![(KeyCode::KEY_Q, VALUE_UP)]
        );
    }

    #[test]
    fn no_chatter_around_threshold() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert_eq!(
            actuator.on_frame(&frame_at(5, DEFAULT_ACTUATION_POINT)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
        for _ in 0..10 {
            assert!(
                actuator
                    .on_frame(&frame_at(5, DEFAULT_ACTUATION_POINT))
                    .is_empty()
            );
            assert!(
                actuator
                    .on_frame(&frame_at(5, DEFAULT_ACTUATION_POINT - 1))
                    .is_empty()
            );
        }
    }

    #[test]
    fn held_key_stays_down_across_idle_gap() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0xFF)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
        assert!(actuator.on_frame(&frame_at(5, 0xFF)).is_empty());
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x00)),
            vec![(KeyCode::KEY_Q, VALUE_UP)]
        );
    }

    #[test]
    fn dual_step_crossing_emits_both_in_order() {
        let mut actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTSHIFT"));
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x60)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0xC0)),
            vec![(KeyCode::KEY_LEFTSHIFT, VALUE_DOWN)]
        );
        assert!(actuator.on_frame(&frame_at(5, 0xB8)).is_empty());
        // The second step releases below 0xC0 - 0x10 = 0xB0.
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0xAF)),
            vec![(KeyCode::KEY_LEFTSHIFT, VALUE_UP)]
        );
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x00)),
            vec![(KeyCode::KEY_Q, VALUE_UP)]
        );
    }

    #[test]
    fn fast_press_crosses_both_steps_in_one_frame() {
        let mut actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTSHIFT"));
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0xFF)),
            vec![
                (KeyCode::KEY_Q, VALUE_DOWN),
                (KeyCode::KEY_LEFTSHIFT, VALUE_DOWN)
            ]
        );
    }

    #[test]
    fn fast_release_drops_both_steps_in_one_frame() {
        let mut actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTSHIFT"));
        actuator.on_frame(&frame_at(5, 0xFF));
        let releases = actuator.on_frame(&frame_at(5, 0x00));
        assert!(releases.contains(&(KeyCode::KEY_Q, VALUE_UP)));
        assert!(releases.contains(&(KeyCode::KEY_LEFTSHIFT, VALUE_UP)));
        assert_eq!(releases.len(), 2);
    }

    #[test]
    fn multiple_keys_independent() {
        let mut keys = BTreeMap::new();
        keys.insert(
            "3".to_string(),
            AnalogKey {
                key_name: "KEY_A".into(),
                actuation_point: DEFAULT_ACTUATION_POINT,
                release_point: DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS,
                second_actuation_point: None,
                second_action: None,
            },
        );
        keys.insert(
            "7".to_string(),
            AnalogKey {
                key_name: "KEY_B".into(),
                actuation_point: DEFAULT_ACTUATION_POINT,
                release_point: DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS,
                second_actuation_point: None,
                second_action: None,
            },
        );
        let mut actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });
        let mut pressures = [0u8; ANALOG_KEY_COUNT];
        pressures[3] = 0xFF;
        pressures[7] = 0xFF;
        let presses = actuator.on_frame(&AnalogFrame { pressures });
        assert!(presses.contains(&(KeyCode::KEY_A, VALUE_DOWN)));
        assert!(presses.contains(&(KeyCode::KEY_B, VALUE_DOWN)));
        assert_eq!(presses.len(), 2);
    }

    #[test]
    fn eight_keys_in_one_frame_all_actuate_then_release() {
        const INDICES: [(u8, &str); 8] = [
            (0, "KEY_1"),
            (1, "KEY_2"),
            (2, "KEY_3"),
            (3, "KEY_4"),
            (4, "KEY_5"),
            (5, "KEY_6"),
            (6, "KEY_7"),
            (7, "KEY_8"),
        ];
        let mut keys = BTreeMap::new();
        for (index, name) in INDICES {
            keys.insert(
                index.to_string(),
                AnalogKey {
                    key_name: name.into(),
                    actuation_point: DEFAULT_ACTUATION_POINT,
                    release_point: DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS,
                    second_actuation_point: None,
                    second_action: None,
                },
            );
        }
        let mut actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });

        let mut pressures = [0u8; ANALOG_KEY_COUNT];
        for (index, _) in INDICES {
            pressures[index as usize] = 0xFF;
        }
        let presses = actuator.on_frame(&AnalogFrame { pressures });
        assert_eq!(
            presses.len(),
            8,
            "all 8 keys must actuate in one frame (NKRO)"
        );
        for (_, name) in INDICES {
            let code = name.parse::<KeyCode>().unwrap();
            assert!(
                presses.contains(&(code, VALUE_DOWN)),
                "{name} missing from the 8-key DOWN frame"
            );
        }

        let releases = actuator.on_frame(&AnalogFrame {
            pressures: [0u8; ANALOG_KEY_COUNT],
        });
        assert_eq!(releases.len(), 8, "all 8 keys must release in one frame");
        for (_, name) in INDICES {
            let code = name.parse::<KeyCode>().unwrap();
            assert!(
                releases.contains(&(code, VALUE_UP)),
                "{name} missing from the 8-key UP frame"
            );
        }
    }

    #[test]
    fn release_all_emits_up_for_held_keys() {
        let mut actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTSHIFT"));
        actuator.on_frame(&frame_at(5, 0xFF));
        let mut releases = actuator.release_all();
        releases.sort_by_key(|(code, _)| code.0);
        assert!(releases.contains(&(KeyCode::KEY_Q, VALUE_UP)));
        assert!(releases.contains(&(KeyCode::KEY_LEFTSHIFT, VALUE_UP)));
        assert!(actuator.release_all().is_empty());
    }

    #[test]
    fn out_of_range_index_skipped() {
        let actuator = Actuator::from_config(&one_key(99, "KEY_Q"));
        assert_eq!(actuator.keys.len(), 0);
    }

    #[test]
    fn unknown_key_name_skipped() {
        let actuator = Actuator::from_config(&one_key(5, "KEY_DEFINITELY_NOT_A_KEY"));
        assert_eq!(actuator.keys.len(), 0);
    }

    #[test]
    fn inverted_release_point_is_clamped_not_latched() {
        let mut keys = BTreeMap::new();
        keys.insert(
            "5".to_string(),
            AnalogKey {
                key_name: "KEY_Q".into(),
                actuation_point: 0x60,
                release_point: 0x80,
                second_actuation_point: None,
                second_action: None,
            },
        );
        let mut actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x60)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x00)),
            vec![(KeyCode::KEY_Q, VALUE_UP)]
        );
    }

    #[test]
    fn zero_actuation_point_is_clamped_not_latched() {
        let mut keys = BTreeMap::new();
        keys.insert(
            "5".to_string(),
            AnalogKey {
                key_name: "KEY_Q".into(),
                actuation_point: 0,
                release_point: 0,
                second_actuation_point: Some(0),
                second_action: Some("KEY_W".into()),
            },
        );
        let mut actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });
        assert_eq!(actuator.on_frame(&frame_at(5, 0x00)), vec![]);
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x40)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN), (KeyCode::KEY_W, VALUE_DOWN)]
        );
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x00)),
            vec![(KeyCode::KEY_Q, VALUE_UP), (KeyCode::KEY_W, VALUE_UP)]
        );
    }

    #[test]
    fn second_point_without_action_ignored() {
        let mut keys = BTreeMap::new();
        keys.insert(
            "5".to_string(),
            AnalogKey {
                key_name: "KEY_Q".into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: Some(0xC0),
                second_action: None,
            },
        );
        let mut actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0xFF)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
    }

    fn key_settings(key_name: &str, actuation_point: u8, release_point: u8) -> AnalogKey {
        AnalogKey {
            key_name: key_name.into(),
            actuation_point,
            release_point,
            second_actuation_point: None,
            second_action: None,
        }
    }

    #[test]
    fn apply_update_changes_thresholds_in_place() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert!(actuator.on_frame(&frame_at(5, 0x50)).is_empty());
        let releases = actuator.apply_update(5, &key_settings("KEY_Q", 0x40, 0x30));
        assert!(releases.is_empty());
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x50)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
    }

    #[test]
    fn apply_update_preserves_held_state_across_threshold_edit() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0xFF)),
            vec![(KeyCode::KEY_Q, VALUE_DOWN)]
        );
        assert!(
            actuator
                .apply_update(5, &key_settings("KEY_Q", 0x40, 0x30))
                .is_empty()
        );
        assert!(actuator.on_frame(&frame_at(5, 0xFF)).is_empty());
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x00)),
            vec![(KeyCode::KEY_Q, VALUE_UP)]
        );
    }

    #[test]
    fn apply_update_releases_old_key_when_primary_changes_while_held() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        actuator.on_frame(&frame_at(5, 0xFF));
        let releases = actuator.apply_update(5, &key_settings("KEY_W", 0x60, 0x50));
        assert_eq!(releases, vec![(KeyCode::KEY_Q, VALUE_UP)]);
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0xFF)),
            vec![(KeyCode::KEY_W, VALUE_DOWN)]
        );
    }

    #[test]
    fn apply_update_releases_held_second_step_when_removed() {
        let mut actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTSHIFT"));
        actuator.on_frame(&frame_at(5, 0xFF));
        let releases = actuator.apply_update(5, &key_settings("KEY_Q", 0x60, 0x50));
        assert_eq!(releases, vec![(KeyCode::KEY_LEFTSHIFT, VALUE_UP)]);
        assert_eq!(
            actuator.on_frame(&frame_at(5, 0x00)),
            vec![(KeyCode::KEY_Q, VALUE_UP)]
        );
    }

    #[test]
    fn apply_update_inserts_new_index() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert!(
            actuator
                .apply_update(8, &key_settings("KEY_W", 0x60, 0x50))
                .is_empty()
        );
        assert_eq!(
            actuator.on_frame(&frame_at(8, 0xFF)),
            vec![(KeyCode::KEY_W, VALUE_DOWN)]
        );
    }

    #[test]
    fn apply_update_invalid_index_is_noop() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert!(
            actuator
                .apply_update(99, &key_settings("KEY_W", 0x60, 0x50))
                .is_empty()
        );
        assert_eq!(actuator.keys.len(), 1);
    }

    #[test]
    fn claimed_codes_covers_primary_and_valid_second_action() {
        let actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTSHIFT"));
        let claimed_codes = actuator.claimed_codes();
        assert_eq!(claimed_codes.len(), 2);
        assert!(claimed_codes.contains(&KeyCode::KEY_Q.0));
        assert!(claimed_codes.contains(&KeyCode::KEY_LEFTSHIFT.0));
    }

    #[test]
    fn claimed_codes_excludes_entries_the_actuator_skips() {
        let mut keys = BTreeMap::new();
        keys.insert(
            "0".to_string(),
            AnalogKey {
                key_name: "KEY_Q".into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: None,
                second_action: Some("KEY_LEFTALT".into()),
            },
        );
        keys.insert("99".to_string(), key_settings("KEY_SPACE", 0x60, 0x50));
        keys.insert("grid".to_string(), key_settings("KEY_A", 0x60, 0x50));
        keys.insert("1".to_string(), key_settings("KEY_NOPE", 0x60, 0x50));
        keys.insert(
            "2".to_string(),
            AnalogKey {
                key_name: "KEY_B".into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: Some(0xC0),
                second_action: Some("KEY_ALSO_NOPE".into()),
            },
        );
        let actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });
        let claimed_codes = actuator.claimed_codes();
        assert_eq!(
            claimed_codes,
            HashSet::from([KeyCode::KEY_Q.0, KeyCode::KEY_B.0]),
            "only synthesizable codes may be claimed; got {claimed_codes:?}"
        );
    }

    #[test]
    fn claimed_codes_follows_apply_update() {
        let mut actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTALT"));
        assert!(actuator.claimed_codes().contains(&KeyCode::KEY_LEFTALT.0));

        actuator.apply_update(
            5,
            &AnalogKey {
                key_name: "KEY_Q".into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: Some(0xC0),
                second_action: Some("KEY_LEFTSHIFT".into()),
            },
        );
        let claimed_codes = actuator.claimed_codes();
        assert!(
            !claimed_codes.contains(&KeyCode::KEY_LEFTALT.0),
            "old second unclaimed"
        );
        assert!(
            claimed_codes.contains(&KeyCode::KEY_LEFTSHIFT.0),
            "new second claimed"
        );

        actuator.apply_update(5, &key_settings("KEY_Q", 0x60, 0x50));
        assert_eq!(actuator.claimed_codes(), HashSet::from([KeyCode::KEY_Q.0]));
    }

    #[test]
    fn publish_claimed_excludes_thumb_area_codes() {
        let actuator = Actuator::from_config(&dual_step(5, "KEY_Q", "KEY_LEFTALT"));
        let claimed: ClaimedKeys = Arc::new(RwLock::new(HashSet::new()));
        publish_claimed(&actuator, &claimed);
        let claimed_codes = claimed.read().unwrap();
        assert!(
            claimed_codes.contains(&KeyCode::KEY_Q.0),
            "ordinary claim must publish"
        );
        assert!(
            !claimed_codes.contains(&KeyCode::KEY_LEFTALT.0),
            "thumb-area code must never be published (it would kill the \
             physical thumb button)"
        );
    }

    #[test]
    fn publish_claimed_excludes_arrows_but_keeps_space() {
        let mut keys = BTreeMap::new();
        keys.insert("3".to_string(), key_settings("KEY_UP", 0x60, 0x50));
        keys.insert("19".to_string(), key_settings("KEY_SPACE", 0x60, 0x50));
        let actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });
        let claimed: ClaimedKeys = Arc::new(RwLock::new(HashSet::new()));
        publish_claimed(&actuator, &claimed);
        let claimed_codes = claimed.read().unwrap();
        assert_eq!(*claimed_codes, HashSet::from([KeyCode::KEY_SPACE.0]));
    }

    #[test]
    fn on_frame_emits_in_byte_index_order_across_digit_widths() {
        let mut keys = BTreeMap::new();
        keys.insert("10".to_string(), key_settings("KEY_A", 0x60, 0x50));
        keys.insert("2".to_string(), key_settings("KEY_LEFTSHIFT", 0x60, 0x50));
        let mut actuator = Actuator::from_config(&AnalogConfig {
            poll_interval_ms: 50,
            keys,
        });
        let mut pressures = [0u8; ANALOG_KEY_COUNT];
        pressures[2] = 0xFF;
        pressures[10] = 0xFF;
        assert_eq!(
            actuator.on_frame(&AnalogFrame { pressures }),
            vec![
                (KeyCode::KEY_LEFTSHIFT, VALUE_DOWN),
                (KeyCode::KEY_A, VALUE_DOWN)
            ],
            "byte 2 must emit before byte 10 (byte-index order)"
        );
    }

    #[test]
    fn apply_update_insert_keeps_byte_index_order() {
        let mut actuator = Actuator::from_config(&one_key(5, "KEY_Q"));
        assert!(
            actuator
                .apply_update(2, &key_settings("KEY_LEFTSHIFT", 0x60, 0x50))
                .is_empty()
        );
        let mut pressures = [0u8; ANALOG_KEY_COUNT];
        pressures[2] = 0xFF;
        pressures[5] = 0xFF;
        assert_eq!(
            actuator.on_frame(&AnalogFrame { pressures }),
            vec![
                (KeyCode::KEY_LEFTSHIFT, VALUE_DOWN),
                (KeyCode::KEY_Q, VALUE_DOWN)
            ],
            "an inserted lower index must emit before existing higher indices"
        );
    }

    #[test]
    fn snapshot_holds_last_frame_and_active_flag() {
        let snapshot = AnalogSnapshot::new();
        assert!(!snapshot.is_active());
        assert_eq!(snapshot.pressures(), vec![0u8; ANALOG_KEY_COUNT]);
        snapshot.store_frame(&frame_at(3, 0x7F));
        let pressures = snapshot.pressures();
        assert_eq!(pressures[3], 0x7F);
        assert_eq!(pressures.len(), ANALOG_KEY_COUNT);
    }
}
