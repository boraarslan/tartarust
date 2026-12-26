//! One USB device through which the computer reaches the mouse: its cable, its dongle, or the Mouse Dock
//! Pro. A thread owns the control node, one reads the notices, and one the keys of the side plate, which
//! the special buttons send as well. The pointer has an interface of its own, which nobody opens.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::io::Read;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use tokio::sync::oneshot;

use tartarust_hid::{ControlNode, HidError, MouseControl, open_notices};
use tartarust_ipc::{
    DockState, LiveLight, MouseLink, MouseProduct, MouseState, Refusal, StoreFailure, StoredSetting,
};
use tartarust_protocol::mouse_link::{
    Address, DOCK_PRODUCT_ID, NAGA_CABLE_PRODUCT_ID, NAGA_DONGLE_PRODUCT_ID, Notice,
};
use tartarust_protocol::naga::SpecialButton;

use crate::controls::LinkKind;
use crate::dock::DockPart;
use crate::input::{self, DeviceNode};
use crate::input_thread::{
    InputMessage, InputNotice, InputSender, InputThread, LinkInput, input_channel,
};
use crate::ipc_server::{EngineMessage, Reply};
use crate::live_light::WantedLight;
use crate::mouse::{MousePart, WheelChange, Written};
use crate::supervisor::{Hotplug, LinkHistory};

/// Between two tries with a device that cannot be used.
const RETRY_PAUSE: Duration = Duration::from_secs(5);
/// A device is also looked for without any event, in case one got lost.
const SEARCH_PAUSE: Duration = Duration::from_secs(60);
/// So long the buttons may be missing without a message. At a plug, udev may still set up their node, and
/// at an unplug they are lost first.
const KEYS_PATIENCE: Duration = Duration::from_secs(1);
/// After a command without an answer. The pause doubles with each one in a row.
const FIRST_RETRY_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_RETRY_PAUSE: Duration = Duration::from_secs(30);
const NOTICE_BUFFER_LENGTH: usize = 64;

struct LinkModel {
    link: MouseLink,
    product: u16,
    control_interface: u8,
}

const MODELS: [LinkModel; 3] = [
    LinkModel {
        link: MouseLink::Cable,
        product: NAGA_CABLE_PRODUCT_ID,
        control_interface: 0x03,
    },
    LinkModel {
        link: MouseLink::Dongle,
        product: NAGA_DONGLE_PRODUCT_ID,
        control_interface: 0x03,
    },
    LinkModel {
        link: MouseLink::Dock,
        product: DOCK_PRODUCT_ID,
        control_interface: 0x00,
    },
];

/// What the devices should do now. Each link takes from it what it can reach.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wishes {
    pub dock: WantedLight,
    pub naga: NagaWishes,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NagaWishes {
    pub light: WantedLight,
    /// Those with a bind. The others do what they do by themselves.
    pub buttons: BTreeSet<SpecialButton>,
    /// That of the stage that the user has picked. The mouse forgets it with every sleep.
    pub dpi: Option<u16>,
}

pub enum LinkMessage {
    Wishes(Wishes),
    /// The devices may have lost their live settings with the power.
    Resumed,
    Pair(Reply),
    Unpair(MouseProduct, Reply),
    /// The user has pressed a key for it.
    ChangeWheel(WheelChange),
    /// Only for a save of the user.
    Store {
        settings: Vec<StoredSetting>,
        light: Option<LiveLight>,
        reply_sender: Reply,
    },
    Notice(Notice),
    /// A node of some device has appeared.
    DevicesChanged,
    KeysGrabbed,
    KeysLost,
    Unplugged,
    /// Gives the buttons back and ends the link.
    Stop,
}

impl LinkMessage {
    /// Answers a request that has not reached any link.
    pub fn refuse(self, refusal: Refusal) {
        if let LinkMessage::Pair(reply_sender)
        | LinkMessage::Unpair(_, reply_sender)
        | LinkMessage::Store { reply_sender, .. } = self
        {
            let _ = reply_sender.send(Err(refusal));
        }
    }
}

