// SPDX-License-Identifier: MIT
//! Kiln layer (KR-2QZ6): while Kiln's hosted ShroudForge runtime runs, prevent standalone ShroudForge's
//! `shroudforge-updater.exe` from installing a ShroudForge system update or repair (which puts standalone
//! ShroudForge's `dbghelp.dll` loader back into the game folder).
//!
//! Covers:
//! - stale `system` / `installer` (`install-latest`, `install-staged`) entries already in `update-queue.json`;
//! - update or repair clicks in the player's own unchanged `shroudforge.exe` window while the game runs (the
//!   updater waits for the game to exit and checks cancellation on every loop and right before installing).
//!
//! Never touches queue entries for `mod`, `modpack`, `schematic`, `installer`/`uninstall`, or `maintenance`.

use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const NOTICE_ID: &str = "kiln-system-update-blocked";
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct GuardOutcome {
    pub cancelled_run: bool,
    pub dropped_items: usize,
}

impl GuardOutcome {
    pub(crate) fn changed(&self) -> bool {
        self.cancelled_run || self.dropped_items > 0
    }
}

pub(crate) struct PeriodicGuard {
    root: PathBuf,
    last_check: Option<Instant>,
}

impl PeriodicGuard {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root, last_check: None }
    }

    pub(crate) fn poll(&mut self) {
        if self.last_check.is_some_and(|t| t.elapsed() < POLL_INTERVAL) {
            return;
        }
        self.last_check = Some(Instant::now());
        let _ = guard(&self.root);
    }

    pub(crate) fn flush(&mut self) {
        self.last_check = Some(Instant::now());
        let _ = guard(&self.root);
    }
}

fn update_queue_path(root: &Path) -> PathBuf {
    shroudforge_loader_config::paths::updates_dir(root).join("update-queue.json")
}

fn cancel_path(root: &Path) -> PathBuf {
    shroudforge_loader_config::paths::updates_dir(root).join("cancel-system-update")
}

/// System or installer-repair entries that replace ShroudForge's own loader.
/// Never matches `mod`, `modpack`, `schematic`, `installer`/`uninstall`, or `maintenance`.
fn is_system_install_item(item: &Value) -> bool {
    match item["kind"].as_str() {
        Some("system") => true,
        Some("installer") => matches!(
            item["operation"].as_str(),
            Some("install-latest" | "install-staged")
        ),
        _ => false,
    }
}

fn is_pending(item: &Value) -> bool {
    !matches!(
        item["state"].as_str(),
        Some("complete" | "error" | "cancelled")
    )
}

