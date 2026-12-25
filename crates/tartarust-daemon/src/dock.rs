//! What only the Mouse Dock Pro does: its own light, and pairing mice.

use std::time::{Duration, Instant};

use tartarust_hid::{ControlNode, HidError, MouseControl};
use tartarust_ipc::{DockState, MouseProduct, Pairing, Refusal};
use tartarust_protocol::RazerReport;
use tartarust_protocol::mouse_link::{self, Address, DOCK_ZONES};
use tartarust_protocol::{device, dock};

use crate::live_light::LightWriter;

/// Synapse's search took ten seconds.
const SEARCH_TIME: Duration = Duration::from_secs(30);
const CONNECT_TIME: Duration = Duration::from_secs(10);

pub struct DockPart {
    pub state: DockState,
    pub light: LightWriter,
    /// When to give up the pairing.
    pub deadline: Option<Instant>,
}

impl DockPart {
    /// Asks only which mice it has. The rest can wait for [`DockPart::ask_rest`].
    pub fn new<Node: ControlNode>(control: &mut MouseControl<Node>) -> Self {
        let mut dock = DockPart {
            state: DockState::default(),
            light: LightWriter::new(Address::Dock, &DOCK_ZONES),
            deadline: None,
        };
        dock.read_slots(control);
        dock
    }

    pub fn ask_rest<Node: ControlNode>(
        &mut self,
        shows_charge: bool,
        control: &mut MouseControl<Node>,
    ) {
        let firmware = control.command(mouse_link::get_firmware_version(Address::Dock));
        self.state.firmware = firmware
            .ok()
            .map(|answer| device::parse_firmware_version(&answer).to_string());
        self.state.stored_light = self.light.read_stored(control);
        // The charge has replaced them already.
        if !shows_charge {
            self.light.look_for_leftovers(control);
        }
    }

    pub fn read_slots<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        match control.command(dock::get_slots()) {
            Ok(answer) => self.state.slots = dock::parse_slots(&answer),
            Err(error) => tracing::warn!(%error, "the dock does not tell which mice it has"),
        }
    }

    fn set_pairing(&mut self, pairing: Pairing, time_limit: Option<Duration>) {
        self.state.pairing = pairing;
        self.deadline = time_limit.map(|time_limit| Instant::now() + time_limit);
    }

    pub fn search<Node: ControlNode>(
        &mut self,
        control: &mut MouseControl<Node>,
    ) -> Result<(), Refusal> {
        to_refusal(control.command(dock::search_mouse()))?;
        self.set_pairing(Pairing::Searching, Some(SEARCH_TIME));
        Ok(())
    }

    /// Takes the first one.
    pub fn on_mouse_found<Node: ControlNode>(
        &mut self,
        mouse: MouseProduct,
        control: &mut MouseControl<Node>,
    ) {
        if self.state.pairing != Pairing::Searching {
            return;
        }
        match control.command(dock::pair(mouse)) {
            Ok(_) => self.set_pairing(Pairing::Connecting { mouse }, Some(CONNECT_TIME)),
            Err(error) => {
                tracing::warn!(%error, %mouse, "the dock does not pair");
                self.set_pairing(Pairing::Failed { mouse }, None);
            }
        }
    }

    pub fn on_paired<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        if let Pairing::Connecting { mouse } = self.state.pairing {
            self.read_slots(control);
            self.set_pairing(Pairing::Paired { mouse }, None);
        }
    }

    pub fn give_up_pairing<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        let pairing = match self.state.pairing {
            Pairing::Connecting { mouse } => {
                // The notice may have been lost.
                self.read_slots(control);
                match self.has_mouse(mouse) {
                    true => Pairing::Paired { mouse },
                    false => Pairing::Failed { mouse },
                }
            }
            _ => Pairing::NotFound,
        };
        self.set_pairing(pairing, None);
    }

    pub fn unpair<Node: ControlNode>(
        &mut self,
        mouse: MouseProduct,
        control: &mut MouseControl<Node>,
    ) -> Result<(), Refusal> {
        self.read_slots(control);
        if !self.has_mouse(mouse) {
            return Err(Refusal::NoSuchMouse { mouse });
        }
        to_refusal(control.command(dock::unpair(mouse)))?;
        self.set_pairing(Pairing::Idle, None);
        self.read_slots(control);
        match self.has_mouse(mouse) {
            true => Err(Refusal::DockFailed {
                detail: "it still remembers the mouse".into(),
            }),
            false => Ok(()),
        }
    }

    fn has_mouse(&self, mouse: MouseProduct) -> bool {
        let mut paired = self.state.slots.iter().flatten();
        paired.any(|paired| paired.product == mouse)
    }
}

fn to_refusal(outcome: Result<RazerReport, HidError>) -> Result<(), Refusal> {
    outcome.map(drop).map_err(|error| Refusal::DockFailed {
        detail: error.to_string(),
    })
}