pub enum LinkEvent {
    Attached(Sender<LinkMessage>),
    Dock(DockState),
    /// `None` if the dock has no Naga.
    Mouse(Option<MouseReport>),
    /// With a button of the mouse. It is one of the stages.
    DpiPicked(u16),
    /// No release will come any more for what they hold.
    ButtonsLost,
    ButtonsUnusable {
        reason: String,
    },
    ButtonsWork,
    /// The device is there, but cannot be opened.
    Unusable {
        reason: String,
    },
    Detached,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MouseReport {
    pub is_online: bool,
    pub state: MouseState,
}

pub struct LinkParts<Node: ControlNode, Notices> {
    pub control: MouseControl<Node>,
    pub notices: Notices,
    /// Finds the keyboard node of the side plate, which can come later than the others.
    pub find_keys: FindKeys,
    /// [`input::grab`] outside of tests.
    pub grab: fn(&mut DeviceNode) -> Result<()>,
}

pub type FindKeys = Box<dyn FnMut() -> Result<DeviceNode> + Send>;

/// Keeps a link for everything that is plugged in. Start it only when the virtual keyboard exists, or keys
/// are lost.
pub async fn supervise_all(engine_sender: Sender<EngineMessage>) -> Infallible {
    let [cable, dongle, dock] = MODELS.map(|model| {
        let mut hotplug = Hotplug::listen();
        let open = move || {
            Ok(LinkParts {
                control: MouseControl::open(model.product, model.control_interface)?,
                notices: open_notices(model.product)?,
                find_keys: Box::new(move || input::find_mouse_keys(model.product)),
                grab: input::grab,
            })
        };
        supervise(
            model.link,
            open,
            async move || hotplug.wait().await,
            engine_sender.clone(),
        )
    });
    tokio::select! {
        never = cable => never,
        never = dongle => never,
        never = dock => never,
    }
}

/// `hotplug` waits for a new device node.
async fn supervise<Node, Notices>(
    link: MouseLink,
    mut open: impl FnMut() -> Result<LinkParts<Node, Notices>, HidError>,
    mut hotplug: impl AsyncFnMut(),
    engine_sender: Sender<EngineMessage>,
) -> Infallible
where
    Node: ControlNode + Send + 'static,
    Notices: Read + Send + 'static,
{
    let mut last_failure = None;
    let mut history = LinkHistory::default();
    let tell = |event| {
        let _ = engine_sender.send(EngineMessage::MouseLink(link, event));
    };
    loop {
        match open() {
            Ok(parts) => {
                last_failure = None;
                let started_at = Instant::now();
                let mut thread = MouseLinkThread::spawn(link, parts, engine_sender.clone());
                loop {
                    tokio::select! {
                        // An error means that the thread has panicked, which is an end, too.
                        _ = &mut thread.ended => break,
                        () = hotplug() => {
                            thread.on_devices_changed();
                        }
                    }
                }
                tell(LinkEvent::Detached);
                history.on_link_end(started_at.elapsed(), false);
                let _ = tokio::time::timeout(history.pause(), hotplug()).await;
            }
            Err(HidError::DeviceNotFound) => {
                last_failure = None;
                tell(LinkEvent::Detached);
                let _ = tokio::time::timeout(SEARCH_PAUSE, hotplug()).await;
            }
            Err(error) => {
                let reason = error.to_string();
                if last_failure.as_ref() != Some(&reason) {
                    tracing::warn!(?link, "cannot use this device yet: {reason}");
                    tell(LinkEvent::Unusable {
                        reason: reason.clone(),
                    });
                }
                last_failure = Some(reason);
                let _ = tokio::time::timeout(RETRY_PAUSE, hotplug()).await;
            }
        }
    }
}

/// Dropping it gives the buttons back to the mouse and ends the link.
pub struct MouseLinkThread {
    messages: Sender<LinkMessage>,
    /// Hears of the end.
    pub ended: oneshot::Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl MouseLinkThread {
    pub fn spawn<Node: ControlNode + Send + 'static>(
        link: MouseLink,
        parts: LinkParts<Node, impl Read + Send + 'static>,
        engine_sender: Sender<EngineMessage>,
    ) -> Self {
        let (message_sender, messages) = mpsc::channel();
        read_notices(parts.notices, message_sender.clone());

        let (ended_sender, ended) = oneshot::channel();
        let own_sender = message_sender.clone();
        let keys = PlateKeys::new(parts.find_keys, parts.grab);
        let control = parts.control;
        let thread = thread::Builder::new()
            .name("tartarust-mouse".into())
            .spawn(move || {
                let mut owner = Owner::new(link, control, keys, own_sender.clone(), engine_sender);
                owner.tell(LinkEvent::Attached(own_sender));
                owner.look_for_keys();
                owner.run(&messages);
                // The buttons are given back now, so the keys may go to the desktop again.
                drop(owner);
                let _ = ended_sender.send(());
            })
            .expect("spawning the thread of a mouse link");
        MouseLinkThread {
            messages: message_sender,
            ended,
            thread: Some(thread),
        }
    }
}

impl MouseLinkThread {
    /// The buttons may be there now.
    pub fn on_devices_changed(&self) {
        let _ = self.messages.send(LinkMessage::DevicesChanged);
    }
}

impl Drop for MouseLinkThread {
    fn drop(&mut self) {
        let _ = self.messages.send(LinkMessage::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_notices(mut notices: impl Read + Send + 'static, messages: Sender<LinkMessage>) {
    thread::Builder::new()
        .name("tartarust-mouse-notices".into())
        .spawn(move || {
            let mut report = [0; NOTICE_BUFFER_LENGTH];
            while let Ok(length @ 1..) = notices.read(&mut report) {
                if let Some(notice) = Notice::decode(&report[..length])
                    && messages.send(LinkMessage::Notice(notice)).is_err()
                {
                    return;
                }
            }
            let _ = messages.send(LinkMessage::Unplugged);
        })
        .expect("spawning the thread for the notices of a mouse link");
}

fn spawn_keys_thread(
    link: MouseLink,
    node: DeviceNode,
    grab: fn(&mut DeviceNode) -> Result<()>,
    engine_sender: &Sender<EngineMessage>,
    messages: Sender<LinkMessage>,
) -> InputThread {
    let input = LinkInput {
        kind: LinkKind::Mouse(link),
        nodes: vec![node],
        pressure: None,
        grab,
    };
    let notify = move |notice| {
        let message = match notice {
            InputNotice::Grabbed => LinkMessage::KeysGrabbed,
            InputNotice::Ended => LinkMessage::KeysLost,
            InputNotice::WantsMode(_) => return,
        };
        let _ = messages.send(message);
    };
    let channel = input_channel().expect("creating a wake-up descriptor");
    InputThread::spawn(input, channel, engine_sender.clone(), Arc::new(notify))
}

/// The keys of the side plate, which the special buttons send as well. Another program can hold them.
/// Without them, everything else of the link goes on.
struct PlateKeys {
    find: FindKeys,
    grab: fn(&mut DeviceNode) -> Result<()>,
    /// It has the grab.
    thread: Option<InputThread>,
    are_grabbed: bool,
    missing_since: Option<Instant>,
    /// Whether the log has the reason.
    is_logged: bool,
    next_search: Option<Instant>,
}

impl PlateKeys {
    fn new(find: FindKeys, grab: fn(&mut DeviceNode) -> Result<()>) -> Self {
        PlateKeys {
            find,
            grab,
            thread: None,
            are_grabbed: false,
            missing_since: None,
            is_logged: false,
            next_search: None,
        }
    }
}

/// The only owner of the link's control node.
struct Owner<Node: ControlNode> {
    link: MouseLink,
    control: MouseControl<Node>,
    own_sender: Sender<LinkMessage>,
    engine_sender: Sender<EngineMessage>,
    keys: PlateKeys,
    /// That of the thread in `keys`.
    input: Option<InputSender>,
    wishes: Wishes,
    has_started: bool,
    dock: Option<DockPart>,
    /// The dock still has to be asked for what is not urgent.
    is_dock_new: bool,
    /// When to try the work again that got no answer, and the pause before that.
    retry: Option<(Instant, Duration)>,
    mouse: Option<MousePart>,
    /// What the engine was told last.
    told: (Option<DockState>, Option<MouseReport>),
}

impl<Node: ControlNode> Owner<Node> {
    fn new(
        link: MouseLink,
        control: MouseControl<Node>,
        keys: PlateKeys,
        own_sender: Sender<LinkMessage>,
        engine_sender: Sender<EngineMessage>,
    ) -> Self {
        Owner {
            link,
            control,
            own_sender,
            engine_sender,
            keys,
            input: None,
            wishes: Wishes::default(),
            has_started: false,
            dock: None,
            is_dock_new: false,
            retry: None,
            mouse: None,
            told: (None, None),
        }
    }

    fn run(&mut self, messages: &Receiver<LinkMessage>) {
        loop {
            let deadlines = [
                self.dock.as_ref().and_then(|dock| dock.deadline),
                self.mouse.as_ref().and_then(MousePart::deadline),
                self.keys.next_search,
                self.retry.map(|(due, _)| due),
            ];
            let message = match deadlines.into_iter().flatten().min() {
                Some(deadline) => {
                    messages.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let next = match message {
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => ControlFlow::Continue(()),
                Err(RecvTimeoutError::Disconnected) => ControlFlow::Break(()),
            };
            if next.is_break() {
                return;
            }
            self.run_due(Instant::now());
            self.report();

            // A slider produces values faster than a device takes them, so newer ones come first.
            loop {
                for message in messages.try_iter() {
                    if self.handle(message).is_break() {
                        return;
                    }
                }
                self.report();
                if !self.work() {
                    break;
                }
            }
        }
    }

    fn handle(&mut self, message: LinkMessage) -> ControlFlow<()> {
        match message {
            LinkMessage::Wishes(wishes) => {
                self.wishes = wishes;
                match self.has_started {
                    true => {
                        if let Some(dock) = &mut self.dock {
                            dock.light.want(self.wishes.dock.clone());
                        }
                        if let Some(mouse) = &mut self.mouse {
                            mouse.want(&self.wishes.naga);
                        }
                    }
                    false => self.start(),
                }
            }
            LinkMessage::Resumed => {
                if let Some(dock) = &mut self.dock {
                    dock.light.on_live_light_lost();
                }
                if let Some(mouse) = &mut self.mouse {
                    mouse.on_link_up(&mut self.control);
                }
            }
            LinkMessage::Pair(reply_sender) => {
                let outcome = match &mut self.dock {
                    Some(dock) => dock.search(&mut self.control),
                    None => Err(Refusal::NoDock),
                };
                self.answer(outcome, reply_sender);
            }
            LinkMessage::Unpair(mouse, reply_sender) => {
                let outcome = match &mut self.dock {
                    Some(dock) => dock.unpair(mouse, &mut self.control),
                    None => Err(Refusal::NoDock),
                };
                self.look_for_mouse();
                self.answer(outcome, reply_sender);
            }
            LinkMessage::ChangeWheel(change) => {
                if let Some(mouse) = &mut self.mouse {
                    mouse.change_wheel(change, &mut self.control);
                }
            }
            LinkMessage::Store {
                settings,
                light,
                reply_sender,
            } => self.store(settings, light, reply_sender),
            LinkMessage::Notice(notice) => self.on_notice(notice),
            LinkMessage::DevicesChanged => {
                if self.keys.thread.is_none() {
                    self.look_for_keys();
                }
            }
            LinkMessage::KeysGrabbed => {
                self.keys.missing_since = None;
                self.keys.is_logged = false;
                self.set_keys_grabbed(true);
                self.tell(LinkEvent::ButtonsWork);
            }
            LinkMessage::KeysLost => {
                self.set_keys_grabbed(false);
                self.input = None;
                self.tell(LinkEvent::ButtonsLost);
                let outcome = self.keys.thread.take().map(InputThread::stop);
                let error = outcome.and_then(Result::err);
                self.on_keys_failure(&error.unwrap_or_else(|| anyhow!("their thread has ended")));
            }
            LinkMessage::Stop => {
                if let Some(mouse) = &mut self.mouse {
                    mouse.give_back_buttons(&mut self.control);
                }
                return ControlFlow::Break(());
            }
            LinkMessage::Unplugged => return ControlFlow::Break(()),
        }
        ControlFlow::Continue(())
    }

    fn set_keys_grabbed(&mut self, are_grabbed: bool) {
        self.keys.are_grabbed = are_grabbed;
        if let Some(mouse) = &mut self.mouse {
            mouse.are_keys_grabbed = are_grabbed;
        }
    }

    fn look_for_keys(&mut self) {
        self.keys.next_search = None;
        let node = match (self.keys.find)() {
            Ok(node) => node,
            Err(error) => return self.on_keys_failure(&error),
        };
        let messages = self.own_sender.clone();
        let thread = spawn_keys_thread(
            self.link,
            node,
            self.keys.grab,
            &self.engine_sender,
            messages,
        );
        let input = thread.sender();
        let mouse = self.mouse.as_ref();
        if let Some(side_plate) = mouse.and_then(|mouse| mouse.state.side_plate) {
            input.send(InputMessage::SidePlate(Some(side_plate)));
        }
        self.input = Some(input);
        self.keys.thread = Some(thread);
    }

    fn on_keys_failure(&mut self, error: &anyhow::Error) {
        let now = Instant::now();
        let missing_since = *self.keys.missing_since.get_or_insert(now);
        if now < missing_since + KEYS_PATIENCE {
            self.keys.next_search = Some(missing_since + KEYS_PATIENCE);
            return;
        }

        self.keys.next_search = Some(now + RETRY_PAUSE);
        let reason = format!("{error:#}");
        if !std::mem::replace(&mut self.keys.is_logged, true) {
            tracing::warn!(link = ?self.link, "the buttons of the mouse cannot be bound: {reason}");
        }
        self.tell(LinkEvent::ButtonsUnusable { reason });
    }

    /// With the first wishes, so that nothing is written before they are known.
    fn start(&mut self) {
        self.has_started = true;
        if self.link == MouseLink::Dock {
            let mut dock = DockPart::new(&mut self.control);
            dock.light.want(self.wishes.dock.clone());
            self.dock = Some(dock);
            self.is_dock_new = true;
        }
        self.look_for_mouse();
        if let Some(mouse) = &mut self.mouse {
            mouse.on_link_up(&mut self.control);
        }
    }

    fn shows_charge(&self) -> bool {
        self.mouse.as_ref().is_some_and(MousePart::shows_charge)
    }

    /// On its cable and dongle the mouse is always the first one. On the dock it is where it was paired.
    fn look_for_mouse(&mut self) {
        let mut is_near = self.link == MouseLink::Cable;
        let address = match &self.dock {
            None => Some(Address::FirstMouse),
            Some(dock) => {
                let mut slots = dock.state.slots.iter();
                let is_naga = |slot: &Option<_>| {
                    slot.is_some_and(|mouse: tartarust_ipc::PairedMouse| {
                        mouse.product == MouseProduct::NAGA_V3_PRO
                    })
                };
                let position = slots.position(is_naga);
                let slot = position.and_then(|position| dock.state.slots[position]);
                is_near = slot.is_some_and(|mouse| mouse.is_linked);
                match position {
                    Some(0) => Some(Address::FirstMouse),
                    Some(1) => Some(Address::SecondMouse),
                    _ => None,
                }
            }
        };
        match (address, &self.mouse) {
            (None, _) => self.mouse = None,
            (Some(address), None) => {
                let naga = &self.wishes.naga;
                let is_on_dock = self.link == MouseLink::Dock;
                let mouse = MousePart::new(address, is_on_dock, naga, self.keys.are_grabbed);
                self.mouse = Some(mouse);
            }
            (Some(_), Some(_)) => {}
        }
        if let Some(mouse) = &mut self.mouse {
            mouse.is_near = is_near;
        }
    }

    fn on_notice(&mut self, notice: Notice) {
        // Before the first wishes nothing is known that could change. The start asks for all of it.
        if !self.has_started {
            return;
        }
        match notice {
            Notice::LinkUp | Notice::LinkDown => {
                if let Some(dock) = &mut self.dock {
                    dock.read_slots(&mut self.control);
                }
                self.look_for_mouse();
                match &mut self.mouse {
                    Some(mouse) if notice == Notice::LinkUp => mouse.on_link_up(&mut self.control),
                    Some(_) => self.on_mouse_lost(),
                    None => {}
                }
            }
            Notice::SidePlate(side_plate) => {
                if let Some(mouse) = &mut self.mouse {
                    mouse.state.side_plate = Some(side_plate);
                }
            }
            Notice::Battery => {
                if let Some(mouse) = &mut self.mouse {
                    mouse.read_battery(&mut self.control);
                }
            }
            Notice::Charging(is_charging) => {
                if let Some(mouse) = &mut self.mouse {
                    mouse.state.is_charging = is_charging;
                    mouse.read_battery(&mut self.control);
                }
                if !is_charging {
                    if let Some(dock) = &mut self.dock {
                        dock.light.on_live_light_lost();
                    }
                    if let Some(mouse) = &mut self.mouse {
                        mouse.on_charging_ended();
                    }
                }
            }
            Notice::Dpi(dpi) => {
                let mouse = self.mouse.as_mut();
                if mouse.is_some_and(|mouse| mouse.on_dpi(dpi)) {
                    self.tell(LinkEvent::DpiPicked(dpi));
                }
            }
            Notice::ScrollMode(mode) => {
                if let Some(mouse) = &mut self.mouse {
                    mouse.on_scroll_mode(mode);
                }
            }
            Notice::MouseFound(product) => {
                if let Some(dock) = &mut self.dock {
                    dock.on_mouse_found(product, &mut self.control);
                }
            }
            Notice::Paired => {
                if let Some(dock) = &mut self.dock {
                    dock.on_paired(&mut self.control);
                }
                self.look_for_mouse();
            }
        }
    }

    /// No release will come any more.
    fn on_mouse_lost(&mut self) {
        if let Some(mouse) = &mut self.mouse {
            mouse.on_link_down();
        }
        if let Some(input) = &self.input {
            input.send(InputMessage::ReleaseAll);
        }
    }

    fn run_due(&mut self, now: Instant) {
        let is_due = |deadline: Option<Instant>| deadline.is_some_and(|deadline| deadline <= now);
        if let Some(dock) = &mut self.dock
            && is_due(dock.deadline)
        {
            dock.give_up_pairing(&mut self.control);
        }
        if is_due(self.keys.next_search) {
            self.look_for_keys();
        }
        if let Some(mouse) = &mut self.mouse {
            mouse.run_due(now, &mut self.control);
        }
    }

    /// Does the most urgent thing that is left, and returns false if there is none or if it has to wait.
    /// Between two of them the thread reads its messages.
    fn work(&mut self) -> bool {
        if !self.has_started {
            return false;
        }
        let outcome = self.write_next().or_else(|| {
            let mouse = self.mouse.as_mut()?;
            mouse.ask_next(&mut self.control)
        });
        let shows_charge = self.shows_charge();
        let Some(outcome) = outcome else {
            self.retry = None;
            if std::mem::take(&mut self.is_dock_new)
                && let Some(dock) = &mut self.dock
            {
                dock.ask_rest(shows_charge, &mut self.control);
                return true;
            }
            return false;
        };

        match outcome {
            Ok(()) => self.retry = None,
            Err(error) if error.is_asleep() => self.on_mouse_lost(),
            Err(error) if error.is_rejection() => {
                tracing::debug!(link = ?self.link, %error, "the device refuses a command");
            }
            Err(error) => {
                let pause = self.retry.map_or(FIRST_RETRY_PAUSE, |(_, pause)| {
                    (pause * 2).min(LONGEST_RETRY_PAUSE)
                });
                tracing::warn!(link = ?self.link, %error, "a command waits for the next try");
                self.retry = Some((Instant::now() + pause, pause));
                return false;
            }
        }
        true
    }

    /// Writes one setting. `None` if there is nothing to write.
    fn write_next(&mut self) -> Option<Result<(), HidError>> {
        let shows_charge = self.shows_charge();
        let from_dock = self
            .dock
            .as_mut()
            .filter(|_| !shows_charge)
            .and_then(|dock| dock.light.write_next(&mut self.control))
            .map(|outcome| outcome.map(|()| Written::Light));
        let written = from_dock.or_else(|| self.mouse.as_mut()?.write_next(&mut self.control))?;
        if let Ok(Written::ButtonGivenBack(code)) = written
            && let Some(input) = &self.input
        {
            input.send(InputMessage::Release(code));
        }
        if let Err(error) = &written
            && error.is_rejection()
        {
            tracing::warn!(link = ?self.link, %error, "the device refuses a setting");
        }
        Some(written.map(drop))
    }

    fn store(
        &mut self,
        settings: Vec<StoredSetting>,
        light: Option<LiveLight>,
        reply_sender: Reply,
    ) {
        let mut results = Vec::new();
        for setting in settings {
            let result = match &mut self.mouse {
                Some(mouse) => mouse.store(&setting, &mut self.control),
                None => Err(StoreFailure::NotOnline),
            };
            results.push((setting, result));
        }
        let light = light.map(|light| match &mut self.mouse {
            Some(mouse) => mouse.store_light(&light, &mut self.control),
            None => Err(StoreFailure::NotOnline),
        });

        // Before the report, so that the engine can tell the save from a key that sets the scroll mode.
        let _ = self.engine_sender.send(EngineMessage::Stored {
            results,
            light,
            reply_sender,
        });
        self.report();
    }

    /// Tells the engine and the input thread what has changed.
    fn report(&mut self) {
        let dock = self.dock.as_ref().map(|dock| dock.state.clone());
        if let Some(state) = &dock
            && dock != self.told.0
        {
            self.tell(LinkEvent::Dock(state.clone()));
            self.told.0 = dock;
        }

        let mouse = self.mouse.as_ref().map(|mouse| MouseReport {
            is_online: mouse.is_online,
            state: mouse.state.clone(),
        });
        if mouse != self.told.1 {
            let side_plate = |report: &Option<MouseReport>| report.as_ref()?.state.side_plate;
            let has_new_plate = side_plate(&mouse) != side_plate(&self.told.1);
            if let Some(input) = &self.input
                && has_new_plate
            {
                input.send(InputMessage::SidePlate(side_plate(&mouse)));
            }
            self.told.1 = mouse.clone();
            self.tell(LinkEvent::Mouse(mouse));
        }
    }

    fn tell(&self, event: LinkEvent) {
        let _ = self
            .engine_sender
            .send(EngineMessage::MouseLink(self.link, event));
    }

    /// Through the engine, so that the client gets the new state first.
    fn answer(&mut self, outcome: Result<(), Refusal>, reply_sender: Reply) {
        self.report();
        let _ = self.engine_sender.send(EngineMessage::LinkAnswer {
            outcome,
            reply_sender,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_thread::InputReceiver;
    use evdev::KeyCode;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use tartarust_hid::Transport;
    use tartarust_hid::fake::{
        DPI, DPI_STAGES, FakeMouseLink, LIFT_DISTANCES, LIFT_MODE, LOW_BATTERY, SCROLL_MODE,
        SLEEP_AFTER, SMART_REEL,
    };
    use tartarust_ipc::{Effect, LiftOff, LiveLight, NagaControl, Pairing, Rgb, ScrollMode};
    use tartarust_protocol::naga::SidePlate;

    const SPECTRUM: u8 = 3;
    const STATIC: u8 = 1;
    const DPI_UP: u8 = 0x0B;
    const TILT_LEFT: u8 = 0x34;
    /// So often a command is repeated before it counts as failed.
    const LOST_BY_ONE_COMMAND: u32 = 4;

    struct Harness {
        owner: Owner<FakeMouseLink>,
        engine: Receiver<EngineMessage>,
        input: InputReceiver,
    }

    impl Harness {
        fn new(fake: &FakeMouseLink) -> Self {
            Self::of(MouseLink::Dock, fake)
        }

        fn of(link: MouseLink, fake: &FakeMouseLink) -> Self {
            let (engine_sender, engine) = mpsc::channel();
            let control = MouseControl::over(Transport::over(fake.clone()));
            let keys = PlateKeys::new(no_keys(), input::grab);
            let (own_sender, _) = mpsc::channel();
            let mut owner = Owner::new(link, control, keys, own_sender, engine_sender);
            let (input_sender, input) = input_channel().unwrap();
            owner.input = Some(input_sender);
            Harness {
                owner,
                engine,
                input,
            }
        }

        /// Handles the message and does everything that follows.
        fn send(&mut self, message: LinkMessage) {
            assert!(self.owner.handle(message).is_continue());
            self.owner.report();
            while self.owner.work() {}
            self.owner.report();
        }

        /// Returns the number of writes that followed.
        fn writes_after(&mut self, fake: &FakeMouseLink, message: LinkMessage) -> usize {
            let before = fake.writes().len();
            self.send(message);
            fake.writes().len() - before
        }

        fn notice(&mut self, notice: Notice) {
            self.send(LinkMessage::Notice(notice));
        }

        fn events(&self) -> Vec<LinkEvent> {
            let events = self.engine.try_iter().filter_map(|message| match message {
                EngineMessage::MouseLink(_, event) => Some(event),
                _ => None,
            });
            events.collect()
        }

        /// Whether the mouse was online, as often as that has changed.
        fn reported_online(&self) -> Vec<bool> {
            let reports = self.events().into_iter().filter_map(|event| match event {
                LinkEvent::Mouse(report) => report.map(|report| report.is_online),
                _ => None,
            });
            let mut reports: Vec<bool> = reports.collect();
            reports.dedup();
            reports
        }

        fn has_released_all(&self) -> bool {
            let messages: Vec<InputMessage> = self.input.messages.try_iter().collect();
            messages
                .iter()
                .any(|message| matches!(message, InputMessage::ReleaseAll))
        }
    }

    fn no_keys() -> FindKeys {
        Box::new(|| Err(anyhow!("there is no keyboard")))
    }

    /// The mouse does not behave the same on each of them.
    fn on_every_link(test: fn(MouseLink, &FakeMouseLink, Harness)) {
        for link in [MouseLink::Cable, MouseLink::Dongle, MouseLink::Dock] {
            let fake = match link {
                MouseLink::Cable => FakeMouseLink::on_cable(),
                MouseLink::Dongle | MouseLink::Dock => FakeMouseLink::new(),
            };
            test(link, &fake, Harness::of(link, &fake));
        }
    }

    fn green(brightness: Option<u8>) -> WantedLight {
        WantedLight {
            light: LiveLight {
                effect: Some(Effect::Static {
                    color: Rgb::new(0, 255, 0),
                }),
                brightness,
            },
            picks: 0,
        }
    }

    fn dock_light(light: WantedLight) -> LinkMessage {
        LinkMessage::Wishes(Wishes {
            dock: light,
            ..Wishes::default()
        })
    }

    fn nothing() -> LinkMessage {
        LinkMessage::Wishes(Wishes::default())
    }

    fn mouse_wishes(light: WantedLight, buttons: &[NagaControl]) -> LinkMessage {
        let is_wanted = |button: &SpecialButton| buttons.contains(&button.control());
        LinkMessage::Wishes(Wishes {
            naga: NagaWishes {
                light,
                buttons: SpecialButton::all().filter(is_wanted).collect(),
                dpi: None,
            },
            ..Wishes::default()
        })
    }

    #[test]
    fn devices_without_settings_are_left_alone() {
        on_every_link(|link, fake, mut harness| {
            let messages = [
                nothing(),
                LinkMessage::KeysGrabbed,
                LinkMessage::Resumed,
                LinkMessage::Notice(Notice::Charging(false)),
                LinkMessage::Notice(Notice::LinkDown),
                LinkMessage::Notice(Notice::LinkUp),
                nothing(),
            ];
            for message in messages {
                assert_eq!(harness.writes_after(fake, message), 0, "{link:?}");
            }
        });
    }

    #[test]
    fn a_light_is_written_once_and_taken_back() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        let mut writes = |message| harness.writes_after(&fake, message);
        assert_eq!(writes(dock_light(green(Some(40)))), 2);
        assert_eq!(fake.dock_light(), (STATIC, 40));
        assert_eq!(writes(dock_light(green(Some(40)))), 0);
        assert_eq!(writes(dock_light(green(Some(41)))), 1);
        assert_eq!(writes(LinkMessage::Resumed), 2);

        // As after Discard.
        assert_eq!(writes(nothing()), 2);
        assert_eq!(fake.dock_light(), (SPECTRUM, 0xFF));
        assert!(fake.has_stored_settings());
    }

    #[test]
    fn leftovers_of_a_killed_daemon_go() {
        let fake = FakeMouseLink::new();
        let mut killed = Harness::new(&fake);
        killed.send(LinkMessage::KeysGrabbed);
        killed.send(mouse_wishes(green(Some(9)), &[NagaControl::TiltLeft]));
        killed.send(LinkMessage::Wishes(Wishes {
            dock: green(None),
            naga: killed.owner.wishes.naga.clone(),
        }));
        assert_eq!(fake.mouse_light(), (STATIC, 9));
        assert_eq!(fake.dock_light().0, STATIC);
        assert_eq!(fake.changed_buttons(), [TILT_LEFT]);

        Harness::new(&fake).send(nothing());
        assert_eq!(fake.mouse_light(), (SPECTRUM, 0));
        assert_eq!(fake.dock_light(), (SPECTRUM, 0xFF));
        assert!(fake.changed_buttons().is_empty());
        assert!(fake.has_stored_settings());
    }

    #[test]
    fn the_charge_is_shown_until_the_mouse_leaves_the_dock() {
        for (light, expected) in [(WantedLight::default(), SPECTRUM), (green(None), STATIC)] {
            let fake = FakeMouseLink::new();
            fake.charge();
            let mut harness = Harness::new(&fake);
            let wishes = Wishes {
                dock: light.clone(),
                naga: NagaWishes {
                    light,
                    ..NagaWishes::default()
                },
            };
            assert_eq!(harness.writes_after(&fake, LinkMessage::Wishes(wishes)), 0);

            fake.end_charging();
            harness.notice(Notice::Charging(false));
            assert_eq!(fake.dock_light().0, expected);
            assert_eq!(fake.mouse_light().0, expected);
        }
    }

    #[test]
    fn a_light_that_is_picked_during_a_charge_comes_after_it() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(mouse_wishes(green(Some(9)), &[]));
        fake.charge();
        harness.notice(Notice::Charging(true));
        assert_eq!(harness.writes_after(&fake, LinkMessage::Resumed), 0);
        let wishes = Wishes {
            dock: green(Some(7)),
            naga: NagaWishes {
                light: green(Some(8)),
                ..NagaWishes::default()
            },
        };
        let writes = harness.writes_after(&fake, LinkMessage::Wishes(wishes));
        assert_eq!(writes, 0);
        fake.end_charging();
        harness.notice(Notice::Charging(false));
        assert_eq!(fake.dock_light(), (STATIC, 7));
        assert_eq!(fake.mouse_light(), (STATIC, 8));
    }

    /// Recorded: the dock hears of the charge just before the mouse goes over to its cable.
    #[test]
    fn a_mouse_that_leaves_while_it_charges_frees_the_light_of_the_dock() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        fake.charge();
        harness.notice(Notice::Charging(true));
        assert_eq!(harness.writes_after(&fake, dock_light(green(Some(7)))), 0);
        fake.fall_asleep();
        harness.notice(Notice::LinkDown);
        assert_eq!(fake.dock_light(), (STATIC, 7));
    }

    #[test]
    fn a_mouse_that_charges_on_its_cable_shows_the_light_of_the_profile() {
        let fake = FakeMouseLink::on_cable();
        fake.charge();
        let mut harness = Harness::of(MouseLink::Cable, &fake);
        harness.send(mouse_wishes(green(Some(9)), &[]));
        assert_eq!(fake.mouse_light(), (STATIC, 9));
        fake.fall_asleep();
        fake.wake();
        harness.notice(Notice::LinkUp);
        assert_eq!(fake.mouse_light(), (STATIC, 9));
    }

    #[test]
    fn picking_the_same_light_again_repairs_the_device() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        let picked = |picks| WantedLight {
            picks,
            ..green(Some(9))
        };
        harness.send(dock_light(picked(0)));
        fake.end_charging();
        assert_eq!(
            fake.dock_light().0,
            SPECTRUM,
            "another program has done that"
        );
        assert_eq!(harness.writes_after(&fake, dock_light(picked(0))), 0);
        harness.send(dock_light(picked(1)));
        assert_eq!(fake.dock_light(), (STATIC, 9));
    }

    #[test]
    fn of_many_values_only_the_newest_is_written() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        for level in 0..100 {
            let _ = harness.owner.handle(dock_light(green(Some(level))));
        }
        assert_eq!(harness.writes_after(&fake, dock_light(green(Some(100)))), 2);
        assert_eq!(fake.dock_light(), (STATIC, 100));
    }

    #[test]
    fn the_stored_light_is_told_while_another_one_shows() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(mouse_wishes(green(Some(9)), &[]));
        harness.notice(Notice::LinkUp);
        let stored = |brightness| LiveLight {
            effect: Some(Effect::default()),
            brightness: Some(brightness),
        };
        let owner = &harness.owner;
        assert_eq!(owner.mouse.as_ref().unwrap().state.stored_light, stored(0));
        assert_eq!(owner.dock.as_ref().unwrap().state.stored_light, stored(255));
        assert_eq!(fake.mouse_light(), (STATIC, 9));
    }

    #[test]
    fn a_stored_light_shows_after_a_wake_and_leaves_the_wanted_one() {
        on_every_link(|_, fake, mut harness| {
            let dark = LiveLight {
                effect: Some(Effect::None),
                brightness: Some(200),
            };
            let store = |harness: &mut Harness| {
                let (reply_sender, _reply) = oneshot::channel();
                harness.send(LinkMessage::Store {
                    settings: vec![],
                    light: Some(dark.clone()),
                    reply_sender,
                });
                harness.engine.try_iter().find_map(|message| match message {
                    EngineMessage::Stored { light, .. } => light,
                    _ => None,
                })
            };
            harness.send(mouse_wishes(green(Some(9)), &[]));
            assert_eq!(store(&mut harness), Some(Ok(())));
            assert_eq!(fake.stored_mouse_light(), (0, 200));
            assert_eq!(
                fake.mouse_light(),
                (STATIC, 9),
                "that of the active profile"
            );
            assert_eq!(
                harness.owner.mouse.as_ref().unwrap().state.stored_light,
                dark
            );

            fake.fall_asleep();
            fake.wake();
            assert_eq!(
                fake.mouse_light(),
                (0, 200),
                "before the driver knows of it"
            );
            fake.fall_asleep();
            harness.notice(Notice::LinkDown);
            assert_eq!(store(&mut harness), Some(Err(StoreFailure::NotOnline)));
            fake.wake();
            harness.notice(Notice::LinkUp);
            fake.refuse_command((0x0F, 0x02));
            assert_eq!(store(&mut harness), Some(Err(StoreFailure::Refused)));
        });
    }

    #[test]
    fn a_refused_setting_is_not_sent_again_and_again() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        fake.refuse();
        assert_eq!(harness.writes_after(&fake, dock_light(green(Some(1)))), 2);
        assert_eq!(harness.writes_after(&fake, dock_light(green(Some(1)))), 0);
    }

    #[test]
    fn lost_answers_do_not_lose_a_setting() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(LinkMessage::KeysGrabbed);
        harness.send(nothing());
        fake.lose_answers(20);
        harness.send(mouse_wishes(green(Some(9)), &[NagaControl::DpiUp]));
        assert!(
            fake.changed_buttons().is_empty(),
            "it does not try for ever"
        );
        let (due, _) = harness.owner.retry.expect("another try");
        assert!(due <= Instant::now() + FIRST_RETRY_PAUSE);
        assert!(!harness.owner.work());
        let (later, _) = harness.owner.retry.unwrap();
        assert!(later > due + FIRST_RETRY_PAUSE / 2, "with a longer pause");

        fake.lose_answers(0);
        while harness.owner.work() {}
        assert_eq!(fake.mouse_light(), (STATIC, 9));
        assert_eq!(fake.changed_buttons(), [DPI_UP]);
        assert_eq!(harness.owner.retry, None);
    }

