//! Install hints, and what a running guest's agent answered. The text comes from the engine so the CLI says the same thing.
use super::*;
use boxcraft_engine::{GUEST_PACKAGES, GUEST_TOOLS_SCOPE, NO_GUEST_AGENT, guest_tools};

fn format_agent_status(info: &boxcraft_engine::GuestInfo) -> String {
    match info.agent_version.as_deref() {
        Some(version) => boxcraft_i18n::tf!("Detected (v{version})", "已检测到（v{version}）", version),
        None => boxcraft_i18n::tr("Detected").to_owned(),
    }
}

fn format_agent_capabilities(caps: boxcraft_engine::GuestAgentCapabilities) -> String {
    let entries = [
        (caps.file_transfer, boxcraft_i18n::tr("Files")),
        (caps.exec, boxcraft_i18n::tr("Commands")),
        (caps.time_sync, boxcraft_i18n::tr("Time sync")),
        (caps.shutdown, boxcraft_i18n::tr("Shutdown")),
    ];
    let enabled: Vec<_> = entries.iter().filter(|(on, _)| *on).map(|(_, label)| *label).collect();
    let disabled: Vec<_> = entries.iter().filter(|(on, _)| !*on).map(|(_, label)| *label).collect();
    let separator = boxcraft_i18n::tr(", ");
    match (enabled.is_empty(), disabled.is_empty()) {
        (false, true) => enabled.join(separator),
        (false, false) => boxcraft_i18n::tf!(
            "{} — disabled in guest: {}",
            "{} — 在客户机中已禁用：{}",
            enabled.join(separator),
            disabled.join(separator)
        ),
        (true, false) => boxcraft_i18n::tf!(
            "None enabled — disabled in guest: {}",
            "均未启用 — 在客户机中已禁用：{}",
            disabled.join(separator)
        ),
        (true, true) => String::new(),
    }
}

/// The rows for a running guest. A session without an agent channel, or a busy channel, shows none.
fn agent_rows(agent: Option<&activity::Guest>) -> Vec<(&'static str, String)> {
    match agent {
        Some(Ok(info)) => [
            (boxcraft_i18n::tr("Guest agent"), format_agent_status(info)),
            (
                boxcraft_i18n::tr("Agent capabilities"),
                info.agent_capabilities.map(format_agent_capabilities).unwrap_or_default(),
            ),
            (boxcraft_i18n::tr("Reported OS"), info.os.clone()),
            (boxcraft_i18n::tr("Hostname"), info.hostname.clone()),
            (boxcraft_i18n::tr("IP addresses"), info.addresses.join(", ")),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect(),
        Some(Err(error)) if error == NO_GUEST_AGENT => {
            vec![(boxcraft_i18n::tr("Guest agent"), boxcraft_i18n::tr("Not answering").to_owned())]
        }
        _ => Vec::new(),
    }
}

pub(super) fn show(ui: &mut Ui, guest: &str, agent: Option<&activity::Guest>) {
    Divider::horizontal().show(ui);
    ui.horizontal(|ui| {
        Icon::new(IconId::new("cube").into()).show(ui);
        Text::new(boxcraft_i18n::tr("Guest tools")).role(TypeRole::Title).show(ui);
    });
    for (key, value) in agent_rows(agent) {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(118.);
                caption(ui, key);
            });
            Text::new(value).show(ui);
        });
    }
    for (name, purpose) in GUEST_PACKAGES {
        caption(ui, &format!("{name} {}.", boxcraft_i18n::tr_str(purpose)));
    }
    match guest_tools(guest) {
        Some(tools) => {
            Text::new(boxcraft_i18n::tf!("Install inside the {} guest:", "在 {} 客机中安装:", tools.family)).show(ui);
            SelectableText::new(boxcraft_i18n::tr("Guest tools commands"), tools.commands).mono().multiline().show(ui);
            if !tools.note.is_empty() {
                caption(ui, tools.note);
            }
            if action(ui, boxcraft_i18n::tr("Copy commands"), "copy", Variant::SECONDARY) {
                ui.ctx().copy_text(tools.commands.to_owned());
            }
        }
        None => caption(
            ui,
            &boxcraft_i18n::tf!(
                "No install commands for the guest OS \"{guest}\". Look for the packages above in the guest's package manager.",
                "客户机系统“{guest}”没有对应的安装命令，请在客户机的包管理器中查找上述软件包。",
                guest = guest
            ),
        ),
    }
    caption(ui, GUEST_TOOLS_SCOPE);
}

#[test]
fn only_a_silent_agent_is_called_not_answering() {
    let info = boxcraft_engine::GuestInfo {
        os: "Test 1".into(),
        hostname: String::new(),
        addresses: vec!["10.0.2.15".into()],
        ..Default::default()
    };
    assert_eq!(
        agent_rows(Some(&Ok(info))),
        [
            ("Guest agent", boxcraft_i18n::tr("Detected").to_owned()),
            (boxcraft_i18n::tr("Reported OS"), "Test 1".into()),
            (boxcraft_i18n::tr("IP addresses"), "10.0.2.15".into())
        ]
    );
    let versioned = boxcraft_engine::GuestInfo {
        os: "Rocky Linux 10".into(),
        hostname: "lab".into(),
        addresses: vec!["10.0.2.15".into()],
        agent_version: Some("9.1.0".into()),
        agent_capabilities: Some(boxcraft_engine::GuestAgentCapabilities {
            file_transfer: false,
            exec: false,
            time_sync: true,
            shutdown: true,
        }),
    };
    assert_eq!(
        agent_rows(Some(&Ok(versioned))),
        [
            ("Guest agent", "Detected (v9.1.0)".to_owned()),
            ("Agent capabilities", "Time sync, Shutdown — disabled in guest: Files, Commands".to_owned()),
            ("Reported OS", "Rocky Linux 10".into()),
            ("Hostname", "lab".into()),
            ("IP addresses", "10.0.2.15".into()),
        ]
    );
    assert_eq!(
        format_agent_capabilities(boxcraft_engine::GuestAgentCapabilities {
            file_transfer: true,
            exec: true,
            time_sync: true,
            shutdown: true,
        }),
        "Files, Commands, Time sync, Shutdown"
    );
    assert_eq!(
        format_agent_capabilities(boxcraft_engine::GuestAgentCapabilities::default()),
        "None enabled — disabled in guest: Files, Commands, Time sync, Shutdown"
    );
    assert_eq!(agent_rows(Some(&Err(NO_GUEST_AGENT.into()))), [("Guest agent", "Not answering".to_owned())]);
    assert!(agent_rows(Some(&Err("This session has no guest agent channel.".into()))).is_empty());
    assert!(agent_rows(None).is_empty());
}
