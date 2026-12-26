//! Help → Check for Updates…, driven by craft-update's `Updater` and its dialogs. BoxCraft contacts
//! GitHub only when the user asks: each time with the menu item, or once and for all by turning on the
//! check at start in the preferences, which is off by default.
use craft_ui::dialog::{DialogHost, DialogId};
use craft_update::stack_dialogs::{CheckChoice, UpdateCheckDialog};
use craft_update::updater::{Action, Status, Updater};
use egui::Ui;

/// BoxCraft as its releases and installers know it, in each UI language.
const UPDATE_APP_EN: craft_update::App =
    craft_update::App::new("boxcraft", "BoxCraft", "Virtual machines on your own hypervisor", "storytold/boxcraft");
const UPDATE_APP_ZH_HANS: craft_update::App =
    craft_update::App::new("boxcraft", "BoxCraft", "你自己的虚拟管理器上的虚拟机", "storytold/boxcraft");

/// The locale-independent identity, used by the update helper after the app exits.
pub const UPDATE_APP: craft_update::App = UPDATE_APP_EN;

/// BoxCraft as its releases and installers know it, in the active UI language.
pub fn update_app() -> &'static craft_update::App {
    match boxcraft_i18n::current() {
        boxcraft_i18n::Locale::ZhHans => &UPDATE_APP_ZH_HANS,
        _ => &UPDATE_APP_EN,
    }
}

/// The version this build reports to the check.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The update helper starts this binary again after an update. `Some` means this start was that
/// helper run and the app must exit with the result instead of opening a window.
pub fn finish_update(args: &[std::ffi::OsString]) -> Option<Result<(), String>> {
    craft_update::self_update::finish(&UPDATE_APP, args)
}

pub(super) struct Updates {
    updater: Updater,
    version: String,
    dialogs: DialogHost,
    /// The check-result dialog, while it is open.
    result: Option<DialogId>,
    /// Whether the result dialog should show.
    open: bool,
    /// The last update's outcome opened the dialog once already.
    announced: bool,
    /// How many checks a test's updater was asked for, in place of asking GitHub.
    #[cfg(test)]
    pub(super) asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for Updates {
    fn default() -> Self {
        let updater = Updater::new(update_app(), VERSION);
        // A test's check is counted, not sent, and no launcher file of this computer decides it. The
        // offscreen walk keeps the real check, so its captures show what the app shows.
        #[cfg(test)]
        let asked = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
        #[cfg(test)]
        let updater = if std::env::var_os("BOXCRAFT_SHOTS").is_some() {
            updater
        } else {
            let asked = asked.clone();
            updater
                .with_source(std::sync::Arc::new(move || {
                    asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(None)
                }))
                .with_pins_path(std::env::temp_dir().join("boxcraft-test-no-version-choice"))
        };
        Self {
            updater,
            version: VERSION.to_owned(),
            dialogs: DialogHost::new(),
            result: None,
            open: false,
            announced: false,
            #[cfg(test)]
            asked,
        }
    }
}

impl Updates {
    /// Isolated update state for a nightly profile: checks and stable pins/paths stay disabled
    /// and any update outcome records are scoped inside `profile_root`.
    pub(super) fn nightly(profile_root: &std::path::Path, version: &str) -> Self {
        let updater = Updater::new(update_app(), version)
            .with_checks_enabled(false)
            .with_paths(craft_update::Paths::under(profile_root))
            .with_pins_path(profile_root.join("update-pins.json"));
        Self {
            updater,
            version: version.to_owned(),
            dialogs: DialogHost::new(),
            result: None,
            open: false,
            announced: false,
            #[cfg(test)]
            asked: std::sync::Arc::default(),
        }
    }

    /// The check at start, for a user who turned it on in the preferences. Quiet unless it finds a release.
    pub(super) fn check_at_start(&mut self) {
        self.updater.check_at_start();
    }

    /// Start a check and show what it finds.
    pub(super) fn check_now(&mut self) {
        self.updater.check_now();
        self.open = true;
    }

    /// Run the updater and its dialogs for this pass, after the app's own UI. An update installs,
    /// and a ready one closes the app, only while `idle`: no guest runs in this window and no job works.
    pub(super) fn show(&mut self, ui: &mut Ui, idle: bool) {
        let ctx = ui.ctx().clone();
        // What the last update came to is read from disk once. Nothing is fetched.
        self.updater.read_last_update();
        if !self.announced && matches!(self.updater.status(), Status::Updated(_) | Status::InstallFailed(_)) {
            self.announced = true;
            self.open = true;
        }
        self.updater.tick(&ctx);
        match self.updater.run(&mut self.dialogs, idle) {
            Action::OpenUrl(url) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            // The window's own close path asks about a running guest. The helper starts once the app has exited.
            Action::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => {}
        }
        if let Some(choice) = self.dialogs.take::<UpdateCheckDialog>().and_then(|result| result.ok()) {
            self.result = None;
            match choice {
                CheckChoice::CheckNow | CheckChoice::CheckAgain => self.updater.check_now(),
                CheckChoice::RestartToUpdate => self.updater.restart_to_update(),
                CheckChoice::Close => {
                    self.updater.dismiss_status();
                    self.open = false;
                }
                _ => {}
            }
        }
        // A release that was found shows in the updater's own prompt instead.
        let wanted = self.open && *self.updater.status() != Status::Idle && !self.updater.prompt_open();
        if wanted {
            if let Ok(id) = self.dialogs.open_unless_open(UpdateCheckDialog::new(self.version.clone())) {
                self.result = Some(id);
            }
            if let Some(dialog) = self.result.and_then(|id| self.dialogs.get_mut_by_id::<UpdateCheckDialog>(id)) {
                dialog.set_app(update_app());
                dialog.set_status(self.updater.status().clone());
            }
        } else if let Some(id) = self.result.take() {
            self.dialogs.cancel_by_id(&ctx, id);
        }
        self.dialogs.run(ui);
    }
}

#[test]
fn nothing_is_checked_or_shown_until_the_user_asks() {
    let mut updates = Updates::default();
    assert!(!updates.open);
    assert_eq!(*updates.updater.status(), Status::Idle);
    updates.check_now();
    assert!(updates.open);
    assert_ne!(*updates.updater.status(), Status::Idle);
}

#[test]
fn nightly_updates_stay_off_and_never_read_stable_pins() {
    let dir = tempfile::tempdir().unwrap();
    let mut updates = Updates::nightly(dir.path(), "0.1.0-nightly.20261222.1.1.gabcdef012345");
    updates.check_at_start();
    assert_eq!(*updates.updater.status(), Status::Idle);
    updates.check_now();
    assert_eq!(*updates.updater.status(), Status::Off);
    assert!(!dir.path().join("update-pins.json").exists());
}
