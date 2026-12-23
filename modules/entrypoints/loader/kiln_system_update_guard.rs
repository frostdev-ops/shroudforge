// SPDX-License-Identifier: MIT
//! Kiln layer (KR-2QZ6): while Kiln's hosted ShroudForge runtime runs (`kiln-shroudforge.dll` loaded and this module
//! is not standalone `dbghelp.dll`), stop standalone ShroudForge's `shroudforge-updater.exe` from installing a
//! ShroudForge system update or repair (which puts standalone ShroudForge's `dbghelp.dll` back in the game folder).
//!
//! Why here instead of in `modules/modloader/ui` or `modules/updater`: Kiln only builds `shroudforge-runtime.dll` and
//! `kfc-runtime.dll`. The Modloader window and Updater in `<game>/shroudforge/` are the player's own upstream binaries.
//!
//! Guarantees:
//! - Inactive unless Kiln is hosting this runtime ([`hosted_by_kiln`]): a standalone ShroudForge never runs it.
//! - Steady-state cost while playing: one `stat` (`fs::metadata`) every 1.5 s; zero reads or JSON parses when
//!   `update-queue.json` is absent or unchanged, and non-blocking locks (`try_installation_lock`) so the mod loop
//!   never stalls on the updater.
//! - Never cancels or modifies `mod`, `modpack`, `schematic`, `installer/uninstall`, or `maintenance` items. In a
//!   mixed run that also has mod/modpack/schematic items, cancels only the system item(s) rather than the whole run.
//! - Never interrupts a non-cancellable active step (`installing && !cancelable`), never leaves orphaned staged
//!   system-update files when no worker is running, and never overwrites a damaged or locked `state.json`.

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
const FLUSH_LOCK_WAIT: Duration = Duration::from_millis(250);

/// True only when Kiln's adapter (`kiln-shroudforge.dll`) hosts this runtime in this process (not standalone
/// `dbghelp.dll`, which exports `KfcRuntimeAbi` itself, and not `shroudforge.exe` running without Kiln).
#[cfg(windows)]
pub(crate) fn hosted_by_kiln() -> bool {
    use std::ffi::{c_char, c_void};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut *mut c_void) -> i32;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
    }
    static ANCHOR: u8 = 0;
    const FROM_ADDR_UNCHANGED: u32 = 0x4 | 0x2;
    let mut own = std::ptr::null_mut();
    let standalone = unsafe {
        GetModuleHandleExW(FROM_ADDR_UNCHANGED, (&raw const ANCHOR).cast(), &mut own) != 0
            && !own.is_null()
            && !GetProcAddress(own, c"KfcRuntimeAbi".as_ptr()).is_null()
    };
    if standalone {
        return false;
    }
    let adapter: Vec<u16> = "kiln-shroudforge.dll\0".encode_utf16().collect();
    unsafe { !GetModuleHandleW(adapter.as_ptr()).is_null() }
}

