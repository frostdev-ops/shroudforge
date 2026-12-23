// SPDX-License-Identifier: MIT
//! Kiln layer: the pregame pass's change journal (kiln_change_journal.rs): the member compare, paths moving with later
//! insertions and removals, the per-package record of a pass (snapshots as the runner gives them), its file.
use super::*;
use kfc::guid::Guid;

fn st(fields: &[(&str, Value)]) -> Value {
    Value::Struct(Box::new(fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()))
}
fn recipe(duration: f64, count: u64) -> Value {
    st(&[("craftingDuration", Value::Float(duration)), ("input", Value::Array(vec![st(&[("count", Value::UInt(count))])]))])
}
fn list(n: usize) -> Value {
    st(&[("recipes", Value::Array((0..n).map(|i| recipe(i as f64, 1)).collect()))])
}
fn with_recipes(v: &Value, f: impl FnOnce(&mut Vec<Value>)) -> Value {
    let mut v = v.clone();
    if let Value::Struct(s) = &mut v
        && let Some(Value::Array(r)) = s.get_mut("recipes")
    {
        f(r);
    }
    v
}
fn paths(d: &Diff) -> Vec<String> {
    let mut v: Vec<String> = d.changed.iter().map(|p| text(p)).collect();
    v.sort();
    v
}
fn id(n: u8) -> ResourceId {
    let mut bytes = [0u8; 16];
    bytes[0] = n;
    ResourceId::new(Guid::from(bytes), 0x1234_5678, 0)
}
// The fixture's "encoding": the value's debug text (what matters is that equal values give equal bytes).
fn bytes(v: &Value) -> Vec<u8> {
    format!("{v:?}").into_bytes()
}
fn snap(n: u8, v: &Value, created: bool) -> Snapshot {
    Snapshot { id: id(n), now: Some((v.clone(), bytes(v))), created }
}

#[test]
fn only_members_that_differ_are_named() {
    let a = st(&[("maxStackSize", Value::UInt(10)), ("weight", Value::Float(1.5))]);
    assert!(diff(&a, &a.clone(), 100).changed.is_empty());
    let b = st(&[("maxStackSize", Value::UInt(100)), ("weight", Value::Float(1.5))]);
    assert_eq!(paths(&diff(&a, &b, 100)), ["maxStackSize"]);
    let n = st(&[("f", Value::Float(f64::NAN))]);
    assert!(diff(&n, &n.clone(), 100).changed.is_empty());
}

#[test]
fn a_list_of_another_length_is_aligned_by_its_ends_and_earlier_paths_move() {
    let d = diff(&list(3), &list(4), 100);
    assert_eq!(paths(&d), ["recipes[3]", "recipes[]"]);
    let mut p = Paths::default();
    let one = with_recipes(&list(3), |r| r[2] = recipe(5.0, 1));
    p.changed(1, diff(&list(3), &one, 100));
    assert_eq!(p.of(1), ["recipes[2].craftingDuration"]);
    let two = with_recipes(&one, |r| r.insert(0, recipe(9.0, 9)));
    p.changed(2, diff(&one, &two, 100));
    assert_eq!(p.of(1), ["recipes[3].craftingDuration"], "moved with the insertion in front");
    assert_eq!(p.of(2), ["recipes[0]", "recipes[]"]);
    let three = with_recipes(&two, |r| {
        r.remove(3);
    });
    p.changed(3, diff(&two, &three, 100));
    assert!(p.of(1).is_empty(), "left with the removed element");
    let mut q = Paths::default();
    q.changed(1, diff(&Value::UInt(1), &Value::String("x".into()), 100));
    assert_eq!(q.of(1), [""], "another kind at the root: the whole resource");
    let many = st(&(0..10).map(|i| (Box::leak(format!("f{i}").into_boxed_str()) as &str, Value::UInt(i))).collect::<Vec<_>>());
    let more = st(&(0..10).map(|i| (Box::leak(format!("f{i}").into_boxed_str()) as &str, Value::UInt(i + 1))).collect::<Vec<_>>());
    let mut r = Paths::default();
    r.changed(1, diff(&many, &more, 4));
    assert_eq!(r.of(1), [""], "past the limit: the whole resource");
}

