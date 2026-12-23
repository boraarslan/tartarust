//! One thread reads everything that a keypad or a mouse link sends, so it alone decides which keys are
//! held.
//!
//! The keypad sends the thumb keys on one interface and the grid on another. In DRIVER mode the grid
//! sends only pressure reports, not even the space key arrives as a normal key (recorded with firmware
//! v1.02). A normal grid key therefore proves that the keypad has left DRIVER mode.

use std::collections::HashSet;
use std::io;
use std::ops::ControlFlow;
use std::os::fd::{AsFd, BorrowedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use evdev::{EventSummary, InputEvent, KeyCode, SynchronizationCode};
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout};
use nix::sys::eventfd::{EfdFlags, EventFd};
use nix::sys::time::TimeSpec;
use nix::sys::timerfd::{ClockId, Expiration, TimerFd, TimerFlags, TimerSetTimeFlags};
use tokio::sync::watch;

use tartarust_hid::{AnalogReader, InputReport};
use tartarust_protocol::control::ControlId;
use tartarust_protocol::device::DeviceMode;
use tartarust_protocol::naga::SidePlate;

use crate::actuator::{ActuationUpdate, Actuator};
use crate::controls::{ControlEvent, HoldKey, LinkKind, Stage, keypad_control, naga_control};
use crate::input::{DeviceNode, NKRO_INTERFACE};
use crate::ipc_server::{EngineMessage, Pressures};

/// The kernel keeps this many unread pressure reports and drops the newer ones.
const FULL_REPORT_QUEUE: usize = 63;
/// Reports follow each other within 1 ms while a key moves.
const LOST_REPORT_DELAY: Duration = Duration::from_millis(50);

/// The timer has to lie in the future, but only its cancellation matters.
const YEAR_2242_SECONDS: i64 = 1 << 33;

pub enum InputMessage {
    Actuation(ActuationUpdate),
    /// The mouse has another one now, or tells it for the first time.
    SidePlate(Option<SidePlate>),
    /// The device does not send the release of this key any more.
    Release(KeyCode),
    /// The mouse is out of reach, with all its releases.
    ReleaseAll,
    Stop,
}

#[derive(Clone)]
pub struct InputSender {
    messages: Sender<InputMessage>,
    wake: Arc<EventFd>,
}

pub struct InputReceiver {
    pub messages: Receiver<InputMessage>,
    wake: Arc<EventFd>,
}

pub fn input_channel() -> io::Result<(InputSender, InputReceiver)> {
    let wake = Arc::new(EventFd::from_flags(
        EfdFlags::EFD_CLOEXEC | EfdFlags::EFD_NONBLOCK,
    )?);
    let (sender, receiver) = mpsc::channel();
    Ok((
        InputSender {
            messages: sender,
            wake: wake.clone(),
        },
        InputReceiver {
            messages: receiver,
            wake,
        },
    ))
}

impl InputSender {
    pub fn send(&self, message: InputMessage) {
        let _ = self.messages.send(message);
        let _ = self.wake.write(1);
    }
}

/// The grid in analog mode.
pub struct PressureInput {
    pub reader: AnalogReader,
    pub actuator: Actuator,
    /// For clients that show it.
    pub pressures: watch::Sender<Pressures>,
}

/// What the thread that owns the control node has to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputNotice {
    /// The nodes are grabbed.
    Grabbed,
    /// The keypad is or may be in another mode.
    WantsMode(DeviceMode),
    /// The thread ends.
    Ended,
}

pub type Notify = Arc<dyn Fn(InputNotice) + Send + Sync>;

pub struct LinkInput {
    pub kind: LinkKind,
    pub nodes: Vec<DeviceNode>,
    pub pressure: Option<PressureInput>,
    /// [`crate::input::grab`] outside of tests.
    pub grab: fn(&mut DeviceNode) -> Result<()>,
}

/// Dropping it ends the thread and with it the grabs.
pub struct InputThread {
    messages: InputSender,
    thread: Option<JoinHandle<Result<()>>>,
}

