//! A macOS guest's install on a Mac with Apple silicon: Apple's restore image, the new disk and how the
//! first boot's setup is finished. The engine does the work; this page gathers the answers.
use super::*;
use crate::drives::{Request, Response};
use crate::install::field;
use boxcraft_engine::{MACOS_LICENSE, MACOS_SETUP_NOTE, Machine, Manager, RestoreImage, macos_refusal};
use craft_ui::choice::{Checkbox, Segmented};
use craft_ui::contract::{Entry, TooltipSpec};
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use zeroize::{Zeroize, Zeroizing};

/// What Apple's framework said about a restore image, and where it is.
#[derive(Clone, Debug)]
pub(super) struct MacosPlan {
    pub image: RestoreImage,
    /// What Apple's server says the download is. None for a local file.
    pub size: Option<u64>,
    /// The local `.ipsw`, or None for Apple's latest, which is downloaded first.
    pub ipsw: Option<PathBuf>,
}

impl MacosPlan {
    /// One line on the image, then one on what it needs.
    pub fn summary(&self) -> String {
        let image = &self.image;
        let source = match (&self.ipsw, self.size) {
            (Some(file), _) => file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            (None, Some(bytes)) => boxcraft_i18n::tf!(
                "Apple's latest for this Mac · {} download",
                "此 Mac 的最新版本 · {} 下载",
                gigabytes(bytes)
            ),
            (None, None) => boxcraft_i18n::tr("Apple's latest for this Mac").into(),
        };
        let needs = if image.supported {
            boxcraft_i18n::tf!(
                "Needs at least {} virtual CPUs and {} MiB of memory. The guest gets Apple's paravirtualized GPU, with Metal.",
                "至少需要 {} 个虚拟 CPU 和 {} MiB 内存。客户机将获得 Apple 半虚拟化 GPU，支持 Metal。",
                image.cpus,
                image.memory.div_ceil(1 << 20)
            )
        } else {
            boxcraft_i18n::tr("This Mac cannot run this macOS version.").into()
        };
        format!("macOS {} ({}) · {source}\n{needs}", image.version, image.build)
    }
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// Ask Apple's framework about the latest restore image, or the local one, off the frame loop. Only a
/// description and the download's size are fetched.
pub(super) fn fetch_macos(ipsw: Option<PathBuf>) -> Receiver<Result<MacosPlan, String>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let plan = boxcraft_engine::macos_image(ipsw.as_deref()).and_then(|image| {
            let size = if ipsw.is_some() { None } else { boxcraft_engine::macos_download_size(&image)? };
            Ok(MacosPlan { image, size, ipsw })
        });
        let _ = sender.send(plan);
    });
    receiver
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setup {
    /// The user answers Setup Assistant in the console, Apple's licence included.
    Assistant,
    /// Apple's framework makes the account on the first boot.
    Unattended,
}

/// The answers for unattended setup. The password never leaves the desktop until Install is pressed.
#[derive(Default)]
pub(super) struct MacSetup {
    pub user: String,
    pub full_name: String,
    pub password: Zeroizing<String>,
    pub autologin: bool,
    pub remote_login: bool,
    pub license: bool,
}

pub(super) struct Review {
    plan: Option<Result<MacosPlan, String>>,
    pending: Option<Receiver<Result<MacosPlan, String>>>,
    setup: Setup,
    answers: MacSetup,
    repeat: Zeroizing<String>,
    /// Where Apple's latest image is saved.
    directory: PathBuf,
    error: String,
}

impl Review {
    /// `ipsw` is the restore image chosen on the New page, or None for Apple's latest.
    pub fn new(ipsw: Option<PathBuf>, directory: PathBuf) -> Self {
        let ipsw = ipsw.filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ipsw")));
        Self {
            plan: None,
            pending: Some(fetch_macos(ipsw)),
            setup: Setup::Assistant,
            answers: MacSetup::default(),
            repeat: Zeroizing::default(),
            directory,
            error: String::new(),
        }
    }

    fn choose(&mut self, setup: Setup) {
        if self.setup != setup {
            // Leaving unattended setup withdraws the password and the licence acceptance.
            self.answers.password.zeroize();
            self.repeat.zeroize();
            self.answers.license = false;
            self.error.clear();
            self.setup = setup;
        }
    }

