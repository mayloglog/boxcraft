//! The sampler belongs to a single attached console. Discard its inbox when the view changes.
use super::*;
use boxcraft_engine::{Activity, GuestInfo};
use std::{sync::mpsc, time::Instant};

const INTERVAL: Duration = Duration::from_secs(3);

pub(super) type Guest = Result<GuestInfo, String>;

enum Sample {
    Activity(Option<Activity>),
    // Sent after the activity, since a guest without the agent takes two seconds to not answer.
    Guest(Guest),
}

#[derive(Default)]
pub(super) struct Meter {
    pending: Option<mpsc::Receiver<Sample>>,
    next: Option<Instant>,
    last: Option<Activity>,
    guest: Option<Guest>,
}

impl Meter {
    pub fn sample(&mut self, ctx: &Context, manager: &Manager, id: MachineId) -> Option<&Activity> {
        self.receive();
        let now = Instant::now();
        if self.pending.is_none() && self.next.is_none_or(|t| t <= now) {
            let path = manager.path().to_owned();
            let wake = ctx.clone();
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            self.next = Some(now + INTERVAL);
            std::thread::spawn(move || {
                let manager = Manager::open(Some(path)).ok();
                let result = manager.as_ref().and_then(|m| m.activity(id).ok());
                let running = result.as_ref().is_some_and(|sample| sample.state == "running");
                if tx.send(Sample::Activity(result)).is_ok() {
                    wake.request_repaint();
                }
                // A paused guest cannot answer, and asking it would only queue requests.
                if let Some(manager) = manager.filter(|_| running)
                    && tx.send(Sample::Guest(manager.guest_info(id))).is_ok()
                {
                    wake.request_repaint();
                }
            });
        }
        ctx.request_repaint_after(INTERVAL);
        self.last.as_ref()
    }

    pub fn paused(&self) -> bool {
        self.last.as_ref().is_some_and(|sample| sample.state == "paused")
    }

    /// The guest agent's last answer, or why there was none. Absent until asked and while paused.
    pub fn guest(&self) -> Option<&Guest> {
        self.guest.as_ref()
    }

    fn receive(&mut self) {
        while let Some(rx) = &self.pending {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
                Ok(Sample::Activity(sample)) => {
                    if sample.as_ref().is_none_or(|sample| sample.state != "running") {
                        self.guest = None;
                    }
                    self.last = sample;
                }
                Ok(Sample::Guest(guest)) => self.guest = Some(guest),
            }
        }
    }
}

pub(super) fn bytes(value: u64) -> String {
    if value < 1024 {
        return format!("{value} B");
    }
    let mut amount = value as f64;
    for unit in ["KiB", "MiB", "GiB"] {
        amount /= 1024.;
        if amount < 1024. {
            return format!("{amount:.1} {unit}");
        }
    }
    format!("{:.1} TiB", amount / 1024.)
}

pub(super) fn show(ui: &mut Ui, sample: &Activity) {
    section(ui, boxcraft_i18n::tr("Disk activity"));
    Text::new(boxcraft_i18n::tf!("{} read   ·   {} written", "{} 已读 · {} 篇已写", bytes(sample.read_bytes), bytes(sample.written_bytes))).show(ui);
    if let Some(memory) = memory(sample) {
        section(ui, boxcraft_i18n::tr("Guest memory"));
        Text::new(memory).show(ui);
    }
}

/// Configured against balloon-adjusted memory, for a session that has a balloon.
fn memory(sample: &Activity) -> Option<String> {
    let mut line = boxcraft_i18n::tf!("{} of {} MiB in the guest", "客户机中的 {} 的 {} MiB", sample.balloon_bytes? >> 20, sample.memory_bytes >> 20);
    if let Some(available) = sample.guest_available_bytes {
        line += &boxcraft_i18n::tf!("   ·   {} MiB available inside", "   · 内部可用 {} MiB", available >> 20);
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_units_follow_binary_thresholds() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(1048576), "1.0 MiB");
        assert_eq!(bytes(1 << 30), "1.0 GiB");
        assert_eq!(bytes(1 << 40), "1.0 TiB");
    }

    #[test]
    fn old_inbox_cannot_populate_reopened_details() {
        let (tx, rx) = mpsc::channel();
        let mut meter = Meter { pending: Some(rx), ..Default::default() };
        meter.receive();
        assert!(meter.pending.is_some());
        meter = Meter::default();
        assert!(tx.send(Sample::Activity(None)).is_err());
        assert!(meter.last.is_none());
    }
}