// A pass of three packages as the runner records it: alpha changes R1's stack size; bravo writes R1 back as it was (no
// change: not named) and appends a recipe to R2; charlie creates R3 and slows the first recipe; a package that only read
// is listed with nothing. The record is format 2 of the ShroudForge dialect, hosted writer, bound to its generation.
#[test]
fn a_pass_names_each_package_where_it_changed_something() {
    let j = ChangeJournal::default();
    let item = st(&[("maxStackSize", Value::UInt(10))]);
    let archive: HashMap<ResourceId, Vec<u8>> = [(id(1), bytes(&item)), (id(2), bytes(&list(2)))].into_iter().collect();
    let values: HashMap<Vec<u8>, Value> = [(bytes(&item), item.clone()), (bytes(&list(2)), list(2))].into_iter().collect();
    let known = std::cell::RefCell::new(values);
    let read = |rid: &ResourceId| archive.get(rid).cloned();
    let decode = |_: &ResourceId, b: &[u8]| known.borrow().get(b).cloned();
    j.begin("alpha", Some("1.0.0".into()));
    let item100 = st(&[("maxStackSize", Value::UInt(100))]);
    known.borrow_mut().insert(bytes(&item100), item100.clone());
    j.end(vec![snap(1, &item100, false)], read, decode);
    j.begin("bravo", None);
    let appended = with_recipes(&list(2), |r| r.push(recipe(7.0, 2)));
    known.borrow_mut().insert(bytes(&appended), appended.clone());
    j.end(vec![snap(1, &item100, false), snap(2, &appended, false)], read, decode);
    j.begin("charlie", Some("2.0.0".into()));
    j.created(id(3), false);
    j.content(ContentHash::from_data(b"blob"));
    j.content(ContentHash::from_data(b"blob"));
    let slowed = with_recipes(&appended, |r| r[0] = recipe(9.5, 1));
    known.borrow_mut().insert(bytes(&slowed), slowed.clone());
    j.end(vec![snap(1, &item100, false), snap(2, &slowed, false), snap(3, &item, true)], read, decode);
    j.begin("reader", None);
    j.end(vec![snap(1, &item100, false), snap(2, &slowed, false), snap(3, &item, true)], read, decode);
    let text = j.json("enshrouded", &"ab".repeat(32), "retry", &[("broken".into(), Some("0.9.0".into()), "line one\nline two".into())]);
    // for Kiln's schema test of the format (schema/tests/sfi_eml_journal.mjs with EML_JOURNAL_DIR): the record as written
    if let Some(dir) = std::env::var_os("EML_JOURNAL_OUT") {
        fs::create_dir_all(&dir).unwrap();
        fs::write(std::path::Path::new(&dir).join("hosted-pass.json"), &text).unwrap();
    }
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!((&doc["format"], &doc["dialect"], &doc["writer"]), (&serde_json::json!(2), &serde_json::json!("shroudforge"), &serde_json::json!("shroudforge")));
    assert_eq!(doc["generation"], "ab".repeat(32));
    assert_eq!(doc["receiptSha256"], doc["generation"], "the hosted writer keeps no receipt");
    assert_eq!(doc["attempt"], "retry");
    let ids: Vec<&str> = doc["packages"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["alpha", "bravo", "charlie", "reader"]);
    let pkg = |i: usize| &doc["packages"][i];
    assert_eq!(pkg(0)["version"], "1.0.0");
    assert_eq!(pkg(0)["changed"][0]["paths"], serde_json::json!(["maxStackSize"]));
    assert_eq!(pkg(1)["changed"].as_array().unwrap().len(), 1, "bravo wrote R1 back as it was: not named there: {}", pkg(1));
    assert_eq!(pkg(1)["changed"][0]["paths"], serde_json::json!(["recipes[2]", "recipes[]"]));
    assert_eq!(pkg(1)["version"], serde_json::Value::Null);
    assert_eq!(pkg(2)["changed"][0]["paths"], serde_json::json!(["recipes[0].craftingDuration"]));
    assert_eq!(pkg(2)["created"][0]["ordinal"], 1);
    assert_eq!(pkg(2)["created"][0]["explicit"], false);
    assert_eq!(pkg(2)["contents"].as_array().unwrap().len(), 1, "a content once per package");
    assert_eq!(pkg(3)["changed"], serde_json::json!([]));
    assert_eq!(doc["notApplied"], serde_json::json!([{"id": "broken", "version": "0.9.0", "kind": "shroudforge", "contentSha256": null, "reason": "line one line two"}]));
    assert_eq!(doc["truncated"], false);
    // field order as the format writes it
    let at = |k: &str| text.find(&format!("\"{k}\":")).unwrap();
    assert!(at("format") < at("stem") && at("stem") < at("generation") && at("attempt") < at("packages") && at("unattributed") < at("writer") && at("writer") < at("notApplied"));
    // a new attempt drops what the last one recorded
    j.reset();
    let empty: serde_json::Value = serde_json::from_str(&j.json("enshrouded", &"ab".repeat(32), "first", &[])).unwrap();
    assert_eq!(empty["packages"], serde_json::json!([]));
}

