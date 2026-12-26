//! The BoxCraft preferences page: what holds for every machine and library of this user. The values,
//! their limits and the file belong to the engine, so `boxcraft-cli preferences` shows and changes the
//! same ones. A change is saved as it is made.
use super::{Desktop, Pick, action, caption, gaps, heading, section};
use boxcraft_engine::{
    ConsoleReleaseShortcut, ConsoleScaling, Control, Definition, LanguageChoice, Manager, Network, OnClose,
    PreferenceStore, Preferences,
};
use craft_dialogs::FileDialog;
use craft_theme::Variant;
use craft_theme::variant::Tone;
use craft_ui::buttons::Button;
use craft_ui::choice::{Checkbox, Segmented};
use craft_ui::contract::{Bind, Entry, FieldLayout, Props as _, Show as _, ShowContainer as _, Sizing};
use craft_ui::display::{Divider, Text};
use craft_ui::form::{Field, FieldGroup, Help};
use craft_ui::notices::{Notice, NoticeAction};
use craft_ui::pickers::ComboBox;
use craft_ui::runtime::access::{Politeness, announce};
use craft_ui::text::TextField;
use egui::Ui;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Category {
    #[default]
    General,
    NewMachines,
    RunningGuests,
}

pub(super) struct Panel {
    store: PreferenceStore,
    /// Isolated default library inside the nightly profile root, when running as Nightly.
    default_library: Option<PathBuf>,
    /// Stable BoxCraft roots that a nightly profile must never open or save in preferences.
    forbidden_roots: Vec<PathBuf>,
    /// The page shows in place of the selected machine.
    pub(super) open: bool,
    category: Category,
    /// The hardware numbers as typed. A number that is refused stays here and is not saved.
    typed: [String; 3],
    /// Why what the page holds now is not saved: a number out of range or a failed disk write.
    /// This is independent of a pending display-language choice.
    problem: String,
    /// The hardware field `problem` is about, shown under that field rather than at the top of the page.
    field: Option<usize>,
    /// Why the last library choice was not taken. It stays until another change is made.
    refused: String,
    confirm_restore: bool,
    /// Text in the display-language combo box, kept while the user types to filter options.
    language_text: String,
    /// A language picked by the user that has not been confirmed written. Kept after a failed
    /// save so the choice stays visible and can be retried or cancelled explicitly.
    pending_language: Option<LanguageChoice>,
    /// Failure of that language's own write, shown with Retry/Cancel until the language is saved
    /// or cancelled. Unrelated preference saves and validation refusals never clear it.
    language_problem: String,
    /// Retry the pending language on this pass after the user asked for it.
    retry_language: bool,
}

fn language_label(choice: LanguageChoice) -> &'static str {
    match choice {
        LanguageChoice::System => boxcraft_i18n::tr("System"),
        LanguageChoice::En => boxcraft_i18n::tr("English"),
        LanguageChoice::ZhHans => "简体中文",
    }
}

impl Panel {
    pub(super) fn new(store: PreferenceStore) -> Self {
        Self::new_with_profile(store, None, Vec::new())
    }

    pub(super) fn new_with_profile(
        store: PreferenceStore,
        default_library: Option<PathBuf>,
        forbidden_roots: Vec<PathBuf>,
    ) -> Self {
        let mut panel = Self {
            store,
            default_library,
            forbidden_roots,
            open: false,
            category: Category::default(),
            typed: Default::default(),
            problem: String::new(),
            field: None,
            refused: String::new(),
            confirm_restore: false,
            language_text: String::new(),
            pending_language: None,
            language_problem: String::new(),
            retry_language: false,
        };
        panel.retype();
        panel
    }

    pub(super) fn get(&self) -> &Preferences {
        self.store.get()
    }

    /// Show the saved hardware numbers in their fields again.
    fn retype(&mut self) {
        let new = &self.store.get().new_machines;
        self.typed = [new.cpus.to_string(), new.memory_mib.to_string(), new.disk_gib.to_string()];
    }

    fn show(&mut self) {
        self.open = true;
        self.confirm_restore = false;
        self.problem.clear();
        self.field = None;
        self.refused.clear();
        // A failed language save is resolved only by saving or cancelling that choice,
        // not by leaving and reopening the page.
        self.retry_language = false;
        let shown = self.pending_language.unwrap_or(self.store.get().ui.language);
        self.language_text = language_label(shown).to_owned();
        self.retype();
    }

    /// Clear the state of a pending display-language choice, leaving other preference errors alone.
    fn clear_language(&mut self) {
        self.pending_language = None;
        self.language_problem.clear();
        self.retry_language = false;
    }

    /// Discard an unsaved language choice and its warning, restoring the saved label.
    fn cancel_language(&mut self) {
        self.clear_language();
        self.language_text = language_label(self.store.get().ui.language).to_owned();
    }

    /// Attempt to save a display language on its own path, independent of every other preference.
    /// Returns `true` only when the value is confirmed written. A failed write keeps the choice,
    /// its label and its own error so only Retry or Cancel can resolve it.
    fn try_language(&mut self, language: LanguageChoice) -> bool {
        if language == self.store.get().ui.language {
            self.clear_language();
            self.language_text = language_label(language).to_owned();
            return false;
        }
        let mut next = self.store.get().clone();
        next.ui.language = language;
        match self.store.replace(next) {
            Ok(()) => {
                self.clear_language();
                self.language_text = language_label(language).to_owned();
                true
            }
            Err(problem) => {
                self.pending_language = Some(language);
                self.language_problem = problem;
                self.language_text = language_label(language).to_owned();
                false
            }
        }
    }

    /// Save `next` when it differs. Returns `true` only when the value is confirmed written.
    /// A refusal or a failed write is shown on the page and changes no saved preference.
    fn apply(&mut self, next: Result<Preferences, String>) -> bool {
        // Nothing is written, and no file is made, until a value differs.
        let saved = next.and_then(|next| {
            if next == *self.store.get() {
                return Ok(false);
            }
            self.store.replace(next).map(|()| true)
        });
        match saved {
            Ok(changed) => {
                self.problem.clear();
                if changed {
                    self.refused.clear();
                }
                changed
            }
            Err(problem) => {
                self.problem = problem;
                false
            }
        }
    }
}

