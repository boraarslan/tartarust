//! The Mouse Dock Pro: a thread that owns its control node and a thread that reads its notices. Its
//! pointer reports go to the desktop untouched.

use std::convert::Infallible;
use std::io::Read;
use std::ops::ControlFlow;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use tartarust_hid::{ControlNode, DockControl, HidError, open_dock_notices};
use tartarust_ipc::config::DockConfig;
use tartarust_ipc::{MouseProduct, PairedMouse, Pairing, Problem, Refusal};
use tartarust_protocol::dock::{self, LightSetting, Notice, Store};
use tartarust_protocol::{RazerReport, device as keypad};

use crate::device::effect_reports;
use crate::ipc_server::{EngineMessage, Reply};
use crate::supervisor::Hotplug;

const RETRY_PAUSE: Duration = Duration::from_secs(5);
/// Synapse's search took ten seconds.
const SEARCH_TIME: Duration = Duration::from_secs(30);
const CONNECT_TIME: Duration = Duration::from_secs(10);
const NOTICE_BUFFER_LENGTH: usize = 64;

pub enum DockMessage {
    /// The answer to [`DockEvent::Attached`].
    Start(DockConfig),
    /// Only what has changed is written.
    Light(DockConfig),
    /// The dock may have lost its live light with the power.
    Resumed,
    Pair(Reply),
    Unpair(MouseProduct, Reply),
    Notice(Notice),
    Unplugged,
}

pub enum DockEvent {
    Attached {
        firmware: Option<String>,
        messages: Sender<DockMessage>,
    },
    Slots(Vec<Option<PairedMouse>>),
    Pairing(Pairing),
    Detached,
}

/// Starts the threads when a dock is there and starts them again when they end.
pub async fn supervise(mut hotplug: Hotplug, engine_sender: Sender<EngineMessage>) -> Infallible {
    let mut last_failure = None;
    loop {
        let parts = DockControl::open().and_then(|control| Ok((control, open_dock_notices()?)));
        match parts {
            Ok((control, notices)) => {
                last_failure = None;
                // An error means that the thread has panicked, which is an end, too.
                let _ = spawn(control, notices, engine_sender.clone()).await;
                let _ = engine_sender.send(EngineMessage::Dock(DockEvent::Detached));
                tokio::time::sleep(RETRY_PAUSE).await;
            }
            Err(HidError::DeviceNotFound) => {
                let _ = engine_sender.send(EngineMessage::Dock(DockEvent::Detached));
                hotplug.wait().await;
            }
            Err(error) => {
                let reason = error.to_string();
                if last_failure.as_ref() != Some(&reason) {
                    tracing::warn!("cannot use the dock yet: {reason}");
                    let problem = Problem::DockUnusable {
                        reason: reason.clone(),
                    };
                    let _ = engine_sender.send(EngineMessage::Problem(problem));
                }
                last_failure = Some(reason);
                let _ = tokio::time::timeout(RETRY_PAUSE, hotplug.wait()).await;
            }
        }
    }
}

