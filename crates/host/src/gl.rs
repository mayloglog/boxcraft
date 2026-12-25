//! 3D displays for QEMU guests on a Linux host: VirtIO graphics whose OpenGL, and with Venus Vulkan, run on a
//! host GPU through virglrenderer. QEMU draws offscreen on a render node (egl-headless) and the picture reaches
//! BoxCraft's console over the same private VNC socket as a 2D guest's. Every probe here only reads: QEMU is
//! asked for its help text, and /dev/dri and sysfs are listed.
use boxcraft_model::{Architecture, Definition, DisplayAdapter};
use serde::Serialize;
use std::path::Path;

/// Said with every 3D report until a 3D guest has run on real hardware.
pub const NOT_CHECKED_ON_HARDWARE: &str = "3D displays have not yet been checked on physical GPU hardware. They follow QEMU's and Mesa's published documentation.";

/// A GPU render node and the card behind it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RenderNode {
    /// Such as /dev/dri/renderD128.
    pub path: String,
    pub pci: Option<String>,
    pub driver: Option<String>,
    pub name: Option<String>,
    /// The card the host's own screen started on.
    pub boot_display: bool,
    /// Whether BoxCraft could open the node for reading and writing, as QEMU will.
    pub accessible: bool,
}

/// What QEMU's help text lists for 3D. A device or display that is a loadable module is listed only when the
/// module is installed and loads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct QemuGl {
    /// The VirtIO 3D adapter with a VGA mode, for x86 guests: virtio-vga-gl.
    pub vga_gl: bool,
    /// The plain PCI one, for Arm64 guests: virtio-gpu-gl-pci.
    pub pci_gl: bool,
    pub egl_headless: bool,
    /// Properties of the 3D adapter: shared host memory (blob, hostmem) and Vulkan (venus).
    pub blob: bool,
    pub hostmem: bool,
    pub venus: bool,
}

/// Whether a 3D display can start on this host, and why not.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Readiness3d {
    /// False on hosts where BoxCraft has no 3D path at all. `opengl` then says why.
    pub supported: bool,
    /// None when an OpenGL 3D display can start, otherwise why it cannot.
    pub opengl: Option<String>,
    /// None when a Vulkan 3D display can start, otherwise why it cannot.
    pub vulkan: Option<String>,
    /// What to install, when a package would help.
    pub install: Option<String>,
    /// The command in `install`, to copy, when BoxCraft knows it for this distribution.
    pub install_command: Option<String>,
    pub qemu: Option<String>,
    /// The QEMU is the one that ships with BoxCraft.
    pub bundled: bool,
    pub capabilities: QemuGl,
    /// The host kernel release, such as 6.13.2.
    pub kernel: Option<String>,
    /// Guest OpenGL above 4.3 needs blob resources, which need host kernel 6.13.
    pub blob: bool,
    pub render_nodes: Vec<RenderNode>,
    /// The node a machine without its own choice draws with.
    pub default_node: Option<String>,
    pub note: &'static str,
}

/// The arguments that give one guest a 3D display, and what to call it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlArgs {
    pub device: String,
    pub display: String,
    /// A shareable memory backend for the guest's memory, which blob resources need, and its ID.
    pub memory: Option<String>,
    pub renderer: String,
}

/// The memory backend ID the machine option names.
pub(crate) const MEMORY_ID: &str = "boxcraft-ram";

/// The guest's host-visible window for blob resources. It is address space, not memory taken from the host.
const HOSTMEM: &str = "4G";

/// The device names QEMU lists in `-device help`: `name "virtio-vga-gl", bus PCI, ...`.
pub(crate) fn parse_devices(help: &str) -> (bool, bool) {
    let listed = |device: &str| help.lines().any(|l| l.trim_start().starts_with(&format!("name \"{device}\"")));
    (listed("virtio-vga-gl"), listed("virtio-gpu-gl-pci"))
}

/// `-display help` lists one backend per line under a heading.
pub(crate) fn parse_displays(help: &str) -> bool {
    help.lines().any(|l| l.trim() == "egl-headless")
}