/// Resolves the existing prefix of `path` so symlink or `..` segments targeting a forbidden root are detected.
fn resolve_existing_prefix(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut suffix = Vec::new();
    let mut cursor = path;
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            suffix.push(name.to_os_string());
        }
        if let Ok(mut canonical) = std::fs::canonicalize(parent) {
            for part in suffix.into_iter().rev() {
                canonical.push(part);
            }
            return canonical;
        }
        cursor = parent;
    }
    path.to_path_buf()
}

fn normalize_for_overlap(path: &Path) -> PathBuf {
    let resolved = resolve_existing_prefix(path);
    #[cfg(target_os = "windows")]
    {
        let raw = resolved.to_string_lossy();
        let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            raw.into_owned()
        };
        PathBuf::from(stripped.to_lowercase())
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from(resolved.to_string_lossy().to_lowercase())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        resolved
    }
}

/// Whether `path` overlaps any directory in `forbidden_roots`.
pub fn path_overlaps_any(path: &Path, forbidden_roots: &[PathBuf]) -> bool {
    let candidate = normalize_for_overlap(path);
    forbidden_roots.iter().filter(|root| !root.as_os_str().is_empty()).any(|root| {
        let forbidden = normalize_for_overlap(root);
        candidate.starts_with(&forbidden) || forbidden.starts_with(&candidate)
    })
}

/// The library the desktop opens: the one named on the command line, else the one chosen in the
/// preferences, else the per-user default. A chosen library that cannot be opened must not keep the
/// window from opening, so the default opens instead and the returned note says why.
pub fn open_library(
    named: Option<PathBuf>,
    preferences: &Preferences,
) -> Result<(Manager, Option<String>), boxcraft_engine::Error> {
    open_library_for_profile(named, preferences, None, &[])
}

/// Like [`open_library`], using `default_library` as the fallback when provided and refusing any
/// path that overlaps `forbidden_roots` (for isolated nightly builds).
pub fn open_library_for_profile(
    named: Option<PathBuf>,
    preferences: &Preferences,
    default_library: Option<PathBuf>,
    forbidden_roots: &[PathBuf],
) -> Result<(Manager, Option<String>), boxcraft_engine::Error> {
    if let Some(ref path) = named
        && path_overlaps_any(path, forbidden_roots)
    {
        return Err(boxcraft_engine::Error::ManagedDisk(format!(
            "BoxCraft Nightly refused to open a stable library path: {}",
            path.display()
        )));
    }
    let (path, note) = library_to_open(named, preferences, default_library, forbidden_roots);
    Ok((Manager::open(path)?, note))
}

/// Which library [`open_library_for_profile`] opens, `default_library` (or `None` for the stable
/// per-user default), and the note when that is a fallback.
fn library_to_open(
    named: Option<PathBuf>,
    preferences: &Preferences,
    default_library: Option<PathBuf>,
    forbidden_roots: &[PathBuf],
) -> (Option<PathBuf>, Option<String>) {
    match (named, preferences.library()) {
        (Some(path), _) => (Some(path), None),
        (None, None) => (default_library, None),
        (None, Some(chosen)) if path_overlaps_any(&chosen, forbidden_roots) => (
            default_library,
            Some(format!(
                "The library chosen in the preferences ({}) is inside a stable BoxCraft folder, so the nightly library is open instead.",
                chosen.display()
            )),
        ),
        (None, Some(chosen)) => match boxcraft_engine::library_choice(&chosen) {
            Ok(()) => (Some(chosen), None),
            Err(why) => (
                default_library,
                Some(format!(
                    "The library chosen in the preferences was not opened, so the default library is open. {why}"
                )),
            ),
        },
    }
}

impl Desktop {
    /// What the preferences ask of a start: say what their load found, with `note`, and check for an update.
    pub(super) fn start_with_preferences(&mut self, note: Option<String>) {
        let mut notes: Vec<_> = note.into_iter().chain(self.preferences.store.notes().iter().cloned()).collect();
        if self.nightly.as_ref().is_some_and(|n| n.previous_unclean) {
            notes.push(boxcraft_i18n::tr("Previous BoxCraft Nightly session ended unexpectedly.").to_owned());
        }
        if !notes.is_empty() {
            self.message = notes.join("  ");
        }
        // The one contact BoxCraft makes without being asked each time, and only when this is on.
        if self.nightly.is_none() && self.preferences.get().updates.check_at_start {
            self.updates.check_at_start();
        }
    }

    /// What a new machine starts with: the preferences, with a disk this library's volume cannot hold put
    /// back to one it can, which the status line says.
    pub(super) fn new_machine(&mut self) -> Definition {
        let (new, note) = self.preferences.get().new_machine_in(&self.manager);
        if let Some(note) = note {
            self.message = note;
        }
        new
    }

    pub(super) fn open_preferences(&mut self) {
        self.preferences.show();
    }

    /// Hand every console in this window what the preferences say about input and questions.
    pub(super) fn apply_console_rules(&mut self) {
        let preferences = self.preferences.get();
        let rules = crate::console::Rules {
            click_captures: preferences.console.capture_on_click,
            release_shortcut: preferences.console.release_shortcut,
            ask_before_reset: preferences.asks_before(&Control::Reset),
            ask_before_power_off: preferences.asks_before(&Control::PowerOff),
        };
        for running in self.session.iter_mut().chain(&mut self.parked) {
            running.rules = rules;
            running.idle_pause_minutes =
                self.manager.get(running.id).ok().and_then(|machine| machine.config.idle_pause_minutes);
        }
    }

    /// Reset or cut the power of the selected background guest: after its question, or at once when the
    /// preferences turned that question off.
    pub(super) fn power_request(&mut self, control: Control) {
        if self.preferences.get().asks_before(&control) {
            self.confirm_power = Some(control);
        } else if let Some(id) = self.selection {
            self.begin(id, crate::drives::Request::Power(control));
        }
    }

