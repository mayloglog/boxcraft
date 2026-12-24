//! Several guests at once: the ones whose console this window holds, and the ones that run without it.
use super::*;
use std::collections::HashSet;
use std::sync::mpsc;
use std::time::Instant;

/// How often the selected background guest's screen is read for the preview.
const PICTURE_INTERVAL: Duration = Duration::from_secs(3);

/// What the probe learned about the guests that run outside this window. Nothing here is inferred
/// from the host: every entry comes from a running session that answered.
#[derive(Default)]
pub(super) struct Outside {
    /// Running QEMU sessions, whose console this window can open.
    pub reconnectable: HashSet<MachineId>,
    /// Guests that said they are paused when last asked.
    pub paused: HashSet<MachineId>,
    asking: Option<mpsc::Receiver<HashSet<MachineId>>>,
    picture: Option<Picture>,
}

/// The last screen read from one background guest.
struct Picture {
    id: MachineId,
    pending: Option<mpsc::Receiver<Option<boxcraft_engine::Frame>>>,
    next: Instant,
    texture: Option<egui::TextureHandle>,
}

impl Outside {
    /// Ask the running guests whether they are paused, off the frame loop: a guest can take a while to answer.
    pub fn ask_paused(&mut self, ctx: &Context, manager: &Manager, running: &HashSet<MachineId>) {
        if let Some(answer) = &self.asking {
            match answer.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {}
                Ok(paused) => self.paused = paused,
            }
            self.asking = None;
        }
        self.paused.retain(|id| running.contains(id));
        if running.is_empty() {
            return;
        }
        let (path, ids, wake) = (manager.path().to_owned(), running.clone(), ctx.clone());
        let (tx, rx) = mpsc::channel();
        self.asking = Some(rx);
        std::thread::spawn(move || {
            let Ok(manager) = Manager::open(Some(path)) else { return };
            let paused = ids.into_iter().filter(|id| manager.machine_state(*id).is_ok_and(|state| state == "paused"));
            if tx.send(paused.collect()).is_ok() {
                wake.request_repaint();
            }
        });
    }

    /// A guest just did what a power request asked. An answer still on its way is older than that.
    pub fn settle(&mut self, id: MachineId, paused: bool) {
        self.asking = None;
        if paused {
            self.paused.insert(id);
        } else {
            self.paused.remove(&id);
        }
    }

    /// The screen of a guest that runs outside this window, read again every few seconds. None until
    /// the guest gave a frame. Reading it leaves the guest's console and input alone.
    pub fn picture(&mut self, ctx: &Context, manager: &Manager, id: MachineId) -> Option<&egui::TextureHandle> {
        let now = Instant::now();
        if self.picture.as_ref().is_none_or(|picture| picture.id != id) {
            self.picture = None;
        }
        let picture = self.picture.get_or_insert_with(|| Picture { id, pending: None, next: now, texture: None });
        if let Some(pending) = &picture.pending {
            match pending.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) | Ok(None) => picture.pending = None,
                Ok(Some(frame)) => {
                    picture.pending = None;
                    // A guest that is changing its video mode can report an empty screen.
                    if frame.width > 0 && frame.pixels.len() == frame.width * frame.height * 4 {
                        let image =
                            egui::ColorImage::from_rgba_premultiplied([frame.width, frame.height], &frame.pixels);
                        match &mut picture.texture {
                            Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                            None => {
                                picture.texture = Some(ctx.load_texture(
                                    boxcraft_i18n::tr("background guest"),
                                    image,
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                    }
                }
            }
        }
        if picture.pending.is_none() && picture.next <= now {
            let (path, wake) = (manager.path().to_owned(), ctx.clone());
            let (tx, rx) = mpsc::channel();
            picture.pending = Some(rx);
            picture.next = now + PICTURE_INTERVAL;
            std::thread::spawn(move || {
                let frame = Manager::open(Some(path)).ok().and_then(|manager| manager.capture(id).ok());
                if tx.send(frame).is_ok() {
                    wake.request_repaint();
                }
            });
        }
        ctx.request_repaint_after(PICTURE_INTERVAL);
        picture.texture.as_ref()
    }

    /// Drop the preview, so a guest that stopped or came into this window shows no stale screen.
    pub fn forget_picture(&mut self, id: MachineId) {
        if self.picture.as_ref().is_some_and(|picture| picture.id == id) {
            self.picture = None;
        }
    }
}

/// Where guests run as one machine's actions see it. The host's kind never stands in for a running
/// guest: `outside` and `openable` come from sessions that answered the probe.
#[derive(Default, Clone, Copy)]
pub(super) struct Reach {
    /// This host's window holds several consoles and reaches guests that run without it.
    pub several: bool,
    /// Some guest's console is in this window.
    pub session: bool,
    /// This machine's guest runs outside this window.
    pub outside: bool,
    /// That guest is a QEMU session, whose console can be opened.
    pub openable: bool,
}

impl Reach {
    /// Another guest has the window's only console, so this machine waits for it.
    pub fn held(self) -> bool {
        !self.several && self.session
    }
    /// Pause, shut down, reset and power off reach this machine's guest from here.
    pub fn controls(self) -> bool {
        self.several && self.outside
    }
    /// Reconnect can open this machine's guest in this window.
    pub fn reconnect(self) -> bool {
        self.controls() && self.openable
    }
}

#[test]
fn other_guests_block_a_start_only_where_the_window_holds_one() {
    let busy = Reach { several: true, session: true, ..Default::default() };
    assert!(!busy.held(), "a second machine starts while another guest's console is open here");
    assert!(Reach { several: false, ..busy }.held(), "a one-console host makes it wait");
    assert!(!Reach::default().held());
    // A guest outside the window is controlled from here, also while another console is open.
    let detached = Reach { outside: true, ..busy };
    assert!(detached.controls() && !detached.reconnect(), "no console to open, as a detached Apple guest");
    assert!(Reach { openable: true, ..detached }.reconnect());
    // Nothing is offered for a guest the probe did not find, whatever the host.
    let unseen = Reach { openable: true, ..busy };
    assert!(!unseen.controls() && !unseen.reconnect());
    let one = Reach { several: false, outside: true, openable: true, session: false };
    assert!(!one.controls() && !one.reconnect(), "a guest on a one-console host lives in that console");
}

/// What can stand between a machine and its start button. `reason` puts it in the user's words.
#[derive(Default, Clone, Copy)]
pub(super) struct StartCheck<'a> {
    pub selected: bool,
    /// A disk job or another start is still working.
    pub working: bool,
    /// Settings, the catalog or another page is open over the machine.
    pub page_open: bool,
    /// The guest in this window's console, on a host whose window holds one guest at a time.
    pub console_held_by: Option<&'a str>,
    /// Why this computer cannot run a guest.
    pub host: Option<&'a str>,
    /// Why this machine's firmware or architecture cannot start here.
    pub firmware: Option<&'a str>,
    /// Neither a disk nor an ISO to boot.
    pub nothing_to_boot: bool,
}