    #[test]
    fn one_button_that_fails_does_not_keep_the_others() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(LinkMessage::KeysGrabbed);
        let buttons = [NagaControl::DpiUp, NagaControl::TiltLeft];
        harness.send(mouse_wishes(WantedLight::default(), &buttons));
        assert_eq!(fake.changed_buttons().len(), 2);
        fake.lose_answers(LOST_BY_ONE_COMMAND);
        assert!(harness.owner.handle(LinkMessage::Stop).is_break());
        assert_eq!(fake.changed_buttons().len(), 1);
    }

    #[test]
    fn a_sleeping_mouse_gets_its_settings_when_it_wakes() {
        on_every_link(|_, fake, mut harness| {
            fake.fall_asleep();
            harness.send(LinkMessage::KeysGrabbed);
            harness.send(mouse_wishes(green(Some(9)), &[NagaControl::DpiUp]));
            assert_eq!(harness.reported_online(), [false]);
            assert_eq!(fake.mouse_light(), (SPECTRUM, 0));

            // It tells that it is there before it answers.
            harness.notice(Notice::LinkUp);
            assert!(harness.owner.mouse.as_ref().unwrap().deadline().is_some());
            fake.wake();
            harness
                .owner
                .run_due(Instant::now() + Duration::from_secs(1));
            harness.send(LinkMessage::KeysGrabbed);
            assert_eq!(harness.reported_online(), [true]);
            assert_eq!(fake.mouse_light(), (STATIC, 9));
            assert_eq!(fake.changed_buttons(), [DPI_UP]);

            fake.fall_asleep();
            fake.wake();
            harness.notice(Notice::LinkUp);
            assert_eq!(fake.mouse_light(), (STATIC, 9), "it had lost it");
            assert_eq!(fake.changed_buttons(), [DPI_UP]);
            assert!(fake.has_stored_settings());
        });
    }

