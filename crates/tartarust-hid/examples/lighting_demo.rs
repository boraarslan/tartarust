use std::time::Duration;

use anyhow::Result;
use tartarust_hid::{HidError, Transport, discover_control_node};
use tartarust_protocol::lighting::{self, Rgb, WaveDirection};
use tartarust_protocol::{RazerReport, device};

const DWELL: Duration = Duration::from_millis(900);

enum Outcome {
    Accepted(u8),
    Stall,
    Status(u8),
    Mismatch,
    Other(String),
}

impl Outcome {
    fn label(&self) -> String {
        match self {
            Outcome::Accepted(status) => format!("OK (status 0x{status:02x})"),
            Outcome::Stall => "STALL (EPIPE)".to_string(),
            Outcome::Status(status) => format!("device status 0x{status:02x}"),
            Outcome::Mismatch => "response mismatch".to_string(),
            Outcome::Other(message) => format!("error: {message}"),
        }
    }
    fn accepted(&self) -> bool {
        matches!(self, Outcome::Accepted(_))
    }
}

/// The occasional EPIPE is a transient USB stall, so it is retried once. Writes need no "acquire
/// driver control" step first.
fn send_one(transport: &Transport, report: &RazerReport) -> Outcome {
    for attempt in 0..2 {
        match transport.command(report) {
            Ok(response) => return Outcome::Accepted(response.status),
            Err(error) if error.is_epipe_stall() => {
                if attempt == 0 {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                return Outcome::Stall;
            }
            Err(HidError::DeviceStatus { status, .. }) => return Outcome::Status(status),
            Err(HidError::ResponseMismatch { .. }) => return Outcome::Mismatch,
            Err(error) => return Outcome::Other(error.to_string()),
        }
    }
    Outcome::Stall
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();

    let node = discover_control_node()?;
    let transport = Transport::open_path(&node)?;
    println!("control interface: {}", node.display());

    let pure_red = Rgb::new(0xFF, 0x00, 0x00);
    let pure_green = Rgb::new(0x00, 0xFF, 0x00);
    let pure_blue = Rgb::new(0x00, 0x00, 0xFF);

    let effects: Vec<(&str, RazerReport)> = vec![
        ("none", lighting::effect_none()),
        ("static(red)", lighting::effect_static(pure_red)),
        ("spectrum", lighting::effect_spectrum()),
        ("wave(right)", lighting::effect_wave(WaveDirection::Right)),
        (
            "reactive(2,green)",
            lighting::effect_reactive(2, pure_green),
        ),
        (
            "breathing_single(blue)",
            lighting::effect_breathing_single(pure_blue),
        ),
        (
            "breathing_dual(red,blue)",
            lighting::effect_breathing_dual(pure_red, pure_blue),
        ),
        ("breathing_random", lighting::effect_breathing_random()),
        ("starlight_random(2)", lighting::effect_starlight_random(2)),
        (
            "starlight_single(2,green)",
            lighting::effect_starlight_single(2, pure_green),
        ),
        (
            "starlight_dual(2,red,blue)",
            lighting::effect_starlight_dual(2, pure_red, pure_blue),
        ),
    ];

    let mut results: Vec<(String, Outcome)> = Vec::new();

    for (label, report) in &effects {
        let outcome = send_one(&transport, report);
        println!("  {label:<28} -> {}", outcome.label());
        results.push((label.to_string(), outcome));
        std::thread::sleep(DWELL);
    }

    {
        let column_count = lighting::MATRIX_COLUMNS as u8;
        let colors: Vec<Rgb> = (0..column_count)
            .map(|column| {
                Rgb::new(
                    (255u16 * column as u16 / column_count as u16) as u8,
                    (255u16 * (column_count - column) as u16 / column_count as u16) as u8,
                    0x40,
                )
            })
            .collect();
        match lighting::set_custom_frame(0, 0, column_count - 1, &colors) {
            Ok(frame) => {
                let upload_outcome = send_one(&transport, &frame);
                println!(
                    "  {:<28} -> {}",
                    "custom_frame upload",
                    upload_outcome.label()
                );
                results.push(("custom_frame upload".into(), upload_outcome));
                let display_outcome = send_one(&transport, &lighting::effect_custom_frame());
                println!(
                    "  {:<28} -> {}",
                    "custom_frame display",
                    display_outcome.label()
                );
                results.push(("custom_frame display".into(), display_outcome));
                std::thread::sleep(DWELL);
            }
            Err(error) => println!("  custom_frame build failed: {error}"),
        }
    }

    {
        let current_brightness = match transport.command(&device::get_brightness()) {
            Ok(response) => device::parse_brightness(&response),
            Err(_) => 255,
        };
        let target = if current_brightness == 128 { 200 } else { 128 };
        let outcome = send_one(&transport, &device::set_brightness(target));
        println!(
            "  {:<28} -> {}",
            format!("set_brightness({target})"),
            outcome.label()
        );
        results.push((format!("set_brightness({target})"), outcome));
    }

    let _ = transport.command(&lighting::effect_spectrum());
    let _ = transport.command(&device::set_brightness(255));
    println!("restored: spectrum + brightness 255");

    let accepted: Vec<&str> = results
        .iter()
        .filter(|(_, outcome)| outcome.accepted())
        .map(|(label, _)| label.as_str())
        .collect();
    let rejected: Vec<String> = results
        .iter()
        .filter(|(_, outcome)| !outcome.accepted())
        .map(|(label, outcome)| format!("{label} [{}]", outcome.label()))
        .collect();

    println!("\n=== SUMMARY ===");
    println!("accepted ({}/{}):", accepted.len(), results.len());
    for label in &accepted {
        println!("  + {label}");
    }
    if !rejected.is_empty() {
        println!("rejected:");
        for rejection in &rejected {
            println!("  - {rejection}");
        }
    }
    Ok(())
}
