use craft_xtask::layers::{self, Class, Policy};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn main() -> Result {
    let root = craft_xtask::runner::root(Path::new(env!("CARGO_MANIFEST_DIR")))?;
    match std::env::args().nth(1).as_deref() {
        Some("parity") => parity(&std::fs::read_to_string(root.join("docs/FEATURES.md"))?),
        Some("layers") => check_layers(&root),
        Some("widgets") => widgets(&root, std::env::args().nth(2).as_deref()),
        _ => Err("Usage: cargo xtask <layers|parity|widgets [--write|--list]>".into()),
    }
}

/// The baseline of design-lint findings the desktop had when the check was added. A count may fall, never rise.
const DESIGN_BASELINE: &str = "design-lint.baseline.toml";

/// Keeps the desktop on the suite's shared widgets, with the suite's own checker (craft-design-lint).
///
/// `clippy.toml` must carry the suite's template, which makes `cargo clippy` refuse stock egui widgets, stock
/// tooltips and raw colour constructors. The sources named in `design-lint.toml` are then read for literal sizes,
/// named colour constants and style changes, and each file's count is held at its baseline. `--list` prints every
/// finding. `--write` merges the template into `clippy.toml` and records the counts again: use it after removing
/// findings, never to admit one.
fn widgets(root: &Path, option: Option<&str>) -> Result {
    use craft_design_lint::{Baseline, Config, check, check_clippy, write_clippy};
    let config = Config::load(&root.join("design-lint.toml"))?;
    let baseline = root.join(DESIGN_BASELINE);
    match option {
        Some("--write") => {
            write_clippy(root)?;
            let report = check(&config, root)?;
            std::fs::write(&baseline, Baseline::from_report(&report).to_toml())?;
            println!("Wrote clippy.toml and {DESIGN_BASELINE}: {}", report.summary_line());
            Ok(())
        }
        Some("--list") => {
            print!("{}", check(&config, root)?.render_with_table());
            Ok(())
        }
        Some(other) => Err(format!("Unknown option {other}. Usage: cargo xtask widgets [--write|--list]").into()),
        None => {
            check_clippy(root)?;
            let result = Baseline::load(&baseline)?.check(&check(&config, root)?);
            print!("{}", result.render());
            if result.exit_code() == 0 { Ok(()) } else { Err("Design-system findings above the baseline".into()) }
        }
    }
}

fn check_layers(root: &Path) -> Result {
    let policy = Policy {
        ui_crates: &["egui*", "eframe", "winit", "craft-ui*", "craft-dialogs"],
        ui_min_layer: 4,
        sideways: &[
            ("boxcraft-cli", "boxcraft-mcp"),
            ("boxcraft-cli", "boxcraft-provider"),
            ("boxcraft-model", "boxcraft-i18n"),
        ],
        ..Policy::new(&[
            ("boxcraft-model", Class::Layer(0)),
            ("boxcraft-i18n", Class::Layer(0)),
            ("boxcraft-remote", Class::Layer(1)),
            ("boxcraft-host", Class::Layer(1)),
            ("boxcraft-io", Class::Layer(1)),
            ("boxcraft-engine", Class::Layer(2)),
            ("boxcraft-mcp", Class::Layer(3)),
            ("boxcraft-cli", Class::Layer(3)),
            ("boxcraft-provider", Class::Layer(3)),
            ("boxcraft-server", Class::Layer(4)),
            ("boxcraft-ui-egui", Class::Layer(4)),
            ("boxcraft", Class::Layer(5)),
            ("boxcraft-web", Class::Layer(5)),
            ("xtask", Class::BuildTool),
        ])
    };
    let metadata = layers::cargo_metadata(root, layers::DEFAULT_METADATA_LIMIT)?;
    let packages = layers::from_metadata(&metadata)?;
    let violations = layers::check(&policy, &packages)?;
    if !violations.is_empty() {
        for violation in violations {
            eprintln!("{violation}");
        }
        return Err("Dependency layer violation".into());
    }
    println!("Checked {} workspace packages", packages.len());
    Ok(())
}

fn parity(markdown: &str) -> Result {
    let mut ids = BTreeSet::new();
    let mut counts = BTreeMap::new();
    let mut chapters = BTreeSet::new();
    for (index, line) in markdown.lines().enumerate() {
        if !line.starts_with('|') || line.starts_with("| ID ") || line.starts_with("| ---") {
            continue;
        }
        let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
        let [id, refs, behavior, stage, status] = cells.as_slice() else {
            return Err(format!("Malformed row on line {}", index + 1).into());
        };
        if id.is_empty()
            || !ids.insert(*id)
            || behavior.is_empty()
            || refs.is_empty()
            || !matches!(*stage, "M0" | "M1" | "M2" | "M3" | "M4")
            || !matches!(*status, "Working" | "Partial" | "Planned")
        {
            return Err(format!("Invalid or duplicate row on line {}", index + 1).into());
        }
        for reference in refs.split_whitespace() {
            if let Some(chapter) = reference.strip_prefix('W') {
                let chapter = chapter.parse::<usize>()?;
                if !(1..=19).contains(&chapter) {
                    return Err(format!("Unknown chapter {reference} in {id}").into());
                }
                chapters.insert(chapter);
            } else if !matches!(reference, "V" | "25" | "26a" | "26b" | "Craft") {
                return Err(format!("Unknown source {reference} in {id}").into());
            }
        }
        *counts.entry(*status).or_insert(0) += 1;
    }
    for chapter in 1..=19 {
        if !chapters.contains(&chapter) {
            return Err(format!("No reference to Workstation chapter {chapter}").into());
        }
    }
    println!("{} feature groups across {} Workstation chapters", ids.len(), chapters.len());
    for (status, count) in counts {
        println!("{status}  {count}");
    }
    Ok(())
}