/// Same run identity as `modules/updater/queue/update_queue_storage.rs::update_queue_run_token`.
fn run_token(run: &Value) -> Option<String> {
    if let Some(run_id) = run["runId"].as_str().filter(|value| !value.is_empty()) {
        return Some(run_id.to_owned());
    }
    let started_at = run["startedAt"].as_u64()?;
    let mut item_ids = run["itemIds"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    item_ids.sort();
    serde_json::to_string(&(started_at, item_ids))
        .ok()
        .map(|value| format!("legacy:{value}"))
}

fn active_run_ids(queue: &Value) -> HashSet<String> {
    if queue["run"]["state"] != "running" {
        return HashSet::new();
    }
    queue["run"]["itemIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn inspect_queue(queue: &Value) -> (bool, Option<String>, bool) {
    let Some(items) = queue["items"].as_array() else {
        return (false, None, false);
    };
    let active_ids = active_run_ids(queue);
    let mut active_system_run = false;
    let mut has_unowned_system = false;
    for item in items {
        if !is_system_install_item(item) || !is_pending(item) {
            continue;
        }
        let owned = item["id"]
            .as_str()
            .is_some_and(|id| active_ids.contains(id));
        if owned {
            active_system_run = true;
        } else {
            has_unowned_system = true;
        }
    }
    let token = active_system_run.then(|| run_token(&queue["run"])).flatten();
    (active_system_run, token, has_unowned_system)
}

fn cancel_signal_for(token: Option<&str>) -> String {
    token
        .map(|token| format!("run:{token}"))
        .unwrap_or_else(|| "cancel".to_owned())
}

fn has_cancel_signal(root: &Path, token: Option<&str>) -> bool {
    let signal = cancel_signal_for(token);
    let Ok(existing) = fs::read_to_string(cancel_path(root)) else {
        return false;
    };
    existing.trim().is_empty()
        || existing.lines().any(|line| {
            let line = line.trim();
            line == "cancel" || line == signal
        })
}

/// Same cancellation file format as `modules/updater/system-updates/clear_staged_update.rs`.
/// Returns `Ok(true)` if a new signal line was written.
fn write_cancel_signal(root: &Path, token: Option<&str>) -> Result<bool, String> {
    let updates = shroudforge_loader_config::paths::updates_dir(root);
    fs::create_dir_all(&updates).map_err(|error| error.to_string())?;
    let signal = cancel_signal_for(token);
    let path = cancel_path(root);
    let (exists, existing) = match fs::read_to_string(&path) {
        Ok(existing) => (true, existing),
        Err(error) if error.kind() == ErrorKind::NotFound => (false, String::new()),
        Err(error) => return Err(error.to_string()),
    };
    let already = exists
        && (existing.trim().is_empty()
            || existing.lines().any(|line| {
                let line = line.trim();
                line == "cancel" || line == signal
            }));
    if already {
        return Ok(false);
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    writeln!(file, "{signal}").map_err(|error| error.to_string())?;
    Ok(true)
}

fn read_queue_if_valid(root: &Path) -> Result<Option<Value>, String> {
    let path = update_queue_path(root);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not read {}: {error}", path.display())),
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if !value["items"].is_array() {
        return Ok(None);
    }
    Ok(Some(value))
}

fn localized_notice(locale: &str) -> (&'static str, &'static str) {
    let lang = locale
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match lang.as_str() {
        "de" => (
            "Kiln hält ShroudForge aktuell",
            "Dieses Update wurde abgebrochen, weil Kiln ShroudForge ausführt. Ein Update hier würde ShroudForges eigenen Loader wieder in den Spielordner legen. Aktualisiere stattdessen Kiln im Kiln Launcher.",
        ),
        "es" => (
            "Kiln mantiene ShroudForge al día",
            "Se canceló esta actualización porque Kiln ejecuta ShroudForge. Actualizar desde aquí volvería a poner su propio cargador en la carpeta del juego. Actualiza Kiln desde el lanzador de Kiln.",
        ),
        "fr" => (
            "Kiln maintient ShroudForge à jour",
            "Cette mise à jour a été annulée car Kiln exécute ShroudForge. Mettre à jour depuis cette fenêtre remettrait son propre chargeur dans le dossier du jeu. Mettez plutôt Kiln à jour dans le lanceur Kiln.",
        ),
        "it" => (
            "Kiln mantiene aggiornato ShroudForge",
            "Questo aggiornamento è stato annullato perché è Kiln a eseguire ShroudForge. Aggiornare da qui rimetterebbe il suo loader nella cartella del gioco. Aggiorna invece Kiln dal Kiln Launcher.",
        ),
        "ja" => (
            "ShroudForge の更新は Kiln が行います",
            "Kiln が ShroudForge を実行しているため、この更新はキャンセルされました。ここから更新すると ShroudForge 独自のローダーがゲームフォルダーに戻ってしまいます。代わりに Kiln ランチャーから Kiln を更新してください。",
        ),
        "ko" => (
            "Kiln이 ShroudForge를 최신 상태로 유지합니다",
            "Kiln이 ShroudForge를 실행 중이므로 이 업데이트가 취소되었습니다. 여기서 업데이트하면 ShroudForge 자체 로더가 게임 폴더에 다시 설치됩니다. 대신 Kiln 런처에서 Kiln을 업데이트하세요.",
        ),
        "pl" => (
            "Kiln utrzymuje ShroudForge w aktualnej wersji",
            "Ta aktualizacja została anulowana, ponieważ ShroudForge działa przez Kiln. Aktualizacja stąd przywróciłaby własny loader ShroudForge do folderu gry. Zamiast tego zaktualizuj Kiln w launcherze Kiln.",
        ),
        "pt" => (
            "O Kiln mantém o ShroudForge atualizado",
            "Esta atualização foi cancelada porque o Kiln está executando o ShroudForge. Atualizar por aqui colocaria o loader próprio do ShroudForge de volta na pasta do jogo. Em vez disso, atualize o Kiln no Kiln Launcher.",
        ),
        "ru" => (
            "Kiln сам обновляет ShroudForge",
            "Это обновление отменено, потому что ShroudForge запущен через Kiln. Обновление отсюда вернуло бы собственный загрузчик ShroudForge в папку игры. Вместо этого обновите Kiln в лаунчере Kiln.",
        ),
        "zh" => (
            "Kiln 会自动保持 ShroudForge 为最新版本",
            "由于当前由 Kiln 运行 ShroudForge，本次更新已取消。在这里更新会把 ShroudForge 自己的加载器重新放回游戏文件夹。请在 Kiln 启动器中更新 Kiln。",
        ),
        "nl" => (
            "Kiln houdt ShroudForge up-to-date",
            "Deze update is geannuleerd omdat Kiln ShroudForge uitvoert. Hier updaten zou de eigen loader van ShroudForge terugzetten in de gamemap. Werk in plaats daarvan Kiln bij via de Kiln Launcher.",
        ),
        "sv" => (
            "Kiln håller ShroudForge uppdaterat",
            "Den här uppdateringen avbröts eftersom Kiln kör ShroudForge. Att uppdatera härifrån skulle lägga tillbaka ShroudForges egen laddare i spelmappen. Uppdatera i stället Kiln i Kiln Launcher.",
        ),
        _ => (
            "Kiln keeps ShroudForge up to date",
            "This update was cancelled because Kiln is running ShroudForge. Updating ShroudForge from here would put its own loader back into the game folder. Update Kiln in the Kiln Launcher instead.",
        ),
    }
}

fn write_blocked_notice(root: &Path) -> Result<(), String> {
    let locale = shroudforge_loader_config::config::read_loader(root)
        .ok()
        .and_then(|cfg| cfg.pointer("/general/locale").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| "en-GB".to_owned());
    let (title, message) = localized_notice(&locale);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .max(1);
    let event = json!({
        "id": NOTICE_ID,
        "title": title,
        "message": message,
        "level": "warn",
        "ecosystem": "SF",
        "updatedAt": now,
    });
    shroudforge_loader_config::config::update_state_section(root, "events", |stored| {
        let mut events = stored
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        events[format!("{NOTICE_ID}.json")] = event.clone();
        Ok(events)
    })?;
    // If the player marked an earlier notice read, mark it unread again so Chirper and News show it.
    let marked_read = shroudforge_loader_config::config::read_state_section(root, "news")
        .ok()
        .flatten()
        .is_some_and(|news| {
            ["read", "serverRead"].into_iter().any(|k| {
                news.get(k)
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|id| id.as_str() == Some(NOTICE_ID)))
            }) || ["readAt", "serverReadAt"].into_iter().any(|k| {
                news.get(k)
                    .and_then(Value::as_object)
                    .is_some_and(|obj| obj.contains_key(NOTICE_ID))
            })
        });
    if marked_read {
        let _ = shroudforge_loader_config::config::update_state_section(root, "news", |stored| {
            let Some(stored) = stored else {
                return Ok(json!({"read": [], "readAt": {}}));
            };
            let mut value = stored.clone();
            let mut modified = false;
            for (read_key, read_at_key) in [("read", "readAt"), ("serverRead", "serverReadAt")] {
                if let Some(read) = value.get_mut(read_key).and_then(Value::as_array_mut) {
                    let before = read.len();
                    read.retain(|id| id.as_str() != Some(NOTICE_ID));
                    if read.len() != before {
                        modified = true;
                    }
                }
                if let Some(read_at) = value.get_mut(read_at_key).and_then(Value::as_object_mut)
                    && read_at.remove(NOTICE_ID).is_some()
                {
                    modified = true;
                }
            }
            if modified {
                Ok(value)
            } else {
                Ok(stored.clone())
            }
        });
    }
    Ok(())
}

/// Inspects `shroudforge/updates/update-queue.json`:
/// - if a running queue includes a pending ShroudForge system/installer install, signals cancellation
///   (`cancel-system-update` + `run.cancelRequested = true`) without removing active-run items;
/// - drops any unowned pending ShroudForge system/installer (`install-latest` / `install-staged`) items;
/// - leaves `mod`, `modpack`, `schematic`, `installer`/`uninstall`, and `maintenance` entries untouched;
/// - writes a localized warning notice into ShroudForge's `events` state and logs one warning line.
pub(crate) fn guard(root: &Path) -> Result<GuardOutcome, String> {
    let Some(preview) = read_queue_if_valid(root)? else {
        return Ok(GuardOutcome::default());
    };
    let (active_sys, token, has_unowned) = inspect_queue(&preview);
    let need_cancel = active_sys
        && (preview["run"]["cancelRequested"] != true || !has_cancel_signal(root, token.as_deref()));
    if !need_cancel && !has_unowned {
        return Ok(GuardOutcome::default());
    }

    // Signal first so an active updater worker stops even while it holds the installation lock.
    let mut signalled = false;
    if need_cancel {
        signalled = write_cancel_signal(root, token.as_deref())?;
    }

    let mut outcome = GuardOutcome::default();
    {
        let _lock = shroudforge_loader_config::config::installation_lock(root)?;
        let Some(mut queue) = read_queue_if_valid(root)? else {
            return Ok(GuardOutcome::default());
        };
        let (active_sys, token, _) = inspect_queue(&queue);
        let mut dirty = false;
        if active_sys {
            if write_cancel_signal(root, token.as_deref())? {
                signalled = true;
            }
            if queue["run"]["cancelRequested"] != true {
                queue["run"]["cancelRequested"] = Value::Bool(true);
                outcome.cancelled_run = true;
                dirty = true;
            } else if signalled {
                outcome.cancelled_run = true;
            }
        }
        let active_ids = active_run_ids(&queue);
        if let Some(items) = queue["items"].as_array_mut() {
            let before = items.len();
            items.retain(|item| {
                if !is_system_install_item(item) || !is_pending(item) {
                    return true;
                }
                item["id"]
                    .as_str()
                    .is_some_and(|id| active_ids.contains(id))
            });
            outcome.dropped_items = before - items.len();
            if outcome.dropped_items > 0 {
                dirty = true;
            }
        }
        if dirty {
            shroudforge_loader_config::config::write_json(&update_queue_path(root), &queue)?;
        }
    }

    if outcome.changed() {
        let _ = write_blocked_notice(root);
        let detail = match (outcome.cancelled_run, outcome.dropped_items) {
            (true, 0) => "cancelled a running standalone ShroudForge system update".to_owned(),
            (false, n) => format!("dropped {n} queued standalone ShroudForge system update item(s)"),
            (true, n) => format!(
                "cancelled a running standalone ShroudForge system update and dropped {n} queued item(s)"
            ),
        };
        let _ = shroudforge_logging::append(
            root,
            'W',
            "updater",
            &format!(
                "Kiln's hosted ShroudForge {detail}: Kiln updates its own ShroudForge, and installing \
                 standalone ShroudForge's update puts its own loader back in the game folder"
            ),
        );
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "sf-kiln-guard-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn queue_path(root: &Path) -> PathBuf {
        shroudforge_loader_config::paths::updates_dir(root).join("update-queue.json")
    }

    fn write_queue(root: &Path, queue: &Value) {
        let path = queue_path(root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        shroudforge_loader_config::config::write_json(&path, queue).unwrap();
    }

    fn read_queue(root: &Path) -> Value {
        serde_json::from_slice(&fs::read(queue_path(root)).unwrap()).unwrap()
    }

    fn read_state(root: &Path) -> Value {
        serde_json::from_slice(&fs::read(shroudforge_loader_config::paths::state_file(root)).unwrap()).unwrap()
    }

    #[test]
    fn kiln_cancels_running_system_update_and_writes_localized_notice() {
        let root = temp_root("running");
        shroudforge_loader_config::config::initialize_loader_config(&root).unwrap();
        shroudforge_loader_config::config::update_loader(&root, |cfg| {
            cfg["general"]["locale"] = json!("de");
            Ok(())
        })
        .unwrap();
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [{
                    "id": "system:1.8.6",
                    "kind": "system",
                    "title": "ShroudForge 1.8.6",
                    "version": "1.8.6",
                    "state": "waitingForGame",
                    "selected": true,
                    "runId": "run-42"
                }],
                "run": {
                    "state": "running",
                    "runId": "run-42",
                    "itemIds": ["system:1.8.6"],
                    "installing": false,
                    "cancelable": true,
                    "cancelRequested": false
                }
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: true, dropped_items: 0 });
        assert_eq!(fs::read_to_string(cancel_path(&root)).unwrap().trim(), "run:run-42");
        let q = read_queue(&root);
        assert_eq!(q["run"]["cancelRequested"], true);
        // Active run's item stays in `items` so the worker's `finish_cancelled_queue` can mark it cancelled cleanly.
        assert_eq!(q["items"].as_array().unwrap().len(), 1);

        // Localized warning notice in ShroudForge's events state, valid against event-schema.json
        let state = read_state(&root);
        let event = &state["events"][format!("{NOTICE_ID}.json")];
        let mut keys: Vec<&str> = event.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["ecosystem", "id", "level", "message", "title", "updatedAt"]);
        assert_eq!(event["id"], NOTICE_ID);
        assert_eq!(event["level"], "warn");
        assert_eq!(event["ecosystem"], "SF");
        assert!(event["updatedAt"].as_u64().is_some_and(|t| t > 0));
        assert!(event["title"].as_str().unwrap().contains("Kiln"), "{event}");
        assert!(event["message"].as_str().unwrap().contains("Kiln"), "{event}");
        assert!(event["title"].as_str().unwrap().contains("aktuell"), "German locale: {event}");
        assert!(state.get("news").is_none(), "no news section created when none existed");

        // Second poll while cancel is already requested does nothing (no spam)
        let second = guard(&root).unwrap();
        assert!(!second.changed(), "already cancelled: {second:?}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_drops_queued_system_and_repair_items_and_leaves_other_kinds_alone() {
        let root = temp_root("queued");
        let kept_mod = json!({"id": "mod:proj:alpha", "kind": "mod", "title": "Alpha", "state": "queued", "selected": true});
        let kept_pack = json!({"id": "modpack:proj:pack", "kind": "modpack", "title": "Pack", "state": "queued", "selected": true});
        let kept_schem = json!({"id": "schematic:proj:house", "kind": "schematic", "title": "House", "state": "queued", "selected": true});
        let kept_uninstall = json!({"id": "installer:uninstall", "kind": "installer", "operation": "uninstall", "title": "Uninstall ShroudForge", "state": "queued", "selected": false});
        let kept_maint = json!({"id": "maintenance:keys", "kind": "maintenance", "title": "Migrate", "state": "queued", "selected": true});
        let kept_done_sys = json!({"id": "system:1.8.4", "kind": "system", "title": "ShroudForge 1.8.4", "state": "complete", "selected": false});

        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [
                    {"id": "system:1.8.5-build.49872768295", "kind": "system", "title": "ShroudForge 1.8.5", "state": "queued", "selected": true},
                    {"id": "system:1.8.6", "kind": "system", "operation": "install-staged", "title": "Install staged", "state": "queued", "selected": true},
                    {"id": "installer:install-latest:1.8.6", "kind": "installer", "operation": "install-latest", "title": "Install or repair ShroudForge", "state": "queued", "selected": true},
                    kept_mod,
                    kept_pack,
                    kept_schem,
                    kept_uninstall,
                    kept_maint,
                    kept_done_sys
                ],
                "run": null
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: false, dropped_items: 3 });
        assert!(!cancel_path(&root).exists(), "no active run to cancel");
        let q = read_queue(&root);
        let items = q["items"].as_array().unwrap();
        assert_eq!(items, &[kept_mod, kept_pack, kept_schem, kept_uninstall, kept_maint, kept_done_sys]);

        let state = read_state(&root);
        let event = &state["events"][format!("{NOTICE_ID}.json")];
        assert_eq!(event["id"], NOTICE_ID);
        assert_eq!(event["level"], "warn");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_never_cancels_a_running_non_system_queue() {
        let root = temp_root("non-system-run");
        let mod_item = json!({"id": "mod:proj:alpha", "kind": "mod", "title": "Alpha", "state": "downloading", "selected": true, "runId": "mod-run"});
        let maint_item = json!({"id": "maintenance:m1", "kind": "maintenance", "title": "M1", "state": "queued", "selected": true, "runId": "mod-run"});
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [
                    mod_item,
                    maint_item,
                    {"id": "system:1.8.6", "kind": "system", "title": "ShroudForge 1.8.6", "state": "queued", "selected": false}
                ],
                "run": {
                    "state": "running",
                    "runId": "mod-run",
                    "itemIds": ["mod:proj:alpha", "maintenance:m1"],
                    "cancelRequested": false
                }
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: false, dropped_items: 1 });
        assert!(!cancel_path(&root).exists());
        let q = read_queue(&root);
        assert_eq!(q["run"]["cancelRequested"], false);
        assert_eq!(q["items"].as_array().unwrap(), &[mod_item, maint_item]);

        // Only non-system running, no stale system items: completely untouched
        let second = guard(&root).unwrap();
        assert!(!second.changed());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_reopens_previously_read_notice_and_handles_legacy_run_token() {
        let root = temp_root("reopen");
        shroudforge_loader_config::config::update_state_section(&root, "news", |_| {
            Ok(json!({
                "read": [NOTICE_ID, "other-news"],
                "readAt": { (NOTICE_ID): 1000, "other-news": 2000 }
            }))
        })
        .unwrap();
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [{
                    "id": "installer:install-latest:1.8.6",
                    "kind": "installer",
                    "operation": "install-latest",
                    "state": "downloading",
                    "selected": true
                }],
                "run": {
                    "state": "running",
                    "startedAt": 1700000000u64,
                    "itemIds": ["installer:install-latest:1.8.6"],
                    "cancelRequested": false
                }
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: true, dropped_items: 0 });
        assert_eq!(
            fs::read_to_string(cancel_path(&root)).unwrap().trim(),
            r#"run:legacy:[1700000000,["installer:install-latest:1.8.6"]]"#
        );
        let state = read_state(&root);
        assert_eq!(state["news"]["read"], json!(["other-news"]));
        assert!(state["news"]["readAt"].get(NOTICE_ID).is_none());
        assert_eq!(state["news"]["readAt"]["other-news"], 2000);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_no_queue_file_writes_nothing_and_flush_catches_exit_click() {
        let root = temp_root("empty-and-flush");
        assert_eq!(guard(&root).unwrap(), GuardOutcome::default());
        assert!(!shroudforge_loader_config::paths::updates_dir(&root).exists());
        assert!(!shroudforge_loader_config::paths::state_file(&root).exists());

        // PeriodicGuard::poll runs once, skips within POLL_INTERVAL, then flush runs unconditionally (game exit)
        let mut pg = PeriodicGuard::new(root.clone());
        pg.poll();
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [{
                    "id": "system:1.8.6",
                    "kind": "system",
                    "state": "queued",
                    "selected": true
                }],
                "run": null
            }),
        );
        pg.poll(); // throttled
        assert_eq!(read_queue(&root)["items"].as_array().unwrap().len(), 1);
        pg.flush(); // exit: catches it immediately
        assert!(read_queue(&root)["items"].as_array().unwrap().is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_locales_invalid_json_and_lifecycle_hooks() {
        // Every supported locale has non-empty, schema-bounded title/message
        let locales = ["en-GB", "de", "es", "fr", "it", "ja", "ko", "pl", "pt-BR", "ru", "zh-CN", "nl", "sv"];
        let mut titles = HashSet::new();
        let mut messages = HashSet::new();
        for loc in locales {
            let (title, message) = localized_notice(loc);
            assert!(!title.is_empty() && title.chars().count() <= 120, "{loc}: {title}");
            assert!(!message.is_empty() && message.chars().count() <= 2000, "{loc}: {message}");
            assert!(title.contains("Kiln") && title.contains("ShroudForge"), "{loc}: {title}");
            titles.insert(title);
            messages.insert(message);
        }
        assert_eq!(titles.len(), locales.len());
        assert_eq!(messages.len(), locales.len());
        assert_eq!(localized_notice("de-AT"), localized_notice("de"));
        assert_eq!(localized_notice("unknown"), localized_notice("en-GB"));

        // Corrupt queue JSON is preserved untouched
        let root = temp_root("corrupt");
        let path = queue_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{").unwrap();
        assert_eq!(guard(&root).unwrap(), GuardOutcome::default());
        assert_eq!(fs::read(&path).unwrap(), b"{");
        let _ = fs::remove_dir_all(&root);

        // Lifecycle call sites exist in embedded.rs (start, update, exit)
        let embedded = include_str!("embedded.rs");
        assert!(embedded.contains("kiln_system_update_guard::guard(&game)"));
        assert!(embedded.contains("guard.poll()"));
        assert!(embedded.contains("flush_update_guard()"));
    }
}