/// The receiver hears of the end.
pub fn spawn<Node: ControlNode + Send + 'static>(
    control: DockControl<Node>,
    mut notices: impl Read + Send + 'static,
    engine_sender: Sender<EngineMessage>,
) -> oneshot::Receiver<()> {
    let (message_sender, messages) = mpsc::channel();
    let notice_sender = message_sender.clone();
    thread::Builder::new()
        .name("tartarust-dock-notices".into())
        .spawn(move || {
            let mut report = [0; NOTICE_BUFFER_LENGTH];
            while let Ok(length @ 1..) = notices.read(&mut report) {
                if let Some(notice) = Notice::decode(&report[..length])
                    && notice_sender.send(DockMessage::Notice(notice)).is_err()
                {
                    return;
                }
            }
            let _ = notice_sender.send(DockMessage::Unplugged);
        })
        .expect("spawning the thread for the dock's notices");

    let (ended_sender, ended) = oneshot::channel();
    thread::Builder::new()
        .name("tartarust-dock".into())
        .spawn(move || {
            Owner::new(control, engine_sender).run(message_sender, &messages);
            let _ = ended_sender.send(());
        })
        .expect("spawning the dock's thread");
    ended
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LightSettings {
    effect: bool,
    brightness: bool,
}

/// The only owner of the dock's control node.
struct Owner<Node: ControlNode> {
    control: DockControl<Node>,
    engine_sender: Sender<EngineMessage>,
    wanted: DockConfig,
    has_to_write: LightSettings,
    is_mouse_linked: bool,
    pairing: Pairing,
    /// When to give up.
    pairing_deadline: Option<Instant>,
}

impl<Node: ControlNode> Owner<Node> {
    fn new(control: DockControl<Node>, engine_sender: Sender<EngineMessage>) -> Self {
        Owner {
            control,
            engine_sender,
            wanted: DockConfig::default(),
            has_to_write: LightSettings::default(),
            is_mouse_linked: false,
            pairing: Pairing::Idle,
            pairing_deadline: None,
        }
    }

    fn run(&mut self, message_sender: Sender<DockMessage>, messages: &Receiver<DockMessage>) {
        let firmware = self.control.command(dock::get_firmware_version());
        let firmware = firmware.map(|answer| keypad::parse_firmware_version(&answer).to_string());
        self.tell(DockEvent::Attached {
            firmware: firmware.ok(),
            messages: message_sender,
        });
        self.read_slots();

        loop {
            let message = match self.pairing_deadline {
                Some(deadline) => {
                    messages.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let next = match message {
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => self.give_up_pairing(),
                Err(RecvTimeoutError::Disconnected) => ControlFlow::Break(()),
            };
            if next.is_break() {
                return;
            }

            // A slider produces values faster than the dock takes them, so newer ones come first.
            loop {
                for message in messages.try_iter() {
                    if self.handle(message).is_break() {
                        return;
                    }
                }
                if !self.write_light() {
                    break;
                }
            }
        }
    }

    fn handle(&mut self, message: DockMessage) -> ControlFlow<()> {
        match message {
            DockMessage::Start(wanted) => self.start(wanted),
            DockMessage::Light(wanted) => {
                self.has_to_write.effect |= wanted.effect != self.wanted.effect;
                self.has_to_write.brightness |= wanted.brightness != self.wanted.brightness;
                self.wanted = wanted;
            }
            DockMessage::Resumed | DockMessage::Notice(Notice::ChargingEnded) => {
                self.has_to_write = LightSettings {
                    effect: self.wanted.effect.is_some(),
                    brightness: self.wanted.brightness.is_some(),
                };
            }
            DockMessage::Pair(reply_sender) => {
                let outcome = self.control.command(dock::search_mouse());
                if outcome.is_ok() {
                    self.set_pairing(Pairing::Searching, Some(SEARCH_TIME));
                }
                self.answer(to_refusal(outcome), reply_sender);
            }
            DockMessage::Unpair(mouse, reply_sender) => {
                let outcome = self.unpair(mouse);
                self.answer(outcome, reply_sender);
            }
            DockMessage::Notice(Notice::LinkChanged) => {
                self.read_slots();
            }
            DockMessage::Notice(Notice::MouseFound(mouse)) => {
                if self.pairing == Pairing::Searching {
                    match self.control.command(dock::pair(mouse)) {
                        Ok(_) => {
                            self.set_pairing(Pairing::Connecting { mouse }, Some(CONNECT_TIME))
                        }
                        Err(error) => {
                            tracing::warn!(%error, %mouse, "the dock does not pair");
                            self.set_pairing(Pairing::Failed { mouse }, None);
                        }
                    }
                }
            }
            DockMessage::Notice(Notice::Paired) => {
                if let Pairing::Connecting { mouse } = self.pairing {
                    self.read_slots();
                    self.set_pairing(Pairing::Paired { mouse }, None);
                }
            }
            DockMessage::Unplugged => return ControlFlow::Break(()),
        }
        ControlFlow::Continue(())
    }

    fn give_up_pairing(&mut self) -> ControlFlow<()> {
        let pairing = match self.pairing {
            // The notice may have been lost.
            Pairing::Connecting { mouse } => match self.has_mouse(mouse) {
                true => Pairing::Paired { mouse },
                false => Pairing::Failed { mouse },
            },
            _ => Pairing::NotFound,
        };
        self.set_pairing(pairing, None);
        ControlFlow::Continue(())
    }

    fn unpair(&mut self, mouse: MouseProduct) -> Result<(), Refusal> {
        if !self.has_mouse(mouse) {
            return Err(Refusal::NoSuchMouse { mouse });
        }
        to_refusal(self.control.command(dock::unpair(mouse)))?;
        self.set_pairing(Pairing::Idle, None);
        match self.has_mouse(mouse) {
            true => Err(Refusal::DockFailed {
                detail: "it still remembers the mouse".into(),
            }),
            false => Ok(()),
        }
    }

    fn has_mouse(&mut self, mouse: MouseProduct) -> bool {
        let slots = self.read_slots();
        slots.iter().flatten().any(|paired| paired.product == mouse)
    }

    fn read_slots(&mut self) -> Vec<Option<PairedMouse>> {
        match self.control.command(dock::get_slots()) {
            Ok(answer) => {
                let slots = dock::parse_slots(&answer);
                self.is_mouse_linked =
                    matches!(slots.first(), Some(Some(mouse)) if mouse.is_linked);
                self.tell(DockEvent::Slots(slots.clone()));
                slots
            }
            Err(error) => {
                tracing::warn!(%error, "the dock does not tell which mice it has");
                Vec::new()
            }
        }
    }

    fn set_pairing(&mut self, pairing: Pairing, time_limit: Option<Duration>) {
        self.pairing = pairing;
        self.pairing_deadline = time_limit.map(|time_limit| Instant::now() + time_limit);
        self.tell(DockEvent::Pairing(pairing));
    }

    /// Finds out what has to be written at the start.
    fn start(&mut self, wanted: DockConfig) {
        self.wanted = wanted;
        // The dock shows the charge of the mouse, and tells when that ends.
        let is_charging = self.is_mouse_linked
            && self
                .control
                .command(dock::get_charging())
                .is_ok_and(|answer| dock::parse_charging(&answer));
        if is_charging {
            return;
        }

        // Without a wanted light, one from before the start of the daemon has to go.
        let mut is_other_light = |setting| {
            let mut read = |store| self.control.command(dock::get_light(setting, store));
            match (read(Store::Live), read(Store::Stored)) {
                (Ok(live), Ok(stored)) => !dock::is_same_light(&live, &stored),
                _ => false,
            }
        };
        self.has_to_write = LightSettings {
            effect: self.wanted.effect.is_some() || is_other_light(LightSetting::Effect),
            brightness: self.wanted.brightness.is_some()
                || is_other_light(LightSetting::Brightness),
        };
    }

    /// Writes one setting and returns false if there is none to write. A value that the dock refuses
    /// is not tried again.
    fn write_light(&mut self) -> bool {
        let (setting, reports) = if std::mem::take(&mut self.has_to_write.effect) {
            let effect = self.wanted.effect.as_ref().map(effect_reports);
            let to_dock = |reports: Vec<_>| reports.into_iter().map(dock::set_effect).collect();
            (LightSetting::Effect, effect.map(to_dock))
        } else if std::mem::take(&mut self.has_to_write.brightness) {
            let brightness = self.wanted.brightness.map(dock::set_brightness);
            (
                LightSetting::Brightness,
                brightness.map(|report| vec![report]),
            )
        } else {
            return false;
        };

        let outcome = match reports {
            Some(reports) => Ok(reports),
            None => {
                let stored = self
                    .control
                    .command(dock::get_light(setting, Store::Stored));
                stored.map(|answer| vec![dock::show_light(&answer)])
            }
        };
        let outcome = outcome.and_then(|reports| {
            let mut reports = reports.into_iter();
            reports.try_for_each(|report| self.control.command(report).map(drop))
        });
        if let Err(error) = outcome {
            tracing::warn!(%error, ?setting, "the dock did not take its light");
        }
        true
    }

    fn tell(&self, event: DockEvent) {
        let _ = self.engine_sender.send(EngineMessage::Dock(event));
    }

    /// Through the engine, so that the client gets the new state first.
    fn answer(&self, outcome: Result<(), Refusal>, reply_sender: Reply) {
        let _ = self.engine_sender.send(EngineMessage::DockAnswer {
            outcome,
            reply_sender,
        });
    }
}

fn to_refusal(outcome: Result<RazerReport, HidError>) -> Result<(), Refusal> {
    outcome.map(drop).map_err(|error| Refusal::DockFailed {
        detail: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use tartarust_hid::Transport;
    use tartarust_hid::fake::FakeDock;
    use tartarust_ipc::{Effect, Rgb};

    const SPECTRUM: u8 = 3;
    const STATIC: u8 = 1;

    /// Runs the owner on this thread, with everything in the channel already.
    fn run(owner: &mut Owner<FakeDock>, messages: impl IntoIterator<Item = DockMessage>) {
        let (sender, receiver) = mpsc::channel();
        for message in messages.into_iter().chain([DockMessage::Unplugged]) {
            sender.send(message).unwrap();
        }
        owner.run(sender, &receiver);
    }

    fn owner_of(dock: &FakeDock) -> (Owner<FakeDock>, Receiver<EngineMessage>) {
        let (engine_sender, engine_receiver) = mpsc::channel();
        let control = DockControl::over(Transport::over(dock.clone()));
        (Owner::new(control, engine_sender), engine_receiver)
    }

    fn green(brightness: Option<u8>) -> DockConfig {
        DockConfig {
            effect: Some(Effect::Static {
                color: Rgb::new(0, 255, 0),
            }),
            brightness,
        }
    }

    /// As they are in the capture of a pairing.
    fn notice(bytes: &[u8]) -> Option<DockMessage> {
        let mut report = [0; 16];
        report[..bytes.len()].copy_from_slice(bytes);
        Notice::decode(&report).map(DockMessage::Notice)
    }

    fn naga() -> MouseProduct {
        "00e8".parse().unwrap()
    }

    /// Handles the message and returns the number of writes after it.
    fn writes_after(owner: &mut Owner<FakeDock>, dock: &FakeDock, message: DockMessage) -> usize {
        let before = dock.writes().len();
        assert!(owner.handle(message).is_continue());
        while owner.write_light() {}
        dock.writes().len() - before
    }

    #[test]
    fn a_dock_without_settings_is_left_alone() {
        let dock = FakeDock::new();
        let (mut owner, _events) = owner_of(&dock);
        let messages = [
            DockMessage::Start(DockConfig::default()),
            DockMessage::Resumed,
            DockMessage::Notice(Notice::ChargingEnded),
            DockMessage::Light(DockConfig::default()),
        ];
        for message in messages {
            assert_eq!(writes_after(&mut owner, &dock, message), 0);
        }
    }

    #[test]
    fn a_light_is_written_once_and_taken_back() {
        let dock = FakeDock::new();
        let (mut owner, _events) = owner_of(&dock);
        let mut writes = |message| writes_after(&mut owner, &dock, message);
        assert_eq!(writes(DockMessage::Start(green(Some(40)))), 2);
        assert_eq!(dock.light(), (STATIC, 40));
        assert_eq!(writes(DockMessage::Light(green(Some(40)))), 0);
        assert_eq!(writes(DockMessage::Light(green(Some(41)))), 1);
        assert_eq!(writes(DockMessage::Resumed), 2);

        // As after Discard.
        assert_eq!(writes(DockMessage::Light(DockConfig::default())), 2);
        assert_eq!(dock.light(), (SPECTRUM, 0xFF));
        assert!(dock.has_stored_light());
    }

    #[test]
    fn a_light_from_before_the_start_goes() {
        let dock = FakeDock::new();
        let (mut owner, _events) = owner_of(&dock);
        writes_after(&mut owner, &dock, DockMessage::Light(green(Some(40))));

        let (mut owner, _events) = owner_of(&dock);
        let start = DockMessage::Start(DockConfig::default());
        assert_eq!(writes_after(&mut owner, &dock, start), 2);
        assert_eq!(dock.light(), (SPECTRUM, 0xFF));
    }

    #[test]
    fn the_charge_is_shown_until_the_mouse_leaves_the_dock() {
        let dock = FakeDock::new();
        dock.charge();
        for (wanted, expected) in [(DockConfig::default(), SPECTRUM), (green(None), STATIC)] {
            dock.charge();
            let (mut owner, _events) = owner_of(&dock);
            owner.read_slots();
            let start = DockMessage::Start(wanted);
            assert_eq!(writes_after(&mut owner, &dock, start), 0);

            dock.end_charging();
            let ended = DockMessage::Notice(Notice::ChargingEnded);
            writes_after(&mut owner, &dock, ended);
            assert_eq!(dock.light().0, expected);
        }
    }

    #[test]
    fn of_many_values_only_the_newest_is_written() {
        let dock = FakeDock::new();
        let (mut owner, _events) = owner_of(&dock);
        run(
            &mut owner,
            (0..=100).map(|level| DockMessage::Light(green(Some(level)))),
        );
        assert!(dock.writes().len() <= 3, "{}", dock.writes().len());

        let (mut owner, _events) = owner_of(&dock);
        for level in 0..100 {
            let _ = owner.handle(DockMessage::Light(green(Some(level))));
        }
        assert_eq!(
            writes_after(&mut owner, &dock, DockMessage::Light(green(Some(100)))),
            2
        );
        assert_eq!(dock.light(), (STATIC, 100));
    }

    #[test]
    fn a_refused_light_is_not_sent_again_and_again() {
        let dock = FakeDock::new();
        dock.refuse();
        let (mut owner, _events) = owner_of(&dock);
        let mut writes = |message| writes_after(&mut owner, &dock, message);
        assert_eq!(writes(DockMessage::Light(green(Some(1)))), 2);
        assert_eq!(writes(DockMessage::Light(green(Some(1)))), 0);
    }

    #[test]
    fn a_pairing_goes_as_in_the_capture() {
        let dock = FakeDock::new();
        let (mut owner, events) = owner_of(&dock);
        let (reply_sender, mut reply) = oneshot::channel();
        let (unpair_sender, _unpaired) = oneshot::channel();
        let captured: [&[u8]; 5] = [
            &[5, 9, 2, 1],
            &[5, 0x37, 1],
            &[5, 0x37, 2, 1, 0, 0xE8],
            &[5, 0x36, 1],
            &[5, 0x36, 2],
        ];
        // Found before anybody has asked for it, so it does not count.
        let early = notice(captured[2]);
        let search = Some(DockMessage::Pair(reply_sender));
        let captured = captured.into_iter().map(notice);
        let unpair = Some(DockMessage::Unpair(naga(), unpair_sender));
        let messages = [early, search].into_iter().chain(captured).chain([unpair]);
        run(&mut owner, messages.flatten());

        let ids: Vec<u8> = dock.writes().iter().map(|write| write.command_id).collect();
        assert_eq!(ids, [0x46, 0x41, 0x42]);
        let mut pairings = Vec::new();
        let mut slots = Vec::new();
        for message in events.try_iter() {
            match message {
                EngineMessage::Dock(DockEvent::Pairing(pairing)) => pairings.push(pairing),
                EngineMessage::Dock(DockEvent::Slots(read)) => slots.push(read),
                EngineMessage::DockAnswer {
                    outcome,
                    reply_sender,
                } => {
                    let _ = reply_sender.send(outcome);
                }
                _ => {}
            }
        }
        let mouse = naga();
        assert_eq!(
            pairings,
            [
                Pairing::Searching,
                Pairing::Connecting { mouse },
                Pairing::Paired { mouse },
                Pairing::Idle
            ]
        );
        let is_empty: Vec<bool> = slots.iter().map(|slots| slots[0].is_none()).collect();
        assert_eq!(is_empty.first(), Some(&true));
        assert!(is_empty.contains(&false));
        assert_eq!(is_empty.last(), Some(&true));
        assert_eq!(reply.try_recv(), Ok(Ok(())));
    }

    #[test]
    fn a_pairing_without_a_mouse_ends() {
        let dock = FakeDock::new();
        let (mut owner, _events) = owner_of(&dock);
        let (reply_sender, _reply) = oneshot::channel();
        let _ = owner.handle(DockMessage::Pair(reply_sender));
        assert!(owner.pairing_deadline.is_some());
        let _ = owner.give_up_pairing();
        assert_eq!(owner.pairing, Pairing::NotFound);
        assert_eq!(owner.pairing_deadline, None);

        let mouse = naga();
        owner.set_pairing(Pairing::Connecting { mouse }, Some(CONNECT_TIME));
        let _ = owner.give_up_pairing();
        assert_eq!(owner.pairing, Pairing::Failed { mouse });
        assert_eq!(
            owner.unpair(mouse),
            Err(Refusal::NoSuchMouse { mouse }),
            "nothing is paired"
        );
        assert!(dock.writes().iter().all(|write| write.command_id != 0x42));
    }

    #[test]
    fn notices_are_read_until_the_dock_is_unplugged() {
        let dock = FakeDock::new();
        let (mut notices, reader) = UnixStream::pair().unwrap();
        let (engine_sender, events) = mpsc::channel();
        let control = DockControl::over(Transport::over(dock.clone()));
        let ended = spawn(control, reader, engine_sender);
        let time_limit = Duration::from_secs(5);
        let next_slots = || loop {
            if let EngineMessage::Dock(DockEvent::Slots(slots)) =
                events.recv_timeout(time_limit).expect("an event")
            {
                return slots;
            }
        };
        assert_eq!(next_slots(), [None, None]);
        notices.write_all(&[5, 9, 3, 1]).unwrap();
        assert_eq!(next_slots().len(), 2);

        dock.unplug();
        drop(notices);
        assert_eq!(ended.blocking_recv(), Ok(()));
    }
}