#[cfg(not(windows))]
pub(crate) fn hosted_by_kiln() -> bool {
    false
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct GuardOutcome {
    pub cancelled_run: bool,
    pub cancelled_items: usize,
    pub dropped_items: usize,
    pub deferred: bool,
}

impl GuardOutcome {
    pub(crate) fn changed(&self) -> bool {
        self.cancelled_run || self.cancelled_items > 0 || self.dropped_items > 0
    }
}

#[derive(Debug, PartialEq, Eq)]
enum GuardStep {
    Busy,
    Done(GuardOutcome),
}

pub(crate) struct PeriodicGuard {
    root: PathBuf,
    last_check: Option<Instant>,
    last_stamp: Option<(u64, Option<SystemTime>)>,
    retry_queue: bool,
    pending_notice: bool,
}

impl PeriodicGuard {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            last_check: None,
            last_stamp: None,
            retry_queue: false,
            pending_notice: false,
        }
    }

    pub(crate) fn poll(&mut self) {
        if self.last_check.is_some_and(|t| t.elapsed() < POLL_INTERVAL) {
            return;
        }
        self.last_check = Some(Instant::now());
        if self.pending_notice {
            // Ok(false) = lock busy (keep retrying); Ok(true) or Err (damaged state.json) = stop retrying
            if !matches!(write_blocked_notice(&self.root, Duration::ZERO), Ok(false)) {
                self.pending_notice = false;
            }
        }
        let stamp = queue_stamp(&self.root);
        if stamp.is_none() {
            self.last_stamp = None;
            self.retry_queue = false;
            return;
        }
        if !self.retry_queue && self.last_stamp == stamp {
            return;
        }
        match guard_inner(&self.root, Duration::ZERO, false) {
            Ok(GuardStep::Busy) => self.retry_queue = true,
            Ok(GuardStep::Done(out)) => {
                self.last_stamp = queue_stamp(&self.root);
                self.retry_queue = out.deferred;
                if out.changed() {
                    self.finish_notice(&out, Duration::ZERO);
                }
            }
            Err(_) => {
                self.last_stamp = stamp;
                self.retry_queue = false;
            }
        }
    }

    pub(crate) fn flush(&mut self) {
        self.last_check = Some(Instant::now());
        if let Ok(GuardStep::Done(out)) = guard_inner(&self.root, FLUSH_LOCK_WAIT, true) {
            self.last_stamp = queue_stamp(&self.root);
            self.retry_queue = out.deferred;
            if out.changed() {
                self.finish_notice(&out, FLUSH_LOCK_WAIT);
                return;
            }
        }
        if self.pending_notice {
            let _ = write_blocked_notice(&self.root, FLUSH_LOCK_WAIT);
            self.pending_notice = false;
        }
    }

    fn finish_notice(&mut self, out: &GuardOutcome, wait: Duration) {
        if matches!(write_blocked_notice(&self.root, wait), Ok(false)) {
            self.pending_notice = true;
        }
        log_outcome(&self.root, out);
    }
}