impl StartCheck<'_> {
    /// Why Start is unavailable, with what to do about it. None when the machine can start.
    pub fn reason(&self) -> Option<String> {
        Some(if !self.selected {
            boxcraft_i18n::tr("Select a machine in the list to start it.").into()
        } else if self.working {
            boxcraft_i18n::tr("BoxCraft is still working on another request. Start is available once it finishes.")
                .into()
        } else if self.page_open {
            boxcraft_i18n::tr("Close the open page first, then start the machine.").into()
        } else if let Some(name) = self.console_held_by {
            format!(
                "{name} is running in this window, and on this computer the window holds one guest at a time. Shut {name} down or power it off, then start this machine."
            )
        } else if let Some(host) = self.host {
            boxcraft_i18n::tf!("This computer cannot start a guest yet. {host}", "这台电脑尚无法启动虚拟机。{host}")
        } else if let Some(firmware) = self.firmware {
            firmware.to_owned()
        } else if self.nothing_to_boot {
            boxcraft_i18n::tr("Choose an ISO or create a disk first. This machine has nothing to boot from.").into()
        } else {
            return None;
        })
    }
}

impl Desktop {
    /// The session of a guest whose console this window holds, shown or set aside.
    pub(super) fn guest(&self, id: MachineId) -> Option<&Running> {
        self.session.iter().chain(&self.parked).find(|running| running.id == id)
    }

    /// Whether any guest runs inside this window.
    pub(super) fn hosts_guests(&self) -> bool {
        self.session.is_some() || !self.parked.is_empty()
    }

    /// A guest outside this window that said it is paused.
    pub(super) fn paused(&self, id: MachineId) -> bool {
        self.outside.paused.contains(&id) || (self.selection == Some(id) && self.meter.paused())
    }

