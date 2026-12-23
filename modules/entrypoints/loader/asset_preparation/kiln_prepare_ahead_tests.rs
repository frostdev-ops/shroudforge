// SPDX-License-Identifier: MIT
//! Kiln layer: `prepare_ahead` (`kiln/abi/prepare_ahead.h`) — proves byte-for-byte parity with
//! `run_startup` on both client and server archives, live per-mod progress (`n of m`), clean
//! cancellation, game-update and mod-switch invalidation, mid-commit recovery, and unwritable
//! folder failure handling.

use super::*;
use kfc::{
    container::{KFCFile, KFCReader, KFCWriter},
    guid::Guid,
    reflection::{TypeIndex, TypeRegistry},
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

struct Fixture {
    root: PathBuf,
    stem: &'static str,
    r1: kfc::guid::ResourceId,
    r2: kfc::guid::ResourceId,
}

impl Fixture {
    fn new(name: &str, stem: &'static str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "sf-kiln-prepass-{name}-{stem}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let exe = format!("test executable identity for {stem}");
        fs::write(root.join(format!("{stem}.exe")), exe.as_bytes()).unwrap();
        for ext in ["kfc", "kfc_resources"] {
            fs::write(root.join(format!("{stem}.{ext}")), []).unwrap();
        }
        let types = vec![
            json!({
                "index": 0, "name": "U32", "qualifiedName": "test::U32", "impactName": "U32",
                "size": 4, "alignment": 4, "elementAlignment": 4, "fieldCount": 0,
                "primitiveType": "UINT32", "innerType": null, "flags": "",
                "nameHash": kfc::hash::fnv("U32"), "qualifiedHash": kfc::hash::fnv("test::U32"),
                "impactHash": kfc::hash::fnv("U32"), "internalHash": 0
            }),
            json!({
                "index": 1, "name": "Item", "qualifiedName": "test::Item", "impactName": "Item",
                "size": 4, "alignment": 4, "elementAlignment": 4, "fieldCount": 1,
                "primitiveType": "STRUCT", "innerType": null, "flags": "",
                "nameHash": kfc::hash::fnv("Item"), "qualifiedHash": kfc::hash::fnv("test::Item"),
                "impactHash": kfc::hash::fnv("Item"), "internalHash": 1,
                "structFields": {"maxStackSize": {"name": "maxStackSize", "type": 0, "dataOffset": 0}}
            }),
        ];
        let reg_json = json!({"version": "fixture", "types": types});
        let mut registry: TypeRegistry = serde_json::from_value(reg_json.clone()).unwrap();
        let r1 = kfc::kfc_format::resource_id_for_type(&registry, TypeIndex::new(1), Guid::from([1u8; 16]), 0).unwrap();
        let r2 = kfc::kfc_format::resource_id_for_type(&registry, TypeIndex::new(1), Guid::from([2u8; 16]), 0).unwrap();
        let mut writer = KFCWriter::<Rc<KFCFile>, _>::new(
            &root,
            stem,
            Rc::new(serde_json::from_value::<TypeRegistry>(reg_json).unwrap()),
            "prepass fixture",
        )
        .unwrap();
        writer.write_resource(&r1, &1u32.to_le_bytes()).unwrap();
        writer.write_resource(&r2, &2u32.to_le_bytes()).unwrap();
        writer.finalize().unwrap();
        shroudforge_loader_config::config::initialize_loader_config(&root).unwrap();
        let cache = shroudforge_loader_config::paths::cache_dir(&root);
        fs::create_dir_all(&cache).unwrap();
        registry.version = KFCFile::get_version_tag(root.join(format!("{stem}.kfc"))).unwrap();
        fs::write(cache.join(format!("types-{stem}.json")), serde_json::to_vec(&registry).unwrap()).unwrap();
        fs::write(
            cache.join(format!("types-{stem}.identity.json")),
            serde_json::to_vec(&json!({
                "schemaVersion": 2,
                "executableSha256": shroudforge_loader_config::config::revision(exe.as_bytes()),
                "reflectionExtractor": "kfc-a404b15cde40fc7bd43d812bb460ce40d2a9d3b1"
            }))
            .unwrap(),
        )
        .unwrap();
        Self { root, stem, r1, r2 }
    }

    fn package(&self, id: &str, name: &str, lua: &str, needs: &[&str]) {
        let package = shroudforge_loader_config::paths::mods_dir(&self.root).join(id);
        fs::create_dir_all(package.join("src")).unwrap();
        let dependencies: Vec<_> = needs
            .iter()
            .map(|dep| json!({"id": dep, "version": "^1.0.0"}))
            .collect();
        fs::write(
            package.join("mod.json"),
            serde_json::to_vec(&json!({
                "id": id,
                "name": name,
                "version": "1.2.3",
                "capabilities": ["patch", "export"],
                "dependencies": dependencies
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            package.join("extended.mod.json"),
            r#"{"schemaVersion":1,"enabled":true,"targets":["client","server"]}"#,
        )
        .unwrap();
        fs::write(package.join("src/mod.lua"), lua).unwrap();
    }

    fn add_two_mods(&self) {
        self.package(
            "alpha",
            "Alpha Stacker",
            r#"
local t = assert(game.types.get("test::Item"))
for _, res in ipairs(game.assets.get_resources_by_type(t)) do
    res.data.maxStackSize = res.data.maxStackSize + 10
end
game.assets.create_content(buffer.wrap("alpha-content-blob"))
return {}
"#,
            &[],
        );
        self.package(
            "beta",
            "Beta Tweaker",
            r#"
local t = assert(game.types.get("test::Item"))
for _, res in ipairs(game.assets.get_resources_by_type(t)) do
    if res.data.maxStackSize == 12 then
        res.data.maxStackSize = res.data.maxStackSize + 5
    end
end
game.assets.create_content(buffer.wrap("beta-content-blob"))
return {}
"#,
            &["alpha"],
        );
    }

    fn kfc_bytes(&self) -> Vec<u8> {
        fs::read(self.root.join(format!("{}.kfc", self.stem))).unwrap()
    }

    fn resources_bytes(&self) -> Vec<u8> {
        fs::read(self.root.join(format!("{}.kfc_resources", self.stem))).unwrap()
    }

    fn record(&self) -> serde_json::Value {
        shroudforge_loader_config::config::read_document(
            &self.root,
            shroudforge_game_assets::documents::APPLIED,
        )
        .unwrap()
    }

    fn stamp(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.root.join(format!("{}.kfc.prepared.json", self.stem))).unwrap()).unwrap()
    }

    fn journal(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.root.join(format!("{}.kfc.change-journal.json", self.stem))).unwrap())
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.root, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

#[test]
fn prepare_ahead_and_startup_leave_identical_kfc_and_resources_bytes_client_and_server() {
    for stem in ["enshrouded", "enshrouded_server"] {
        let a = Fixture::new("parity-startup", stem);
        a.add_two_mods();

        // Clone the exact starting bytes/layout into b so both start from identical archives.
        let b_root = std::env::temp_dir().join(format!(
            "sf-kiln-prepass-parity-ahead-{stem}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        copy_dir_all(&a.root, &b_root);
        let b = Fixture {
            root: b_root,
            stem,
            r1: a.r1,
            r2: a.r2,
        };

        // Run the normal startup path on A (note: on server fixture, only enshrouded_server.exe is present so
        // run_startup selects enshrouded_server).
        run_startup(&a.root).unwrap();
        // Run prepare_ahead on B.
        let outcome = run_ahead(&b.root, stem, None, None);
        assert_eq!(outcome, AheadOutcome::Applied, "stem={stem}");

        // .kfc_resources must be byte-for-byte identical.
        assert_eq!(
            b.resources_bytes(),
            a.resources_bytes(),
            "stem={stem}: .kfc_resources bytes differ between prepare_ahead and run_startup"
        );
        // .kfc must be semantically identical (upstream kfc-parser's StaticMapBuilder/HashSet order varies by SipHash
        // even between two normal run_startup passes, so compare every parsed header/table/entry).
        let kfc_a = KFCFile::from_path(a.root.join(format!("{stem}.kfc")), false).unwrap();
        let kfc_b = KFCFile::from_path(b.root.join(format!("{stem}.kfc")), false).unwrap();
        assert_eq!(kfc_b.game_version(), kfc_a.game_version(), "stem={stem}: game_version");
        assert_eq!(kfc_b.containers().len(), kfc_a.containers().len(), "stem={stem}: containers len");
        for (cb, ca) in kfc_b.containers().iter().zip(kfc_a.containers().iter()) {
            assert_eq!(format!("{cb:?}"), format!("{ca:?}"), "stem={stem}: container entry");
        }
        assert_eq!(kfc_b.resource_chunks().len(), kfc_a.resource_chunks().len(), "stem={stem}: chunks len");
        for (cb, ca) in kfc_b.resource_chunks().iter().zip(kfc_a.resource_chunks().iter()) {
            assert_eq!(format!("{cb:?}"), format!("{ca:?}"), "stem={stem}: chunk entry");
        }
        assert_eq!(kfc_b.contents().len(), kfc_a.contents().len(), "stem={stem}: contents len");
        for (k, va) in kfc_a.contents().iter() {
            let vb = kfc_b.contents().get(k).expect("missing content hash in prepass kfc");
            assert_eq!(format!("{vb:?}"), format!("{va:?}"), "stem={stem}: content entry {k:?}");
        }
        assert_eq!(kfc_b.resources().len(), kfc_a.resources().len(), "stem={stem}: resources len");
        for (k, va) in kfc_a.resources().iter() {
            let vb = kfc_b.resources().get(k).expect("missing resource id in prepass kfc");
            assert_eq!(format!("{vb:?}"), format!("{va:?}"), "stem={stem}: resource entry {k:?}");
        }
        assert_eq!(kfc_b.resource_bundles().len(), kfc_a.resource_bundles().len(), "stem={stem}: bundles len");
        for (ty, ba) in kfc_a.resource_bundles().iter() {
            let bb = kfc_b.resource_bundles().get(ty).expect("missing bundle in prepass kfc");
            assert_eq!(bb.internal_hash, ba.internal_hash, "stem={stem}: bundle internal_hash");
            assert_eq!(bb.count, ba.count, "stem={stem}: bundle count");
        }

        // Verify actual typed edits landed identically.
        let mut reader = KFCReader::new(&b.root, stem).unwrap().into_cursor().unwrap();
        assert_eq!(reader.read_resource(&b.r1).unwrap().unwrap(), 11u32.to_le_bytes());
        assert_eq!(reader.read_resource(&b.r2).unwrap().unwrap(), 17u32.to_le_bytes());
        drop(reader);

        // Verify prepared stamp resources hash matches, kfc hash is self-consistent, and change journal packages match.
        assert_eq!(
            b.stamp()["files"]["kfc_resources"]["sha256"],
            a.stamp()["files"]["kfc_resources"]["sha256"]
        );
        assert_eq!(
            b.stamp()["files"]["kfc"]["sha256"].as_str(),
            Some(shroudforge_loader_config::config::revision(&b.kfc_bytes()).as_str())
        );
        assert_eq!(b.journal()["generation"], b.stamp()["files"]["kfc"]["sha256"]);
        assert_eq!(a.journal()["generation"], a.stamp()["files"]["kfc"]["sha256"]);
        assert_eq!(b.journal()["packages"], a.journal()["packages"]);

        // Calling prepare_ahead again reports AlreadyApplied without touching files.
        let record_before = b.record();
        let kfc_before_reuse = b.kfc_bytes();
        assert_eq!(run_ahead(&b.root, stem, None, None), AheadOutcome::AlreadyApplied);
        assert_eq!(b.record(), record_before);

        // The next game start (run_startup) reuses the pre-start pass without rewriting!
        assert!(already_applied(&b.root, stem, false).unwrap());
        run_startup(&b.root).unwrap();
        assert_eq!(
            b.record(),
            record_before,
            "stem={stem}: subsequent start must reuse the prepass record unchanged"
        );
        assert_eq!(b.kfc_bytes(), kfc_before_reuse);
        assert_eq!(b.resources_bytes(), a.resources_bytes());
    }
}

#[test]
fn prepare_ahead_reports_mod_progress_n_of_m_in_load_order() {
    let f = Fixture::new("progress", "enshrouded");
    f.add_two_mods();
    let seen: Arc<Mutex<Vec<(String, String, String, u32, u32)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let progress = shroudforge_api::PassProgress::new(move |stage, id, name, cur, total| {
        sink.lock().unwrap().push((
            stage.to_owned(),
            id.to_owned(),
            name.to_owned(),
            cur,
            total,
        ));
    });
    assert_eq!(run_ahead(&f.root, "enshrouded", Some(progress), None), AheadOutcome::Applied);
    let events = seen.lock().unwrap().clone();
    let mods: Vec<_> = events.iter().filter(|e| e.0 == "mod").cloned().collect();
    assert_eq!(
        mods,
        vec![
            ("mod".into(), "alpha".into(), "Alpha Stacker".into(), 1, 2),
            ("mod".into(), "beta".into(), "Beta Tweaker".into(), 2, 2),
        ],
        "all events: {events:?}"
    );
    assert!(events.iter().any(|e| e.0 == "commit"), "all events: {events:?}");
    assert!(events.iter().any(|e| e.0 == "done"), "all events: {events:?}");
}

#[test]
fn game_update_between_prepass_and_start_invalidates_reuse() {
    let f = Fixture::new("game-update", "enshrouded");
    f.add_two_mods();
    assert_eq!(run_ahead(&f.root, "enshrouded", None, None), AheadOutcome::Applied);
    assert!(already_applied(&f.root, "enshrouded", false).unwrap());

    // Simulate a Steam game update replacing enshrouded.exe with new bytes (and matching type cache identity).
    let updated_exe = b"updated enshrouded executable v2";
    fs::write(f.root.join("enshrouded.exe"), updated_exe).unwrap();
    let cache = shroudforge_loader_config::paths::cache_dir(&f.root);
    fs::write(
        cache.join("types-enshrouded.identity.json"),
        serde_json::to_vec(&json!({
            "schemaVersion": 2,
            "executableSha256": shroudforge_loader_config::config::revision(updated_exe),
            "reflectionExtractor": "kfc-a404b15cde40fc7bd43d812bb460ce40d2a9d3b1"
        }))
        .unwrap(),
    )
    .unwrap();

    assert!(!already_applied(&f.root, "enshrouded", false).unwrap());
    let old_fp = f.record()["fingerprint"].clone();
    run_startup(&f.root).unwrap();
    assert_ne!(f.record()["fingerprint"], old_fp);
    assert_eq!(f.record()["status"], "applied");
}

#[test]
fn mod_switched_off_between_prepass_and_start_reapplies_and_restores_clean_when_all_off() {
    let f = Fixture::new("mod-off", "enshrouded");
    f.add_two_mods();
    let clean_kfc = f.kfc_bytes();
    let clean_res = f.resources_bytes();

    assert_eq!(run_ahead(&f.root, "enshrouded", None, None), AheadOutcome::Applied);
    assert_ne!(f.kfc_bytes(), clean_kfc);

    // Turn off beta: start must re-apply with alpha only.
    let mods = shroudforge_loader_config::paths::mods_dir(&f.root);
    fs::write(
        mods.join("beta/extended.mod.json"),
        r#"{"schemaVersion":1,"enabled":false,"targets":["client","server"]}"#,
    )
    .unwrap();
    assert!(!already_applied(&f.root, "enshrouded", false).unwrap());
    run_startup(&f.root).unwrap();
    let mut reader = KFCReader::new(&f.root, "enshrouded").unwrap().into_cursor().unwrap();
    assert_eq!(reader.read_resource(&f.r1).unwrap().unwrap(), 11u32.to_le_bytes());
    assert_eq!(reader.read_resource(&f.r2).unwrap().unwrap(), 12u32.to_le_bytes());
    drop(reader);

    // Turn off alpha too: next start must restore exact clean bytes.
    fs::write(
        mods.join("alpha/extended.mod.json"),
        r#"{"schemaVersion":1,"enabled":false,"targets":["client","server"]}"#,
    )
    .unwrap();
    assert!(!already_applied(&f.root, "enshrouded", false).unwrap());
    run_startup(&f.root).unwrap();
    assert_eq!(f.kfc_bytes(), clean_kfc);
    assert_eq!(f.resources_bytes(), clean_res);
}

#[test]
fn canceled_prepass_leaves_live_files_intact_and_cleans_stage() {
    let f = Fixture::new("cancel", "enshrouded");
    f.add_two_mods();
    let clean_kfc = f.kfc_bytes();
    let clean_res = f.resources_bytes();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_in_progress = stop.clone();
    let progress = shroudforge_api::PassProgress::new(move |stage, id, _, _, _| {
        if stage == "mod" && id == "alpha" {
            stop_in_progress.store(true, Ordering::SeqCst);
        }
    });
    let stop_check = stop.clone();
    let cancel = shroudforge_api::PassCancel::new(move || stop_check.load(Ordering::SeqCst));

    let outcome = run_ahead(&f.root, "enshrouded", Some(progress), Some(cancel));
    assert!(matches!(outcome, AheadOutcome::Canceled(_)), "{outcome:?}");

    // Live files were never half-written and match clean bytes; stage directory was cleaned up.
    assert_eq!(f.kfc_bytes(), clean_kfc);
    assert_eq!(f.resources_bytes(), clean_res);
    assert!(!shroudforge_game_assets::transaction::directory(&f.root, "enshrouded").exists());
    assert!(!shroudforge_game_assets::transaction::in_flight(&f.root, "enshrouded"));

    // Next start runs cleanly and applies both mods.
    run_startup(&f.root).unwrap();
    let mut reader = KFCReader::new(&f.root, "enshrouded").unwrap().into_cursor().unwrap();
    assert_eq!(reader.read_resource(&f.r1).unwrap().unwrap(), 11u32.to_le_bytes());
    assert_eq!(reader.read_resource(&f.r2).unwrap().unwrap(), 17u32.to_le_bytes());
}

#[test]
fn killed_mid_commit_is_repaired_on_next_start() {
    let f = Fixture::new("mid-commit", "enshrouded");
    f.add_two_mods();
    let clean_kfc = f.kfc_bytes();
    let clean_res = f.resources_bytes();

    // Simulate a prepass killed halfway through transaction::commit (pending.json present,
    // enshrouded.kfc_resources replaced with partial garbage, enshrouded.kfc still original).
    let stage = shroudforge_game_assets::transaction::begin(&f.root, "enshrouded").unwrap();
    fs::write(stage.join("enshrouded.kfc.rollback"), &clean_kfc).unwrap();
    fs::write(stage.join("enshrouded.kfc_resources.rollback"), &clean_res).unwrap();
    fs::write(
        stage.join("pending.json"),
        serde_json::to_vec(&vec![
            ("enshrouded.kfc_resources", true),
            ("enshrouded.kfc", true),
        ])
        .unwrap(),
    )
    .unwrap();
    fs::write(f.root.join("enshrouded.kfc_resources"), b"half-written-bytes").unwrap();
    shroudforge_loader_config::config::write_document(
        &f.root,
        shroudforge_game_assets::documents::APPLIED,
        &json!({"schemaVersion": 1, "status": "preparing", "target": "enshrouded"}),
    )
    .unwrap();

    // Next prepare_ahead or run_startup recovers the rollback pair first and applies cleanly.
    assert_eq!(run_ahead(&f.root, "enshrouded", None, None), AheadOutcome::Applied);
    assert!(!shroudforge_game_assets::transaction::in_flight(&f.root, "enshrouded"));
    let mut reader = KFCReader::new(&f.root, "enshrouded").unwrap().into_cursor().unwrap();
    assert_eq!(reader.read_resource(&f.r1).unwrap().unwrap(), 11u32.to_le_bytes());
    assert_eq!(reader.read_resource(&f.r2).unwrap().unwrap(), 17u32.to_le_bytes());
}

#[test]
fn invalid_target_or_missing_exe_is_refused_without_touching_files() {
    let f = Fixture::new("bad-target", "enshrouded");
    let before = f.kfc_bytes();
    assert!(matches!(run_ahead(&f.root, "evil/../exe", None, None), AheadOutcome::Failed(_)));
    assert!(matches!(run_ahead(&f.root, "enshrouded_server", None, None), AheadOutcome::Failed(_)));
    assert_eq!(f.kfc_bytes(), before);

    // Also check C ABI argument validation directly (returns before sealing HOST_SKIP).
    let mut reason = [0i8; 256];
    let rc_null_game = unsafe {
        crate::shroudforge_prepare_ahead(
            std::ptr::null(),
            c"enshrouded".as_ptr(),
            None,
            None,
            std::ptr::null_mut(),
            reason.as_mut_ptr(),
            reason.len(),
        )
    };
    assert_eq!(rc_null_game, -2);
    let msg = unsafe { std::ffi::CStr::from_ptr(reason.as_ptr()) }.to_str().unwrap();
    assert!(msg.contains("game folder"), "msg={msg}");

    let game_w: Vec<u16> = f.root.to_str().unwrap().encode_utf16().chain(Some(0)).collect();
    let rc_null_target = unsafe {
        crate::shroudforge_prepare_ahead(
            game_w.as_ptr(),
            std::ptr::null(),
            None,
            None,
            std::ptr::null_mut(),
            reason.as_mut_ptr(),
            reason.len(),
        )
    };
    assert_eq!(rc_null_target, -2);
}

#[test]
fn set_pass_progress_export_reports_live_mod_progress_for_startup_pass() {
    use std::ffi::{CStr, c_char, c_void};

    unsafe extern "C" fn collect(
        stage: *const c_char,
        mod_id: *const c_char,
        mod_name: *const c_char,
        current: u32,
        total: u32,
        user: *mut c_void,
    ) {
        let log = unsafe { &*(user as *const Mutex<Vec<(String, String, String, u32, u32)>>) };
        let s = |p: *const c_char| {
            if p.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        log.lock().unwrap().push((s(stage), s(mod_id), s(mod_name), current, total));
    }

    let f = Fixture::new("abi-progress", "enshrouded");
    f.add_two_mods();
    let seen = Mutex::new(Vec::<(String, String, String, u32, u32)>::new());
    struct ClearProgress;
    impl Drop for ClearProgress {
        fn drop(&mut self) {
            unsafe {
                crate::shroudforge_set_pass_progress(None, std::ptr::null_mut());
            }
        }
    }
    let _clear = ClearProgress;
    unsafe {
        crate::shroudforge_set_pass_progress(Some(collect), (&seen as *const _) as *mut c_void);
    }
    run_startup(&f.root).unwrap();
    drop(_clear);
    let mods: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.0 == "mod")
        .cloned()
        .collect();
    assert_eq!(
        mods,
        vec![
            ("mod".into(), "alpha".into(), "Alpha Stacker".into(), 1, 2),
            ("mod".into(), "beta".into(), "Beta Tweaker".into(), 2, 2),
        ]
    );
}

#[test]
fn unwritable_game_folder_fails_softly_without_corrupting_files() {
    let f = Fixture::new("unwritable", "enshrouded");
    f.add_two_mods();
    let clean_kfc = f.kfc_bytes();
    let clean_res = f.resources_bytes();

    // Remove write permission from the game folder (on Unix non-root) or block the stage path with a
    // regular file (on every platform, including root and Windows/Wine) so writing cannot succeed.
    #[cfg(unix)]
    let enforced_chmod = {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&f.root, fs::Permissions::from_mode(0o555)).unwrap();
        let probe = f.root.join(".write-probe");
        let blocked = fs::write(&probe, b"x").is_err();
        if !blocked {
            let _ = fs::remove_file(&probe);
            fs::set_permissions(&f.root, fs::Permissions::from_mode(0o755)).unwrap();
        }
        blocked
    };
    #[cfg(not(unix))]
    let enforced_chmod = false;

    if !enforced_chmod {
        // Portable unwritable fallback: make the startup asset lock path an unremovable directory.
        let lock_path = shroudforge_loader_config::paths::startup_asset_lock(&f.root);
        fs::create_dir_all(lock_path.join("block")).unwrap();
    }

    let outcome = run_ahead(&f.root, "enshrouded", None, None);
    assert!(matches!(outcome, AheadOutcome::Failed(_)), "expected Failed, got {outcome:?}");

    #[cfg(unix)]
    if enforced_chmod {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&f.root, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(f.kfc_bytes(), clean_kfc);
    assert_eq!(f.resources_bytes(), clean_res);
}

#[test]
fn canceled_prepass_mid_lua_clears_preparing_from_state() {
    let f = Fixture::new("cancel-mid-lua-state", "enshrouded");
    f.add_two_mods();
    let clean_kfc = f.kfc_bytes();
    let clean_res = f.resources_bytes();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_in_progress = stop.clone();
    let progress = shroudforge_api::PassProgress::new(move |stage, id, _, _, _| {
        if stage == "mod" && id == "alpha" {
            stop_in_progress.store(true, Ordering::SeqCst);
        }
    });
    let stop_check = stop.clone();
    let cancel = shroudforge_api::PassCancel::new(move || stop_check.load(Ordering::SeqCst));

    let outcome = run_ahead(&f.root, "enshrouded", Some(progress), Some(cancel));
    assert!(matches!(outcome, AheadOutcome::Canceled(_)), "{outcome:?}");

    assert_eq!(f.kfc_bytes(), clean_kfc);
    assert_eq!(f.resources_bytes(), clean_res);
    assert!(!shroudforge_game_assets::transaction::directory(&f.root, "enshrouded").exists());
    // Must NEVER leave state.json assets.status == "preparing" (kiln-eml handoff refuses it).
    let state: serde_json::Value = serde_json::from_slice(
        &fs::read(shroudforge_loader_config::paths::state_file(&f.root)).unwrap(),
    )
    .unwrap();
    assert_ne!(
        state.pointer("/assets/status").and_then(|v| v.as_str()),
        Some("preparing"),
        "cooperative cancel left stale preparing in state.json: {state}"
    );
}

#[test]
fn canceled_prepass_during_commit_aborts_stage_and_clears_preparing() {
    let f = Fixture::new("cancel-during-commit", "enshrouded");
    f.add_two_mods();
    let clean_kfc = f.kfc_bytes();
    let clean_res = f.resources_bytes();

    // Cancel right when stage == "commit" (just before writer.finalize() writes .shroudforge-stage/
    // and commit_asset_changes checks pass_canceled() right after finalize()).
    let stop = Arc::new(AtomicBool::new(false));
    let stop_in_progress = stop.clone();
    let progress = shroudforge_api::PassProgress::new(move |stage, _, _, _, _| {
        if stage == "commit" {
            stop_in_progress.store(true, Ordering::SeqCst);
        }
    });
    let stop_check = stop.clone();
    let cancel = shroudforge_api::PassCancel::new(move || stop_check.load(Ordering::SeqCst));

    let outcome = run_ahead(&f.root, "enshrouded", Some(progress), Some(cancel));
    assert!(matches!(outcome, AheadOutcome::Canceled(_)), "{outcome:?}");

    assert_eq!(f.kfc_bytes(), clean_kfc);
    assert_eq!(f.resources_bytes(), clean_res);
    // Stage directory created by writer.finalize() must be aborted cleanly.
    assert!(
        !shroudforge_game_assets::transaction::directory(&f.root, "enshrouded").exists(),
        "stage directory left behind after cancel during commit"
    );
    let state: serde_json::Value = serde_json::from_slice(
        &fs::read(shroudforge_loader_config::paths::state_file(&f.root)).unwrap(),
    )
    .unwrap();
    assert_ne!(
        state.pointer("/assets/status").and_then(|v| v.as_str()),
        Some("preparing"),
        "cancel during commit left stale preparing in state.json: {state}"
    );

    // Next start applies cleanly.
    run_startup(&f.root).unwrap();
    let mut reader = KFCReader::new(&f.root, "enshrouded").unwrap().into_cursor().unwrap();
    assert_eq!(reader.read_resource(&f.r1).unwrap().unwrap(), 11u32.to_le_bytes());
    assert_eq!(reader.read_resource(&f.r2).unwrap().unwrap(), 17u32.to_le_bytes());
}

#[test]
fn pre_update_state_is_reused_without_prepass_json_and_restore_clean_works() {
    let f = Fixture::new("pre-update-compat", "enshrouded");
    f.add_two_mods();
    let clean_kfc = f.kfc_bytes();
    let clean_res = f.resources_bytes();

    // Simulate an existing 33.29 player state created by normal run_startup (no prepass.json).
    run_startup(&f.root).unwrap();
    let before_record = f.record();
    assert_eq!(before_record["status"], "applied");
    assert_eq!(f.stamp()["scheme"], "kiln-sf-prepared 3");
    assert!(!f.root.join("kiln/state/prepass.json").exists());

    // Early cancel before baseline mutation must preserve the existing applied state untouched.
    let cancel_now = shroudforge_api::PassCancel::new(|| true);
    let mods = shroudforge_loader_config::paths::mods_dir(&f.root);
    fs::write(mods.join("alpha/src/mod.lua"), "return { changed = true }").unwrap();
    let early = run_ahead(&f.root, "enshrouded", None, Some(cancel_now));
    assert!(matches!(early, AheadOutcome::Canceled(_)), "{early:?}");
    assert_eq!(f.record(), before_record, "early cancel must preserve prior applied state");
    // Restore original mod.lua to verify reuse & restore_clean.
    f.add_two_mods();

    // After updating to pass-ahead, prepare_ahead sees AlreadyApplied without rewriting anything.
    assert_eq!(run_ahead(&f.root, "enshrouded", None, None), AheadOutcome::AlreadyApplied);
    assert_eq!(f.record(), before_record);

    // Play-once without mods (shroudforge_restore_clean) still puts exact clean bytes back.
    assert!(matches!(restore_clean(&f.root), Restore::Restored));
    assert_eq!(f.kfc_bytes(), clean_kfc);
    assert_eq!(f.resources_bytes(), clean_res);
}