    /// A library file was chosen on the preferences page. It opens at the next start.
    pub(super) fn choose_library(&mut self, path: &Path) {
        if path_overlaps_any(path, &self.preferences.forbidden_roots) {
            self.preferences.refused =
                boxcraft_i18n::tr("Nightly builds cannot open a stable BoxCraft library.").to_owned();
            return;
        }
        match self.preferences.get().with("library.path", path.to_string_lossy().into_owned().into()) {
            Ok(next) => {
                if self.preferences.apply(Ok(next)) {
                    self.message = boxcraft_i18n::tf!(
                        "{} opens the next time BoxCraft starts.",
                        "{} 会在下次启动 BoxCraft 时打开。",
                        path.display()
                    );
                }
            }
            Err(why) => self.preferences.refused = why,
        }
    }

    pub(super) fn preferences_page(&mut self, ui: &mut Ui) {
        heading(
            ui,
            if self.nightly.is_some() {
                boxcraft_i18n::tr("BoxCraft Nightly preferences")
            } else {
                boxcraft_i18n::tr("BoxCraft preferences")
            },
        );
        caption(
            ui,
            boxcraft_i18n::tr(
                "For every machine and library you use on this computer. A machine's own choices are in its Settings. A change is saved as you make it.",
            ),
        );
        ui.add_space(gaps(ui).item);
        for note in self.preferences.store.notes() {
            Notice::new(Tone::Warn, note.clone()).show(ui);
        }
        // A refused hardware number is shown under its own field.
        let general = if self.preferences.field.is_none() { self.preferences.problem.as_str() } else { "" };
        for problem in [general, self.preferences.refused.as_str()] {
            if !problem.is_empty() {
                Notice::new(Tone::Bad, boxcraft_i18n::tf!("Not changed. {problem}", "未更改。{problem}"))
                    .announce(Politeness::Assertive)
                    .show(ui);
            }
        }
        // A pending language has its own recovery notice so an unrelated save or validation
        // refusal never hides its warning or attaches Retry/Cancel to the wrong edit.
        let mut cancel_language = false;
        if !self.preferences.language_problem.is_empty() {
            let problem = self.preferences.language_problem.as_str();
            let notice = Notice::new(Tone::Bad, boxcraft_i18n::tf!("Not changed. {problem}", "未更改。{problem}"))
                .announce(Politeness::Assertive)
                .action(NoticeAction::new(boxcraft_i18n::tr("Retry")))
                .action(NoticeAction::new(boxcraft_i18n::tr("Cancel")));
            if let Some(action) = notice.show(ui).action {
                match action {
                    0 => self.preferences.retry_language = true,
                    _ => cancel_language = true,
                }
            }
        }
        if cancel_language {
            self.preferences.cancel_language();
        }
        let current = self.preferences.get().clone();
        let mut draft = current.clone();
        let mut picked_language = None;
        let (mut back, mut restore, mut reveal, mut pick) = (false, false, false, None);
        ui.horizontal_wrapped(|ui| {
            back = action(ui, boxcraft_i18n::tr("Back"), "arrow_left_fixed", Variant::SECONDARY);
            if self.preferences.confirm_restore {
                Text::new(boxcraft_i18n::tr("Put every preference back to its default?")).show(ui);
                restore = action(ui, boxcraft_i18n::tr("Restore defaults"), "refresh", Variant::DANGER);
                if Button::new(boxcraft_i18n::tr("Cancel")).show(ui).clicked() {
                    self.preferences.confirm_restore = false;
                }
            } else if Button::new(boxcraft_i18n::tr("Restore defaults…"))
                .variant(Variant::SECONDARY)
                .enabled(current != Preferences::default())
                .show(ui)
                .clicked()
            {
                self.preferences.confirm_restore = true;
            }
        });
        ui.add_space(gaps(ui).item);
        let categories = [
            Entry::new(Category::General, boxcraft_i18n::tr("General")),
            Entry::new(Category::NewMachines, boxcraft_i18n::tr("New machines")),
            Entry::new(Category::RunningGuests, boxcraft_i18n::tr("Running guests")),
        ];
        Segmented::new(
            boxcraft_i18n::tr("Preferences category"),
            Bind::bound(&mut self.preferences.category),
            &categories,
        )
        .show(ui);
        Divider::horizontal().show(ui);
        ui.add_space(gaps(ui).item);
        match self.preferences.category {
            Category::General => {
                section(ui, boxcraft_i18n::tr("Language"));
                let options: Vec<Entry<String>> = LanguageChoice::ALL
                    .into_iter()
                    .map(|choice| {
                        let label = language_label(choice);
                        Entry::new(label.to_owned(), label)
                    })
                    .collect();
                Field::new(boxcraft_i18n::tr("Display language"))
                    .layout(FieldLayout::Above)
                    .help(Help::Text(
                        boxcraft_i18n::tr(
                            "System follows your computer's language. Choose a language to use in BoxCraft right away.",
                        )
                        .into(),
                    ))
                    .show(ui, |ui, _| {
                        let output = ComboBox::new(
                            boxcraft_i18n::tr("Display language"),
                            Bind::bound(&mut self.preferences.language_text),
                            &options,
                        )
                        .id_salt(boxcraft_i18n::tr("Display language"))
                        .sizing(Sizing::Fill)
                        .show(ui);
                        // Only a fresh user edit is acted on. Keeping an unsaved choice on screen
                        // after a failed write must not retry it every frame.
                        if !output.edit.events.is_empty() {
                            picked_language = LanguageChoice::ALL
                                .into_iter()
                                .find(|choice| language_label(*choice) == self.preferences.language_text);
                        }
                    });
                ui.add_space(gaps(ui).section);
                section(ui, boxcraft_i18n::tr("Updates"));
                if self.nightly.is_some() {
                    caption(
                        ui,
                        boxcraft_i18n::tr(
                            "Update checks and self-updates are disabled in BoxCraft Nightly so it never reads or changes stable update pins.",
                        ),
                    );
                } else {
                    Checkbox::new(Bind::bound(&mut draft.updates.check_at_start))
                        .label(boxcraft_i18n::tr("Check for updates when BoxCraft starts"))
                        .show(ui);
                    caption(
                        ui,
                        boxcraft_i18n::tr(
                            "Off by default: BoxCraft contacts no service unless you ask. With this on, every start asks GitHub for the newest release and says nothing unless there is one. Help → Check for Updates… works either way.",
                        ),
                    );
                }
                ui.add_space(gaps(ui).section);
                section(ui, boxcraft_i18n::tr("Library"));
                let open_now = self.manager.path().to_owned();
                let readout = |ui: &mut Ui, label: &'static str, path: &Path| {
                    let path = path.display().to_string();
                    Field::new(label).value(path.clone()).show(ui, |ui, _| Text::new(path.clone()).show(ui));
                };
                readout(ui, boxcraft_i18n::tr("Open now"), &open_now);
                // Named on the command line, or changed since this window opened.
                let next = current
                    .library()
                    .or_else(|| self.preferences.default_library.clone())
                    .or_else(boxcraft_engine::default_library);
                if let Some(next) = next.filter(|next| *next != open_now) {
                    readout(ui, boxcraft_i18n::tr("At the next start"), &next);
                }
                ui.horizontal_wrapped(|ui| {
                    reveal = action(ui, boxcraft_i18n::tr("Reveal"), "folder", Variant::SECONDARY);
                    let idle = !self.dialogs.is_open() && self.dialogs.queued() == 0;
                    if Button::new(boxcraft_i18n::tr("Open another library…"))
                        .variant(Variant::SECONDARY)
                        .enabled(idle)
                        .show(ui)
                        .clicked()
                    {
                        pick = Some(
                            FileDialog::open()
                                .title(boxcraft_i18n::tr("Choose a BoxCraft library file"))
                                .filter(boxcraft_i18n::tr("BoxCraft library"), &["json"]),
                        );
                    }
                    if Button::new(boxcraft_i18n::tr("New library…"))
                        .variant(Variant::SECONDARY)
                        .enabled(idle)
                        .show(ui)
                        .clicked()
                    {
                        pick = Some(
                            FileDialog::save()
                                .title(boxcraft_i18n::tr("Choose where the new library file goes"))
                                .file_name("library.boxcraft.json")
                                .filter(boxcraft_i18n::tr("BoxCraft library"), &["json"]),
                        );
                    }
                    if Button::new(boxcraft_i18n::tr("Use the default library"))
                        .variant(Variant::SECONDARY)
                        .enabled(!current.library.path.is_empty())
                        .show(ui)
                        .clicked()
                    {
                        draft.library.path.clear();
                    }
                });
                caption(
                    ui,
                    boxcraft_i18n::tr(
                        "The library is the file that lists your machines. Their disks are kept in the folder beside it. Another library opens the next time BoxCraft starts, and boxcraft-cli uses it too unless --library names one. Nothing is moved or copied.",
                    ),
                );
                ui.add_space(gaps(ui).section);
                section(ui, boxcraft_i18n::tr("Preferences file"));
                match self.preferences.store.file() {
                    Some(file) => caption(
                        ui,
                        &boxcraft_i18n::tf!(
                            "{}   ·   boxcraft-cli preferences prints these values, and its set and reset change them.",
                            "{}   ·   boxcraft-cli preferences 可查看这些值，其 set 和 reset 子命令可修改。",
                            file.display()
                        ),
                    ),
                    None => caption(
                        ui,
                        boxcraft_i18n::tr(
                            "These preferences are not saved: this window keeps them only while it is open.",
                        ),
                    ),
                }
            }
            Category::NewMachines => {
                section(ui, boxcraft_i18n::tr("Network"));
                let modes = [
                    Entry::new(Network::Nat, "NAT"),
                    Entry::new(Network::Disconnected, boxcraft_i18n::tr("Disconnected")),
                ];
                Field::new(boxcraft_i18n::tr("Network mode"))
                    .layout(FieldLayout::Above)
                    .help(Help::Text(
                        boxcraft_i18n::tr("NAT by default: the guest is online through this computer without any setup. Disconnected gives a new machine no network until you choose one in its Settings.").into(),
                    ))
                    .show(ui, |ui, _| {
                        Segmented::new(boxcraft_i18n::tr("Network mode"), Bind::bound(&mut draft.new_machines.network), &modes).show(ui)
                    });
                ui.add_space(gaps(ui).section);
                section(ui, boxcraft_i18n::tr("Hardware for an installer BoxCraft does not recognise"));
                // What is wrong with each number, under its field: a refusal, or a disk the library's volume
                // cannot hold, which is saved and only warned about as Settings does at create.
                let mut below: [Option<Help>; 3] = Default::default();
                if let Some(slot) = below.get_mut(2)
                    && let Some(why) = self.manager.disk_space_shortfall(current.new_machines.disk_gib)
                {
                    *slot = Some(Help::Status(Tone::Warn, why.into()));
                }
                if let Some(slot) = self.preferences.field.and_then(|index| below.get_mut(index)) {
                    *slot = Some(Help::Status(
                        Tone::Bad,
                        boxcraft_i18n::tf!("Not changed. {}", "未更改。{}", self.preferences.problem).into(),
                    ));
                }
                let typed = &mut self.preferences.typed;
                // One label column, so the three fields start at the same place.
                FieldGroup::new(boxcraft_i18n::tr("Hardware")).show(ui, |ui, _| {
                    for ((label, text), help) in [
                        boxcraft_i18n::tr("Virtual CPUs"),
                        boxcraft_i18n::tr("Memory (MiB)"),
                        boxcraft_i18n::tr("Disk (GiB)"),
                    ]
                    .into_iter()
                    .zip(typed.iter_mut())
                    .zip(&below)
                    {
                        let field = Field::new(label);
                        let field = match help {
                            Some(help) => field.help(help.clone()),
                            None => field,
                        };
                        field.show(ui, |ui, _| {
                            TextField::new(label, Bind::bound(text)).id_salt(label).sizing(Sizing::Fill).show(ui)
                        });
                    }
                });
                caption(
                    ui,
                    boxcraft_i18n::tr(
                        "Also used for a machine made with no installer. A recognised installer suggests its own hardware, and you can change all of it before the machine is created.",
                    ),
                );
            }
            Category::RunningGuests => {
                section(ui, boxcraft_i18n::tr("Closing the window"));
                if super::BACKGROUND_HOST {
                    let choices = OnClose::ALL.map(|choice| Entry::new(choice, choice.label()));
                    Field::new(boxcraft_i18n::tr("Guests that can run without the window"))
                        .layout(FieldLayout::Above)
                        .help(Help::Text(
                            boxcraft_i18n::tr("Ask by default: closing the window asks whether to keep such a guest running or cut its power. Keep running leaves it running in the background without the question. A machine set to keep running in its own Settings always does. A guest that lives in this window still asks, because closing it cuts its power.").into(),
                        ))
                        .show(ui, |ui, _| {
                            Segmented::new(
                                "Guests that can run without the window",
                                Bind::bound(&mut draft.closing.running_guests),
                                &choices,
                            )
                            .show(ui)
                        });
                } else {
                    caption(
                        ui,
                        boxcraft_i18n::tr(
                            "On this computer every guest runs inside the window, so closing it always asks before a guest loses power.",
                        ),
                    );
                }
                ui.add_space(gaps(ui).section);
                section(ui, boxcraft_i18n::tr("Activity overview"));
                let choices = boxcraft_engine::ActivityInterval::ALL
                    .map(|choice| Entry::new(choice, boxcraft_i18n::tr(choice.label())));
                Field::new(boxcraft_i18n::tr("Sample activity every"))
                    .layout(FieldLayout::Above)
                    .help(Help::Text(boxcraft_i18n::tr("Applies to the selected running machine's overview. Three seconds is the default; a longer interval asks the guest less often.").into()))
                    .show(ui, |ui, _| {
                        Segmented::new(boxcraft_i18n::tr("Sample activity every"), Bind::bound(&mut draft.activity.interval), &choices).show(ui)
                    });
                ui.add_space(gaps(ui).section);
                section(ui, boxcraft_i18n::tr("Console"));
                let choices = ConsoleScaling::ALL.map(|choice| Entry::new(choice, boxcraft_i18n::tr(choice.label())));
                Field::new(boxcraft_i18n::tr("Fit guest display to the window"))
                    .layout(FieldLayout::Above)
                    .help(Help::Text(
                        boxcraft_i18n::tr(
                            "Always is the default. When the display is not fitted, it shows at actual size. The console's View menu can override the preference for that machine until BoxCraft closes or you change the preference.",
                        )
                        .into(),
                    ))
                    .show(ui, |ui, _| {
                        Segmented::new(
                            boxcraft_i18n::tr("Fit guest display to the window"),
                            Bind::bound(&mut draft.console.scaling),
                            &choices,
                        )
                        .show(ui)
                    });
                Checkbox::new(Bind::bound(&mut draft.console.capture_on_click))
                    .label(boxcraft_i18n::tr("Click the guest display to send it input"))
                    .show(ui);
                caption(
                    ui,
                    &crate::commands::host_keys(
                        "On by default. Off: a click on the display does nothing until you press Ctrl+G, so a stray click cannot hand the keyboard and pointer to the guest.",
                    ),
                );
                let choices = ConsoleReleaseShortcut::ALL
                    .map(|choice| Entry::new(choice, crate::commands::host_keys(choice.label())));
                Field::new(boxcraft_i18n::tr("Release input shortcut"))
                    .layout(FieldLayout::Above)
                    .help(Help::Text(boxcraft_i18n::tr("Hold these keys together to take the keyboard and pointer back from the guest, or to return from the serial terminal.").into()))
                    .show(ui, |ui, _| {
                        Segmented::new(boxcraft_i18n::tr("Release input shortcut"), Bind::bound(&mut draft.console.release_shortcut), &choices).show(ui)
                    });
                ui.add_space(gaps(ui).section);
                section(ui, boxcraft_i18n::tr("Questions"));
                Checkbox::new(Bind::bound(&mut draft.confirmations.reset))
                    .label(boxcraft_i18n::tr("Ask before resetting a guest"))
                    .show(ui);
                Checkbox::new(Bind::bound(&mut draft.confirmations.power_off))
                    .label(boxcraft_i18n::tr("Ask before cutting a guest's power"))
                    .show(ui);
                caption(
                    ui,
                    boxcraft_i18n::tr(
                        "On by default. Both lose the guest's unsaved work, and a power cut can damage its disk. Removing a machine, discarding a saved state and closing the window always ask.",
                    ),
                );
            }
        }
        // The typed numbers join the draft only when all three read as numbers, so one bad field names itself.
        let typed = self.preferences.typed.clone();
        let saved = [
            current.new_machines.cpus.to_string(),
            current.new_machines.memory_mib.to_string(),
            current.new_machines.disk_gib.to_string(),
        ];
        let mut next = Ok(draft);
        let mut field = None;
        if typed != saved && typed.iter().all(|text| !text.trim().is_empty()) {
            for (index, (key, text)) in
                ["new_machines.cpus", "new_machines.memory_mib", "new_machines.disk_gib"].iter().zip(&typed).enumerate()
            {
                let Ok(draft) = next else { break };
                next = draft.with_text(key, text.trim()).map_err(|why| {
                    field = Some(index);
                    hardware_refusal(key, text.trim(), &why)
                });
            }
        }
        if restore {
            (next, field) = (Ok(Preferences::default()), None);
        }
        let before = self.preferences.problem.clone();
        self.preferences.apply(next);
        // A store that already equals the defaults is a successful (no-op) restoration: apply()
        // returns false without an error, and only an actual write failure leaves `problem` set.
        let restored_ok = restore && self.preferences.problem.is_empty();
        if restored_ok {
            // Restoring defaults writes the saved language too, so a pending choice is resolved
            // and live text must follow the restored language.
            let restored = self.preferences.get().ui.language;
            self.preferences.cancel_language();
            if restored != current.ui.language {
                boxcraft_i18n::init(restored.as_str());
                self.host.refresh_diagnostics();
                self.refresh_editor_locale();
                crate::install_host(ui.ctx());
                ui.ctx().request_repaint();
            }
            self.preferences.language_text = language_label(restored).to_owned();
            self.message = boxcraft_i18n::tr("Every preference is back at its default.").into();
        }
        // Display-language writes go through their own path after the general draft. An unrelated
        // save or a refused hardware number can neither carry nor clear a pending choice; only a
        // fresh edit or an explicit Retry attempts the write.
        let attempt = if restored_ok {
            None
        } else if self.preferences.retry_language {
            self.preferences.retry_language = false;
            self.preferences.pending_language
        } else {
            picked_language
        };
        if let Some(language) = attempt
            && self.preferences.try_language(language)
        {
            boxcraft_i18n::init(language.as_str());
            // Cached probe diagnostics and editor explanations were formatted in the old locale; rebuild them now.
            self.host.refresh_diagnostics();
            self.refresh_editor_locale();
            // The options are rebuilt in the newly active locale; refresh the bound label too.
            self.preferences.language_text = language_label(language).to_owned();
            crate::install_host(ui.ctx());
            ui.ctx().request_repaint();
        }
        self.preferences.field = if self.preferences.problem.is_empty() { None } else { field };
        // The general notice at the top announces itself. One under a field is read out here, once.
        if self.preferences.field.is_some() && self.preferences.problem != before {
            announce(
                ui.ctx(),
                boxcraft_i18n::tf!("Not changed. {}", "未更改。{}", self.preferences.problem),
                Politeness::Assertive,
            );
        }
        if restore {
            self.preferences.confirm_restore = false;
            self.preferences.retype();
        }
        if let Some(dialog) = pick {
            self.dialogs.ask(dialog, Pick::Library);
        }
        if reveal && let Some(folder) = self.manager.path().parent() {
            self.reveal(folder.to_owned());
        }
        if back {
            self.preferences.open = false;
        }
    }
}