/// `-device virtio-vga-gl,help` lists one property per line, such as `  venus=<bool> - on/off (default: false)`.
pub(crate) fn parse_properties(help: &str) -> (bool, bool, bool) {
    let has = |name: &str| help.lines().any(|l| l.trim_start().starts_with(&format!("{name}=")));
    (has("blob"), has("hostmem"), has("venus"))
}

/// Major and minor of a kernel release such as 6.13.2-arch1-1.
fn kernel_at_least(release: &str, major: u32, minor: u32) -> bool {
    let mut parts = release.split(['.', '-']).map(|p| p.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(a), Some(b)) => (a, b) >= (major, minor),
        _ => false,
    }
}

/// The render nodes under `root`/dev/dri, lowest number first, with the card each belongs to.
pub(crate) fn render_nodes(root: &Path) -> Vec<RenderNode> {
    use crate::devices::{link, pci_ids, pci_name, read};
    let names = pci_ids(root);
    let mut found: Vec<(u32, String)> = std::fs::read_dir(root.join("dev/dri"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            Some((name.strip_prefix("renderD")?.parse().ok()?, name))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|(_, node)| {
            let pci = link(&root.join("sys/class/drm").join(&node), "device");
            let card = pci.as_ref().map(|a| root.join("sys/bus/pci/devices").join(a));
            let field = |key: &str| card.as_ref().map(|c| read(c, key)).unwrap_or_default();
            let device = root.join("dev/dri").join(&node);
            RenderNode {
                path: format!("/dev/dri/{node}"),
                name: pci_name(&names, &field("vendor"), &field("device")),
                driver: card.as_ref().and_then(|c| link(c, "driver")),
                boot_display: field("boot_vga") == "1",
                // Opening a render node only makes a drawing context, which closing ends. It honours access
                // lists that the owner, group and mode alone would not show.
                accessible: std::fs::OpenOptions::new().read(true).write(true).open(&device).is_ok(),
                pci,
            }
        })
        .collect()
}

/// The node a machine without a choice uses: the host's boot GPU when it can be opened, else the first that can.
fn default_node(nodes: &[RenderNode]) -> Option<String> {
    let open = || nodes.iter().filter(|n| n.accessible);
    open().find(|n| n.boot_display).or_else(|| open().next()).map(|n| n.path.clone())
}

/// What to install for QEMU's 3D modules by distribution family: the command, and the sentence that says it.
/// Names not checked against that distribution's package list are said to be unchecked.
pub(crate) fn install_hint(family: &str) -> (Option<&'static str>, String) {
    let command = match family {
        "arch" => {
            Some("sudo pacman -S qemu-hw-display-virtio-vga-gl qemu-hw-display-virtio-gpu-gl qemu-ui-egl-headless")
        }
        "fedora" => Some(
            "sudo dnf install qemu-device-display-virtio-gpu-gl qemu-device-display-virtio-vga-gl qemu-ui-egl-headless",
        ),
        "debian" => Some("sudo apt install qemu-system-modules-opengl"),
        _ => None,
    };
    let caveat = match family {
        "fedora" => " Only qemu-device-display-virtio-gpu-gl has been checked against Fedora's package list.",
        "debian" => " Whether that package holds every module BoxCraft uses has not been checked.",
        _ => "",
    };
    let text = match command {
        Some(command) => format!("Install QEMU's 3D modules: {command}.{caveat}"),
        None => "Install your distribution's QEMU modules for virtio-vga-gl and the egl-headless display, with virglrenderer.".to_owned(),
    };
    (command, text)
}

/// Decide from what was read. Pure, so tests can give any host.
pub(crate) struct Facts {
    pub linux: bool,
    pub os: &'static str,
    pub sandboxed: bool,
    pub qemu: Option<(String, bool)>,
    /// None when QEMU could not be asked.
    pub capabilities: Option<QemuGl>,
    pub family: &'static str,
    pub kernel: Option<String>,
    pub nodes: Vec<RenderNode>,
}

pub(crate) fn evaluate(facts: Facts) -> Readiness3d {
    let mut report = Readiness3d {
        supported: facts.linux,
        qemu: facts.qemu.as_ref().map(|(path, _)| path.clone()),
        bundled: facts.qemu.as_ref().is_some_and(|(_, bundled)| *bundled),
        note: NOT_CHECKED_ON_HARDWARE,
        kernel: facts.kernel.clone(),
        default_node: default_node(&facts.nodes),
        render_nodes: facts.nodes,
        ..Default::default()
    };
    if !facts.linux {
        let why = match facts.os {
            "macos" => {
                "3D displays need a Linux host. QEMU on macOS has no offscreen OpenGL display for BoxCraft's console, and Homebrew's QEMU has no 3D VirtIO adapter."
            }
            "windows" => "3D displays need a Linux host. QEMU for Windows has no OpenGL display.",
            _ => "3D displays need a Linux x86-64 host.",
        };
        report.opengl = Some(why.into());
        report.vulkan = Some(why.into());
        return report;
    }
    let caps = facts.capabilities.clone().unwrap_or_default();
    report.capabilities = caps.clone();
    let blob_kernel = facts.kernel.as_deref().is_some_and(|k| kernel_at_least(k, 6, 13));
    report.blob = caps.blob && caps.hostmem && blob_kernel;
    let opengl = match (&facts.qemu, &facts.capabilities) {
        (None, _) => Some("QEMU was not found. Install qemu-system-x86_64.".to_owned()),
        (Some((path, _)), None) => Some(format!("{path} did not answer when asked for its devices.")),
        (Some((path, bundled)), Some(caps)) if !(caps.vga_gl && caps.egl_headless) => {
            let missing: Vec<_> =
                [(caps.vga_gl, "the virtio-vga-gl adapter"), (caps.egl_headless, "the egl-headless display")]
                    .iter()
                    .filter(|(present, _)| !present)
                    .map(|(_, what)| *what)
                    .collect();
            if *bundled {
                report.install = None;
                Some(format!(
                    "The QEMU that ships with BoxCraft ({path}) is built without 3D support: it lacks {}. {}",
                    missing.join(" and "),
                    if facts.sandboxed {
                        "The Flatpak cannot use the system's QEMU, so 3D is unavailable in it."
                    } else {
                        "A BoxCraft package whose QEMU has 3D is not available yet."
                    }
                ))
            } else {
                let (command, text) = install_hint(facts.family);
                report.install = Some(text);
                report.install_command = command.map(str::to_owned);
                Some(format!("QEMU at {path} lacks {}.", missing.join(" and ")))
            }
        }
        _ if report.render_nodes.is_empty() => Some(
            boxcraft_i18n::tr(
                "This computer has no GPU render node in /dev/dri. 3D needs a GPU with a Linux graphics driver.",
            )
            .to_owned(),
        ),
        _ if report.default_node.is_none() => Some(boxcraft_i18n::tf!(
            "BoxCraft cannot open any render node ({}). Join the group that owns them, usually render: sudo usermod -aG render \"$USER\", then log out and in.",
            "BoxCraft 无法打开任何渲染节点（{}）。请加入拥有这些节点的用户组，通常为 render：sudo usermod -aG render \"$USER\"，然后注销并重新登录。",
            report.render_nodes.iter().map(|n| n.path.as_str()).collect::<Vec<_>>().join(", ")
        )),
        _ => None,
    };
    report.vulkan = match &opengl {
        Some(why) => Some(why.clone()),
        None if !caps.venus => Some(
            "This QEMU has no Vulkan (Venus) support for its 3D adapter. It needs QEMU 9.2 or later built with virglrenderer 1.0 or later.".to_owned(),
        ),
        None if !(caps.blob && caps.hostmem) => {
            Some("This QEMU's 3D adapter has no shared host memory (blob and hostmem), which Vulkan needs.".to_owned())
        }
        None if !blob_kernel => Some(format!(
            "Vulkan needs host kernel 6.13 or later to share GPU memory with the guest. This one is {}.",
            facts.kernel.as_deref().unwrap_or("unknown")
        )),
        None => None,
    };
    report.supported = true;
    report.opengl = opengl;
    report
}

/// The QEMU arguments for a 3D machine, or why it cannot start. None for a 2D display.
pub(crate) fn args(config: &Definition, ready: &Readiness3d) -> Result<Option<GlArgs>, String> {
    let vulkan = match config.display {
        DisplayAdapter::Virgl => false,
        DisplayAdapter::Venus => true,
        _ => return Ok(None),
    };
    let refusal = |why: &str| {
        let mut text = format!("{} cannot start here: {why}", config.display.label());
        if let Some(install) = &ready.install {
            text.push(' ');
            text.push_str(install);
        }
        text.push_str(" Choose VirtIO in Settings → Display, or edit --display virtio, to start it without 3D.");
        text
    };
    if let Some(why) = if vulkan { &ready.vulkan } else { &ready.opengl } {
        return Err(refusal(why));
    }
    let node = match &config.render_node {
        Some(chosen) => {
            let node = ready.render_nodes.iter().find(|n| n.path == *chosen).ok_or_else(|| {
                refusal(&format!(
                    "the chosen render node {chosen} is not on this computer. Choose another, or Automatic."
                ))
            })?;
            if !node.accessible {
                return Err(refusal(&format!(
                    "BoxCraft cannot open {chosen}. Join the group that owns it, usually render: sudo usermod -aG render \"$USER\", then log out and in."
                )));
            }
            node
        }
        None => ready
            .default_node
            .as_ref()
            .and_then(|path| ready.render_nodes.iter().find(|n| n.path == *path))
            .ok_or_else(|| refusal("no render node can be opened."))?,
    };
    let arm = config.architecture.resolved() == Architecture::Aarch64;
    if arm && !ready.capabilities.pci_gl {
        return Err(refusal("this QEMU has no virtio-gpu-gl-pci adapter for an Arm64 guest."));
    }
    let mut device = String::from(if arm { "virtio-gpu-gl-pci" } else { "virtio-vga-gl" });
    // Vulkan always shares host memory with the guest. OpenGL does when the host allows it, which lifts the
    // guest's OpenGL from 4.3 to 4.6.
    let blob = vulkan || ready.blob;
    if blob {
        device.push_str(&format!(",blob=true,hostmem={HOSTMEM}"));
    }
    if vulkan {
        device.push_str(",venus=true");
    }
    // Shared buffers come from the guest's memory, so it is a shareable memfd, as Mesa's Venus guide shows.
    let memory = blob.then(|| format!("memory-backend-memfd,id={MEMORY_ID},size={}M,share=on", config.memory_mib));
    let card = match (&node.name, &node.driver) {
        (Some(name), Some(driver)) => format!(", {name} ({driver})"),
        (Some(name), None) => format!(", {name}"),
        (None, Some(driver)) => format!(", {driver}"),
        (None, None) => String::new(),
    };
    let api = match (vulkan, blob) {
        (true, _) => "OpenGL 4.6 and Vulkan",
        (false, true) => "OpenGL up to 4.6",
        (false, false) => "OpenGL up to 4.3",
    };
    Ok(Some(GlArgs {
        device,
        // The node path is checked by the model to be /dev/dri/renderD and digits, so it holds no comma.
        display: format!("egl-headless,rendernode={}", node.path),
        memory,
        renderer: format!("{api} on {}{card}", node.path),
    }))
}

/// The cached report, filled at the first ask. A report that refuses is read again before it is trusted.
static CACHE: std::sync::Mutex<Option<Readiness3d>> = std::sync::Mutex::new(None);

/// Whether a 3D display can start on this host. `fresh` reads everything again instead of the cached answer.
pub fn readiness_3d(fresh: bool) -> Readiness3d {
    let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match &*cache {
        Some(report) if !fresh => report.clone(),
        _ => {
            let report = probe();
            *cache = Some(report.clone());
            report
        }
    }
}

/// What a 3D machine would draw with on this host, or why it would not start.
pub fn renderer(config: &Definition) -> Option<Result<String, String>> {
    config.display.is_3d().then(|| Ok(args(config, &readiness_3d(false))?.map(|a| a.renderer).unwrap_or_default()))
}

/// The arguments for a launch, read again when the cached answer refuses, so a module installed since is seen.
#[cfg(qemu_host)]
pub(crate) fn launch_args(config: &Definition) -> Result<Option<GlArgs>, String> {
    if !config.display.is_3d() {
        return Ok(None);
    }
    args(config, &readiness_3d(false)).or_else(|_| args(config, &readiness_3d(true)))
}

fn probe() -> Readiness3d {
    let linux = cfg!(all(target_os = "linux", target_arch = "x86_64"));
    let root = Path::new("/");
    let mut facts = Facts {
        linux,
        os: std::env::consts::OS,
        sandboxed: boxcraft_model::tools::sandboxed(),
        qemu: None,
        capabilities: None,
        family: crate::devices::distribution(root).0,
        kernel: None,
        nodes: Vec::new(),
    };
    if linux {
        use boxcraft_model::tools::{self, Origin, Tool};
        facts.kernel = Some(crate::devices::read(&root.join("proc/sys/kernel"), "osrelease")).filter(|k| !k.is_empty());
        facts.nodes = render_nodes(root);
        if let Some(found) = tools::find(Tool::QemuX86_64) {
            let ask = |args: &[&str]| {
                let out = std::process::Command::new(&found.path)
                    .args(args)
                    .stdin(std::process::Stdio::null())
                    .output()
                    .ok()?;
                Some(String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned())
            };
            facts.capabilities = ask(&["-device", "help"]).map(|devices| {
                let (vga_gl, pci_gl) = parse_devices(&devices);
                let egl_headless = ask(&["-display", "help"]).is_some_and(|d| parse_displays(&d));
                let (blob, hostmem, venus) = if vga_gl {
                    ask(&["-device", "virtio-vga-gl,help"]).map_or((false, false, false), |p| parse_properties(&p))
                } else {
                    (false, false, false)
                };
                QemuGl { vga_gl, pci_gl, egl_headless, blob, hostmem, venus }
            });
            facts.qemu = Some((found.path.display().to_string(), found.origin == Origin::Bundled));
        }
    }
    evaluate(facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = "Display devices:\nname \"VGA\", bus PCI\nname \"virtio-gpu-gl-pci\", bus PCI, alias \"virtio-gpu-gl\"\nname \"virtio-vga\", bus PCI\nname \"virtio-vga-gl\", bus PCI\n";
    const DISPLAYS: &str = "Available display backend types:\nnone\negl-headless\ndbus\n";
    const PROPERTIES: &str = "virtio-vga-gl options:\n  blob=<bool>            - on/off (default: false)\n  hostmem=<size>         - (default: 0)\n  venus=<bool>           - on/off (default: false)\n";

    fn node(path: &str, accessible: bool, boot_display: bool) -> RenderNode {
        RenderNode {
            path: path.into(),
            pci: Some("0000:00:02.0".into()),
            driver: Some("i915".into()),
            name: Some("Intel Graphics".into()),
            boot_display,
            accessible,
        }
    }

    fn facts(devices: &str, displays: &str, properties: &str, kernel: &str) -> Facts {
        let (vga_gl, pci_gl) = parse_devices(devices);
        let (blob, hostmem, venus) = parse_properties(properties);
        Facts {
            linux: true,
            os: "linux",
            sandboxed: false,
            qemu: Some(("/usr/bin/qemu-system-x86_64".into(), false)),
            capabilities: Some(QemuGl { vga_gl, pci_gl, egl_headless: parse_displays(displays), blob, hostmem, venus }),
            family: "fedora",
            kernel: Some(kernel.into()),
            nodes: vec![node("/dev/dri/renderD128", true, false), node("/dev/dri/renderD129", true, true)],
        }
    }

    fn gl(display: DisplayAdapter) -> Definition {
        Definition { display, memory_mib: 4096, architecture: Architecture::X86_64, ..Default::default() }
    }

    #[test]
    fn help_text_is_read_for_the_3d_adapter_the_offscreen_display_and_their_options() {
        assert_eq!(parse_devices(DEVICES), (true, true));
        // virtio-vga is listed, virtio-vga-gl is not: a prefix is not a match.
        assert_eq!(parse_devices("name \"virtio-vga\", bus PCI\nname \"virtio-vga-glx\"\n"), (false, false));
        assert!(parse_displays(DISPLAYS) && !parse_displays("Available display backend types:\nnone\n"));
        assert_eq!(parse_properties(PROPERTIES), (true, true, true));
        assert_eq!(parse_properties("virtio-vga-gl options:\n  max_outputs=<uint32>\n"), (false, false, false));
    }

    #[test]
    fn a_capable_host_gets_the_gl_adapter_an_offscreen_display_and_shared_memory_only_where_it_works() {
        let ready = evaluate(facts(DEVICES, DISPLAYS, PROPERTIES, "6.13.2-arch1-1"));
        assert_eq!((ready.opengl.as_deref(), ready.vulkan.as_deref()), (None, None));
        // The boot GPU's node is the default, though another comes first.
        assert_eq!(ready.default_node.as_deref(), Some("/dev/dri/renderD129"));
        let vulkan = args(&gl(DisplayAdapter::Venus), &ready).unwrap().unwrap();
        assert!(vulkan.device.starts_with("virtio-vga-gl,") && vulkan.device.contains("venus=true"));
        assert!(vulkan.device.contains("blob=true") && vulkan.device.contains("hostmem="));
        assert_eq!(vulkan.display, "egl-headless,rendernode=/dev/dri/renderD129");
        let memory = vulkan.memory.unwrap();
        assert!(
            memory.starts_with("memory-backend-memfd,") && memory.contains("size=4096M") && memory.contains(MEMORY_ID)
        );
        assert!(vulkan.renderer.contains("Vulkan") && vulkan.renderer.contains("renderD129"));

        // An older kernel: OpenGL without shared memory, and Vulkan refused with the kernel named.
        let old = evaluate(facts(DEVICES, DISPLAYS, PROPERTIES, "6.8.0-45-generic"));
        let opengl = args(&gl(DisplayAdapter::Virgl), &old).unwrap().unwrap();
        assert!(!opengl.device.contains("blob") && !opengl.device.contains("venus") && opengl.memory.is_none());
        assert!(opengl.renderer.contains("4.3"));
        let refused = args(&gl(DisplayAdapter::Venus), &old).unwrap_err();
        assert!(refused.contains("6.13") && refused.contains("6.8.0"), "{refused}");

        // A chosen node wins, and an Arm64 guest gets the adapter without VGA.
        let chosen = Definition {
            render_node: Some("/dev/dri/renderD128".into()),
            architecture: Architecture::Aarch64,
            ..gl(DisplayAdapter::Virgl)
        };
        let arm = args(&chosen, &ready).unwrap().unwrap();
        assert!(arm.device.starts_with("virtio-gpu-gl-pci") && arm.display.ends_with("renderD128"));
        // A 2D display has no 3D arguments.
        assert_eq!(args(&gl(DisplayAdapter::Virtio), &ready), Ok(None));
    }

    #[test]
    fn missing_pieces_refuse_with_the_reason_and_what_to_install() {
        // No GL adapter or offscreen display: a system QEMU names the packages, a bundled one says it lacks 3D.
        let without = evaluate(facts("name \"virtio-vga\", bus PCI\n", "none\n", "", "6.14"));
        let refused = args(&gl(DisplayAdapter::Virgl), &without).unwrap_err();
        assert!(refused.contains("virtio-vga-gl") && refused.contains("egl-headless"), "{refused}");
        assert!(refused.contains("dnf install") && refused.contains("Choose VirtIO"), "{refused}");
        let bundled = evaluate(Facts {
            qemu: Some(("/opt/boxcraft/qemu/bin/qemu-system-x86_64".into(), true)),
            sandboxed: true,
            ..facts(DEVICES, "none\n", PROPERTIES, "6.14")
        });
        let refused = args(&gl(DisplayAdapter::Virgl), &bundled).unwrap_err();
        assert!(refused.contains("ships with BoxCraft") && refused.contains("Flatpak") && !refused.contains("dnf"));

        // QEMU without Venus: OpenGL starts, Vulkan does not.
        let no_venus = evaluate(facts(DEVICES, DISPLAYS, "  blob=<bool>\n  hostmem=<size>\n", "6.14"));
        assert!(args(&gl(DisplayAdapter::Virgl), &no_venus).is_ok());
        assert!(args(&gl(DisplayAdapter::Venus), &no_venus).unwrap_err().contains("Venus"));

        // No render node, one that cannot be opened, or a chosen one that is not there.
        let none = evaluate(Facts { nodes: Vec::new(), ..facts(DEVICES, DISPLAYS, PROPERTIES, "6.14") });
        assert!(args(&gl(DisplayAdapter::Virgl), &none).unwrap_err().contains("no GPU render node"));
        let closed = evaluate(Facts {
            nodes: vec![node("/dev/dri/renderD128", false, true)],
            ..facts(DEVICES, DISPLAYS, PROPERTIES, "6.14")
        });
        assert!(args(&gl(DisplayAdapter::Virgl), &closed).unwrap_err().contains("usermod -aG render"));
        let ready = evaluate(facts(DEVICES, DISPLAYS, PROPERTIES, "6.14"));
        let gone = Definition { render_node: Some("/dev/dri/renderD140".into()), ..gl(DisplayAdapter::Virgl) };
        assert!(args(&gone, &ready).unwrap_err().contains("renderD140"));
    }

    #[test]
    fn other_hosts_refuse_3d_with_their_own_reason() {
        for (os, says) in [("macos", "Homebrew"), ("windows", "QEMU for Windows")] {
            let report = evaluate(Facts { linux: false, os, ..facts(DEVICES, DISPLAYS, PROPERTIES, "6.14") });
            assert!(!report.supported);
            for display in [DisplayAdapter::Virgl, DisplayAdapter::Venus] {
                let refused = args(&gl(display), &report).unwrap_err();
                assert!(refused.contains("Linux host") && refused.contains(says), "{refused}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn render_nodes_name_their_card_and_whether_they_open() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let pci = root.join("sys/bus/pci/devices");
        for (node, address, vendor, device, driver, boot) in [
            ("renderD129", "0000:03:00.0", "0x1002", "0x73bf", "amdgpu", "0"),
            ("renderD128", "0000:00:02.0", "0x8086", "0x9bc5", "i915", "1"),
        ] {
            let card = pci.join(address);
            std::fs::create_dir_all(&card).unwrap();
            std::fs::write(card.join("vendor"), vendor).unwrap();
            std::fs::write(card.join("device"), device).unwrap();
            std::fs::write(card.join("boot_vga"), boot).unwrap();
            std::fs::create_dir_all(root.join("sys/bus/pci/drivers").join(driver)).unwrap();
            symlink(root.join("sys/bus/pci/drivers").join(driver), card.join("driver")).unwrap();
            let class = root.join("sys/class/drm").join(node);
            std::fs::create_dir_all(&class).unwrap();
            symlink(&card, class.join("device")).unwrap();
            std::fs::create_dir_all(root.join("dev/dri")).unwrap();
            std::fs::write(root.join("dev/dri").join(node), "").unwrap();
        }
        std::fs::write(root.join("dev/dri/card0"), "").unwrap();
        std::fs::create_dir_all(root.join("usr/share/hwdata")).unwrap();
        std::fs::write(
            root.join("usr/share/hwdata/pci.ids"),
            "1002  AMD\n\t73bf  Navi 21\n8086  Intel\n\t9bc5  UHD 630\n",
        )
        .unwrap();
        let nodes = render_nodes(root);
        let paths: Vec<_> = nodes.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(paths, ["/dev/dri/renderD128", "/dev/dri/renderD129"], "lowest first, card nodes left out");
        assert_eq!((nodes[0].driver.as_deref(), nodes[0].name.as_deref()), (Some("i915"), Some("Intel UHD 630")));
        assert!(nodes[0].boot_display && !nodes[1].boot_display && nodes.iter().all(|n| n.accessible));
        assert_eq!(default_node(&nodes).as_deref(), Some("/dev/dri/renderD128"));
        // A node that cannot be opened is never the default.
        std::fs::set_permissions(root.join("dev/dri/renderD128"), std::fs::Permissions::from_mode(0o400)).unwrap();
        let nodes = render_nodes(root);
        if !nodes[0].accessible {
            assert_eq!(default_node(&nodes).as_deref(), Some("/dev/dri/renderD129"));
        }
    }
}