// Another package writing into a created resource names its creator; past the budget the rest is no package's.
#[test]
fn a_write_into_another_packages_creation_names_its_creator() {
    let j = ChangeJournal::default();
    let item = st(&[("maxStackSize", Value::UInt(1))]);
    let item2 = st(&[("maxStackSize", Value::UInt(2))]);
    let known: HashMap<Vec<u8>, Value> = [(bytes(&item), item.clone()), (bytes(&item2), item2.clone())].into_iter().collect();
    j.begin("maker", None);
    j.created(id(9), true);
    j.end(vec![snap(9, &item, true)], |_| None, |_, b| known.get(b).cloned());
    j.begin("user", None);
    j.end(vec![snap(9, &item2, true)], |_| None, |_, b| known.get(b).cloned());
    let doc: serde_json::Value = serde_json::from_str(&j.json("enshrouded", &"cd".repeat(32), "first", &[])).unwrap();
    assert_eq!(doc["packages"][0]["changed"], serde_json::json!([]), "the creator's own writes are not listed");
    assert_eq!(doc["packages"][0]["created"][0]["explicit"], true);
    assert_eq!(doc["packages"][1]["changed"][0]["createdBy"], serde_json::json!({"package": "maker", "ordinal": 1}));
    assert_eq!(doc["packages"][1]["changed"][0]["paths"], serde_json::json!(["maxStackSize"]));
}

