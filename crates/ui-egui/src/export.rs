//! Export a powered-off machine as an appliance or a standalone disk. The file name's extension
//! chooses the format, the engine does the work in a background job, and its refusals are shown as given.
use super::*;
use crate::drives::{Request, Response};
use boxcraft_engine::{ApplianceExport, DiskEngine, ExportOptions, export_notes};
use craft_ui::choice::Checkbox;
use craft_ui::display::Elide;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Ova,
    LooseOvf,
    /// A standalone disk. The engine picks VDI, VHD or VMDK from the same extension.
    Disk,
}

#[derive(Debug, PartialEq)]
pub(super) struct Target {
    path: PathBuf,
    kind: Kind,
    /// What the person agreed to leave behind, from the page's tick.
    options: ExportOptions,
}

impl Target {
    /// Read the format from the chosen name. An export never replaces a file, so an existing one is
    /// turned down here, before the engine is asked.
    fn choose(path: PathBuf) -> Result<Self, String> {
        let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        let kind = match extension.as_deref() {
            Some("ova") => Kind::Ova,
            Some("ovf") => Kind::LooseOvf,
            Some("vdi" | "vhd" | "vmdk") => Kind::Disk,
            _ => {
                return Err(boxcraft_i18n::tr(
                    "End the file name in .ova, .ovf, .vdi, .vhd or .vmdk to choose the format.",
                )
                .into());
            }
        };
        // The engine writes a loose appliance as a new folder holding the descriptor and its disk.
        let path = if kind == Kind::LooseOvf { path.with_extension("") } else { path };
        if std::fs::symlink_metadata(&path).is_ok() {
            return Err(format!(
                "{} already exists. An export never replaces anything. Choose a new name.",
                path.display()
            ));
        }
        Ok(Self { path, kind, options: ExportOptions::default() })
    }

    fn describe(&self) -> &'static str {
        match self.kind {
            Kind::Ova => boxcraft_i18n::tr("One appliance file holding the disk and the basic hardware."),
            Kind::LooseOvf => {
                boxcraft_i18n::tr("A new folder with this name, holding appliance.ovf and its disk, disk.vmdk.")
            }
            Kind::Disk => boxcraft_i18n::tr("A standalone disk file with no machine settings."),
        }
    }

    /// Run the export and say what was written, or return the engine's refusal.
    pub(super) fn run(self, manager: &Manager, id: MachineId) -> Result<String, String> {
        self.write(manager, id)
            .map_err(|reason| boxcraft_i18n::tf!("The export did not finish. {reason}", "导出未完成。{reason}"))
    }

    fn write(self, manager: &Manager, id: MachineId) -> Result<String, String> {
        let export = match self.kind {
            Kind::Ova => manager.export_appliance(id, &self.path, ApplianceExport::Ova, self.options)?,
            Kind::LooseOvf => manager.export_appliance(id, &self.path, ApplianceExport::LooseOvf, self.options)?,
            Kind::Disk => manager.export_disk(id, &self.path, self.options)?,
        };
        // The page listed what is left out in full. The status line repeats it in short.
        let config = &manager.get(id).map_err(|error| error.to_string())?.config;
        let mut left = vec![if self.kind == Kind::Disk {
            boxcraft_i18n::tr("machine settings, snapshots")
        } else {
            boxcraft_i18n::tr("snapshots, network settings")
        }];
        if config.firmware == boxcraft_engine::Firmware::Uefi {
            left.push(boxcraft_i18n::tr(
                "the UEFI variables (a copy starts through the fallback loader on the disk only)",
            ));
        }
        if config.tpm {
            left.push(boxcraft_i18n::tr("the TPM and its state"));
        }
        Ok(format!(
            "{} exported as {} to {}. Not in it: {}.",
            if self.kind == Kind::Disk { "Disk" } else { boxcraft_i18n::tr("Appliance") },
            export.format.to_uppercase(),
            export.path.display(),
            left.join(", ")
        ))
    }
}