    #[test]
    fn buttons_and_light_come_before_what_can_wait() {
        const READ_SLOTS: (u8, u8) = (0x00, 0xBF);
        const CONTACT: [(u8, u8); 3] = [(0x00, 0xB9), (0x07, 0x80), (0x07, 0x84)];
        // For the keys that are bound to the next stage or mode.
        const PRESENT_VALUES: [(u8, u8); 3] = [(0x04, 0x85), (0x04, 0x86), (0x02, 0xB0)];
        const WISHES: [(u8, u8); 3] = [(0x02, 0x0C), (0x0F, 0x02), (0x0F, 0x04)];

        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(LinkMessage::KeysGrabbed);
        harness.send(mouse_wishes(green(Some(9)), &[NagaControl::DpiUp]));
        let expected = [&[READ_SLOTS][..], &CONTACT, &PRESENT_VALUES, &WISHES].concat();
        assert_eq!(fake.take_commands()[..expected.len()], expected);
        let mouse = harness.owner.mouse.as_ref().unwrap();
        assert_eq!(mouse.state.stored.len(), 8, "the rest follows");
        assert!(mouse.state.firmware.is_some());

        harness.send(with_dpi(&harness, Some(800)));
        fake.take_commands();
        fake.fall_asleep();
        fake.wake();
        harness.notice(Notice::LinkUp);
        let expected = [&[READ_SLOTS][..], &CONTACT, &WISHES, &[DPI]].concat();
        assert_eq!(fake.take_commands()[..expected.len()], expected);
    }

