use boxcraft_io::{Error, inspect, load, save};
use boxcraft_model::{
    Architecture, Clipboard, Definition, DisplayAdapter, Firmware, Forward, Library, Machine, MachineId, Network,
    Transport,
};
use proptest::collection::vec;
use proptest::prelude::{Strategy, any, prop_assert, prop_assert_eq, prop_oneof, proptest};
use std::collections::BTreeSet;
use std::fs;

const SAFE_NAME: &str = "[a-zA-Z0-9][a-zA-Z0-9 ._-]{0,30}[a-zA-Z0-9]";

fn valid_definition(name: String) -> impl Strategy<Value = Definition> {
    (
        prop_oneof![
            proptest::strategy::Just(Architecture::Native),
            proptest::strategy::Just(Architecture::X86_64),
            proptest::strategy::Just(Architecture::Aarch64),
        ],
        1_u16..=8,
        256_u32..=8192,
        1_u32..=64,
        prop_oneof![
            proptest::strategy::Just(Firmware::Auto),
            proptest::strategy::Just(Firmware::Bios),
            proptest::strategy::Just(Firmware::Uefi),
        ],
        prop_oneof![
            proptest::strategy::Just(DisplayAdapter::Auto),
            proptest::strategy::Just(DisplayAdapter::Vga),
            proptest::strategy::Just(DisplayAdapter::Virtio),
        ],
        prop_oneof![
            proptest::strategy::Just(Network::Disconnected),
            proptest::strategy::Just(Network::Nat),
            proptest::strategy::Just(Network::HostOnly),
            proptest::strategy::Just(Network::Internal),
        ],
        (any::<bool>(), any::<bool>(), any::<bool>()),
        (any::<bool>(), any::<bool>(), any::<bool>()),
    )
        .prop_map(
            move |(
                architecture,
                cpus,
                memory_mib,
                disk_gib,
                firmware,
                display,
                network,
                (sound, balloon, favorite),
                (to_guest, to_host, automatic),
            )| {
                let clipboard = Clipboard { to_guest, to_host, automatic };
                Definition {
                    name: name.clone(),
                    guest: "Debian".into(),
                    architecture,
                    cpus,
                    memory_mib,
                    disk_gib,
                    firmware,
                    display,
                    network,
                    sound,
                    balloon,
                    clipboard,
                    favorite,
                    ..Definition::default()
                }
            },
        )
}

fn valid_library() -> impl Strategy<Value = Library> {
    vec(SAFE_NAME, 0..=6).prop_flat_map(|raw_names| {
        let mut seen = BTreeSet::new();
        let unique: Vec<String> = raw_names.into_iter().filter(|n| seen.insert(n.to_lowercase())).collect();
        let defs: Vec<_> = unique.into_iter().map(valid_definition).collect();
        defs.prop_map(|configs| {
            let machines = configs
                .into_iter()
                .enumerate()
                .map(|(i, config)| Machine {
                    id: MachineId::from_u128((i as u128) + 100),
                    config,
                    disk: None,
                    forwards: vec![Forward { protocol: Transport::Tcp, host_port: 20000 + i as u16, guest_port: 22 }],
                    shares: Vec::new(),
                    data_disks: Vec::new(),
                    created: Some(1_700_000_000 + i as u64),
                })
                .collect();
            Library { machines }
        })
    })
}

proptest! {
    #![proptest_config(craft_testkit::prop::config(64))]

    #[test]
    fn library_save_and_load_round_trip_normalizes_and_detects_stale_conflicts(
        library in valid_library(),
        cut_pct in 1_usize..=99,
    ) {
        prop_assert!(library.validate().is_ok());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");

        // Save from empty default library, then load back and compare normalized state.
        let empty = Library::default();
        save(&path, &empty, &library).unwrap();
        let loaded = load(&path).unwrap();

        let mut expected = library;
        for machine in &mut expected.machines {
            machine.config.clipboard = machine.config.clipboard.normalized();
        }
        prop_assert_eq!(loaded.clone(), expected);

        // Saving again with a stale `previous` (if non-empty) must return Conflict and leave disk intact.
        if !loaded.machines.is_empty() {
            let before = fs::read(&path).unwrap();
            let err = save(&path, &empty, &empty).unwrap_err();
            prop_assert!(matches!(err, Error::Conflict), "{err:?}");
            prop_assert_eq!(fs::read(&path).unwrap(), before);
        }

        // Any proper truncated prefix of the saved JSON fails cleanly without panicking.
        let full = fs::read(&path).unwrap();
        let cut = (full.len() * cut_pct / 100).clamp(1, full.len() - 1);
        let broken = dir.path().join("truncated.json");
        fs::write(&broken, &full[..cut]).unwrap();
        prop_assert!(load(&broken).is_err());
    }

    #[test]
    fn arbitrary_bytes_never_panic_library_load_or_appliance_inspect(
        ext in prop_oneof![
            proptest::strategy::Just("ovf"),
            proptest::strategy::Just("ova"),
            proptest::strategy::Just("vbox"),
            proptest::strategy::Just("vmx"),
            proptest::strategy::Just("vdi"),
            proptest::strategy::Just("vhd"),
            proptest::strategy::Just("vmdk"),
        ],
        bytes in vec(any::<u8>(), 0..=4096),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let lib_path = dir.path().join("fuzz.json");
        fs::write(&lib_path, &bytes).unwrap();
        let _ = load(&lib_path);

        let app_path = dir.path().join(format!("sample.{ext}"));
        fs::write(&app_path, &bytes).unwrap();
        let _ = inspect(&app_path);
        // Inspecting an untrusted file must never create extra files beside it.
        prop_assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
