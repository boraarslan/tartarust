//! Tells the user on the desktop when the battery of the mouse gets low.

use std::collections::HashMap;
use std::time::Duration;

use zbus::Connection;
use zbus::fdo::DBusProxy;
use zbus::zvariant::Value;

use tartarust_ipc::LOW_BATTERY_LEVELS as LEVELS;

/// More than this above the last level can only come from a charge.
const RISE: u8 = 10;

const SERVICE: &str = "org.freedesktop.Notifications";
/// Between two looks for the program that shows notifications. At login it can start after the daemon.
const DESKTOP_PAUSE: Duration = Duration::from_secs(1);
const MOST_LOOKS: u32 = 60;
const PATH: &str = "/org/freedesktop/Notifications";

#[derive(Default)]
pub struct BatteryWatch {
    /// The lowest level that the user has heard of since the last charge.
    told: Option<u8>,
}

impl BatteryWatch {
    /// Whether the user has to hear of this charge now.
    pub fn is_news(&mut self, percent: u8, is_charging: bool) -> bool {
        if is_charging || self.told.is_some_and(|told| percent > told + RISE) {
            self.told = None;
        }
        let reached = LEVELS.into_iter().filter(|level| percent <= *level).min();
        let Some(level) = reached.filter(|_| !is_charging) else {
            return false;
        };
        let is_news = self.told.is_none_or(|told| level < told);
        if is_news {
            self.told = Some(level);
        }
        is_news
    }
}

/// How much a notification disturbs, as the desktop specification counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Urgency {
    Normal = 1,
    /// Stays until the user closes it.
    Critical = 2,
}

fn look(percent: u8) -> (Urgency, &'static str) {
    match percent <= LEVELS[2] {
        true => (Urgency::Critical, "battery-empty"),
        false => (Urgency::Normal, "battery-caution"),
    }
}

/// Waits up to a minute for a program that shows it. After that D-Bus may start one, as some desktops want
/// it.
pub async fn notify(desktop: &Connection, percent: u8) -> zbus::Result<()> {
    let bus = DBusProxy::new(desktop).await?;
    for _ in 0..MOST_LOOKS {
        if bus.name_has_owner(SERVICE.try_into()?).await? {
            break;
        }
        tokio::time::sleep(DESKTOP_PAUSE).await;
    }

    let (urgency, icon) = look(percent);
    let replaced: u32 = 0;
    let summary = format!("Naga V3 Pro battery at {percent}%");
    let actions: [&str; 0] = [];
    let hints = HashMap::from([
        ("urgency", Value::U8(urgency as u8)),
        ("desktop-entry", Value::from(tartarust_ipc::UI_WINDOW_CLASS)),
    ]);
    let usual_time: i32 = -1;
    let message = (
        "Tartarust",
        replaced,
        icon,
        summary,
        "",
        &actions[..],
        hints,
        usual_time,
    );

    desktop
        .call_method(Some(SERVICE), PATH, Some(SERVICE), "Notify", &message)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The charges, in this order, that the user hears of.
    fn told(watch: &mut BatteryWatch, charges: &[u8]) -> Vec<u8> {
        let charges = charges.iter().copied();
        charges
            .filter(|percent| watch.is_news(*percent, false))
            .collect()
    }

    #[test]
    fn each_level_is_told_once() {
        let mut watch = BatteryWatch::default();
        let falling = [30, 26, 25, 26, 25, 24, 11, 10, 11, 9, 6, 5, 4, 1];
        assert_eq!(told(&mut watch, &falling), [25, 10, 5]);
    }

    #[test]
    fn only_the_last_level_stays_on_the_screen() {
        let urgencies = LEVELS.map(|percent| look(percent).0);
        let normal = Urgency::Normal;
        assert_eq!(urgencies, [normal, normal, Urgency::Critical]);
    }

    #[test]
    fn a_jump_over_a_level_is_told_once() {
        assert_eq!(told(&mut BatteryWatch::default(), &[60, 8, 7]), [8]);
        assert_eq!(told(&mut BatteryWatch::default(), &[3]), [3]);
    }

    #[test]
    fn after_a_charge_it_starts_again() {
        let mut watch = BatteryWatch::default();
        assert_eq!(told(&mut watch, &[25]), [25]);
        assert!(!watch.is_news(25, true));
        assert_eq!(told(&mut watch, &[25]), [25], "taken off too early");
        // Charged where the daemon could not see it.
        assert_eq!(told(&mut watch, &[80, 25]), [25]);
    }
}