    #[test]
    fn a_mouse_that_misses_the_first_question_is_asked_again() {
        on_every_link(|link, fake, mut harness| {
            fake.fall_asleep();
            harness.send(nothing());
            fake.wake();
            let mouse = |harness: &Harness| {
                let mouse = harness.owner.mouse.as_ref().unwrap();
                (mouse.is_online, mouse.deadline())
            };
            let (is_online, next_try) = mouse(&harness);
            assert!(!is_online);
            harness.owner.run_due(next_try.expect("another try"));
            assert!(mouse(&harness).0, "{link:?}");
        });
    }

    /// Any other mouse may sleep, and a question would wake it.
    #[test]
    fn only_a_mouse_that_has_to_be_there_is_asked_for_ever() {
        on_every_link(|link, fake, mut harness| {
            fake.fall_asleep();
            harness.send(nothing());
            let mouse = harness.owner.mouse.as_mut().unwrap();
            mouse.end_wake_time();
            harness
                .owner
                .run_due(Instant::now() + Duration::from_secs(1));
            let deadline = harness.owner.mouse.as_ref().unwrap().deadline();
            assert_eq!(deadline.is_some(), link == MouseLink::Cable, "{link:?}");
        });
    }

    #[test]
    fn a_mouse_that_does_not_come_back_is_not_asked_for_ever() {
        let fake = FakeMouseLink::new();
        fake.fall_asleep();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        harness.notice(Notice::LinkUp);
        let mouse = harness.owner.mouse.as_mut().unwrap();
        mouse.on_link_down();
        assert_eq!(mouse.deadline(), None);
    }

