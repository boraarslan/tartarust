//! The battery warning on a D-Bus of its own. In a process of its own, because a new process shortly has
//! copies of all open sockets, which another test may just want to close.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use tartarust_daemon::battery::notify;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zbus::connection::Builder;
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "org.freedesktop.Notifications";

/// A bus that only the test uses, so the user's desktop shows nothing. It starts no programs.
struct PrivateBus {
    process: Child,
    address: String,
}

impl PrivateBus {
    /// `None` if there is no `dbus-daemon`.
    fn start() -> Option<Self> {
        let directory = std::env::temp_dir();
        let config = format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen>
            <policy context=\"default\"><allow eavesdrop=\"true\"/><allow own=\"*\"/>
            <allow send_destination=\"*\" eavesdrop=\"true\"/></policy>
            </busconfig>",
            directory.display()
        );
        let config_path = directory.join(format!("tartarust-bus-{}.conf", std::process::id()));
        std::fs::write(&config_path, config).unwrap();
        let process = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config_path.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn();
        let Ok(mut process) = process else {
            eprintln!("skipped: there is no dbus-daemon");
            return None;
        };

        let mut address = String::new();
        let output = process.stdout.take().unwrap();
        BufReader::new(output).read_line(&mut address).unwrap();
        std::fs::remove_file(&config_path).unwrap();
        let address = address.trim().to_owned();
        Some(PrivateBus { process, address })
    }

    fn connect(&self) -> Builder<'_> {
        Builder::address(self.address.as_str()).unwrap()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Passes on the summary, the icon and the urgency.
struct FakeDesktop(UnboundedSender<(String, String, u8)>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl FakeDesktop {
    #[expect(clippy::too_many_arguments)]
    fn notify(
        &self,
        _application: String,
        _replaced: u32,
        icon: String,
        summary: String,
        _body: String,
        _actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _time: i32,
    ) -> u32 {
        let urgency = u8::try_from(&hints["urgency"]).unwrap();
        self.0.send((summary, icon, urgency)).unwrap();
        1
    }
}

#[tokio::test]
async fn a_warning_waits_for_a_desktop_that_starts_later() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let (sender, mut shown) = unbounded_channel();
    let daemon = bus.connect().build().await.unwrap();
    let desktop = bus
        .connect()
        .serve_at("/org/freedesktop/Notifications", FakeDesktop(sender))
        .unwrap();
    let desktop = desktop.build().await.unwrap();
    let start_desktop = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(shown.is_empty());
        desktop.request_name(SERVICE).await.unwrap();
    };
    let both = async { tokio::join!(notify(&daemon, 5), start_desktop) };
    let time_limit = Duration::from_secs(10);
    let (told, ()) = tokio::time::timeout(time_limit, both).await.unwrap();
    told.unwrap();
    let summary = "Naga V3 Pro battery at 5%".to_owned();
    let expected = (summary, "battery-empty".to_owned(), 2);
    assert_eq!(shown.try_recv(), Ok(expected));
}