#[test]
fn past_the_budget_what_changed_is_no_packages_and_the_record_is_truncated() {
    let j = ChangeJournal::default();
    j.state().spent = BUDGET - std::time::Duration::from_secs(1); // as if the comparing so far had used most of it
    let item = st(&[("maxStackSize", Value::UInt(1))]);
    let item2 = st(&[("maxStackSize", Value::UInt(2))]);
    j.begin("first", None);
    j.end(vec![snap(1, &item2, false)], |_| Some(bytes(&item)), |_, _| Some(item.clone()));
    assert!(!j.exhausted(), "a compare within the budget is whole");
    j.state().spent += BUDGET;
    j.begin("later", None);
    j.end(vec![snap(1, &item2, false)], |_| None, |_, _| None);
    assert!(j.exhausted());
    j.finish([(id(1), || Some(bytes(&item2)))]);
    let doc: serde_json::Value = serde_json::from_str(&j.json("enshrouded", &"ef".repeat(32), "first", &[])).unwrap();
    assert_eq!(doc["truncated"], true);
    assert_eq!(doc["unattributed"]["truncated"], true);
    assert_eq!(doc["unattributed"]["changed"], serde_json::json!([]), "the first package's change was compared and named: {doc}");
    assert_eq!(doc["packages"][0]["changed"][0]["paths"], serde_json::json!(["maxStackSize"]));
    // a change after the stop: no package's, whole
    let j2 = ChangeJournal::default();
    j2.state().spent = BUDGET + BUDGET;
    j2.state().exhausted = true;
    j2.begin("late", None);
    j2.end(vec![snap(1, &item2, false)], |_| None, |_, _| None);
    j2.finish([(id(1), || Some(bytes(&item2)))]);
    let doc: serde_json::Value = serde_json::from_str(&j2.json("enshrouded", &"ef".repeat(32), "first", &[])).unwrap();
    assert_eq!(doc["unattributed"]["changed"][0]["paths"], serde_json::json!([""]));
    assert_eq!(doc["packages"][0]["changed"], serde_json::json!([]));
}