pub(crate) fn guard_startup(root: &Path) -> Result<GuardOutcome, String> {
    match guard_inner(root, FLUSH_LOCK_WAIT, false)? {
        GuardStep::Busy => Ok(GuardOutcome::default()),
        GuardStep::Done(out) => {
            if out.changed() {
                let _ = write_blocked_notice(root, FLUSH_LOCK_WAIT);
                log_outcome(root, &out);
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
pub(crate) fn guard(root: &Path) -> Result<GuardOutcome, String> {
    guard_startup(root)
}

fn update_queue_path(root: &Path) -> PathBuf {
    shroudforge_loader_config::paths::updates_dir(root).join("update-queue.json")
}

fn cancel_path(root: &Path) -> PathBuf {
    shroudforge_loader_config::paths::updates_dir(root).join("cancel-system-update")
}

fn queue_stamp(root: &Path) -> Option<(u64, Option<SystemTime>)> {
    let meta = fs::metadata(update_queue_path(root)).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn is_system_install_item(item: &Value) -> bool {
    match item["kind"].as_str() {
        Some("system") => true,
        Some("installer") => matches!(item["operation"].as_str(), Some("install-latest" | "install-staged")),
        _ => false,
    }
}

fn is_pending(item: &Value) -> bool {
    !matches!(item["state"].as_str(), Some("complete" | "error" | "cancelled"))
}

fn is_user_work_item(item: &Value) -> bool {
    match item["kind"].as_str() {
        Some("mod" | "modpack" | "schematic") => true,
        Some("installer") => item["operation"].as_str() == Some("uninstall"),
        _ => false,
    }
}

/// Same run identity as `modules/updater/queue/update_queue_storage.rs::update_queue_run_token`.
fn run_token(run: &Value) -> Option<String> {
    if let Some(run_id) = run["runId"].as_str().filter(|v| !v.is_empty()) {
        return Some(run_id.to_owned());
    }
    let started_at = run["startedAt"].as_u64()?;
    let mut ids: Vec<&str> = run["itemIds"].as_array()?.iter().filter_map(Value::as_str).collect();
    ids.sort_unstable();
    serde_json::to_string(&(started_at, ids)).ok().map(|v| format!("legacy:{v}"))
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

struct Plan {
    cancel_whole_run: bool,
    run_token: Option<String>,
    cancel_item_ids: HashSet<String>,
    has_unowned_system: bool,
    deferred: bool,
}

fn plan_queue(queue: &Value, exiting: bool) -> Plan {
    let Some(items) = queue["items"].as_array() else {
        return Plan {
            cancel_whole_run: false,
            run_token: None,
            cancel_item_ids: HashSet::new(),
            has_unowned_system: false,
            deferred: false,
        };
    };
    let active_ids = active_run_ids(queue);
    let active_item_id = queue["run"]["activeItemId"].as_str();
    let non_cancelable = queue["run"]["installing"] == true && queue["run"]["cancelable"] != true;
    let mut active_sys = Vec::new();
    let mut active_user_work = false;
    let mut has_unowned_system = false;
    for item in items {
        if !is_pending(item) {
            continue;
        }
        let id = item["id"].as_str();
        let owned = id.is_some_and(|id| active_ids.contains(id));
        if is_system_install_item(item) {
            if owned {
                if let Some(id) = id {
                    active_sys.push(id.to_owned());
                }
            } else {
                has_unowned_system = true;
            }
        } else if owned && is_user_work_item(item) {
            active_user_work = true;
        }
    }
    let mut cancel_whole_run = false;
    let mut cancel_item_ids = HashSet::new();
    let mut deferred = false;
    if !active_sys.is_empty() {
        if active_user_work {
            // Mixed run: cancel only non-active system items so the player's mod/modpack/schematic installs continue.
            for id in &active_sys {
                if active_item_id != Some(id.as_str()) {
                    cancel_item_ids.insert(id.clone());
                } else if exiting && !non_cancelable {
                    cancel_whole_run = true;
                } else {
                    deferred = true;
                }
            }
        } else if non_cancelable {
            deferred = true;
        } else {
            cancel_whole_run = true;
        }
    }
    let run_token = cancel_whole_run.then(|| run_token(&queue["run"])).flatten();
    Plan { cancel_whole_run, run_token, cancel_item_ids, has_unowned_system, deferred }
}

fn cancel_signal_for(token: Option<&str>) -> String {
    token.map(|t| format!("run:{t}")).unwrap_or_else(|| "cancel".to_owned())
}

fn signal_present(existing: &str, signal: &str) -> bool {
    existing.trim().is_empty() || existing.lines().any(|l| matches!(l.trim(), "cancel") || l.trim() == signal)
}

fn has_cancel_signal(root: &Path, token: Option<&str>) -> bool {
    let signal = cancel_signal_for(token);
    fs::read_to_string(cancel_path(root)).is_ok_and(|s| signal_present(&s, &signal))
}

/// Same cancellation file format as `modules/updater/system-updates/clear_staged_update.rs`.
fn write_cancel_signal(root: &Path, token: Option<&str>) -> Result<bool, String> {
    let updates = shroudforge_loader_config::paths::updates_dir(root);
    fs::create_dir_all(&updates).map_err(|e| e.to_string())?;
    let signal = cancel_signal_for(token);
    let path = cancel_path(root);
    match fs::read_to_string(&path) {
        Ok(existing) if signal_present(&existing, &signal) => return Ok(false),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| e.to_string())?;
    writeln!(file, "{signal}").map_err(|e| e.to_string())?;
    Ok(true)
}

fn read_queue_if_valid(root: &Path) -> Result<Option<Value>, String> {
    let path = update_queue_path(root);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    Ok(value["items"].is_array().then_some(value))
}

fn acquire_lock_bounded(root: &Path, wait: Duration) -> Result<Option<fs::File>, String> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(lock) = shroudforge_loader_config::config::try_installation_lock(root)? {
            return Ok(Some(lock));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Remove orphaned staged system-update artifacts when no updater run or worker process owns them.
fn clean_orphaned_staged_update(root: &Path) {
    #[cfg(windows)]
    let _worker_lock = match shroudforge_loader_config::update_queue_lock::acquire_queue_worker_mutex(root) {
        Ok(Some(lock)) => lock,
        _ => return,
    };
    let updates = shroudforge_loader_config::paths::updates_dir(root);
    for file in ["pending.ready", "download.zip"] {
        let _ = fs::remove_file(updates.join(file));
    }
    for dir in ["pending", "pending-download"] {
        let _ = fs::remove_dir_all(updates.join(dir));
    }
}

fn guard_inner(root: &Path, lock_wait: Duration, exiting: bool) -> Result<GuardStep, String> {
    let Some(preview) = read_queue_if_valid(root)? else {
        return Ok(GuardStep::Done(GuardOutcome::default()));
    };
    let plan = plan_queue(&preview, exiting);
    let need_run_cancel = plan.cancel_whole_run
        && (preview["run"]["cancelRequested"] != true || !has_cancel_signal(root, plan.run_token.as_deref()));
    if !need_run_cancel && plan.cancel_item_ids.is_empty() && !plan.has_unowned_system {
        return Ok(GuardStep::Done(GuardOutcome { deferred: plan.deferred, ..GuardOutcome::default() }));
    }

    // Signal before taking the lock so an active worker stops even while holding `.shroudforge-write.lock`.
    let mut signalled = false;
    if need_run_cancel {
        signalled = write_cancel_signal(root, plan.run_token.as_deref())?;
    }

    let Some(_lock) = acquire_lock_bounded(root, lock_wait)? else {
        return Ok(GuardStep::Busy);
    };
    let Some(mut queue) = read_queue_if_valid(root)? else {
        return Ok(GuardStep::Done(GuardOutcome::default()));
    };
    let plan = plan_queue(&queue, exiting);
    let mut out = GuardOutcome { deferred: plan.deferred, ..GuardOutcome::default() };
    let mut dirty = false;
    if plan.cancel_whole_run {
        if write_cancel_signal(root, plan.run_token.as_deref())? {
            signalled = true;
        }
        if queue["run"]["cancelRequested"] != true {
            queue["run"]["cancelRequested"] = Value::Bool(true);
            out.cancelled_run = true;
            dirty = true;
        } else if signalled {
            out.cancelled_run = true;
        }
    }
    let active_ids = active_run_ids(&queue);
    let (cancel_title, _) = localized_notice(&read_locale(root));
    if let Some(items) = queue["items"].as_array_mut() {
        for item in items.iter_mut() {
            if item["id"].as_str().is_some_and(|id| plan.cancel_item_ids.contains(id)) {
                item["state"] = Value::String("cancelled".into());
                item["selected"] = Value::Bool(false);
                item["message"] = Value::String(cancel_title.into());
                out.cancelled_items += 1;
                dirty = true;
            }
        }
        let before = items.len();
        items.retain(|item| {
            !is_system_install_item(item)
                || !is_pending(item)
                || item["id"].as_str().is_some_and(|id| active_ids.contains(id))
        });
        out.dropped_items = before - items.len();
        dirty |= out.dropped_items > 0;
    }
    if dirty {
        shroudforge_loader_config::config::write_json(&update_queue_path(root), &queue)?;
    }
    if out.dropped_items > 0 && queue["run"]["state"] != "running" {
        clean_orphaned_staged_update(root);
    }
    Ok(GuardStep::Done(out))
}

fn read_locale(root: &Path) -> String {
    shroudforge_loader_config::config::read_loader(root)
        .ok()
        .and_then(|cfg| cfg.pointer("/general/locale").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| "en-GB".to_owned())
}

fn localized_notice(locale: &str) -> (&'static str, &'static str) {
    match locale.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase().as_str() {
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

/// Writes the localized warning event into `state.json` (and clears any earlier read marker in `news` if present)
/// in one atomic lock/read/write. Returns `Ok(false)` if the lock is contended; preserves damaged `state.json`.
fn write_blocked_notice(root: &Path, wait: Duration) -> Result<bool, String> {
    let (title, message) = localized_notice(&read_locale(root));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs().max(1);
    let event = json!({
        "id": NOTICE_ID,
        "title": title,
        "message": message,
        "level": "warn",
        "ecosystem": "SF",
        "updatedAt": now,
    });
    shroudforge_loader_config::config::try_update_state(root, wait, |state| {
        if !state.get("events").is_some_and(Value::is_object) {
            state["events"] = json!({});
        }
        state["events"][format!("{NOTICE_ID}.json")] = event;
        if let Some(news) = state.get_mut("news").and_then(Value::as_object_mut) {
            for (read_key, read_at_key) in [("read", "readAt"), ("serverRead", "serverReadAt")] {
                if let Some(read) = news.get_mut(read_key).and_then(Value::as_array_mut) {
                    read.retain(|id| id.as_str() != Some(NOTICE_ID));
                }
                if let Some(read_at) = news.get_mut(read_at_key).and_then(Value::as_object_mut) {
                    read_at.remove(NOTICE_ID);
                }
            }
        }
        Ok(true)
    })
}

fn log_outcome(root: &Path, out: &GuardOutcome) {
    let mut parts = Vec::new();
    if out.cancelled_run {
        parts.push("cancelled a running standalone ShroudForge system update".to_owned());
    }
    if out.cancelled_items > 0 {
        parts.push(format!("cancelled {} standalone ShroudForge system item(s) in a mixed run", out.cancelled_items));
    }
    if out.dropped_items > 0 {
        parts.push(format!("dropped {} queued standalone ShroudForge system update item(s)", out.dropped_items));
    }
    let _ = shroudforge_logging::append(
        root,
        'W',
        "updater",
        &format!(
            "Kiln's hosted ShroudForge {}: Kiln updates its own ShroudForge, and installing \
             standalone ShroudForge's update puts its own loader back in the game folder",
            parts.join(" and ")
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "sf-kiln-guard-{name}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_queue(root: &Path, queue: &Value) {
        let path = update_queue_path(root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        shroudforge_loader_config::config::write_json(&path, queue).unwrap();
    }

    fn read_queue(root: &Path) -> Value {
        serde_json::from_slice(&fs::read(update_queue_path(root)).unwrap()).unwrap()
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
                    "id": "system:1.8.6", "kind": "system", "title": "ShroudForge 1.8.6",
                    "version": "1.8.6", "state": "waitingForGame", "selected": true, "runId": "run-42"
                }],
                "run": {
                    "state": "running", "runId": "run-42", "itemIds": ["system:1.8.6"],
                    "installing": false, "cancelable": true, "cancelRequested": false
                }
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: true, cancelled_items: 0, dropped_items: 0, deferred: false });
        assert_eq!(fs::read_to_string(cancel_path(&root)).unwrap().trim(), "run:run-42");
        let q = read_queue(&root);
        assert_eq!(q["run"]["cancelRequested"], true);
        assert_eq!(q["items"].as_array().unwrap().len(), 1);

        let state = read_state(&root);
        let event = &state["events"][format!("{NOTICE_ID}.json")];
        assert_eq!(event["id"], NOTICE_ID);
        assert_eq!(event["level"], "warn");
        assert_eq!(event["ecosystem"], "SF");
        assert!(event["title"].as_str().unwrap().contains("aktuell"), "{event}");
        assert!(state.get("news").is_none());

        assert!(!guard(&root).unwrap().changed());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_drops_queued_system_and_repair_items_cleans_orphans_and_leaves_other_kinds_alone() {
        let root = temp_root("queued");
        let updates = shroudforge_loader_config::paths::updates_dir(&root);
        fs::create_dir_all(updates.join("pending")).unwrap();
        fs::write(updates.join("pending/dbghelp.dll"), b"staged").unwrap();
        fs::write(updates.join("pending.ready"), b"{}").unwrap();
        fs::write(updates.join("download.zip"), b"zip").unwrap();
        let kept_mod = json!({"id": "mod:proj:alpha", "kind": "mod", "title": "Alpha", "state": "queued", "selected": true});
        let kept_pack = json!({"id": "modpack:proj:pack", "kind": "modpack", "title": "Pack", "state": "queued", "selected": true});
        let kept_schem = json!({"id": "schematic:proj:house", "kind": "schematic", "title": "House", "state": "queued", "selected": true});
        let kept_uninstall = json!({"id": "installer:uninstall", "kind": "installer", "operation": "uninstall", "state": "queued", "selected": false});
        let kept_maint = json!({"id": "maintenance:keys", "kind": "maintenance", "state": "queued", "selected": true});
        let kept_done_sys = json!({"id": "system:1.8.4", "kind": "system", "state": "complete", "selected": false});

        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [
                    {"id": "system:1.8.5", "kind": "system", "state": "queued", "selected": true},
                    {"id": "system:1.8.6", "kind": "system", "operation": "install-staged", "state": "queued", "selected": true},
                    {"id": "installer:install-latest:1.8.6", "kind": "installer", "operation": "install-latest", "state": "queued", "selected": true},
                    kept_mod, kept_pack, kept_schem, kept_uninstall, kept_maint, kept_done_sys
                ],
                "run": null
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: false, cancelled_items: 0, dropped_items: 3, deferred: false });
        assert!(!cancel_path(&root).exists());
        assert!(!updates.join("pending.ready").exists() && !updates.join("pending").exists() && !updates.join("download.zip").exists());
        assert_eq!(read_queue(&root)["items"].as_array().unwrap(), &[kept_mod, kept_pack, kept_schem, kept_uninstall, kept_maint, kept_done_sys]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_never_cancels_a_running_non_system_queue() {
        let root = temp_root("non-system-run");
        let mod_item = json!({"id": "mod:proj:alpha", "kind": "mod", "state": "downloading", "selected": true, "runId": "mod-run"});
        let maint_item = json!({"id": "maintenance:m1", "kind": "maintenance", "state": "queued", "selected": true, "runId": "mod-run"});
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [mod_item, maint_item, {"id": "system:1.8.6", "kind": "system", "state": "queued", "selected": false}],
                "run": {"state": "running", "runId": "mod-run", "itemIds": ["mod:proj:alpha", "maintenance:m1"], "cancelRequested": false}
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: false, cancelled_items: 0, dropped_items: 1, deferred: false });
        assert!(!cancel_path(&root).exists());
        let q = read_queue(&root);
        assert_eq!(q["run"]["cancelRequested"], false);
        assert_eq!(q["items"].as_array().unwrap(), &[mod_item, maint_item]);
        assert!(!guard(&root).unwrap().changed());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_mixed_run_cancels_only_system_item_and_preserves_mod_installs() {
        let root = temp_root("mixed-run");
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [
                    {"id": "mod:proj:alpha", "kind": "mod", "title": "Alpha", "state": "downloading", "selected": true, "runId": "mix-1"},
                    {"id": "system:1.8.6", "kind": "system", "title": "ShroudForge 1.8.6", "state": "queued", "selected": true, "runId": "mix-1"}
                ],
                "run": {
                    "state": "running", "runId": "mix-1", "activeItemId": "mod:proj:alpha",
                    "itemIds": ["mod:proj:alpha", "system:1.8.6"],
                    "installing": false, "cancelable": true, "cancelRequested": false
                }
            }),
        );

        let out = guard(&root).unwrap();
        assert_eq!(out, GuardOutcome { cancelled_run: false, cancelled_items: 1, dropped_items: 0, deferred: false });
        assert!(!cancel_path(&root).exists(), "must not cancel the whole run while mod installs are pending");
        let q = read_queue(&root);
        assert_eq!(q["run"]["cancelRequested"], false, "mod run stays active: {q}");
        assert_eq!(q["items"][0]["state"], "downloading", "mod untouched: {q}");
        assert_eq!(q["items"][1]["state"], "cancelled", "system item cancelled: {q}");
        assert_eq!(q["items"][1]["selected"], false);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_defers_while_active_step_is_installing_and_non_cancellable() {
        let root = temp_root("non-cancelable");
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [{"id": "system:1.8.6", "kind": "system", "state": "installing", "selected": true, "runId": "run-inst"}],
                "run": {
                    "state": "running", "runId": "run-inst", "activeItemId": "system:1.8.6",
                    "itemIds": ["system:1.8.6"], "installing": true, "cancelable": false, "cancelRequested": false
                }
            }),
        );
        let out = guard(&root).unwrap();
        assert!(!out.changed() && out.deferred, "{out:?}");
        assert!(!cancel_path(&root).exists());
        assert_eq!(read_queue(&root)["run"]["cancelRequested"], false);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_reopens_previously_read_notice_and_handles_legacy_run_token() {
        let root = temp_root("reopen");
        shroudforge_loader_config::config::update_state_section(&root, "news", |_| {
            Ok(json!({"read": [NOTICE_ID, "other-news"], "readAt": { (NOTICE_ID): 1000, "other-news": 2000 }}))
        })
        .unwrap();
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [{"id": "installer:install-latest:1.8.6", "kind": "installer", "operation": "install-latest", "state": "downloading", "selected": true}],
                "run": {"state": "running", "startedAt": 1700000000u64, "itemIds": ["installer:install-latest:1.8.6"], "cancelRequested": false}
            }),
        );

        let out = guard(&root).unwrap();
        assert!(out.cancelled_run);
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
    fn kiln_damaged_or_locked_state_is_harmless_and_poll_never_blocks() {
        // Damaged state.json is preserved untouched while cancellation still succeeds
        let root = temp_root("damaged-state");
        let state_path = shroudforge_loader_config::paths::state_file(&root);
        fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        fs::write(&state_path, b"{corrupt").unwrap();
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [{"id": "system:1.8.6", "kind": "system", "state": "queued", "selected": true}],
                "run": null
            }),
        );
        assert_eq!(guard(&root).unwrap().dropped_items, 1);
        assert_eq!(fs::read(&state_path).unwrap(), b"{corrupt", "damaged state.json preserved");
        assert!(read_queue(&root)["items"].as_array().unwrap().is_empty());

        // Held installation lock: PeriodicGuard::poll returns immediately (non-blocking) and retries once released
        write_queue(
            &root,
            &json!({
                "schemaVersion": 1,
                "items": [{"id": "system:1.8.7", "kind": "system", "state": "queued", "selected": true}],
                "run": null
            }),
        );
        let lock = shroudforge_loader_config::config::installation_lock(&root).unwrap();
        let mut pg = PeriodicGuard::new(root.clone());
        let t0 = Instant::now();
        pg.poll();
        assert!(t0.elapsed() < Duration::from_millis(200), "poll must not block on held lock");
        assert!(pg.retry_queue, "contended poll schedules retry");
        assert_eq!(read_queue(&root)["items"].as_array().unwrap().len(), 1);
        drop(lock);
        pg.last_check = None; // simulate next interval
        pg.poll();
        assert!(!pg.retry_queue);
        assert!(read_queue(&root)["items"].as_array().unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_no_queue_file_writes_nothing_and_flush_catches_exit_click() {
        let root = temp_root("empty-and-flush");
        assert_eq!(guard(&root).unwrap(), GuardOutcome::default());
        assert!(!shroudforge_loader_config::paths::updates_dir(&root).exists());
        assert!(!shroudforge_loader_config::paths::state_file(&root).exists());

        let mut pg = PeriodicGuard::new(root.clone());
        pg.poll();
        write_queue(
            &root,
            &json!({"schemaVersion": 1, "items": [{"id": "system:1.8.6", "kind": "system", "state": "queued", "selected": true}], "run": null}),
        );
        pg.poll(); // throttled
        assert_eq!(read_queue(&root)["items"].as_array().unwrap().len(), 1);
        pg.flush(); // exit catches it immediately
        assert!(read_queue(&root)["items"].as_array().unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kiln_locales_invalid_json_hosted_gate_and_lifecycle_hooks() {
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
        let path = update_queue_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{").unwrap();
        assert_eq!(guard(&root).unwrap(), GuardOutcome::default());
        assert_eq!(fs::read(&path).unwrap(), b"{");
        let _ = fs::remove_dir_all(&root);

        // Without kiln-shroudforge.dll loaded (standalone ShroudForge or CLI), hosted_by_kiln() is false
        assert!(!hosted_by_kiln());

        // Lifecycle call sites in embedded.rs are gated by hosted_by_kiln()
        let embedded = include_str!("embedded.rs");
        assert!(embedded.contains("if kiln_system_update_guard::hosted_by_kiln()"));
        assert!(embedded.contains("kiln_system_update_guard::guard_startup(&game)"));
        assert!(embedded.contains("guard.poll()"));
        assert!(embedded.contains("flush_update_guard()"));
    }
}
