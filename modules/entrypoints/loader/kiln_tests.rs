// SPDX-License-Identifier: MIT
//! Kiln layer: tests of the loader paths that only a host-bundled runtime takes.
#![cfg(windows)]

use kfc::{
    container::{KFCFile, KFCWriter},
    reflection::TypeRegistry,
};
use std::{fs, path::Path, rc::Rc};

fn scratch() -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "shroudforge-kiln-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    root
}

/// A small, valid archive pair of one game version.
fn write_game(folder: &Path, stem: &str, game_version: &str) {
    for extension in ["kfc", "kfc_resources"] {
        fs::write(folder.join(format!("{stem}.{extension}")), []).unwrap();
    }
    KFCWriter::<Rc<KFCFile>, _>::new(folder, stem, Rc::new(TypeRegistry::default()), game_version)
        .unwrap()
        .finalize()
        .unwrap();
}

#[test]
fn a_game_update_gets_new_working_backups_without_an_updater() {
    let stem = "enshrouded_server";
    let root = scratch();
    let previous = root.join("previous");
    fs::create_dir(&previous).unwrap();
    write_game(&previous, stem, "game 1");
    write_game(&root, stem, "game 2");
    for extension in ["kfc", "kfc_resources"] {
        fs::copy(
            previous.join(format!("{stem}.{extension}")),
            root.join(format!("{stem}.{extension}.bak")),
        )
        .unwrap();
    }
    fs::write(root.join(format!("{stem}.kfc.bak.integrity")), "seal of the old pair").unwrap();
    let old_header = fs::read(root.join(format!("{stem}.kfc.bak"))).unwrap();
    let game = root.to_str().unwrap();
    let resources = root.join(format!("{stem}.kfc_resources"));
    assert!(shroudforge_api::working_baseline_is_incompatible(game, stem));

    // The steps of asset_preparation/apply_asset_mods.rs for an outdated baseline.
    crate::recycle_incompatible_game_asset_backups(&root, stem).unwrap();
    shroudforge_api::create_working_kfc_backup(game, stem).unwrap();
    assert!(shroudforge_api::backup_companion_file(resources.to_str().unwrap()));

    assert!(!shroudforge_api::working_baseline_is_incompatible(game, stem));
    for extension in ["kfc", "kfc_resources"] {
        assert_eq!(
            fs::read(root.join(format!("{stem}.{extension}.bak"))).unwrap(),
            fs::read(root.join(format!("{stem}.{extension}"))).unwrap(),
            "the new {extension} backup is the updated game's file"
        );
    }
    assert!(!root.join(format!("{stem}.kfc.bak.integrity")).exists());
    assert!(shroudforge_api::restore(game, stem), "the new pair restores");

    let kept = root.join("shroudforge/backups/outdated-working-baseline").join(stem);
    let generations: Vec<_> = fs::read_dir(&kept).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(generations.len(), 1);
    assert_eq!(fs::read(generations[0].join(format!("{stem}.kfc.bak"))).unwrap(), old_header);
    assert_eq!(fs::read_dir(&generations[0]).unwrap().count(), 3, "header, companion and seal");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn outdated_working_backups_are_replaced_without_an_updater() {
    let root = scratch();
    let backups = ["enshrouded_server.kfc.bak", "enshrouded_server.kfc_resources.bak"];
    for name in backups {
        fs::write(root.join(name), "the previous game version").unwrap();
    }

    // A host-bundled runtime: no Updater and no ShroudForge installation in the game folder.
    crate::recycle_incompatible_game_asset_backups(&root, "enshrouded_server").unwrap();
    for name in backups {
        assert!(!root.join(name).exists(), "{name} is still in the game folder");
    }
    let kept = root.join("shroudforge/backups/outdated-working-baseline/enshrouded_server");
    assert_eq!(fs::read_dir(&kept).unwrap().count(), 1, "one generation is kept");

    // KR-GDZD, KR-9ADC: a runtime library left without the Updater (Kiln Doctor's `set-aside-loader` moves only the
    // proxy DLLs next to the game) has no Updater to ask either: the next game update's pair is set aside, not refused.
    fs::write(root.join("shroudforge/shroudforge-runtime.dll"), "left behind").unwrap();
    for name in backups {
        fs::write(root.join(name), "the next game version").unwrap();
    }
    crate::recycle_incompatible_game_asset_backups(&root, "enshrouded_server").unwrap();
    for name in backups {
        assert!(!root.join(name).exists(), "{name} is still in the game folder");
    }
    let generations: Vec<_> = fs::read_dir(&kept).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(generations.len(), 1, "one generation is kept");
    for name in backups {
        assert_eq!(fs::read_to_string(generations[0].join(name)).unwrap(), "the next game version", "{name}");
    }
    assert!(root.join("shroudforge/shroudforge-runtime.dll").is_file(), "the runtime library is not touched");

    // An installed Updater keeps ShroudForge's own path (its recycle bin): nothing is set aside here.
    fs::write(root.join("shroudforge/shroudforge-updater.exe"), "installed").unwrap();
    for name in backups {
        fs::write(root.join(name), "the previous game version").unwrap();
    }
    assert!(
        shroudforge_game_assets::working_baseline::set_aside_without_updater(&root, "enshrouded_server").is_none()
    );
    for name in backups {
        assert!(root.join(name).exists(), "{name} was moved");
    }
    fs::remove_dir_all(root).unwrap();
}

/// Kiln 0.2.0-dev.33.18: an installed Updater whose post-install steps are still to run is not asked from inside the
/// game (loader-config's kiln_updater: since ShroudForge 1.8.5 those steps wait for the game to close, the game that
/// asks among them, and can move dinput8.dll, Kiln's loader, out of the game folder). The start runs the hosted
/// migration instead and says why in ShroudForge's log; once the Updater's queue names the installed release, the
/// Updater is asked again.
#[test]
fn an_updater_with_post_install_steps_to_run_is_not_asked_from_inside_the_game() {
    let root = scratch();
    fs::create_dir_all(root.join("shroudforge/updates")).unwrap();
    // not a program: a start that asks it fails to start it, so asking shows
    fs::write(root.join("shroudforge/shroudforge-updater.exe"), "not a program").unwrap();
    fs::write(
        root.join("shroudforge/state.json"),
        r#"{"schemaVersion":1,"updates":{"status":"installed","version":"1.8.5","build":"49872768295","installedAt":1766000000}}"#,
    )
    .unwrap();
    fs::write(
        root.join("shroudforge/updates/update-queue.json"),
        r#"{"schemaVersion":1,"items":[],"run":null,"lastAfterInstall":{"version":"1.8.4","build":"48349379134","installedAt":1765000000}}"#,
    )
    .unwrap();
    crate::run_post_install_migrations(&root).unwrap();
    let log = fs::read_to_string(shroudforge_loader_config::paths::current_log(&root)).unwrap_or_default();
    assert!(
        log.contains("ShroudForge's Updater has not finished installing ShroudForge 1.8.5 build 49872768295")
            && log.contains("Open ShroudForge's Updater once with the game closed"),
        "{log}"
    );
    assert!(!log.contains("post-install migration failed"), "{log}");

    // done: the queue names the installed release, and the Updater is asked (here it cannot start)
    fs::write(
        root.join("shroudforge/updates/update-queue.json"),
        r#"{"schemaVersion":1,"items":[],"run":null,"lastAfterInstall":{"version":"1.8.5","build":"49872768295","installedAt":1766000000}}"#,
    )
    .unwrap();
    let error = crate::run_post_install_migrations(&root).unwrap_err();
    assert!(error.contains("could not start the installed updater"), "{error}");
    fs::remove_dir_all(root).unwrap();
}

/// Kiln 0.2.0-dev.33.25 (KR-2QZ6): a host-bundled runtime never starts ShroudForge's Updater controller, also when a
/// standalone ShroudForge's Updater is installed in the game folder and its updates are on. That Updater is upstream's;
/// its due-check queues a standalone system update (`automatic.queueUpdates`), and installing that update puts
/// ShroudForge's own loader (1.8.5: `dbghelp.dll`) back beside Kiln's. Kiln updates the ShroudForge it bundles itself.
#[test]
fn a_host_bundled_runtime_never_starts_the_updaters_controller() {
    let root = scratch();
    fs::create_dir_all(root.join("shroudforge")).unwrap();
    // Not a program: any start of it fails with ERROR_BAD_EXE_FORMAT (193), so a start shows as that error and only a
    // function that never tries to run it can return Ok
    fs::write(root.join("shroudforge/shroudforge-updater.exe"), "not a program").unwrap();
    shroudforge_loader_config::config::update_loader(&root, |config| {
        config["modules"]["updates"]["enabled"] = serde_json::Value::Bool(true);
        Ok(())
    })
    .unwrap();

    // Control: upstream's start gets past its checks and asks Windows to run this very file
    let error = crate::start_updater_controller::start(&root).unwrap_err();
    assert!(error.contains("could not start updater controller"), "{error}");
    assert!(error.contains("shroudforge-updater.exe"), "{error}");
    assert!(error.contains("(os error 193)"), "{error}");

    // Kiln's runtime does not ask (Ok), and says so in ShroudForge's log
    crate::kiln_updater_controller(&root).unwrap();
    let log = fs::read_to_string(shroudforge_loader_config::paths::current_log(&root)).unwrap_or_default();
    assert!(log.contains("Kiln's ShroudForge does not start it"), "{log}");

    // and the start (shroudforge_prepare_startup) asks Kiln's function, not upstream's
    let source = include_str!("embedded.rs");
    assert!(source.contains("&& let Err(error) = kiln_updater_controller(&game)"));
    assert!(!source.contains("start_updater_controller::start(&game)"));
    fs::remove_dir_all(root).unwrap();
}