// The file: written after a pass beside <stem>.kfc, bound to that file's SHA-256, removed by forget (none is fine).
#[test]
fn the_file_is_bound_to_the_published_header() {
    let root = std::env::temp_dir().join(format!("sf-kiln-journal-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("enshrouded.kfc"), b"abc").unwrap();
    let j = ChangeJournal::default();
    j.begin("alpha", None);
    j.end(vec![], |_| None, |_, _| None);
    write(&root, "enshrouded", &j, "first", &[]).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(journal_path(&root, "enshrouded")).unwrap()).unwrap();
    assert_eq!(doc["generation"], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert!(!root.join("enshrouded.kfc.change-journal.json.partial").exists());
    forget(&root, "enshrouded").unwrap();
    assert!(!journal_path(&root, "enshrouded").exists());
    forget(&root, "enshrouded").unwrap();
    fs::remove_dir_all(&root).unwrap();
}

// Kiln review (dev.32 review-j3): each package carries a digest of its files (contentSha256), so Kiln's effect replay matches
// a recorded effect by id, version AND files: the files the pass fingerprint hashes (a dot-file and a log are output, not
// input), framed as Kiln's other package digests. A package the loader gave no digest for keeps null.
#[test]
fn each_package_carries_the_digest_of_its_files() {
    let root = std::env::temp_dir().join(format!("sf-journal-digest-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let pkg = root.join("alpha");
    fs::create_dir_all(pkg.join("src")).unwrap();
    fs::write(pkg.join("mod.json"), br#"{"id":"alpha","version":"1.0.0"}"#).unwrap();
    fs::write(pkg.join("src").join("main.lua"), b"return {}").unwrap();
    let d1 = package_digest(&pkg).unwrap();
    assert_eq!(d1.len(), 64);
    assert!(d1.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{d1}");
    fs::write(pkg.join("lantern.log"), b"written after the pass").unwrap();
    fs::create_dir_all(pkg.join(".git")).unwrap();
    fs::write(pkg.join(".git").join("HEAD"), b"ref").unwrap();
    assert_eq!(package_digest(&pkg).unwrap(), d1, "a log and a dot-entry are no input, as for the pass fingerprint");
    fs::write(pkg.join("src").join("main.lua"), b"return { changed = true }").unwrap();
    let d2 = package_digest(&pkg).unwrap();
    assert_ne!(d2, d1, "a changed file is another digest");
    fs::rename(pkg.join("src").join("main.lua"), pkg.join("src").join("other.lua")).unwrap();
    assert_ne!(package_digest(&pkg).unwrap(), d2, "so is a renamed one");
    assert!(package_digest(&root.join("missing")).is_err());
    let _ = fs::remove_dir_all(&root);
    let j = ChangeJournal::default();
    j.begin("alpha", Some("1.0.0".into()));
    j.end(Vec::new(), |_| None, |_, _| None);
    j.begin("beta", None);
    j.end(Vec::new(), |_| None, |_, _| None);
    j.digests([("alpha".to_owned(), "ab".repeat(32)), ("broken".to_owned(), "cd".repeat(32))].into_iter().collect());
    let doc: serde_json::Value =
        serde_json::from_str(&j.json("enshrouded", &"ef".repeat(32), "retry", &[("broken".into(), None, "boom".into())])).unwrap();
    assert_eq!(doc["packages"][0]["contentSha256"], "ab".repeat(32));
    assert_eq!(doc["packages"][1]["contentSha256"], serde_json::Value::Null, "no digest given: null");
    assert_eq!(doc["notApplied"][0]["contentSha256"], "cd".repeat(32));
}

// Kiln review (review-j3): encoding the edited resources after each entrypoint is part of the journal's cost, so it counts
// toward BUDGET, and past the budget it is not done at all (before, only the comparing was timed: a large modpack paid an
// encode of every edited resource after every package however long that took).
#[test]
fn the_encoding_counts_toward_the_budget_and_stops_with_it() {
    let j = ChangeJournal::default();
    j.state().spent = BUDGET;
    j.state().exhausted = true;
    j.begin("late", None);
    let called = std::cell::Cell::new(false);
    j.end_with(|| { called.set(true); Vec::new() }, |_| None, |_, _| None);
    assert!(!called.get(), "past the budget no resource is encoded for the journal");
    assert!(j.state().current.is_none(), "and the package's entrypoint is over");
    let k = ChangeJournal::default();
    k.state().spent = BUDGET - std::time::Duration::from_millis(1);
    k.begin("slow", None);
    k.end_with(|| { std::thread::sleep(std::time::Duration::from_millis(20)); Vec::new() }, |_| None, |_, _| None);
    assert!(k.exhausted(), "an encoding that takes the journal past its budget stops it");
}

// Kiln bug (KR-MYH9): the budget was checked only after a whole package, so one package that edits hundreds of resources
// took 31 s of a player's first start. It stops inside a package: no further resource is encoded, what was compared is
// named, and the record says which packages are incomplete (Kiln's effect replay takes none of those as whole).
#[test]
fn the_budget_stops_the_journal_inside_a_package() {
    let j = ChangeJournal::default();
    let one = st(&[("maxStackSize", Value::UInt(1))]);
    let two = st(&[("maxStackSize", Value::UInt(2))]);
    let pulled = std::cell::Cell::new(0usize);
    j.state().spent = BUDGET - std::time::Duration::from_millis(100);
    j.begin("big", None);
    j.end_with(
        || {
            (1..=100u8).map(|n| {
                pulled.set(pulled.get() + 1);
                std::thread::sleep(std::time::Duration::from_millis(10)); // encoding one resource
                snap(n, &two, false)
            })
        },
        |_| Some(bytes(&one)),
        |_, _| Some(one.clone()),
    );
    assert!(j.exhausted());
    assert!(pulled.get() < 100, "resources past the budget are not encoded: {} of 100 were", pulled.get());
    j.begin("later", None);
    j.end_with(|| -> Vec<Snapshot> { panic!("past the budget nothing is encoded") }, |_| None, |_, _| None);
    let doc: serde_json::Value = serde_json::from_str(&j.json("enshrouded", &"ab".repeat(32), "first", &[])).unwrap();
    assert_eq!(doc["packages"][0]["changed"].as_array().unwrap().len(), pulled.get(), "what was compared is named");
    assert_eq!(doc["packages"][0]["truncated"], true, "its record is incomplete: {doc}");
    assert_eq!(doc["packages"][1]["truncated"], true, "so is the one after it: {doc}");
    assert_eq!(doc["truncated"], true);
}

// The pass's end after such a stop does not encode everything again (KR-MYH9: that was a second unbounded encode of every
// edited resource): only what an earlier package is named on, to leave it out when it still holds what that package left.
#[test]
fn the_end_of_a_stopped_pass_encodes_only_what_a_package_is_named_on() {
    let j = ChangeJournal::default();
    let one = st(&[("maxStackSize", Value::UInt(1))]);
    let two = st(&[("maxStackSize", Value::UInt(2))]);
    let archive = |_: &ResourceId| Some(bytes(&one));
    let decode = |_: &ResourceId, _: &[u8]| Some(one.clone());
    j.begin("first", None);
    j.end(vec![snap(1, &two, false), snap(2, &two, false)], archive, decode);
    j.begin("second", None);
    j.state().spent = BUDGET - std::time::Duration::from_millis(50);
    // resource 3 is compared, then the time is up: 4 is left
    let slow = [3u8, 4].into_iter().map(|n| {
        std::thread::sleep(std::time::Duration::from_millis(80));
        snap(n, &two, false)
    });
    j.end(slow, archive, decode);
    let asked = std::cell::RefCell::new(Vec::new());
    let encoding = |n: u8, v: &Value| {
        let (asked, v) = (&asked, bytes(v));
        (id(n), move || {
            asked.borrow_mut().push(n);
            Some(v)
        })
    };
    // 1 still holds what "first" left, 2 was written again, 3 was just compared, 4 and 5 are on no record
    j.finish([encoding(1, &two), encoding(2, &one), encoding(3, &two), encoding(4, &two), encoding(5, &two)]);
    assert_eq!(*asked.borrow(), [1, 2], "only what a package is named on and this entrypoint did not compare");
    let doc: serde_json::Value = serde_json::from_str(&j.json("enshrouded", &"ab".repeat(32), "first", &[])).unwrap();
    let un: Vec<&str> = doc["unattributed"]["changed"].as_array().unwrap().iter().map(|c| c["guid"].as_str().unwrap()).collect();
    assert_eq!(un, [id(2), id(4), id(5)].map(|r| r.guid().to_string()), "{doc}");
    assert_eq!(doc["packages"][0]["truncated"], false, "compared whole");
    assert_eq!(doc["packages"][1]["truncated"], true);
}

// Kiln review (KR-MYH9): if unattributed overflows PACKAGE_ENTRIES (4096) and drops a resource that an earlier package
// was named on (and a post-budget package overwrote), that earlier package must be marked truncated too so effect replay
// cannot take its record for uncontested.
#[test]
fn unattributed_overflow_marks_earlier_package_truncated() {
    let j = ChangeJournal::default();
    let one = st(&[("maxStackSize", Value::UInt(1))]);
    let two = st(&[("maxStackSize", Value::UInt(2))]);
    let three = st(&[("maxStackSize", Value::UInt(3))]);
    let hi = ResourceId::new(Guid::from([0xffu8; 16]), 0x1234_5678, 0);
    j.begin("early", None);
    j.end(
        vec![Snapshot { id: hi, now: Some((two.clone(), bytes(&two))), created: false }],
        |_| Some(bytes(&one)),
        |_, _| Some(one.clone()),
    );
    j.state().spent = BUDGET + BUDGET;
    j.state().exhausted = true;
    j.begin("huge", None);
    j.end(Vec::new(), |_| None, |_, _| None);
    // 4096 smaller unattributed resources plus `hi`, so `hi` falls past `.take(PACKAGE_ENTRIES)`
    let mut edited: Vec<(ResourceId, Vec<u8>)> = (0..PACKAGE_ENTRIES as u32)
        .map(|n| {
            let mut b = [0u8; 16];
            b[0..4].copy_from_slice(&n.to_be_bytes());
            (ResourceId::new(Guid::from(b), 0x1234_5678, 0), bytes(&two))
        })
        .collect();
    edited.push((hi, bytes(&three)));
    j.finish(edited.into_iter().map(|(rid, enc)| (rid, move || Some(enc))));
    let doc: serde_json::Value = serde_json::from_str(&j.json("enshrouded", &"ab".repeat(32), "first", &[])).unwrap();
    assert_eq!(doc["unattributed"]["changed"].as_array().unwrap().len(), PACKAGE_ENTRIES);
    assert_eq!(doc["packages"][0]["truncated"], true, "dropped unattributed resource must truncate earlier package: {doc}");
}

// Kiln review (KR-MYH9): end-to-end pregame pass with real ResourceInfo::apply, ResourceInfo::edited, LuaModRunner,
// and commit_asset_changes when the budget runs out inside a package: no deadlock, every edit is committed once to the
// published archive, and the on-disk journal marks both the package and the record truncated with the uncompared
// resources listed whole in `unattributed`.
#[test]
fn mid_package_budget_stop_with_real_apply_commits_all_edits_and_truncates_journal() {
    use kfc::container::{KFCFile, KFCReader, KFCWriter};
    use kfc::reflection::{TypeIndex, TypeRegistry};
    use std::rc::Rc;

    let root = std::env::temp_dir().join(format!("sf-kiln-journal-e2e-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join("mods/big/src")).unwrap();
    for ext in ["kfc", "kfc_resources"] {
        fs::write(root.join(format!("enshrouded.{ext}")), []).unwrap();
    }
    let types = vec![
        serde_json::json!({
            "index": 0, "name": "U32", "qualifiedName": "test::U32", "impactName": "U32",
            "size": 4, "alignment": 4, "elementAlignment": 4, "fieldCount": 0,
            "primitiveType": "UINT32", "innerType": null, "flags": "",
            "nameHash": kfc::hash::fnv("U32"), "qualifiedHash": kfc::hash::fnv("test::U32"),
            "impactHash": kfc::hash::fnv("U32"), "internalHash": 0
        }),
        serde_json::json!({
            "index": 1, "name": "Item", "qualifiedName": "test::Item", "impactName": "Item",
            "size": 4, "alignment": 4, "elementAlignment": 4, "fieldCount": 1,
            "primitiveType": "STRUCT", "innerType": null, "flags": "",
            "nameHash": kfc::hash::fnv("Item"), "qualifiedHash": kfc::hash::fnv("test::Item"),
            "impactHash": kfc::hash::fnv("Item"), "internalHash": 1,
            "structFields": {"maxStackSize": {"name": "maxStackSize", "type": 0, "dataOffset": 0}}
        }),
    ];
    let reg_json = serde_json::json!({"version": "fixture", "types": types});
    let mut registry: TypeRegistry = serde_json::from_value(reg_json.clone()).unwrap();
    let r1 = kfc::kfc_format::resource_id_for_type(&registry, TypeIndex::new(1), Guid::from([1u8; 16]), 0).unwrap();
    let r2 = kfc::kfc_format::resource_id_for_type(&registry, TypeIndex::new(1), Guid::from([2u8; 16]), 0).unwrap();
    let reg_rc = Rc::new(serde_json::from_value::<TypeRegistry>(reg_json).unwrap());
    let mut kfc_writer = KFCWriter::<Rc<KFCFile>, _>::new(&root, "enshrouded", reg_rc, "fixture").unwrap();
    kfc_writer.write_resource(&r1, &1u32.to_le_bytes()).unwrap();
    kfc_writer.write_resource(&r2, &2u32.to_le_bytes()).unwrap();
    kfc_writer.finalize().unwrap();
    registry.version = KFCFile::get_version_tag(root.join("enshrouded.kfc")).unwrap();
    shroudforge_loader_config::config::initialize_loader_config(&root).unwrap();
    let exe = b"test exe";
    fs::write(root.join("enshrouded.exe"), exe).unwrap();
    let cache = shroudforge_loader_config::paths::cache_dir(&root);
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("types-enshrouded.json"), serde_json::to_vec(&registry).unwrap()).unwrap();
    fs::write(
        cache.join("types-enshrouded.identity.json"),
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "executableSha256": shroudforge_loader_config::config::revision(exe),
            "reflectionExtractor": "kfc-a404b15cde40fc7bd43d812bb460ce40d2a9d3b1"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("mods/big/mod.json"),
        br#"{"id":"big","name":"Big","version":"1.0.0","capabilities":["patch"]}"#,
    )
    .unwrap();
    fs::write(
        root.join("mods/big/extended.mod.json"),
        br#"{"schemaVersion":1,"enabled":true,"targets":["client","server"]}"#,
    )
    .unwrap();
    fs::write(
        root.join("mods/big/src/mod.lua"),
        r#"
            local t = assert(game.types.get("test::Item"))
            for _, res in ipairs(game.assets.get_resources_by_type(t)) do
                res.data.maxStackSize = res.data.maxStackSize + 10
            end
            return {}
        "#,
    )
    .unwrap();

    let journal = ChangeJournal::default();
    // Simulate time expiring inside `big`: spent is past BUDGET, not yet marked exhausted so `end_with` runs
    // `journal_snapshots` and stops inside `big` before encoding past the limit.
    journal.state().spent = BUDGET + std::time::Duration::from_secs(1);
    let root_utf8 = camino::Utf8PathBuf::from_path_buf(root.clone()).unwrap();
    let env = mod_loader::ModEnvironment::load(&root_utf8).unwrap();
    let args = crate::RunArgs {
        file_name: "enshrouded".into(),
        options: crate::RunOptions {
            skip_cache: true,
            force_patch: true,
            patch: true,
            change_journal: Some(journal.clone()),
            phase: crate::RuntimePhase::Pregame,
            ..Default::default()
        },
    };
    let app_state = crate::session::AppState::new(env.clone(), None, args, &crate::cache::CacheDiff::new_dirty()).unwrap();
    let runner = crate::runner::LuaModRunner::new(app_state).unwrap();
    runner.setup(env.plan(false, crate::API_VERSION)).unwrap();
    runner.run().unwrap();
    assert!(journal.exhausted(), "budget stop inside `big`");
    {
        let app_state = runner.lua.app_data_ref::<crate::session::AppState>().unwrap();
        // Exercises real ResourceInfo::edited() + journal_encode() (ResourceInfo::apply)
        journal.finish(runner.journal_edited(&app_state));
        crate::startup::commit_asset_changes::commit_asset_changes(&runner.lua, &app_state).unwrap();
    }
    write(&root, "enshrouded", &journal, "first", &[]).unwrap();

    // Every edit reached the published archive once (neither missing nor applied twice)
    let mut published = KFCReader::new(&root, "enshrouded").unwrap().into_cursor().unwrap();
    assert_eq!(published.read_resource(&r1).unwrap().unwrap(), 11u32.to_le_bytes());
    assert_eq!(published.read_resource(&r2).unwrap().unwrap(), 12u32.to_le_bytes());

    // On-disk journal cannot be mistaken for a whole one
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(journal_path(&root, "enshrouded")).unwrap()).unwrap();
    assert_eq!(doc["truncated"], true, "{doc}");
    assert_eq!(doc["packages"][0]["truncated"], true, "{doc}");
    assert_eq!(doc["unattributed"]["truncated"], true, "{doc}");
    let mut un: Vec<&str> = doc["unattributed"]["changed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["guid"].as_str().unwrap())
        .collect();
    un.sort_unstable();
    let mut want = vec![r1.guid().to_string(), r2.guid().to_string()];
    want.sort_unstable();
    assert_eq!(un, want, "both uncompared resources listed whole in unattributed: {doc}");
    let _ = fs::remove_dir_all(&root);
}