/// A file name the save dialog can suggest for this machine.
fn suggested(name: &str) -> String {
    let stem: String = name.chars().map(|c| if c.is_alphanumeric() || " ._-".contains(c) { c } else { '-' }).collect();
    let stem = stem.trim_matches([' ', '.']);
    format!("{}.ova", if stem.is_empty() { boxcraft_i18n::tr("Machine") } else { stem })
}

pub(super) fn dialog(name: &str) -> FileDialog {
    FileDialog::save()
        .title(boxcraft_i18n::tf!("Export {name}", "导出{name}"))
        .file_name(suggested(name))
        .filter(boxcraft_i18n::tr("Appliance in one file (.ova)"), &["ova"])
        .filter(boxcraft_i18n::tr("Appliance descriptor and disk (.ovf)"), &["ovf"])
        .filter(boxcraft_i18n::tr("VDI disk (.vdi)"), &["vdi"])
        .filter(boxcraft_i18n::tr("VHD disk (.vhd)"), &["vhd"])
        .filter(boxcraft_i18n::tr("VMDK disk (.vmdk)"), &["vmdk"])
}

#[derive(Default)]
pub(super) struct Form {
    target: Option<Target>,
    error: String,
    /// The tick that lets a machine with a TPM be exported without the TPM's state.
    without_tpm: bool,
}

impl Form {
    /// The save dialog answered.
    pub(super) fn chosen(&mut self, path: PathBuf) {
        match Target::choose(path) {
            Ok(target) => {
                self.target = Some(target);
                self.error.clear();
            }
            Err(error) => {
                self.target = None;
                self.error = error;
            }
        }
    }

    /// `engine` is the one this machine's disk belongs to. Only QEMU's disks can be exported, so
    /// another engine's disk is told so here instead of after a destination is chosen.
    pub(super) fn show(&mut self, ui: &mut Ui, machine: &Machine, engine: Option<DiskEngine>) -> Response {
        heading(ui, &boxcraft_i18n::tf!("Export   ·   {}", "导出 · {}", machine.config.name));
        caption(
            ui,
            boxcraft_i18n::tr(
                "Write a copy of this powered-off machine for another program or computer. The machine and its disk stay as they are.",
            ),
        );
        ui.add_space(12.);
        section(ui, boxcraft_i18n::tr("Formats"));
        for (extension, about) in [
            (
                ".ova",
                boxcraft_i18n::tr(
                    "An appliance in one file: the disk, the architecture, the firmware and the basic hardware.",
                ),
            ),
            (".ovf", boxcraft_i18n::tr("The same appliance as a new folder holding the descriptor and its disk file.")),
            (
                ".vdi  .vhd  .vmdk",
                boxcraft_i18n::tr("The disk alone, for a machine you set up yourself in the other program."),
            ),
        ] {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(118.);
                    Text::new(extension).show(ui);
                });
                caption(ui, about);
            });
        }
        caption(ui, boxcraft_i18n::tr("A machine with data disks or an encrypted disk is refused with the reason."));
        ui.add_space(12.);
        // The engine's own account of this machine, for the format chosen so far.
        let appliance = self.target.as_ref().is_none_or(|target| target.kind != Kind::Disk);
        let (carried, left) = export_notes(&machine.config, appliance);
        section(
            ui,
            if appliance {
                boxcraft_i18n::tr("In an appliance of this machine")
            } else {
                boxcraft_i18n::tr("In a disk file of this machine")
            },
        );
        for line in carried {
            Text::new(line).show(ui);
        }
        ui.add_space(8.);
        section(ui, boxcraft_i18n::tr("Not exported"));
        for line in left {
            Text::new(line).show(ui);
        }
        ui.add_space(12.);
        section(ui, boxcraft_i18n::tr("Destination"));
        let mut result = Response::None;
        let foreign = engine.filter(|engine| *engine != DiskEngine::Qemu);
        if let Some(engine) = foreign {
            Text::new(format!(
                "This machine's disk belongs to {}, which BoxCraft does not convert. Only a QEMU disk can be exported.",
                engine.label()
            ))
            .show(ui);
            return if Button::new(boxcraft_i18n::tr("Back")).show(ui).clicked() { Response::Back } else { result };
        }
        match &self.target {
            Some(target) => {
                // A path has no spaces to wrap at. Cut on one line, it keeps its file name and shows whole when pointed at.
                Text::new(target.path.display().to_string()).elide(Elide::Path).show(ui);
                caption(ui, target.describe());
            }
            None => caption(ui, boxcraft_i18n::tr("No file chosen yet. The file name's ending chooses the format.")),
        }
        if !self.error.is_empty() {
            problem(ui, &self.error);
        }
        let tpm = machine.config.tpm;
        if tpm {
            ui.add_space(8.);
            Checkbox::new(Bind::bound(&mut self.without_tpm))
                .label(boxcraft_i18n::tr("Export without the TPM and its state"))
                .show(ui);
            caption(
                ui,
                boxcraft_i18n::tr(
                    "TPM state is never exported, so this machine is exported only with this ticked. The copy arrives with the TPM off and its guest loses what is listed above. This machine keeps its TPM.",
                ),
            );
        }
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            let choose = if self.target.is_some() { Variant::SECONDARY } else { Variant::PRIMARY };
            if action(ui, boxcraft_i18n::tr("Choose file…"), "save", choose) {
                result = Response::ChooseExport;
            }
            if Button::new(boxcraft_i18n::tr("Export"))
                .icon(IconId::new("drive"))
                .variant(Variant::PRIMARY)
                .enabled(self.target.is_some() && (!tpm || self.without_tpm))
                .show(ui)
                .clicked()
                && let Some(mut target) = self.target.take()
            {
                target.options = ExportOptions { without_tpm: tpm && self.without_tpm };
                result = Response::Run(Request::Export(target));
            }
            if super::cancel(ui) {
                result = Response::Back;
            }
        });
        result
    }
}