    /// Make room for another guest's console. The guest in front keeps running with its session
    /// open in this window, and comes back when its machine is selected. True when the window was
    /// full screen for it.
    pub(super) fn set_aside(&mut self) -> bool {
        let Some(mut front) = self.session.take() else { return false };
        let fullscreen = front.park();
        self.parked.push(front);
        fullscreen
    }

    /// Bring the session of this machine to the front, where the details page and the console
    /// commands act on it. Nothing happens for a machine without a session here.
    pub(super) fn front(&mut self, id: MachineId) {
        if let Some(at) = self.parked.iter().position(|running| running.id == id) {
            let running = self.parked.remove(at);
            self.set_aside();
            self.session = Some(running);
        }
    }

    /// Keep the guests that were set aside drawing and answering, and notice when one stops.
    pub(super) fn poll_parked(&mut self, ctx: &Context) {
        let closing = ctx.input(|i| i.viewport().close_requested());
        let mut at = 0;
        while at < self.parked.len() {
            let keep = self
                .manager
                .get(self.parked[at].id)
                .is_ok_and(|m| self.preferences.get().keeps_running_on_close(&m.config));
            let running = &mut self.parked[at];
            if closing && keep && running.session.persistent() {
                running.keep_running();
            }
            // A guest that would stop with the window refuses the close here and asks first.
            running.update(ctx);
            let result = running.session.try_wait();
            if matches!(result, Ok(None)) {
                at += 1;
            } else {
                let running = self.parked.remove(at);
                self.ended(ctx, running, result);
            }
        }
        // One question at a time: the next guest asks once the one in front has its answer.
        if self.session.as_ref().is_none_or(|front| !front.asking())
            && let Some(at) = self.parked.iter().position(Running::asking)
        {
            let mut running = self.parked.remove(at);
            running.visible = running.session.console().is_some();
            if self.set_aside() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            self.session = Some(running);
        }
        if !self.parked.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(350));
        }
    }

    /// Why the selected machine's start button is unavailable. None when it can start.
    pub(super) fn start_blocked(&self, id: Option<MachineId>) -> Option<String> {
        let machine = id.and_then(|id| self.manager.get(id).ok());
        let firmware = machine.and_then(|m| boxcraft_engine::live_compatibility(&m.config).err());
        let host = match &self.host.status {
            Status::Available { .. } | Status::NativeReady => None,
            Status::Unavailable { reason } => Some(reason.as_str()),
            _ => Some(boxcraft_i18n::tr("BoxCraft has no hypervisor it can use here.")),
        };
        StartCheck {
            selected: machine.is_some(),
            working: self.job.is_some(),
            page_open: self.job.is_none() && self.busy(),
            console_held_by: self.session.as_ref().filter(|_| !BACKGROUND_HOST).map(|running| running.name.as_str()),
            host,
            firmware: firmware.as_deref(),
            nothing_to_boot: machine.is_some_and(|m| m.disk.is_none() && !self.media.contains_key(&m.id)),
        }
        .reason()
    }
}

#[test]
fn a_disabled_start_says_what_holds_it_and_how_to_free_it() {
    let ready = StartCheck { selected: true, ..Default::default() };
    assert_eq!(ready.reason(), None, "a machine that can start gives no reason");
    assert!(StartCheck::default().reason().is_some_and(|why| why.contains("Select a machine")));
    // Another guest in the only console: name it and say how to free the console.
    let held = StartCheck { console_held_by: Some("Fedora"), ..ready }.reason().expect("reason");
    assert!(held.contains("Fedora") && held.contains("power it off"), "{held}");
    // The host's own words reach the user, as do the firmware's.
    let host = StartCheck {
        host: Some(boxcraft_i18n::tr("Turn on Hyper-V.")),
        firmware: Some(boxcraft_i18n::tr("x86 needs QEMU.")),
        ..ready
    };
    assert!(host.reason().is_some_and(|why| why.ends_with("Turn on Hyper-V.")));
    assert_eq!(StartCheck { host: None, ..host }.reason().as_deref(), Some("x86 needs QEMU."));
    // A request in progress outranks what comes after it, and every blocked state has words.
    let working = StartCheck { working: true, console_held_by: Some("Fedora"), ..ready }.reason().expect("reason");
    assert!(working.contains("still working") && !working.contains("Fedora"), "{working}");
    for blocked in [StartCheck { page_open: true, ..ready }, StartCheck { nothing_to_boot: true, ..ready }] {
        assert!(blocked.reason().is_some_and(|why| !why.is_empty()));
    }
}