    /// The first command after that finds it out, before any notice.
    #[test]
    fn the_keys_of_a_mouse_that_is_gone_go_up() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(mouse_wishes(green(Some(1)), &[]));
        assert!(!harness.has_released_all());
        fake.fall_asleep();
        harness.send(mouse_wishes(green(Some(2)), &[]));
        assert!(harness.has_released_all());
        assert_eq!(harness.reported_online(), [true, false]);

        fake.wake();
        harness.notice(Notice::LinkUp);
        assert_eq!(fake.mouse_light(), (STATIC, 2));
        harness.notice(Notice::LinkDown);
        assert!(harness.has_released_all());
    }

    #[test]
    fn a_button_sends_a_key_only_while_it_is_bound_and_grabbed() {
        on_every_link(|_, fake, mut harness| {
            let both = [NagaControl::DpiUp, NagaControl::TiltLeft];
            harness.send(mouse_wishes(WantedLight::default(), &both));
            assert!(
                fake.changed_buttons().is_empty(),
                "its key would reach the focused window"
            );
            harness.send(LinkMessage::KeysGrabbed);
            assert_eq!(fake.changed_buttons(), [DPI_UP, TILT_LEFT]);

            harness.send(mouse_wishes(WantedLight::default(), &both[..1]));
            assert_eq!(fake.changed_buttons(), [DPI_UP]);
            let released: Vec<InputMessage> = harness.input.messages.try_iter().collect();
            assert!(
                released
                    .iter()
                    .any(|message| matches!(message, InputMessage::Release(KeyCode::KEY_F19))),
                "it may have been held"
            );

            assert!(harness.owner.handle(LinkMessage::Stop).is_break());
            assert!(fake.changed_buttons().is_empty());
            assert!(fake.has_stored_settings());
        });
    }

    #[test]
    fn the_input_thread_knows_the_side_plate() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        let plates = |harness: &Harness| -> Vec<Option<SidePlate>> {
            let messages = harness.input.messages.try_iter();
            let plates = messages.filter_map(|message| match message {
                InputMessage::SidePlate(plate) => Some(plate),
                _ => None,
            });
            plates.collect()
        };
        harness.send(nothing());
        assert_eq!(plates(&harness), [Some(SidePlate::Twelve)]);
        harness.notice(Notice::SidePlate(SidePlate::None));
        harness.notice(Notice::SidePlate(SidePlate::Six));
        assert_eq!(
            plates(&harness),
            [Some(SidePlate::None), Some(SidePlate::Six)]
        );

        fake.fit_side_plate(3);
        harness.notice(Notice::LinkUp);
        assert_eq!(plates(&harness), [Some(SidePlate::Twelve)]);
    }

    /// Stores through the link and returns what the engine is told about each setting.
    fn store(
        harness: &mut Harness,
        settings: &[StoredSetting],
    ) -> Vec<(StoredSetting, Result<(), StoreFailure>)> {
        let (reply_sender, _reply) = oneshot::channel();
        harness.send(LinkMessage::Store {
            settings: settings.to_vec(),
            light: None,
            reply_sender,
        });
        let stored = harness.engine.try_iter().find_map(|message| match message {
            EngineMessage::Stored { results, .. } => Some(results),
            _ => None,
        });
        stored.expect("an answer")
    }

    #[test]
    fn a_save_writes_into_the_mouse_and_reads_back() {
        on_every_link(|link, fake, mut harness| {
            harness.send(nothing());
            let known_settings = match link {
                // Without the polling rate.
                MouseLink::Cable => 7,
                MouseLink::Dongle | MouseLink::Dock => 8,
            };
            let mouse = |harness: &Harness| harness.owner.mouse.as_ref().unwrap().state.clone();
            let one_stage = StoredSetting::DpiStages {
                active: 1,
                stages: vec![800],
            };
            assert!(mouse(&harness).stored.contains(&one_stage));
            assert_eq!(mouse(&harness).stored.len(), known_settings);
            assert_eq!(mouse(&harness).dpi, Some(800));
            assert!(fake.has_stored_settings(), "reading changes nothing");

            let two_stages = StoredSetting::DpiStages {
                active: 2,
                stages: vec![800, 1600],
            };
            let sleep = StoredSetting::SleepAfter { seconds: 600 };
            let reel = StoredSetting::SmartReel { enabled: true };
            fake.refuse_command(SMART_REEL);
            let settings = [two_stages.clone(), reel.clone(), sleep.clone()];
            assert_eq!(
                store(&mut harness, &settings),
                [
                    (two_stages.clone(), Ok(())),
                    (reel, Err(StoreFailure::Refused)),
                    (sleep, Ok(()))
                ]
            );
            assert_eq!(fake.stored(SLEEP_AFTER), [0x02, 0x58]);
            assert_eq!(fake.stored(DPI_STAGES)[..2], [2, 2]);
            assert_eq!(fake.live(DPI)[..2], [0x06, 0x40], "it counts at once");
            assert_eq!(mouse(&harness).dpi, Some(1600));
            assert!(mouse(&harness).stored.contains(&two_stages));
            assert_eq!(mouse(&harness).stored.len(), known_settings);

            let battery = StoredSetting::LowBattery { percent: 20 };
            fake.ignore_command(LOW_BATTERY);
            assert_eq!(
                store(&mut harness, std::slice::from_ref(&battery)),
                [(battery, Err(StoreFailure::Refused))],
                "the mouse has said that it is done"
            );

            fake.fall_asleep();
            harness.notice(Notice::LinkDown);
            let writes = fake.writes().len();
            assert_eq!(
                store(&mut harness, std::slice::from_ref(&one_stage)),
                [(one_stage, Err(StoreFailure::NotOnline))]
            );
            assert_eq!(fake.writes().len(), writes);
        });
    }

    #[test]
    fn a_lift_off_is_stored_and_outlives_a_restart_of_the_mouse() {
        on_every_link(|_, fake, mut harness| {
            harness.send(nothing());
            let separate = LiftOff::Separate {
                lift: 20,
                landing: 5,
            };
            for distance in [LiftOff::Low, separate, LiftOff::High, separate] {
                let setting = StoredSetting::LiftOff { distance };
                assert_eq!(
                    store(&mut harness, std::slice::from_ref(&setting)),
                    [(setting, Ok(()))]
                );
            }
            assert_eq!(fake.stored(LIFT_MODE), [4, 4, 0]);
            assert_eq!(fake.stored(LIFT_DISTANCES)[2..4], [0x13, 0x04]);

            fake.fall_asleep();
            fake.wake();
            assert_eq!(
                harness.writes_after(fake, LinkMessage::Notice(Notice::LinkUp)),
                0
            );
            let state = &harness.owner.mouse.as_ref().unwrap().state;
            let setting = StoredSetting::LiftOff { distance: separate };
            assert!(state.stored.contains(&setting));
        });
    }

    #[test]
    fn a_setting_may_count_a_moment_after_the_mouse_confirmed_it() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        for mode in [
            ScrollMode::FreeSpin,
            ScrollMode::PrecisionTactile,
            ScrollMode::Tactile,
        ] {
            let setting = StoredSetting::ScrollMode { mode };
            assert_eq!(
                store(&mut harness, std::slice::from_ref(&setting)),
                [(setting.clone(), Ok(()))]
            );
            assert_eq!(fake.stored(SCROLL_MODE), [mode as u8]);
            let mouse = harness.owner.mouse.as_ref().unwrap();
            assert!(mouse.state.stored.contains(&setting));
        }
    }

    fn with_dpi(harness: &Harness, dpi: Option<u16>) -> LinkMessage {
        let mut wishes = harness.owner.wishes.clone();
        wishes.naga.dpi = dpi;
        LinkMessage::Wishes(wishes)
    }

    fn dpi_stages(active: u8, stages: &[u16]) -> StoredSetting {
        StoredSetting::DpiStages {
            active,
            stages: stages.to_vec(),
        }
    }

    #[test]
    fn a_picked_dpi_comes_back_after_a_sleep() {
        on_every_link(|link, fake, mut harness| {
            harness.send(nothing());
            store(&mut harness, &[dpi_stages(1, &[800, 1600])]);
            let stored = fake.stored(DPI_STAGES);
            fake.take_commands();
            let _ = harness.events();

            let live = |fake: &FakeMouseLink| {
                let live = fake.live(DPI);
                u16::from_be_bytes([live[0], live[1]])
            };
            harness.send(with_dpi(&harness, Some(1600)));
            assert_eq!(live(fake), 1600);
            fake.fall_asleep();
            fake.wake();
            assert_eq!(live(fake), 800);
            // Recorded: the mouse tells its DPI right after it is back.
            let link_up = LinkMessage::Notice(Notice::LinkUp);
            assert!(harness.owner.handle(link_up).is_continue());
            harness.notice(Notice::Dpi(800));
            assert_eq!(live(fake), 1600, "{link:?}");
            let state = &harness.owner.mouse.as_ref().unwrap().state;
            assert_eq!(state.dpi, Some(1600));
            assert!(!fake.take_commands().contains(&DPI_STAGES));
            assert_eq!(fake.stored(DPI_STAGES), stored);

            let picks = |harness: &Harness| -> Vec<u16> {
                let events = harness.events().into_iter();
                let picks = events.filter_map(|event| match event {
                    LinkEvent::DpiPicked(dpi) => Some(dpi),
                    _ => None,
                });
                picks.collect()
            };
            assert!(picks(&harness).is_empty(), "nobody has pressed a button");
            assert_eq!(
                harness.writes_after(fake, LinkMessage::Notice(Notice::Dpi(800))),
                0
            );
            assert_eq!(picks(&harness), [800]);
            assert_eq!(harness.writes_after(fake, with_dpi(&harness, Some(800))), 0);
            // The table is read again, in case the button has changed the start.
            let read_stages = (0x04, 0x86);
            assert!(fake.take_commands().contains(&read_stages));
            fake.fall_asleep();
            fake.wake();
            harness.notice(Notice::LinkUp);
            assert_eq!(live(fake), 800);
        });
    }

    #[test]
    fn a_picked_dpi_outlives_a_save_that_keeps_its_stage() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        store(&mut harness, &[dpi_stages(1, &[800, 1600])]);
        harness.send(with_dpi(&harness, Some(1600)));
        store(&mut harness, &[dpi_stages(1, &[400, 800, 1600])]);
        assert_eq!(fake.live(DPI)[..2], [0x06, 0x40]);
        store(&mut harness, &[dpi_stages(1, &[400, 800])]);
        assert_eq!(fake.live(DPI)[..2], [0x01, 0x90]);
        assert_eq!(harness.writes_after(&fake, with_dpi(&harness, None)), 0);
    }

    #[test]
    fn the_battery_is_read_again_without_a_notice() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        let battery = |harness: &Harness| {
            let mouse = harness.owner.mouse.as_ref().unwrap();
            (mouse.state.battery_percent, mouse.deadline())
        };
        let (percent, due) = battery(&harness);
        assert_eq!(percent, Some(100));

        fake.set_battery(64);
        let due = due.expect("a time for the next read");
        let longest_sleep = Duration::from_secs(900);
        assert!(due > Instant::now() + longest_sleep, "it may sleep before");
        harness.owner.run_due(due - Duration::from_secs(1));
        assert_eq!(battery(&harness).0, Some(100));
        harness.owner.run_due(due);
        assert_eq!(battery(&harness).0, Some(25));
        assert!(battery(&harness).1 > Some(due), "and again later");

        fake.fall_asleep();
        harness.notice(Notice::LinkDown);
        assert_eq!(battery(&harness).1, None);
    }

    /// A bound key reaches a link as one of these.
    #[test]
    fn a_key_stores_nothing_but_the_scroll_mode() {
        let changes = [
            WheelChange::Next,
            WheelChange::LikeButton,
            WheelChange::To(ScrollMode::PrecisionTactile),
        ];
        let changes = changes.map(|change| (LinkMessage::ChangeWheel(change), &[SCROLL_MODE][..]));
        let pick = LinkMessage::Wishes(Wishes {
            naga: NagaWishes {
                dpi: Some(1600),
                ..NagaWishes::default()
            },
            ..Wishes::default()
        });
        for (message, stored) in changes.into_iter().chain([(pick, &[][..])]) {
            let fake = FakeMouseLink::new();
            let mut harness = Harness::new(&fake);
            harness.send(nothing());
            assert_ne!(harness.writes_after(&fake, message), 0);
            // The mouse needs a read before the mode counts.
            harness.notice(Notice::LinkUp);
            assert_eq!(fake.changed_stored(), stored);
        }
    }

    #[test]
    fn a_key_changes_the_wheel() {
        on_every_link(|_, fake, mut harness| {
            harness.send(nothing());
            let mut next = |change| {
                harness.send(LinkMessage::ChangeWheel(change));
                let state = &harness.owner.mouse.as_ref().unwrap().state;
                let mut stored = state.stored.iter();
                let mode = stored.find_map(|setting| match setting {
                    StoredSetting::ScrollMode { mode } => Some(*mode),
                    _ => None,
                });
                // The mouse tells every new mode.
                harness.notice(Notice::ScrollMode(mode.unwrap()));
                mode.unwrap() as u8
            };
            assert_eq!([(); 3].map(|()| next(WheelChange::Next)), [1, 2, 0]);
            let presses = [(); 5].map(|()| next(WheelChange::LikeButton));
            assert_eq!(presses, [1, 2, 1, 0, 1], "as recorded");
            assert_eq!(next(WheelChange::To(ScrollMode::PrecisionTactile)), 2);
            assert_eq!(fake.writes().last().unwrap().arguments[..2], [1, 2]);

            fake.fall_asleep();
            harness.notice(Notice::LinkDown);
            let change = LinkMessage::ChangeWheel(WheelChange::Next);
            assert_eq!(harness.writes_after(fake, change), 0);
        });
    }

    #[test]
    fn what_the_user_does_on_the_mouse_is_followed() {
        let fake = FakeMouseLink::new();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        harness.notice(Notice::Dpi(3200));
        harness.notice(Notice::ScrollMode(ScrollMode::FreeSpin));
        let state = harness.owner.mouse.as_ref().unwrap().state.clone();
        assert_eq!(state.dpi, Some(3200));
        let mode = |mode| StoredSetting::ScrollMode { mode };
        assert!(state.stored.contains(&mode(ScrollMode::FreeSpin)));
        assert!(!state.stored.contains(&mode(ScrollMode::Tactile)));
        assert!(fake.writes().is_empty());
    }

    fn naga() -> MouseProduct {
        MouseProduct::NAGA_V3_PRO
    }

    /// As in the capture of a pairing.
    #[test]
    fn a_pairing_goes_as_in_the_capture() {
        let fake = FakeMouseLink::without_mouse();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        let captured: [&[u8]; 5] = [
            &[5, 9, 2, 1],
            &[5, 0x37, 1],
            &[5, 0x37, 2, 1, 0, 0xE8],
            &[5, 0x36, 1],
            &[5, 0x36, 2],
        ];
        // Found before anybody has asked for it, so it does not count.
        harness.notice(Notice::decode(captured[2]).unwrap());
        let (reply_sender, _reply) = oneshot::channel();
        harness.send(LinkMessage::Pair(reply_sender));
        for report in captured {
            if let Some(notice) = Notice::decode(report) {
                harness.notice(notice);
            }
        }
        let is_paired = harness.owner.mouse.is_some();
        let (reply_sender, _reply) = oneshot::channel();
        harness.send(LinkMessage::Unpair(naga(), reply_sender));
        assert!(is_paired && harness.owner.mouse.is_none());

        let ids: Vec<u8> = fake.writes().iter().map(|write| write.command_id).collect();
        assert_eq!(ids, [0x46, 0x41, 0x42]);
        let mouse = naga();
        let mut pairings: Vec<Pairing> = harness
            .events()
            .into_iter()
            .filter_map(|event| match event {
                LinkEvent::Dock(state) => Some(state.pairing),
                _ => None,
            })
            .collect();
        pairings.dedup();
        assert_eq!(
            pairings,
            [
                Pairing::Idle,
                Pairing::Searching,
                Pairing::Connecting { mouse },
                Pairing::Paired { mouse },
                Pairing::Idle
            ]
        );
    }

    #[test]
    fn a_pairing_without_a_mouse_ends() {
        let fake = FakeMouseLink::without_mouse();
        let mut harness = Harness::new(&fake);
        harness.send(nothing());
        let (reply_sender, _reply) = oneshot::channel();
        harness.send(LinkMessage::Pair(reply_sender));
        let pairing = |harness: &Harness| harness.owner.dock.as_ref().unwrap().state.pairing;
        harness.owner.run_due(Instant::now());
        assert_eq!(pairing(&harness), Pairing::Searching);
        harness
            .owner
            .run_due(Instant::now() + Duration::from_secs(60));
        assert_eq!(pairing(&harness), Pairing::NotFound);

        let dock = harness.owner.dock.as_mut().unwrap();
        let mouse = naga();
        assert_eq!(
            dock.unpair(mouse, &mut harness.owner.control),
            Err(Refusal::NoSuchMouse { mouse })
        );
        assert!(fake.writes().iter().all(|write| write.command_id != 0x42));
    }

    type TestParts = LinkParts<FakeMouseLink, UnixStream>;

    /// Returns the other end of the notices. Dropping it is like an unplug.
    fn test_parts() -> (TestParts, UnixStream) {
        let (notices, reader) = UnixStream::pair().unwrap();
        let parts = LinkParts {
            control: MouseControl::over(Transport::over(FakeMouseLink::new())),
            notices: reader,
            find_keys: no_keys(),
            grab: input::grab,
        };
        (parts, notices)
    }

    /// Runs the supervisor for an hour of simulated time. Each search ends with the next of `outcomes`,
    /// and after them the device is gone. No event ever comes. Returns when the searches were, and what
    /// the engine heard.
    async fn supervise_without_events(outcomes: Vec<HidError>) -> (Vec<Duration>, Vec<LinkEvent>) {
        let (engine_sender, engine) = mpsc::channel();
        let started_at = tokio::time::Instant::now();
        let mut outcomes = outcomes.into_iter();
        let mut searches = Vec::new();
        let open = || -> Result<TestParts, HidError> {
            searches.push(started_at.elapsed());
            Err(outcomes.next().unwrap_or(HidError::DeviceNotFound))
        };
        let no_event = async || std::future::pending().await;
        let supervisor = supervise(MouseLink::Dock, open, no_event, engine_sender);
        let hour = Duration::from_secs(3600);
        assert!(tokio::time::timeout(hour, supervisor).await.is_err());
        let events = engine.try_iter().map(|message| match message {
            EngineMessage::MouseLink(_, event) => event,
            _ => panic!("only events of the link"),
        });
        let events = events.collect();
        (searches, events)
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_is_looked_for_without_any_event() {
        let (searches, _) = supervise_without_events(Vec::new()).await;
        assert_eq!(searches[1], SEARCH_PAUSE);
        assert_eq!(searches[2], 2 * SEARCH_PAUSE, "again and again");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_is_told_once_until_the_device_was_gone() {
        let in_use = || HidError::Ioctl {
            operation: "a test",
            source: nix::errno::Errno::EACCES,
        };
        let outcomes = vec![in_use(), in_use(), HidError::DeviceNotFound, in_use()];
        let (searches, events) = supervise_without_events(outcomes).await;
        assert_eq!(searches[1], RETRY_PAUSE);
        let failures = events.iter();
        let failures = failures.filter(|event| matches!(event, LinkEvent::Unusable { .. }));
        assert_eq!(failures.count(), 2);
    }

    #[test]
    fn a_device_that_is_plugged_in_again_does_not_wait() {
        let (engine_sender, engine) = mpsc::channel();
        let (opened_sender, opened) = mpsc::channel();
        let hotplug = Arc::new(tokio::sync::Notify::new());
        let events = hotplug.clone();
        thread::spawn(move || {
            let open = move || {
                let (parts, notices) = test_parts();
                opened_sender.send(notices).unwrap();
                Ok(parts)
            };
            let next_event = async move || events.notified().await;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(supervise(MouseLink::Dock, open, next_event, engine_sender));
        });
        let time_limit = Duration::from_secs(5);
        drop(opened.recv_timeout(time_limit).expect("the first link"));
        while !matches!(
            engine
                .recv_timeout(time_limit)
                .expect("the end of the link"),
            EngineMessage::MouseLink(_, LinkEvent::Detached)
        ) {}
        hotplug.notify_one();
        let shortest_pause = Duration::from_millis(900);
        opened.recv_timeout(shortest_pause).expect("the next link");
    }

    #[test]
    fn a_link_ends_with_its_device() {
        let fake = FakeMouseLink::new();
        let (mut notices, reader) = UnixStream::pair().unwrap();
        let (engine_sender, engine) = mpsc::channel();
        let parts = LinkParts {
            control: MouseControl::over(Transport::over(fake.clone())),
            notices: reader,
            find_keys: no_keys(),
            grab: input::grab,
        };
        let mut link = MouseLinkThread::spawn(MouseLink::Dongle, parts, engine_sender);
        let time_limit = Duration::from_secs(5);
        let next_event = || loop {
            if let EngineMessage::MouseLink(MouseLink::Dongle, event) =
                engine.recv_timeout(time_limit).expect("an event")
            {
                return event;
            }
        };
        let LinkEvent::Attached(messages) = next_event() else {
            panic!("the first event has the way back");
        };
        messages.send(nothing()).unwrap();
        assert!(matches!(next_event(), LinkEvent::Mouse(Some(report)) if report.is_online));
        notices.write_all(&[5, 0x0E, 0, 0]).unwrap();
        assert!(matches!(next_event(), LinkEvent::Mouse(Some(report))
            if report.state.side_plate == Some(SidePlate::None)));

        fake.unplug();
        drop(notices);
        let deadline = Instant::now() + time_limit;
        while link.ended.try_recv().is_err() {
            assert!(Instant::now() < deadline, "the link has not ended");
            thread::sleep(Duration::from_millis(2));
        }
    }
}
