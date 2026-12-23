use anyhow::Result;
use tartarust_hid::{HidError, Transport, discover_control_node};
use tartarust_protocol::device;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "tartarust_hid=debug".into()),
        )
        .init();

    let node = match discover_control_node() {
        Ok(node) => node,
        Err(HidError::DeviceNotFound) => {
            eprintln!("Tartarus Pro (1532:0244) control interface not found.");
            eprintln!("Is the device plugged in?");
            std::process::exit(2);
        }
        Err(error) => return Err(error.into()),
    };
    println!("control interface: {}", node.display());

    let transport = match Transport::open_path(&node) {
        Ok(transport) => transport,
        Err(error) if error.is_permission_denied() => {
            eprintln!("permission denied opening {}", node.display());
            eprintln!("the udev rule for non-root access is not installed yet.");
            eprintln!("retry once it lands, or run as root for a one-off check.");
            std::process::exit(13);
        }
        Err(error) => return Err(error.into()),
    };

    let firmware_response = transport.command(&device::get_firmware_version())?;
    let firmware = device::parse_firmware_version(&firmware_response);
    println!("firmware version: {firmware}");

    let serial_response = transport.command(&device::get_serial())?;
    let serial = device::parse_serial(&serial_response)?;
    println!("serial: {serial}");

    Ok(())
}