impl InputThread {
    pub fn spawn(
        input: LinkInput,
        (messages, receiver): (InputSender, InputReceiver),
        engine_sender: Sender<EngineMessage>,
        notify: Notify,
    ) -> Self {
        let thread = thread::Builder::new()
            .name("tartarust-input".into())
            .spawn(move || {
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    InputLoop::new(input, receiver, engine_sender, notify.clone())?.run()
                }));
                notify(InputNotice::Ended);
                outcome.unwrap_or_else(|_| Err(anyhow!("the input thread panicked")))
            })
            .expect("spawning input thread");
        InputThread {
            messages,
            thread: Some(thread),
        }
    }

    pub fn sender(&self) -> InputSender {
        self.messages.clone()
    }

    /// Returns why the thread has ended, if not because of this call.
    pub fn stop(mut self) -> Result<()> {
        self.messages.send(InputMessage::Stop);
        let thread = self.thread.take().expect("only stopped once");
        thread.join().expect("the thread catches its panics")
    }
}

impl Drop for InputThread {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.messages.send(InputMessage::Stop);
            let _ = thread.join();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Node(usize),
    Resume,
    Pressure,
    Messages,
}

struct InputLoop {
    kind: LinkKind,
    side_plate: Option<SidePlate>,
    nodes: Vec<DeviceNode>,
    /// The keys that were sent to the engine as pressed, per node.
    held_keys: Vec<HashSet<KeyCode>>,
    unknown_keys: HashSet<KeyCode>,
    pressure: Option<PressureInput>,
    grab: fn(&mut DeviceNode) -> Result<()>,
    messages: InputReceiver,
    driver_mode: DriverModeWatch,
    /// Set after a full queue, whose lost reports may contain a release.
    pressure_doubt: Option<Instant>,
    resume_timer: TimerFd,
    engine_sender: Sender<EngineMessage>,
    notify: Notify,
}

impl InputLoop {
    fn new(
        input: LinkInput,
        messages: InputReceiver,
        engine_sender: Sender<EngineMessage>,
        notify: Notify,
    ) -> Result<Self> {
        // The kernel cancels such a timer when the clock jumps, which it does on every resume.
        let resume_timer = TimerFd::new(
            ClockId::CLOCK_REALTIME,
            TimerFlags::TFD_CLOEXEC | TimerFlags::TFD_NONBLOCK,
        )
        .context("creating the resume timer")?;
        resume_timer
            .set(
                Expiration::OneShot(TimeSpec::new(YEAR_2242_SECONDS, 0)),
                TimerSetTimeFlags::TFD_TIMER_ABSTIME | TimerSetTimeFlags::TFD_TIMER_CANCEL_ON_SET,
            )
            .context("setting the resume timer")?;

        Ok(InputLoop {
            kind: input.kind,
            side_plate: None,
            held_keys: vec![HashSet::new(); input.nodes.len()],
            unknown_keys: HashSet::new(),
            nodes: input.nodes,
            pressure: input.pressure,
            grab: input.grab,
            messages,
            driver_mode: DriverModeWatch::default(),
            pressure_doubt: None,
            resume_timer,
            engine_sender,
            notify,
        })
    }

    /// After a grab the desktop gets no more events, so a key that is down at that moment would stay
    /// down there.
    fn grab_when_released(&mut self) -> Result<ControlFlow<()>> {
        let nodes: Vec<Source> = (0..self.nodes.len()).map(Source::Node).collect();
        let sources = [&nodes[..], &[Source::Messages]].concat();
        while !self.try_grab()? {
            tracing::info!(kind = ?self.kind, "a key is held; the device is taken over once it is released");
            if self.kind == LinkKind::Keypad {
                let _ = self.engine_sender.send(EngineMessage::KeyHeld);
            }
            self.wait(&sources, PollTimeout::NONE)?;
            if self.read_messages(Instant::now()).is_break() {
                return Ok(ControlFlow::Break(()));
            }
            self.discard_events(&nodes)?;
        }
        // The desktop has already got these.
        self.discard_events(&nodes)?;

        (self.notify)(InputNotice::Grabbed);
        Ok(ControlFlow::Continue(()))
    }

    fn try_grab(&mut self) -> Result<bool> {
        if self.is_any_key_down()? {
            return Ok(false);
        }
        for node in &mut self.nodes {
            (self.grab)(node)?;
        }
        if !self.is_any_key_down()? {
            return Ok(true);
        }

        for node in &mut self.nodes {
            node.device.ungrab()?;
        }
        Ok(false)
    }