    fn submit(&mut self, machine: &Machine) -> Result<Request, String> {
        let Some(Ok(plan)) = &self.plan else {
            return Err(boxcraft_i18n::tr("Wait for Apple's framework to describe the restore image.").into());
        };
        if let Some(refusal) = macos_refusal(&machine.config, Some(&plan.image)) {
            return Err(refusal);
        }
        if machine.disk.is_some() {
            return Err(boxcraft_i18n::tr("This machine already has a disk. Make a new machine for macOS.").into());
        }
        let setup = match self.setup {
            Setup::Assistant => None,
            Setup::Unattended => {
                let answers = &self.answers;
                boxcraft_engine::validate_mac_account(&boxcraft_engine::MacAccount {
                    user: &answers.user,
                    full_name: &answers.full_name,
                    password: &answers.password,
                    autologin: answers.autologin,
                    remote_login: answers.remote_login,
                })?;
                if answers.password != self.repeat {
                    return Err(boxcraft_i18n::tr("Passwords do not match. Enter the same password twice.").into());
                }
                if !answers.license {
                    return Err(boxcraft_i18n::tr(
                        "Accept Apple's licence above, or choose Setup Assistant to read it in the console.",
                    )
                    .into());
                }
                self.repeat.zeroize();
                Some(std::mem::take(&mut self.answers))
            }
        };
        Ok(Request::InstallMacos {
            image: plan.image.clone(),
            ipsw: plan.ipsw.clone(),
            directory: self.directory.clone(),
            setup,
        })
    }