/// For the offscreen walk and tests: where the chosen file would be written.
#[cfg(test)]
impl Form {
    pub(super) fn destination(&self) -> Option<&std::path::Path> {
        self.target.as_ref().map(|target| target.path.as_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_name_chooses_the_format_and_an_existing_file_is_never_a_destination() {
        let dir = tempfile::tempdir().unwrap();
        for (name, kind) in [
            ("Lab.ova", Kind::Ova),
            ("Lab.OVF", Kind::LooseOvf),
            ("Lab.vdi", Kind::Disk),
            ("Lab.vhd", Kind::Disk),
            ("Lab.Vmdk", Kind::Disk),
        ] {
            let target = Target::choose(dir.path().join(name)).unwrap();
            assert_eq!(target.kind, kind, "{name}");
            // A loose appliance is a folder named without the ending. Every other format keeps the name.
            let written = if kind == Kind::LooseOvf { "Lab" } else { name };
            assert_eq!(target.path, dir.path().join(written));
        }
        std::fs::create_dir(dir.path().join("Folder")).unwrap();
        assert!(Target::choose(dir.path().join("Folder.ovf")).unwrap_err().contains("already exists"));
        for name in ["Lab", "Lab.qcow2", "Lab.ova.txt"] {
            assert!(Target::choose(dir.path().join(name)).unwrap_err().contains(".ova"), "{name}");
        }
        let taken = dir.path().join("Taken.ova");
        std::fs::write(&taken, b"kept").unwrap();
        let mut form = Form::default();
        form.chosen(dir.path().join("New.vdi"));
        assert!(form.destination().is_some() && form.error.is_empty());
        // A refused choice also drops the earlier one, so Export cannot write somewhere no longer shown.
        form.chosen(taken.clone());
        assert!(form.destination().is_none() && form.error.contains("already exists"), "{}", form.error);
        assert_eq!(std::fs::read(&taken).unwrap(), b"kept");
    }

    #[test]
    fn the_suggested_file_name_has_no_path_separators() {
        for name in ["Lab", "a/b\\c:d", "..", ""] {
            let file = suggested(name);
            assert!(file.ends_with(".ova") && file.len() > 4, "{file}");
            assert_eq!(std::path::Path::new(&file).file_name().and_then(|f| f.to_str()), Some(file.as_str()), "{name}");
        }
    }
}