    fn is_any_key_down(&self) -> io::Result<bool> {
        for node in &self.nodes {
            if node.device.get_key_state()?.iter().next().is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn discard_events(&mut self, nodes: &[Source]) -> Result<()> {
        loop {
            let ready = self.wait(nodes, PollTimeout::ZERO)?;
            if ready.is_empty() {
                return Ok(());
            }
            for source in ready {
                if let Source::Node(index) = source {
                    self.nodes[index].device.fetch_events()?.for_each(drop);
                }
            }
        }
    }

    fn run(&mut self) -> Result<()> {
        if self.grab_when_released()?.is_break() {
            return Ok(());
        }
        loop {
            let mut sources = vec![Source::Resume, Source::Messages];
            sources.extend((0..self.nodes.len()).map(Source::Node));
            if self.pressure.is_some() {
                sources.push(Source::Pressure);
            }
            let timeout = match self.pressure_doubt {
                Some(since) => {
                    PollTimeout::try_from(LOST_REPORT_DELAY.saturating_sub(since.elapsed()))
                        .expect("a short time")
                }
                None => PollTimeout::NONE,
            };

            let ready = self.wait(&sources, timeout)?;
            let read_at = Instant::now();
            for source in ready {
                match source {
                    Source::Resume => self.on_resume(read_at),
                    Source::Node(index) => self.read_node(index, read_at)?,
                    Source::Pressure => self.read_pressure(read_at)?,
                    Source::Messages => {
                        if self.read_messages(read_at).is_break() {
                            return Ok(());
                        }
                    }
                }
            }
            self.release_doubtful_keys(Instant::now());
        }
    }

    /// Returns the sources that have something to read, or have failed, which reading them shows.
    fn wait(&self, sources: &[Source], timeout: PollTimeout) -> io::Result<Vec<Source>> {
        let mut descriptors: Vec<PollFd> = sources
            .iter()
            .map(|source| PollFd::new(self.descriptor(*source), PollFlags::POLLIN))
            .collect();
        match nix::poll::poll(&mut descriptors, timeout) {
            Ok(_) => {}
            Err(Errno::EINTR) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        }

        Ok(sources
            .iter()
            .zip(&descriptors)
            .filter(|(_, descriptor)| descriptor.any() != Some(false))
            .map(|(source, _)| *source)
            .collect())
    }

    fn descriptor(&self, source: Source) -> BorrowedFd<'_> {
        match source {
            Source::Node(index) => self.nodes[index].device.as_fd(),
            Source::Resume => self.resume_timer.as_fd(),
            Source::Messages => self.messages.wake.as_fd(),
            Source::Pressure => {
                let pressure = self.pressure.as_ref();
                pressure.expect("polled in analog mode only").reader.as_fd()
            }
        }
    }

    fn read_node(&mut self, index: usize, read_at: Instant) -> Result<()> {
        let node = &mut self.nodes[index];
        let events: Vec<InputEvent> = node
            .device
            .fetch_events()
            .with_context(|| format!("reading {}", node.path.display()))?
            .collect();

        for event in events {
            match event.destructure() {
                EventSummary::Key(_, code, value) => self.on_node_key(index, code, value, read_at),
                EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => {
                    // Asking for the state also removes the key events that still wait, so the rest
                    // of this batch is older than the answer.
                    let down: HashSet<KeyCode> =
                        self.nodes[index].device.get_key_state()?.iter().collect();
                    let held = self.held_keys[index].clone();
                    for code in held.difference(&down) {
                        self.on_node_key(index, *code, 0, read_at);
                    }
                    for code in down.difference(&held) {
                        self.on_node_key(index, *code, 1, read_at);
                    }
                    break;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `value` is 1 for a press, 0 for a release and 2 for a repeat.
    fn on_node_key(&mut self, index: usize, code: KeyCode, value: i32, read_at: Instant) {
        if self.pressure.is_some() && self.nodes[index].interface == Some(NKRO_INTERFACE) {
            if value == 1 {
                self.on_driver_mode_lost(read_at);
            }
            return;
        }
        self.on_key(index, code, value, read_at);
    }

    fn on_key(&mut self, index: usize, code: KeyCode, value: i32, read_at: Instant) {
        let Some(control) = self.control_of(code) else {
            if self.unknown_keys.insert(code) {
                tracing::warn!(kind = ?self.kind, ?code, "ignoring a key that the device is not known to have");
            }
            return;
        };
        let held = &mut self.held_keys[index];
        let has_changed = match value {
            1 => held.insert(code),
            0 => held.remove(&code),
            _ => false,
        };
        if has_changed {
            let event = self.event(control, value == 1);
            send_events(&self.engine_sender, [event], read_at);
        }
    }

    fn control_of(&self, code: KeyCode) -> Option<ControlId> {
        match self.kind {
            LinkKind::Keypad => keypad_control(code),
            LinkKind::Mouse(_) => naga_control(code, self.side_plate),
        }
    }

    fn event(&self, control: ControlId, is_down: bool) -> ControlEvent {
        ControlEvent {
            key: HoldKey {
                link: self.kind,
                control,
                stage: Stage::First,
            },
            is_down,
        }
    }

    fn change_side_plate(&mut self, side_plate: Option<SidePlate>, read_at: Instant) {
        // Before the change, or the released controls would be others than the pressed ones.
        self.release_keys(|_| true, read_at);
        self.side_plate = side_plate;
    }

    /// For keys whose release will not be reported.
    fn release_keys(&mut self, is_lost: impl Fn(KeyCode) -> bool, read_at: Instant) {
        for index in 0..self.held_keys.len() {
            let released: Vec<KeyCode> = self.held_keys[index]
                .extract_if(|code| is_lost(*code))
                .collect();
            let controls = released
                .into_iter()
                .filter_map(|code| self.control_of(code));
            let events: Vec<ControlEvent> =
                controls.map(|control| self.event(control, false)).collect();
            send_events(&self.engine_sender, events, read_at);
        }
    }

    fn on_driver_mode_lost(&mut self, now: Instant) {
        let mode = match self.driver_mode.on_loss(now) {
            LossReaction::Wait => return,
            LossReaction::Correct => {
                tracing::warn!("the keypad has left DRIVER mode; switching it back");
                self.release_pressure_keys(now);
                DeviceMode::Driver
            }
            LossReaction::GiveUp => {
                tracing::error!(
                    "the keypad keeps leaving DRIVER mode; its grid now works without pressure"
                );
                self.release_pressure_keys(now);
                self.pressure = None;
                let _ = self.engine_sender.send(EngineMessage::PressureLost);
                DeviceMode::Normal
            }
        };
        (self.notify)(InputNotice::WantsMode(mode));
    }

    fn read_pressure(&mut self, read_at: Instant) -> Result<()> {
        // A lost mode, noticed in the same round, may have ended it.
        let Some(pressure) = &mut self.pressure else {
            return Ok(());
        };

        let mut report_count = 0;
        while let Some(report) = pressure.reader.next_report()? {
            report_count += 1;
            if let InputReport::Pressure(frame) = report {
                pressure.pressures.send_replace(frame.pressures);
                send_events(
                    &self.engine_sender,
                    pressure.actuator.on_frame(&frame),
                    read_at,
                );
            }
        }
        // Any later report carries the state of all keys and ends the doubt.
        self.pressure_doubt = (report_count >= FULL_REPORT_QUEUE).then_some(read_at);
        Ok(())
    }

    fn read_messages(&mut self, read_at: Instant) -> ControlFlow<()> {
        let _ = self.messages.wake.read();
        let messages: Vec<InputMessage> = self.messages.messages.try_iter().collect();
        for message in messages {
            match message {
                InputMessage::Actuation(update) => {
                    if let Some(pressure) = &mut self.pressure {
                        let release = pressure.actuator.update(&update);
                        send_events(&self.engine_sender, release, read_at);
                    }
                }
                InputMessage::SidePlate(side_plate) => self.change_side_plate(side_plate, read_at),
                InputMessage::Release(code) => self.release_keys(|held| held == code, read_at),
                InputMessage::ReleaseAll => self.release_keys(|_| true, read_at),
                InputMessage::Stop => return ControlFlow::Break(()),
            }
        }
        ControlFlow::Continue(())
    }

    fn release_doubtful_keys(&mut self, now: Instant) {
        if self
            .pressure_doubt
            .is_some_and(|since| now.duration_since(since) >= LOST_REPORT_DELAY)
        {
            self.release_pressure_keys(now);
        }
    }

    fn release_pressure_keys(&mut self, read_at: Instant) {
        self.pressure_doubt = None;
        if let Some(pressure) = &mut self.pressure {
            send_events(
                &self.engine_sender,
                pressure.actuator.release_all(),
                read_at,
            );
        }
    }

    /// While the system sleeps, the kernel releases every key on every device, the virtual keyboard
    /// included, and a real release is not reported afterwards. Setting the clock ends up here too and
    /// costs a held key one release.
    fn on_resume(&mut self, read_at: Instant) {
        // Fails with ECANCELED, which arms the timer for the next time.
        let _ = self.resume_timer.wait();
        tracing::info!(kind = ?self.kind, "back from sleep; checking the device");

        self.release_keys(|_| true, read_at);
        if self.pressure.is_some() {
            self.release_pressure_keys(read_at);
            (self.notify)(InputNotice::WantsMode(DeviceMode::Driver));
        }
        let _ = self.engine_sender.send(EngineMessage::Resumed(self.kind));
    }
}

fn send_events(
    engine_sender: &Sender<EngineMessage>,
    events: impl IntoIterator<Item = ControlEvent>,
    read_at: Instant,
) {
    for event in events {
        let _ = engine_sender.send(EngineMessage::Input { event, read_at });
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LossReaction {
    Wait,
    Correct,
    GiveUp,
}

/// Limits the corrections, because another program may want the other mode just as much.
#[derive(Default)]
struct DriverModeWatch {
    corrections: Vec<Instant>,
}

impl DriverModeWatch {
    const LIMIT: usize = 3;
    const WINDOW: Duration = Duration::from_secs(60);
    /// A correction takes about 50 ms, and longer behind lighting commands. Keys pressed until then do
    /// not count as another loss.
    const CORRECTION_TIME: Duration = Duration::from_secs(1);

    fn on_loss(&mut self, now: Instant) -> LossReaction {
        self.corrections
            .retain(|correction| now.duration_since(*correction) < Self::WINDOW);
        if let Some(last) = self.corrections.last()
            && now.duration_since(*last) < Self::CORRECTION_TIME
        {
            return LossReaction::Wait;
        }
        if self.corrections.len() == Self::LIMIT {
            return LossReaction::GiveUp;
        }

        self.corrections.push(now);
        LossReaction::Correct
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evdev::uinput::VirtualDevice;
    use evdev::{AttributeSet, KeyEvent};
    use tartarust_hid::fake::FakePressure;

    use tartarust_ipc::{KeyActuation, MouseLink};
    use tartarust_protocol::control::GridKey;

    const KEY_01: usize = 0;
    const KEY_12: usize = 11;

    struct Harness {
        input_loop: InputLoop,
        engine_receiver: Receiver<EngineMessage>,
        notice_receiver: Receiver<InputNotice>,
    }

    impl Harness {
        fn new(nodes: Vec<DeviceNode>, reader: Option<AnalogReader>) -> Self {
            Self::of(LinkKind::Keypad, nodes, reader)
        }

        fn of(kind: LinkKind, nodes: Vec<DeviceNode>, reader: Option<AnalogReader>) -> Self {
            let mut actuator = Actuator::default();
            for key in GridKey::all() {
                let settings = KeyActuation::default();
                actuator.update(&ActuationUpdate { key, settings });
            }
            let input = LinkInput {
                kind,
                nodes,
                pressure: reader.map(|reader| PressureInput {
                    reader,
                    actuator,
                    pressures: watch::channel([0; _]).0,
                }),
                grab: |_| Ok(()),
            };
            let (engine_sender, engine_receiver) = mpsc::channel();
            let (notice_sender, notice_receiver) = mpsc::channel();
            let notify = move |notice| notice_sender.send(notice).unwrap();
            Harness {
                input_loop: InputLoop::new(
                    input,
                    input_channel().unwrap().1,
                    engine_sender,
                    Arc::new(notify),
                )
                .unwrap(),
                engine_receiver,
                notice_receiver,
            }
        }

        /// The index of the grid key and whether it went down.
        fn sent_keys(&self) -> Vec<(usize, bool)> {
            self.engine_receiver
                .try_iter()
                .filter_map(|message| match message {
                    EngineMessage::Input { event, .. } => match event.key.control {
                        ControlId::Grid(key) => Some((key.index(), event.is_down)),
                        other => panic!("no test presses {other}"),
                    },
                    _ => None,
                })
                .collect()
        }

        fn sent_notices(&self) -> Vec<InputNotice> {
            self.notice_receiver.try_iter().collect()
        }
    }

    #[test]
    fn a_resume_releases_held_keys_and_checks_the_mode() {
        let (mut pressure, reader) = FakePressure::pair();
        let mut harness = Harness::new(Vec::new(), Some(reader));
        pressure.send(0, 0xFF);
        harness.input_loop.read_pressure(Instant::now()).unwrap();
        assert_eq!(harness.sent_keys(), [(KEY_01, true)]);

        harness.input_loop.on_resume(Instant::now());
        assert_eq!(
            harness.sent_notices(),
            [InputNotice::WantsMode(DeviceMode::Driver)]
        );
        assert_eq!(harness.sent_keys(), [(KEY_01, false)]);

        pressure.send(0, 0xFF);
        harness.input_loop.read_pressure(Instant::now()).unwrap();
        assert_eq!(harness.sent_keys(), [(KEY_01, true)]);
    }

    /// The released control is the one that was pressed, although the same key means another one now.
    #[test]
    fn a_held_button_goes_up_with_its_side_plate() {
        let mut harness = Harness::of(LinkKind::Mouse(MouseLink::Dock), Vec::new(), None);
        let input_loop = &mut harness.input_loop;
        input_loop.held_keys = vec![HashSet::new()];
        let now = Instant::now();
        input_loop.side_plate = Some(SidePlate::Twelve);
        input_loop.on_key(0, KeyCode::KEY_1, 1, now);
        input_loop.on_key(0, KeyCode::KEY_F13, 1, now);
        input_loop.release_keys(|held| held == KeyCode::KEY_F13, now);
        input_loop.change_side_plate(Some(SidePlate::Six), now);
        input_loop.on_key(0, KeyCode::KEY_1, 1, now);

        let events: Vec<(String, bool)> = harness
            .engine_receiver
            .try_iter()
            .filter_map(|message| match message {
                EngineMessage::Input { event, .. } => {
                    Some((event.key.control.to_string(), event.is_down))
                }
                _ => None,
            })
            .collect();
        let events: Vec<(&str, bool)> = events
            .iter()
            .map(|(control, is_down)| (control.as_str(), *is_down))
            .collect();
        assert_eq!(
            events,
            [
                ("plate12-01", true),
                ("dpi-up", true),
                ("dpi-up", false),
                ("plate12-01", false),
                ("plate6-01", true)
            ]
        );
    }

    #[test]
    fn a_key_goes_up_if_nothing_follows_a_full_report_queue() {
        let (mut pressure, reader) = FakePressure::pair();
        let mut harness = Harness::new(Vec::new(), Some(reader));
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        let mut fill_queue = |harness: &mut Harness| {
            for _ in 0..FULL_REPORT_QUEUE {
                pressure.send(0, 0xFF);
            }
            harness.input_loop.read_pressure(start).unwrap();
        };

        fill_queue(&mut harness);
        assert_eq!(harness.sent_keys(), [(KEY_01, true)]);
        harness.input_loop.release_doubtful_keys(at(49));
        assert!(harness.sent_keys().is_empty());
        harness.input_loop.release_doubtful_keys(at(50));
        assert_eq!(harness.sent_keys(), [(KEY_01, false)]);

        fill_queue(&mut harness);
        pressure.send(0, 0xFF);
        harness.input_loop.read_pressure(at(20)).unwrap();
        harness.input_loop.release_doubtful_keys(at(500));
        assert_eq!(
            harness.sent_keys(),
            [(KEY_01, true)],
            "a later report shows that it is still held"
        );
    }

    #[test]
    fn corrections_of_the_mode_are_limited() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut watch = DriverModeWatch::default();
        assert_eq!(watch.on_loss(start), LossReaction::Correct);
        assert_eq!(
            watch.on_loss(start + Duration::from_millis(40)),
            LossReaction::Wait,
            "the correction is still running"
        );
        assert_eq!(watch.on_loss(at(5)), LossReaction::Correct);
        assert_eq!(watch.on_loss(at(61)), LossReaction::Correct);
        assert_eq!(watch.on_loss(at(63)), LossReaction::Correct);
        assert_eq!(watch.on_loss(at(64)), LossReaction::GiveUp);
    }

    #[test]
    fn giving_up_ends_analog_mode() {
        let (mut pressure, reader) = FakePressure::pair();
        let mut harness = Harness::new(Vec::new(), Some(reader));
        pressure.send(0, 0xFF);
        harness.input_loop.read_pressure(Instant::now()).unwrap();

        let start = Instant::now();
        for seconds in 0..4 {
            harness
                .input_loop
                .on_driver_mode_lost(start + Duration::from_secs(2 * seconds));
        }
        assert_eq!(
            harness.sent_notices(),
            [
                DeviceMode::Driver,
                DeviceMode::Driver,
                DeviceMode::Driver,
                DeviceMode::Normal
            ]
            .map(InputNotice::WantsMode)
        );
        let messages: Vec<EngineMessage> = harness.engine_receiver.try_iter().collect();
        assert!(matches!(
            messages[..],
            [
                EngineMessage::Input { .. },
                EngineMessage::Input { .. },
                EngineMessage::PressureLost
            ]
        ));
        assert!(harness.input_loop.pressure.is_none());
    }

    #[test]
    fn events_dropped_by_the_kernel_leave_no_key_down() {
        let keys: AttributeSet<KeyCode> = [KeyCode::KEY_A, KeyCode::KEY_S].into_iter().collect();
        let built = VirtualDevice::builder()
            .and_then(|builder| builder.name("tartarust-test-overflow").with_keys(&keys))
            .and_then(|builder| builder.build());
        let mut keyboard = match built {
            Ok(keyboard) => keyboard,
            Err(error) => {
                assert!(
                    std::env::var_os("TARTARUST_REQUIRE_UINPUT").is_none(),
                    "/dev/uinput cannot be used: {error}"
                );
                eprintln!("SKIPPED: /dev/uinput cannot be used here: {error}");
                return;
            }
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut node = loop {
            // The node appears after a moment and belongs to root until udev has seen it.
            let path = keyboard
                .enumerate_dev_nodes_blocking()
                .ok()
                .and_then(|mut paths| paths.next()?.ok());
            match path.map(crate::input::open_node) {
                Some(Ok(node)) => break node,
                _ => assert!(
                    Instant::now() < deadline,
                    "the virtual keyboard never appeared"
                ),
            }
            thread::sleep(Duration::from_millis(5));
        };
        node.device.grab().unwrap();

        let mut harness = Harness::new(vec![node], None);
        // The second one is the repeat of a held key.
        for value in [1, 2] {
            keyboard
                .emit(&[*KeyEvent::new(KeyCode::KEY_A, value)])
                .unwrap();
        }
        harness.input_loop.read_node(0, Instant::now()).unwrap();
        assert_eq!(harness.sent_keys(), [(KEY_12, true)]);

        // The kernel keeps 64 events, so the release of KEY_A is gone when they are read.
        keyboard.emit(&[*KeyEvent::new(KeyCode::KEY_A, 0)]).unwrap();
        for _ in 0..200 {
            for value in [1, 0] {
                keyboard
                    .emit(&[*KeyEvent::new(KeyCode::KEY_S, value)])
                    .unwrap();
            }
        }
        while !harness
            .input_loop
            .wait(&[Source::Node(0)], PollTimeout::ZERO)
            .unwrap()
            .is_empty()
        {
            harness.input_loop.read_node(0, Instant::now()).unwrap();
        }
        assert!(harness.sent_keys().contains(&(KEY_12, false)));
        assert!(harness.input_loop.held_keys[0].is_empty());
    }
}