    pub fn show(&mut self, ui: &mut Ui, machine: &Machine, manager: &Manager) -> Response {
        let library = manager.path();
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(plan) => {
                    self.plan = Some(plan);
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(200)),
                Err(TryRecvError::Disconnected) => {
                    self.plan = Some(Err(boxcraft_i18n::tr("Apple's framework did not answer.").into()));
                    self.pending = None;
                }
            }
        }
        let cfg = &machine.config;
        heading(ui, &boxcraft_i18n::tf!("Install macOS   ·   {}", "安装 macOS · {}", cfg.name));
        section(ui, boxcraft_i18n::tr("Restore image"));
        let downloads = match &self.plan {
            None => {
                ui.horizontal(|ui| {
                    craft_ui::display::Spinner::new().show(ui);
                    Text::new(boxcraft_i18n::tr("Asking Apple's framework about the restore image…")).show(ui);
                });
                false
            }
            Some(Err(why)) => {
                Text::new(boxcraft_i18n::tr_str(why).to_owned()).show(ui);
                false
            }
            Some(Ok(plan)) => {
                Text::new(plan.summary()).show(ui);
                match (&plan.ipsw, plan.size) {
                    (None, size) => {
                        caption(
                            ui,
                            &format!(
                                "BoxCraft downloads {} from Apple's servers into {} when you press the button below. It is Apple's software: BoxCraft never bundles or shares it, and you can delete it once macOS is installed.",
                                size.map_or_else(|| boxcraft_i18n::tr("the image").into(), gigabytes),
                                self.directory.display()
                            ),
                        );
                        true
                    }
                    (Some(_), _) => {
                        caption(
                            ui,
                            boxcraft_i18n::tr(
                                "Apple's installer reads this file. BoxCraft cannot check its digest: use a file you got from Apple.",
                            ),
                        );
                        false
                    }
                }
            }
        };
        section(ui, boxcraft_i18n::tr("Graphics"));
        Text::new(boxcraft_i18n::tr("Apple's paravirtualized GPU: macOS in the guest draws with Metal, accelerated by this Mac's GPU. One display of 1920 × 1200.")).show(ui);
        section(ui, boxcraft_i18n::tr("First boot"));
        let entries = [
            Entry::new(Setup::Assistant, boxcraft_i18n::tr("Setup Assistant")),
            Entry::new(Setup::Unattended, boxcraft_i18n::tr("Unattended setup")),
        ];
        let mut picked = self.setup;
        Segmented::new(boxcraft_i18n::tr("First boot"), Bind::bound(&mut picked), &entries).show(ui);
        self.choose(picked);
        match self.setup {
            Setup::Assistant => caption(
                ui,
                boxcraft_i18n::tr(
                    "On the first boot you answer Setup Assistant in BoxCraft's console: language, Apple's licence and your account.",
                ),
            ),
            Setup::Unattended => {
                caption(ui, MACOS_SETUP_NOTE);
                field(
                    ui,
                    boxcraft_i18n::tr("Account name"),
                    &mut self.answers.user,
                    boxcraft_i18n::tr("Lowercase, such as ada"),
                    false,
                );
                field(ui, "Full name", &mut self.answers.full_name, boxcraft_i18n::tr("Such as Ada Lovelace"), false);
                field(
                    ui,
                    boxcraft_i18n::tr("Password"),
                    &mut self.answers.password,
                    boxcraft_i18n::tr("Up to 128 characters"),
                    true,
                );
                field(ui, boxcraft_i18n::tr("Confirm"), &mut self.repeat, boxcraft_i18n::tr("Repeat password"), true);
                Checkbox::new(Bind::bound(&mut self.answers.autologin))
                    .label(boxcraft_i18n::tr("Log in automatically"))
                    .show(ui);
                Checkbox::new(Bind::bound(&mut self.answers.remote_login))
                    .label(boxcraft_i18n::tr("Turn on Remote Login (SSH) in the guest"))
                    .show(ui);
                Text::new(MACOS_LICENSE).show(ui);
                Checkbox::new(Bind::bound(&mut self.answers.license))
                    .label(boxcraft_i18n::tr("I accept Apple's software licence agreement for macOS"))
                    .show(ui);
            }
        }
        Divider::horizontal().show(ui);
        section(ui, boxcraft_i18n::tr("New virtual disk"));
        Text::new(format!(
            "{} GiB raw image   ·   Arm64   ·   Apple Virtualization   ·   {}",
            cfg.disk_gib,
            cfg.network.label()
        ))
        .show(ui);
        caption(
            ui,
            &boxcraft_i18n::tf!(
                "{} {}   ·   {} MiB memory",
                "{} {} · {} MiB 内存",
                cfg.cpus,
                super::virtual_cpus(cfg.cpus),
                cfg.memory_mib
            ),
        );
        let mut directory = library.as_os_str().to_os_string();
        directory.push(".machines");
        caption(
            ui,
            &format!(
                "The disk grows as you use it. A macOS guest has no snapshots, clones or export, and it stops when its console closes.\nStorage   ·   {}",
                Path::new(&directory).display()
            ),
        );
        // The whole install is checked before anything downloads: the image, the installer's working space
        // and the new disk. The button stays off while it does not fit.
        let refusal = match &self.plan {
            Some(Ok(plan)) => macos_refusal(cfg, Some(&plan.image)).or_else(|| {
                let download = plan.ipsw.is_none().then_some(plan.size).flatten();
                manager.macos_space_refusal(machine.id, download.map(|bytes| (self.directory.as_path(), bytes)))
            }),
            _ => None,
        };
        if let Some(refusal) = &refusal {
            Text::new(refusal.clone()).show(ui);
        }
        if !self.error.is_empty() {
            Text::new(boxcraft_i18n::tr_str(&self.error).to_owned()).show(ui);
        }
        let mut result = Response::None;
        ui.horizontal_wrapped(|ui| {
            let verb = if downloads { boxcraft_i18n::tr("Download and install macOS") } else { "Install macOS" };
            let ready = matches!(self.plan, Some(Ok(_))) && refusal.is_none();
            let hint = match &refusal {
                Some(refusal) => TooltipSpec::new(verb).disabled_text(refusal.clone()),
                None => TooltipSpec::new(verb),
            };
            if Button::new(verb)
                .icon(IconId::new("drive"))
                .tooltip(hint)
                .variant(Variant::PRIMARY)
                .enabled(ready)
                .show(ui)
                .clicked()
            {
                match self.submit(machine) {
                    Err(message) => self.error = message,
                    Ok(request) => result = Response::Run(request),
                }
            }
            if Button::new(boxcraft_i18n::tr("Cancel")).show(ui).clicked() {
                result = Response::Back;
            }
        });
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> MacosPlan {
        MacosPlan {
            image: RestoreImage {
                url: "https://updates.cdn-apple.com/a/b.ipsw".into(),
                version: "27.3.1".into(),
                build: "26C91".into(),
                supported: true,
                cpus: 2,
                memory: 4 << 30,
            },
            size: Some(25_731_481_818),
            ipsw: None,
        }
    }

    fn review() -> Review {
        Review {
            plan: Some(Ok(plan())),
            pending: None,
            setup: Setup::Assistant,
            answers: MacSetup::default(),
            repeat: Zeroizing::default(),
            directory: PathBuf::from("Downloads"),
            error: String::new(),
        }
    }

    fn machine() -> Machine {
        let config =
            boxcraft_engine::suggest_macos(&plan().image, Definition { name: "Mac".into(), ..Default::default() });
        Machine {
            id: MachineId::new_v4(),
            config,
            disk: None,
            forwards: vec![],
            shares: vec![],
            data_disks: vec![],
            created: None,
        }
    }

    #[test]
    fn unattended_setup_is_not_requested_until_the_licence_is_accepted_and_leaving_it_forgets_the_password() {
        if !APPLE_MANAGED_HOST {
            assert!(review().submit(&machine()).err().unwrap().contains("Apple silicon"));
            return;
        }
        let mut review = review();
        assert!(matches!(review.submit(&machine()), Ok(Request::InstallMacos { setup: None, ipsw: None, .. })));
        review.choose(Setup::Unattended);
        review.answers.user = "ada".into();
        review.answers.full_name = "Ada Lovelace".into();
        *review.answers.password = ["correct", "horse"].join(" ");
        *review.repeat = "correct horse".into();
        assert!(review.submit(&machine()).err().unwrap().contains("licence"));
        review.answers.license = true;
        review.choose(Setup::Assistant);
        review.choose(Setup::Unattended);
        assert!(review.answers.password.is_empty() && !review.answers.license);
        *review.answers.password = ["correct", "horse"].join(" ");
        *review.repeat = "correct horse".into();
        review.answers.license = true;
        let Ok(Request::InstallMacos { setup: Some(setup), .. }) = review.submit(&machine()) else { panic!() };
        assert_eq!((setup.user.as_str(), setup.password.as_str()), ("ada", "correct horse"));
        assert!(review.answers.password.is_empty() && review.repeat.is_empty());
    }

    /// The page checks the whole install before anything downloads. A download that can never fit, as Apple's
    /// server might give it, turns the button off and says why on the page; nothing is fetched.
    #[test]
    fn an_install_that_does_not_fit_turns_its_button_off_and_says_why() {
        if !APPLE_MANAGED_HOST {
            return;
        }
        use std::{cell::RefCell, rc::Rc};
        let folder = tempfile::tempdir().unwrap();
        let library = folder.path().join("library.json");
        let mut manager = Manager::open(Some(library.clone())).unwrap();
        // The image's minimum fits every CI runner; the suggestion's 4 CPUs and 8 GiB may not.
        let id = manager.create(Definition { cpus: 2, memory_mib: 4096, ..machine().config }).unwrap();
        let app = Rc::new(RefCell::new(crate::shots::Late(None, library, None)));
        let mut fixture = craft_ui::shell::app::fixture(Rc::clone(&app));
        fixture.window(egui::vec2(1000., 900.));
        fixture.settle();
        let mut show = |size| {
            {
                let mut app = app.borrow_mut();
                let desktop = app.0.as_mut().unwrap();
                desktop.select(Some(id));
                let mut review = review();
                review.plan = Some(Ok(MacosPlan { size, ..plan() }));
                review.directory = folder.path().join("Downloads");
                desktop.page = Some(crate::drives::Page::InstallMacos(review));
            }
            fixture.settle();
            let tree = fixture.tree();
            let button = tree
                .keys()
                .into_iter()
                .find(|key| tree.name_of(*key) == Some(boxcraft_i18n::tr("Download and install macOS")))
                .expect("the install button");
            let why =
                tree.keys().into_iter().filter_map(|key| tree.name_of(key)).any(|name| name.contains("does not fit"));
            (tree.is_disabled_key(button), why)
        };
        assert_eq!(show(Some(u64::MAX / 4)), (true, true));
        // Without a size from Apple's server only what the library's volume has is known.
        if manager.free_bytes().is_some_and(|free| free > u64::from(machine().config.disk_gib + 1) << 30) {
            assert_eq!(show(None), (false, false));
        }
        assert!(!folder.path().join("Downloads").exists(), "nothing was downloaded");
        drop(fixture);
    }

    #[test]
    fn a_machine_below_what_the_image_needs_or_with_a_disk_is_refused() {
        if !APPLE_MANAGED_HOST {
            return;
        }
        let mut small = machine();
        small.config.memory_mib = 2048;
        assert!(review().submit(&small).err().unwrap().contains("at least"));
        let mut with_disk = machine();
        with_disk.disk = Some(boxcraft_engine::Disk {
            id: MachineId::new_v4(),
            gib: 80,
            architecture: boxcraft_engine::Architecture::Aarch64,
            firmware: boxcraft_engine::Firmware::Uefi,
        });
        assert!(review().submit(&with_disk).is_err());
    }
}