/// A refused hardware number in words, without the preference's key: the page names the field already.
fn hardware_refusal(key: &str, text: &str, why: &str) -> String {
    if text.parse::<u64>().is_err() {
        return boxcraft_i18n::tr("Type a whole number.").into();
    }
    let words = why.strip_prefix(key).and_then(|rest| rest.strip_prefix(": ")).unwrap_or(why);
    // serde_json's integer-deserialization error is always English; match that, not the
    // translated wording, and give the reader their own wording for a number too wide.
    if words.starts_with("invalid value") {
        return boxcraft_i18n::tr("That number is too large.").into();
    }
    words.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shots::Late;
    use craft_keymap::{Chord, Key, Mods};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::Ordering;

    /// The desktop on a scratch library with one machine, and on a scratch preferences folder holding `config`.
    fn desktop(config: &str) -> (tempfile::TempDir, Rc<RefCell<Late>>, craft_ui::testing::Fixture) {
        let folder = tempfile::tempdir().unwrap();
        let library = folder.path().join("library.json");
        let mut manager = Manager::open(Some(library.clone())).unwrap();
        manager.create(Definition { name: "Lab".into(), ..Default::default() }).unwrap();
        let preferences = folder.path().join("preferences");
        std::fs::create_dir_all(&preferences).unwrap();
        if !config.is_empty() {
            std::fs::write(preferences.join("config.toml"), config).unwrap();
        }
        let app = Rc::new(RefCell::new(Late(None, library, Some(preferences))));
        let mut fixture = craft_ui::shell::app::fixture(Rc::clone(&app));
        fixture.window(egui::vec2(1000., 700.));
        fixture.settle();
        (folder, app, fixture)
    }

    fn click(fixture: &mut craft_ui::testing::Fixture, label: &str) {
        let target = fixture.by_label(label).unwrap_or_else(|| panic!("{label} is not on the page"));
        fixture.click(&target);
        fixture.settle();
    }

    /// Make saving `config.toml` fail regardless of user privileges: a directory cannot be
    /// overwritten as a file, even when running as root or on Windows.
    fn block_writes(folder: &Path) {
        let file = folder.join("config.toml");
        if file.is_file() {
            std::fs::remove_file(&file).unwrap();
        }
        if !file.exists() {
            std::fs::create_dir(&file).unwrap();
        }
    }

    fn allow_writes(folder: &Path) {
        std::fs::remove_dir(folder.join("config.toml")).unwrap();
    }

    /// The names of the widgets that are switched off, as the walk's accessibility listing marks them.
    fn disabled(fixture: &craft_ui::testing::Fixture) -> Vec<String> {
        let tree = fixture.tree();
        tree.keys()
            .into_iter()
            .filter(|key| tree.is_disabled_key(*key))
            .filter_map(|key| tree.name_of(key).map(str::to_owned))
            .collect()
    }

    #[test]
    fn the_machine_buttons_are_off_on_a_page_about_the_whole_library_as_on_the_preferences() {
        let (_folder, app, mut fixture) = desktop("");
        let with = |app: &Rc<RefCell<Late>>, act: &dyn Fn(&mut Desktop)| act(app.borrow_mut().0.as_mut().unwrap());
        with(&app, &|desktop| {
            let id = desktop.manager.machines().first().map(|m| m.id).expect("a machine");
            desktop.select(Some(id));
        });
        fixture.settle();
        assert!(!disabled(&fixture).iter().any(|name| name == "Settings"), "a selected machine has Settings");

        fixture.chord(Chord::new(Mods::CMD, Key::Comma));
        fixture.settle();
        let preferences = disabled(&fixture);
        assert!(preferences.iter().any(|name| name == "Settings"), "{preferences:?}");

        with(&app, &|desktop| {
            desktop.preferences.open = false;
            desktop.open_media_library();
        });
        fixture.settle();
        let media = disabled(&fixture);
        for name in ["Settings", "Start VM"] {
            assert_eq!(preferences.contains(&name.to_owned()), media.contains(&name.to_owned()), "{name}: {media:?}");
        }
        assert!(media.iter().any(|name| name == "Settings"), "{media:?}");
        #[cfg(target_os = "macos")]
        with(&app, &|desktop| assert!(!desktop.choose_native_menu_item("boxcraft.settings")));
    }

    #[test]
    fn a_change_on_the_page_is_saved_at_once_refused_when_out_of_range_and_undone_by_restore_defaults() {
        let (folder, app, mut fixture) = desktop("");
        // This test covers saving, not scrolling. Leave room for the reset question below the other controls.
        fixture.window(egui::vec2(1000., 1000.));
        let file = folder.path().join("preferences").join("config.toml");
        let with = |app: &Rc<RefCell<Late>>, read: &dyn Fn(&mut Desktop)| read(app.borrow_mut().0.as_mut().unwrap());
        // The preferences key opens the page, and looking at it writes nothing.
        fixture.chord(Chord::new(Mods::CMD, Key::Comma));
        fixture.settle();
        with(&app, &|desktop| assert!(desktop.preferences.open));
        assert!(!file.exists());

        // With its question on, a reset waits for the answer.
        with(&app, &|desktop| {
            desktop.power_request(Control::Reset);
            assert_eq!(desktop.confirm_power, Some(Control::Reset));
            desktop.confirm_power = None;
        });
        click(&mut fixture, "Running guests");
        click(&mut fixture, "Ask before resetting a guest");
        with(&app, &|desktop| assert!(!desktop.preferences.get().asks_before(&Control::Reset)));
        assert!(std::fs::read_to_string(&file).unwrap().contains("reset = false"));
        // With it off the request goes out, and a power cut still asks.
        with(&app, &|desktop| {
            desktop.power_request(Control::Reset);
            assert_eq!(desktop.confirm_power, None);
            assert!(desktop.busy(), "the reset was not sent");
            desktop.power_request(Control::PowerOff);
            assert_eq!(desktop.confirm_power, Some(Control::PowerOff));
            desktop.confirm_power = None;
        });

        // A number out of range is refused under its own field, in words, and not saved. One in range is.
        click(&mut fixture, "New machines");
        with(&app, &|desktop| desktop.preferences.typed[0] = "0".into());
        fixture.settle();
        with(&app, &|desktop| {
            let problem = &desktop.preferences.problem;
            assert!(!problem.is_empty() && !problem.contains("new_machines"), "{problem}");
            assert_eq!(desktop.preferences.field, Some(0));
            assert_eq!(desktop.preferences.get().new_machines, Preferences::default().new_machines);
        });
        // More CPUs than this computer has is refused the same way, with what this computer has.
        if let Some(host) = boxcraft_engine::host_cpu_count() {
            with(&app, &|desktop| desktop.preferences.typed[0] = (host + 1).to_string());
            fixture.settle();
            with(&app, &|desktop| {
                assert!(desktop.preferences.problem.contains("This computer has"), "{}", desktop.preferences.problem);
                assert_eq!(desktop.preferences.field, Some(0));
            });
        }
        with(&app, &|desktop| desktop.preferences.typed[1] = "1024".into());
        with(&app, &|desktop| desktop.preferences.typed[0] = "1".into());
        fixture.settle();
        with(&app, &|desktop| {
            assert!(desktop.preferences.problem.is_empty() && desktop.preferences.field.is_none());
            assert_ne!(desktop.new_machine().memory_mib, Preferences::default().new_machines.memory_mib);
        });

        click(&mut fixture, "Restore defaults…");
        click(&mut fixture, "Restore defaults");
        with(&app, &|desktop| {
            assert_eq!(*desktop.preferences.get(), Preferences::default());
            assert_eq!(desktop.preferences.typed[0], Preferences::default().new_machines.cpus.to_string());
        });
        let saved = PreferenceStore::open_at(folder.path().join("preferences"));
        assert_eq!(*saved.get(), Preferences::default());
    }

    #[test]
    fn a_failed_language_save_survives_unrelated_saves_and_refusals_until_retried_or_cancelled() {
        let folder = tempfile::tempdir().unwrap();
        let preferences = folder.path().join("preferences");
        std::fs::create_dir_all(&preferences).unwrap();
        let mut panel = Panel::new(PreferenceStore::open_at(&preferences));
        let saved = panel.get().clone();
        block_writes(&preferences);
        assert!(!panel.try_language(LanguageChoice::ZhHans));
        assert_eq!(panel.pending_language, Some(LanguageChoice::ZhHans));
        assert!(!panel.language_problem.is_empty());
        assert_eq!(panel.language_text, language_label(LanguageChoice::ZhHans));
        assert_eq!(*panel.get(), saved);

        // Reopening the page keeps the pending choice and its failure.
        panel.show();
        assert_eq!(panel.pending_language, Some(LanguageChoice::ZhHans));
        assert!(!panel.language_problem.is_empty());
        assert_eq!(panel.language_text, language_label(LanguageChoice::ZhHans));

        // Storage recovers and an unrelated preference is saved: the language warning stays.
        allow_writes(&preferences);
        let mut other = saved.clone();
        other.confirmations.power_off = false;
        assert!(panel.apply(Ok(other)));
        assert_eq!(panel.pending_language, Some(LanguageChoice::ZhHans));
        assert!(!panel.language_problem.is_empty());
        assert_eq!(panel.language_text, language_label(LanguageChoice::ZhHans));
        assert!(!panel.get().confirmations.power_off);

        // A refused hardware draft does not discard the pending choice either.
        assert!(!panel.apply(Err("Type a whole number.".into())));
        assert_eq!(panel.pending_language, Some(LanguageChoice::ZhHans));
        assert!(!panel.language_problem.is_empty());
        assert_eq!(panel.language_text, language_label(LanguageChoice::ZhHans));

        // A failed unrelated write does not merge into the language notice, and cancelling the
        // language leaves the unrelated problem intact for its own edit.
        assert!(!panel.apply(Err("Preferences were not saved. disk full".into())));
        assert!(panel.problem.contains("disk full"));
        panel.cancel_language();
        assert_eq!(panel.pending_language, None);
        assert!(panel.language_problem.is_empty());
        assert_eq!(panel.language_text, language_label(saved.ui.language));
        assert!(panel.problem.contains("disk full"));

        // Only an explicit retry resolves the pending language.
        assert!(panel.try_language(LanguageChoice::ZhHans));
        assert_eq!(panel.pending_language, None);
        assert!(panel.language_problem.is_empty());
        assert_eq!(panel.get().ui.language, LanguageChoice::ZhHans);
    }

    #[test]
    fn the_pending_language_notice_stays_actionable_through_unrelated_edits() {
        let (folder, app, mut fixture) = desktop("");
        let preferences = folder.path().join("preferences");
        let with = |app: &Rc<RefCell<Late>>, act: &dyn Fn(&mut Desktop)| act(app.borrow_mut().0.as_mut().unwrap());
        fixture.chord(Chord::new(Mods::CMD, Key::Comma));
        fixture.settle();

        block_writes(&preferences);
        with(&app, &|desktop| {
            assert!(!desktop.preferences.try_language(LanguageChoice::ZhHans));
        });
        fixture.settle();
        assert!(fixture.by_label("Retry").is_some());
        assert!(fixture.by_label("Cancel").is_some());

        // A refused hardware value also blanks the general notice; the language notice remains.
        click(&mut fixture, "New machines");
        with(&app, &|desktop| desktop.preferences.typed[0] = "0".into());
        fixture.settle();
        assert!(fixture.by_label("Retry").is_some());
        assert!(fixture.by_label("Cancel").is_some());
        with(&app, &|desktop| {
            assert_eq!(desktop.preferences.field, Some(0));
            assert_eq!(desktop.preferences.pending_language, Some(LanguageChoice::ZhHans));
            assert!(!desktop.preferences.language_problem.is_empty());
        });

        // Restore write access and save an unrelated setting: the recovery actions stay with
        // the pending language rather than disappearing with the general notice.
        allow_writes(&preferences);
        with(&app, &|desktop| desktop.preferences.typed[0] = "1".into());
        fixture.settle();
        fixture.window(egui::vec2(1000., 1600.));
        fixture.settle();
        click(&mut fixture, "Running guests");
        click(&mut fixture, "Ask before cutting a guest's power");
        with(&app, &|desktop| {
            assert!(!desktop.preferences.get().confirmations.power_off);
            assert_eq!(desktop.preferences.pending_language, Some(LanguageChoice::ZhHans));
            assert!(!desktop.preferences.language_problem.is_empty());
        });
        fixture.settle();
        assert!(fixture.by_label("Retry").is_some());
        assert!(fixture.by_label("Cancel").is_some());

        // Leaving and reopening the page keeps the pending choice and its recovery actions.
        click(&mut fixture, "Back");
        fixture.chord(Chord::new(Mods::CMD, Key::Comma));
        fixture.settle();
        with(&app, &|desktop| {
            assert!(desktop.preferences.open);
            assert_eq!(desktop.preferences.pending_language, Some(LanguageChoice::ZhHans));
            assert!(!desktop.preferences.language_problem.is_empty());
            assert_eq!(desktop.preferences.language_text, language_label(LanguageChoice::ZhHans));
        });
        assert!(fixture.by_label("Retry").is_some());
        assert!(fixture.by_label("Cancel").is_some());

        click(&mut fixture, "Cancel");
        with(&app, &|desktop| {
            assert_eq!(desktop.preferences.pending_language, None);
            assert!(desktop.preferences.language_problem.is_empty());
            assert_eq!(desktop.preferences.language_text, language_label(LanguageChoice::System));
        });
        fixture.settle();
        assert!(fixture.by_label("Retry").is_none());
    }

    #[test]
    fn an_integer_overflow_from_serde_is_reported_in_the_readers_words() {
        let key = "new_machines.cpus";
        let why = format!("{key}: invalid value: integer `65536`, expected u32");
        assert_eq!(hardware_refusal(key, "65536", &why), boxcraft_i18n::tr("That number is too large."));
    }

    #[test]
    fn an_update_check_at_start_happens_only_when_the_preference_is_on() {
        let asked = |app: &Rc<RefCell<Late>>| app.borrow().0.as_ref().unwrap().updates.asked.load(Ordering::SeqCst);
        let (_on_folder, on, mut on_fixture) = desktop("schema_version = 1\n[updates]\ncheck_at_start = true\n");
        let (_off_folder, off, mut off_fixture) = desktop("");
        // The check runs on its own thread. The desktop that was not asked to check gets the same time.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while asked(&on) == 0 && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
            on_fixture.idle(1);
            off_fixture.idle(1);
        }
        assert_eq!(asked(&on), 1);
        assert_eq!(asked(&off), 0);
    }

    #[test]
    fn the_named_library_wins_and_a_chosen_one_that_cannot_open_falls_back_with_a_note() {
        let folder = tempfile::tempdir().unwrap();
        let (named, chosen) = (folder.path().join("named.json"), folder.path().join("chosen.json"));
        let prefer = |path: &Path| Preferences::default().with("library.path", path.to_str().unwrap().into()).unwrap();
        assert_eq!(library_to_open(Some(named.clone()), &prefer(&chosen), None, &[]), (Some(named), None));
        assert_eq!(library_to_open(None, &prefer(&chosen), None, &[]), (Some(chosen.clone()), None));
        assert_eq!(library_to_open(None, &Preferences::default(), None, &[]), (None, None));
        // The file was replaced by something else after it was chosen: the window still opens, and says so.
        let preferred = prefer(&chosen);
        std::fs::write(&chosen, "not a library").unwrap();
        let (path, note) = library_to_open(None, &preferred, None, &[]);
        assert_eq!(path, None);
        assert!(note.is_some_and(|note| note.contains("default library is open")));
    }

    #[test]
    fn nightly_profile_refuses_stable_library_paths_and_falls_back_to_isolated_default() {
        let folder = tempfile::tempdir().unwrap();
        let stable_dir = folder.path().join("stable-boxcraft");
        let nightly_dir = folder.path().join("nightly-boxcraft");
        std::fs::create_dir_all(&stable_dir).unwrap();
        std::fs::create_dir_all(&nightly_dir).unwrap();
        let stable_lib = stable_dir.join("library.boxcraft.json");
        let nightly_default = nightly_dir.join("library.boxcraft.json");
        let forbidden = vec![stable_dir.clone()];

        let prefs = Preferences::default().with("library.path", stable_lib.to_str().unwrap().into()).unwrap();
        let (resolved, note) = library_to_open(None, &prefs, Some(nightly_default.clone()), &forbidden);
        assert_eq!(resolved, Some(nightly_default));
        assert!(note.is_some_and(|n| n.contains("stable BoxCraft folder")));

        assert!(open_library_for_profile(Some(stable_lib), &Preferences::default(), None, &forbidden).is_err());
    }
}
