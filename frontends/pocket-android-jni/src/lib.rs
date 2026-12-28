//! JNI bridge between the PocketHLE-Reborn core/library and the Android
//! frontend. The Java side talks to this crate exclusively through
//! UTF-8 JSON strings — that keeps the FFI surface small and removes
//! any need for shared Kotlin/Rust data classes.
//!
//! Exposed methods (all on `com.pockethle.app.NativeBridge`):
//!
//! * `banner()` — sanity string showing the loaded version.
//! * `listGames(libraryRoot)` — JSON array of [`pocket_library::GameEntry`].
//! * `prepareImport` / cabinet-platform choice / `commitPreparedImport` — transactional import.
//! * `removeGame(libraryRoot, id)` — `"ok"` or `"err: ..."`.
//! * `readConfig(libraryRoot)` — JSON of [`pocket_library::LauncherConfig`].
//! * `writeConfigChanges(libraryRoot, originalJson, json)` — merge edited preferences.
//! * `readGameSettings(libraryRoot, id)` — JSON of per-game settings.
//! * `writeGameSettings(libraryRoot, id, json)` — persist per-game settings.
//! * `nativeStartGameWithDiagnostic` / `nativePollFrame` / `nativeSendInput` /
//!   `nativeRequestStop` / `nativeFinishGame` — session-based
//!   replacement that streams framebuffers to the UI as the guest
//!   draws them, forwards touches and D-pad presses to the kernel,
//!   and lets the user quit cleanly via Back. See the `runner` module for
//!   the implementation rationale.

mod bluetooth;
mod camera;
mod checkpoint_io;
mod colors_trace;
mod gps;
mod graphics;
mod gtshell;
mod internet;
mod power;
mod runner;
mod sensor;
mod vibration;

use anyhow::Context;
use std::path::Path;
use std::path::PathBuf;

use jni::objects::{JClass, JString};
use jni::sys::{jbyteArray, jint, jlong, jshortArray, jstring};
use jni::JNIEnv;

use pocket_core::kernel::InputEvent;
use pocket_library::{gpu_profile::initialize_profiles, GameSettings, Library};

use crate::runner::{InputCommand, Session};

// A running or still-joining session can write saves. Keep backups/removal exclusive
// with session creation, and retain the count until the worker has joined.
static LIBRARY_SESSIONS: std::sync::Mutex<usize> = std::sync::Mutex::new(0);

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_libraryBackup<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    archive: JString<'local>,
    mode: jint,
) -> jstring {
    let result = (|| -> anyhow::Result<()> {
        let sessions = LIBRARY_SESSIONS
            .lock()
            .map_err(|_| anyhow::anyhow!("Library lock unavailable"))?;
        anyhow::ensure!(
            *sessions == 0,
            "Stop the running game before backup/restore"
        );
        let root = jstring_to_path(&mut env, library_root).context("Missing library root")?;
        let archive = jstring_to_path(&mut env, archive).context("Missing ZIP path")?;
        use pocket_library::backup::{self, RestoreMode};
        match mode {
            -1 => backup::save(&root, &archive),
            0 => backup::restore(&root, &archive, RestoreMode::MergeNoOverwrite),
            1 => backup::restore(&root, &archive, RestoreMode::MergeOverwrite),
            2 => backup::restore(&root, &archive, RestoreMode::Replace),
            _ => anyhow::bail!("Unknown restore mode"),
        }
    })();
    new_jstring(
        &env,
        match result {
            Ok(()) => serde_json::json!({"ok": true}).to_string(),
            Err(error) => error_json(&format!("{error:#}")),
        },
    )
}

fn about_banner() -> String {
    format!(
        concat!(
            "PocketHLE-Reborn v{} (Android)\n",
            "PocketHLE-Reborn fork — guizmox\n",
            "https://github.com/guizmox/PocketHLE-Reborn\n\n",
            "Original PocketHLE project — j92580498-max\n",
            "https://github.com/j92580498-max/PocketHLE\n\n",
            "Former repository of the Reborn fork\n",
            "https://github.com/guizmox/PocketHLE\n\n",
            "GTShell support + WinCE initial implementation — Katamaran21\n",
            "https://github.com/Katamaran21/PocketHLE-GTShell\n\n",
            "Thanks\n{}"
        ),
        env!("CARGO_PKG_VERSION"),
        pocket_library::SPECIAL_THANKS.join("\n")
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_banner<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    init_logger();
    let banner = about_banner();
    new_jstring(&env, banner)
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_MainActivity_banner<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    init_logger();
    new_jstring(&env, about_banner())
}

/// Explicit offline save action from Colors' startup dialog, before game launch.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_unlockColorsTurfWars<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing root")?;
        let id = jstring_to_string(&mut env, id).context("missing ID")?;
        let library = Library::open(&root)?;
        let game = library
            .games()
            .iter()
            .find(|game| game.id == id)
            .context("unknown game")?;
        pocket_library::colors_save::unlock_turf_wars(game, &root)
    })();
    new_jstring(
        &env,
        match result {
            Ok(message) => serde_json::json!({"ok": true, "message": message}).to_string(),
            Err(error) => error_json(&format!("Could not unlock Colors menus: {error:#}")),
        },
    )
}

/// Available languages for the selected Colors installation, not another variant.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_colorsLanguages<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root)
            .ok_or_else(|| anyhow::anyhow!("missing root"))?;
        let id = jstring_to_string(&mut env, id).ok_or_else(|| anyhow::anyhow!("missing ID"))?;
        let lib = Library::open(&root)?;
        let game = lib
            .games()
            .iter()
            .find(|game| game.id == id)
            .ok_or_else(|| anyhow::anyhow!("unknown game"))?;
        Ok(serde_json::to_string(&pocket_library::colors_languages(
            game, &root,
        ))?)
    })();
    match result {
        Ok(body) => new_jstring(&env, body),
        Err(error) => new_jstring(&env, error_json(&format!("colorsLanguages: {error:#}"))),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_hardwareProfiles<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    action: JString<'local>,
    kind: JString<'local>,
    id: JString<'local>,
    data: jni::objects::JByteArray<'local>,
) -> jstring {
    use pocket_library::gpu_profile::{
        delete_profile, export_profile, import_profile, profile_files, MAX_PROFILE_BYTES,
    };
    use serde_json::json;

    init_logger();
    let result = (|| -> Result<_, String> {
        let root = jstring_to_path(&mut env, library_root).ok_or("Missing library root")?;
        let warnings = initialize_profiles(&root);
        let action = jstring_to_string(&mut env, action).ok_or("Missing action")?;
        let kind = jstring_to_string(&mut env, kind).ok_or("Missing profile type")?;
        let id = jstring_to_string(&mut env, id).ok_or("Missing profile id")?;
        match action.as_str() {
            "initialize" => return Ok(json!({"warnings": warnings.join("\n\n")})),
            "choices" => return Ok(json!({"processor_profiles": processor_profiles(true)})),
            "list" => return Ok(json!({"files": profile_files(&root)?})),
            "import" => {
                if data.is_null()
                    || env.get_array_length(&data).map_err(|e| e.to_string())? as usize
                        > MAX_PROFILE_BYTES
                {
                    return Err("Missing or oversized profile document".into());
                }
                let bytes = env.convert_byte_array(&data).map_err(|e| e.to_string())?;
                import_profile(&root, &kind, &bytes)?;
            }
            "export" => {
                let bytes = export_profile(&root, &kind, &id)?;
                let text = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
                return Ok(json!({"text": text}));
            }
            "delete" => delete_profile(&root, &kind, &id)?,
            _ => return Err("Unknown hardware profile action".into()),
        }
        Ok(json!({}))
    })();
    let value = result.unwrap_or_else(|error| json!({"error": error}));
    new_jstring(&env, value.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_listGames<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
) -> jstring {
    init_logger();
    let root = match jstring_to_path(&mut env, library_root) {
        Some(p) => p,
        None => return new_jstring(&env, error_json("missing library root")),
    };
    let result = (|| -> anyhow::Result<String> {
        let lib = Library::open(&root)?;
        let games = lib
            .games()
            .iter()
            .map(|game| {
                let mut value = serde_json::to_value(game)?;
                let (gizmondo, title_id) =
                    pocket_library::analysis::game_card_identity(game, &root);
                value["is_gizmondo"] = gizmondo.into();
                value["title_id"] = serde_json::to_value(title_id)?;
                let card = pocket_library::analysis::game_card_display(game, &root, gizmondo);
                value["target_label"] = card.target.into();
                value["screen_width"] = card.size.0.into();
                value["screen_height"] = card.size.1.into();
                value["custom_settings"] = game.settings.has_custom_settings(lib.config()).into();
                value["graphics_api"] = card.graphics_api.into();
                Ok(value)
            })
            .collect::<Result<Vec<serde_json::Value>, serde_json::Error>>()?;
        Ok(serde_json::to_string(&games)?)
    })();
    match result {
        Ok(j) => new_jstring(&env, j),
        Err(e) => new_jstring(&env, error_json(&format!("listGames: {e:#}"))),
    }
}

// Prepared imports own their temporary trees until the Activity confirms or
// cancels. Tokens are opaque IDs, never guest pointers or arbitrary host paths.
static PREPARED_IMPORTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<u64, (PathBuf, pocket_library::PreparedImport)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
static NEXT_IMPORT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn take_prepared_import(root: &Path, token: u64) -> anyhow::Result<pocket_library::PreparedImport> {
    let mut imports = PREPARED_IMPORTS.lock().unwrap_or_else(|e| e.into_inner());
    anyhow::ensure!(
        imports.get(&token).is_some_and(|(owner, _)| owner == root),
        "unknown import token or wrong library"
    );
    Ok(imports.remove(&token).unwrap().1)
}

fn ce_profiles_json() -> serde_json::Value {
    serde_json::Value::Array(
        pocket_library::windows_ce::Profile::ALL
            .into_iter()
            .map(|profile| serde_json::json!({"value": profile, "label": profile.label()}))
            .collect(),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_windowsCeProfiles<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    new_jstring(&env, ce_profiles_json().to_string())
}

fn prepared_import_json(token: u64, pending: &pocket_library::PreparedImport) -> String {
    serde_json::json!({
        "ok": true,
        "token": token.to_string(),
        "count": pending.entries().len(),
        "gizmondo_shell": pending.entries().iter().any(pocket_library::GameEntry::is_gizmondo_shell),
        "updates": pending.updates(),
        "ce_profiles": ce_profiles_json(),
        "review": pending.next_review(),
        "cabinet_choices": pending.cabinet_choices(),
        "executable_choices": pending.executable_choices()
    })
    .to_string()
}
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_choosePreparedImportCabinet<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
    index: jni::sys::jint,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        anyhow::ensure!(index >= 0, "invalid cabinet selection");
        let mut pending = take_prepared_import(&root, token as u64)?;
        pending.choose_cabinet(index as usize)?;
        let json = prepared_import_json(token as u64, &pending);
        PREPARED_IMPORTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token as u64, (root, pending));
        Ok(json)
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("choosePreparedImportCabinet: {e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_choosePreparedImportPlatform<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
    game_id: JString<'local>,
    platform: jint,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        let id: String = env.get_string(&game_id)?.into();
        let mut imports = PREPARED_IMPORTS.lock().unwrap_or_else(|e| e.into_inner());
        let (owner, pending) = imports
            .get_mut(&(token as u64))
            .context("import no longer pending")?;
        anyhow::ensure!(*owner == root, "import belongs to another library");
        let platform = match platform {
            0 => pocket_library::GamePlatform::Gizmondo,
            1 => pocket_library::GamePlatform::PocketPc,
            2 => pocket_library::GamePlatform::WindowsCe,
            _ => anyhow::bail!("Invalid import platform"),
        };
        anyhow::ensure!(
            pending.choose_platform(&id, platform),
            "Windows CE requires an extracted ARM filesystem containing Windows/coredll.dll; otherwise choose the game platform"
        );
        Ok(prepared_import_json(token as u64, pending))
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("choosePreparedImportPlatform: {e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_choosePreparedImportExecutable<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
    game_id: JString<'local>,
    index: jint,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        let id: String = env.get_string(&game_id)?.into();
        let mut imports = PREPARED_IMPORTS.lock().unwrap_or_else(|e| e.into_inner());
        let (owner, pending) = imports
            .get_mut(&(token as u64))
            .context("import no longer pending")?;
        anyhow::ensure!(*owner == root, "import belongs to another library");
        let index = usize::try_from(index).context("invalid executable index")?;
        anyhow::ensure!(
            pending.choose_executable(&id, index),
            "unknown executable choice"
        );
        Ok(prepared_import_json(token as u64, pending))
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("choosePreparedImportExecutable: {e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_prepareImport<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    source: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        let path = jstring_to_path(&mut env, source).context("missing import source")?;
        initialize_profiles(&root);
        let pending = Library::open(&root)?.prepare_import(path)?;
        let token = NEXT_IMPORT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let json = prepared_import_json(token, &pending);
        let mut imports = PREPARED_IMPORTS.lock().unwrap_or_else(|e| e.into_inner());
        anyhow::ensure!(imports.len() < 16, "too many pending imports");
        imports.insert(token, (root, pending));
        Ok(json.to_string())
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("prepareImport: {e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_commitPreparedImport<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
    allow_updates: jni::sys::jboolean,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        let pending = take_prepared_import(&root, token as u64)?;
        let mut library = Library::open(&root)?;
        let pocket_library::import_setup::ImportedGames {
            entries,
            first_import_setups: setup_requests,
            pocketpc_import_options,
        } = pocket_library::import_setup::ImportedGames::apply(
            &mut library,
            pending,
            allow_updates != 0,
        )?;
        let options: std::collections::HashMap<_, _> =
            pocketpc_import_options.into_iter().collect();
        let mut values = entries
            .iter()
            .map(|entry| -> anyhow::Result<serde_json::Value> {
                let mut value = serde_json::to_value(entry)?;
                value["is_gizmondo"] = pocket_library::is_gizmondo_game(entry, &root).into();
                if let Some(advice) = options.get(&entry.id) {
                    value["launch_options"] = launch_options_json(entry, advice);
                }
                Ok(value)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        if let Some(first) = values.first_mut() {
            first["first_import_setup"] = serde_json::to_value(setup_requests)?;
        }
        if entries.len() == 1 && !entries[0].source_cab.starts_with("gzga-collection:") {
            Ok(serde_json::to_string(&values[0])?)
        } else {
            Ok(serde_json::to_string(&values)?)
        }
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("commitPreparedImport: {e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_cancelPreparedImport<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
) {
    if let Some(root) = jstring_to_path(&mut env, library_root) {
        let _ = take_prepared_import(&root, token as u64);
    }
}

// A prepared addition owns its staged files until explicit Yes or Cancel.
static PREPARED_DATA: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<u64, (PathBuf, pocket_library::add_data::PreparedData)>,
    >,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn take_prepared_data(
    root: &Path,
    token: u64,
) -> anyhow::Result<pocket_library::add_data::PreparedData> {
    let mut pending = PREPARED_DATA.lock().unwrap_or_else(|e| e.into_inner());
    anyhow::ensure!(
        pending.get(&token).is_some_and(|(owner, _)| owner == root),
        "Unknown data token or wrong library"
    );
    Ok(pending.remove(&token).unwrap().1)
}

fn data_destination(value: jint) -> anyhow::Result<pocket_library::add_data::Destination> {
    use pocket_library::add_data::Destination;
    Ok(match value {
        0 => Destination::ApplicationFolder,
        1 => Destination::MyDocuments,
        2 => Destination::DeviceRoot,
        3 => Destination::SdCard,
        4 => Destination::FlashDisk,
        5 => Destination::FlashDisk2,
        6 => Destination::Windows,
        _ => anyhow::bail!("Invalid data destination"),
    })
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_browseGameDataFolders<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
    destination: jint,
    folder: JString<'local>,
    create: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("Missing library root")?;
        let id = jstring_to_string(&mut env, id).context("Missing game id")?;
        let folder = jstring_to_string(&mut env, folder).context("Missing destination folder")?;
        let library = Library::open(&root)?;
        let destination = data_destination(destination)?;
        let folder = if create.is_null() {
            folder
        } else {
            let name = jstring_to_string(&mut env, create).context("Missing folder name")?;
            pocket_library::add_data::create_folder(&library, &id, destination, &folder, &name)?
        };
        let folders = pocket_library::add_data::list_folders(&library, &id, destination, &folder)?;
        Ok(serde_json::json!({"ok": true, "path": folder, "folders": folders}).to_string())
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("{e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_prepareGameData<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
    source: JString<'local>,
    name: JString<'local>,
    extract: jni::sys::jboolean,
    destination: jint,
    folder: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("Missing library root")?;
        let id = jstring_to_string(&mut env, id).context("Missing game id")?;
        let source = jstring_to_path(&mut env, source).context("Missing source")?;
        let name = jstring_to_string(&mut env, name).context("Missing filename")?;
        let folder = jstring_to_string(&mut env, folder).context("Missing destination folder")?;
        let sessions = LIBRARY_SESSIONS
            .lock()
            .map_err(|_| anyhow::anyhow!("Library lock unavailable"))?;
        anyhow::ensure!(*sessions == 0, "Stop the running game before adding data");
        let pending = pocket_library::add_data::prepare_in(
            &Library::open(&root)?,
            &id,
            &source,
            &name,
            extract != 0,
            data_destination(destination)?,
            &folder,
        )?;
        let token = NEXT_IMPORT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let json = serde_json::json!({
            "ok": true,
            "token": token.to_string(),
            "folder_label": pending.destination_label(),
            "can_replace_folder": pending.can_replace_folder(),
            "conflicts": pending.conflicts(),
            "executables": pending.executables()
        })
        .to_string();
        PREPARED_DATA
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token, (root, pending));
        Ok(json)
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("{e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_commitGameData<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
    mode: jint,
    executable: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("Missing library root")?;
        let mut pending = take_prepared_data(&root, token as u64)?;
        let executable =
            jstring_to_string(&mut env, executable).context("Missing executable choice")?;
        pending.choose_executable((!executable.is_empty()).then_some(executable.as_str()))?;
        let sessions = LIBRARY_SESSIONS
            .lock()
            .map_err(|_| anyhow::anyhow!("Library lock unavailable"))?;
        anyhow::ensure!(*sessions == 0, "Stop the running game before adding data");
        let destination = pending.destination().display().to_string();
        let selected_game = pending.selected_game_id().map(str::to_owned);
        let mut library = Library::open(&root)?;
        use pocket_library::add_data::WriteMode;
        let mode = match mode {
            0 => WriteMode::NoOverwrite,
            1 => WriteMode::Merge,
            2 => WriteMode::ReplaceFolder,
            _ => anyhow::bail!("Invalid data import mode"),
        };
        pending.apply_with_mode(&mut library, mode)?;
        let options = match selected_game.as_deref().and_then(|id| library.get(id)) {
            Some(game) => pocketpc_launch_options(game, &root),
            None => None,
        };
        Ok(
            serde_json::json!({"ok": true, "destination": destination, "launch_options": options})
                .to_string(),
        )
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|e| error_json(&format!("{e:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_cancelGameData<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
) {
    if let Some(root) = jstring_to_path(&mut env, library_root) {
        let _ = take_prepared_data(&root, token as u64);
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_removeGame<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
) -> jstring {
    init_logger();
    let root = match jstring_to_path(&mut env, library_root) {
        Some(p) => p,
        None => return new_jstring(&env, error_json("missing library root")),
    };
    let id = match jstring_to_string(&mut env, id) {
        Some(s) => s,
        None => return new_jstring(&env, error_json("missing game id")),
    };
    let result = (|| -> anyhow::Result<()> {
        let sessions = LIBRARY_SESSIONS
            .lock()
            .map_err(|_| anyhow::anyhow!("Library lock unavailable"))?;
        anyhow::ensure!(
            *sessions == 0,
            "Stop the running game before removing a library entry"
        );

        let mut lib = Library::open(&root)?;
        lib.remove(&id)?;
        Ok(())
    })();
    match result {
        Ok(()) => new_jstring(&env, "{\"ok\":true}"),
        Err(e) => new_jstring(&env, error_json(&format!("removeGame: {e:#}"))),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_cleanupCabInstallFiles<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        Ok(pocket_library::cab_cleanup::run(&root)?)
    })();
    let response = match result {
        Ok(message) => serde_json::json!({"ok": true, "message": message}).to_string(),
        Err(error) => error_json(&format!("{error:#}")),
    };
    new_jstring(&env, response)
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_readConfig<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
) -> jstring {
    init_logger();
    let root = match jstring_to_path(&mut env, library_root) {
        Some(p) => p,
        None => return new_jstring(&env, error_json("missing library root")),
    };
    let result = (|| -> anyhow::Result<String> {
        let lib = Library::open(&root)?;
        let mut config = lib.config().clone();
        for (file, platform) in [
            ("registry-pocketpc.json", &mut config.device_platform_id),
            ("registry-gizmondo.json", &mut config.gizmondo_platform_id),
        ] {
            if platform.is_empty() {
                let mut registry = pocket_core::kernel::registry::Registry::default();
                registry.configure_persistence(&root.join(file))?;
                let id = pocket_core::kernel::device_identity::DeviceIdentity::load_or_create(
                    &mut registry,
                )
                .map_err(anyhow::Error::msg)?;
                *platform = pocket_core::kernel::device_identity::DeviceIdentity::hex(&id.platform);
            }
        }
        Ok(serde_json::to_string(&config)?)
    })();
    match result {
        Ok(j) => new_jstring(&env, j),
        Err(e) => new_jstring(&env, error_json(&format!("readConfig: {e:#}"))),
    }
}

/// Finish first-import setup by merging only the selected fields into current settings.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_finishImportSetup<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    choices_json: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<()> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        let body = jstring_to_string(&mut env, choices_json).context("missing setup choices")?;
        let choices: pocket_library::import_setup::Choices = serde_json::from_str(&body)?;
        pocket_library::import_setup::save(
            &root,
            pocket_library::LauncherProfile::Standard,
            &choices,
        )?;
        Ok(())
    })();
    new_jstring(
        &env,
        result
            .map(|_| "{\"ok\":true}".to_owned())
            .unwrap_or_else(|error| error_json(&format!("finishImportSetup: {error:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_writeConfigChanges<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    original_json: JString<'local>,
    config_json: JString<'local>,
) -> jstring {
    init_logger();
    let root = match jstring_to_path(&mut env, library_root) {
        Some(p) => p,
        None => return new_jstring(&env, error_json("missing library root")),
    };
    let original = match jstring_to_string(&mut env, original_json) {
        Some(s) => s,
        None => return new_jstring(&env, error_json("missing original config json")),
    };
    let body = match jstring_to_string(&mut env, config_json) {
        Some(s) => s,
        None => return new_jstring(&env, error_json("missing config json")),
    };
    let result = (|| -> anyhow::Result<()> {
        let lib = Library::open(&root)?;
        let cfg: pocket_library::LauncherConfig = serde_json::from_str(&body)?;
        for (preset, platform) in [
            (&cfg.device_preset_id, &cfg.device_platform_id),
            (&cfg.gizmondo_preset_id, &cfg.gizmondo_platform_id),
        ] {
            pocket_core::kernel::device_identity::DeviceIdentity::from_hex(
                preset,
                if platform.is_empty() { "00" } else { platform },
            )
            .map_err(anyhow::Error::msg)?;
        }
        lib.save_config_changes(&serde_json::from_str(&original)?, &cfg)?;
        Ok(())
    })();
    match result {
        Ok(()) => new_jstring(&env, "{\"ok\":true}"),
        Err(e) => new_jstring(&env, error_json(&format!("writeConfigChanges: {e:#}"))),
    }
}

fn screen_choices(display: pocket_library::gpu_profile::DisplayChoices) -> Vec<serde_json::Value> {
    pocket_library::ScreenPref::ALL
        .into_iter()
        .map(|screen| {
            serde_json::json!({
                "id": screen, "label": display.resolution(screen),
                "landscape": screen.is_landscape(), "rotated": display.reorient(screen),
            })
        })
        .collect()
}

fn processor_profiles(supported: bool) -> Vec<serde_json::Value> {
    if !supported {
        return Vec::new();
    }
    pocket_library::gpu_profile::PocketPcProfile::all()
        .map(|profile| {
            serde_json::json!({
                "id": profile,
                "label": profile.label(),
                "description": profile.description(),
                "allows_driver_choice": profile.allows_driver_choice(),
                "has_3d": profile.has_3d(),
            })
        })
        .collect()
}

#[test]
fn processor_choices_hide_unsupported_titles_and_keep_unicorn_first() {
    use pocket_library::gpu_profile::PocketPcProfile;

    assert!(processor_profiles(false).is_empty());
    let choices = processor_profiles(true);
    assert_eq!(choices.len(), PocketPcProfile::all().len());
    assert_eq!(choices[0]["id"], "unicorn");
    assert_eq!(choices[0]["allows_driver_choice"], true);
    for (choice, profile) in choices.iter().zip(PocketPcProfile::all()) {
        assert_eq!(choice["id"], serde_json::to_value(profile).unwrap());
        assert_eq!(choice["label"], profile.label());
        assert_eq!(choice["description"], profile.description());
        assert_eq!(choice["has_3d"], profile.has_3d());
        assert_eq!(
            choice["allows_driver_choice"],
            profile.allows_driver_choice()
        );
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_displayChoices<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        initialize_profiles(&root);
        let id = jstring_to_string(&mut env, id).context("missing game id")?;
        let library = Library::open(&root)?;
        let game = library.get(&id).context("unknown game")?;
        let display = pocket_library::gpu_profile::DisplayChoices::for_game(game, &root);
        Ok(serde_json::json!({
            "processor_profiles": processor_profiles(display.supports_arm_profile),
            "screens": screen_choices(display),
            "graphics": display.graphics,
            "ce_versions": pocket_library::windows_ce::PocketPcVersion::ALL.map(|version|
                serde_json::json!({"value": version, "label": version.label()})),
        })
        .to_string())
    })();
    match result {
        Ok(json) => new_jstring(&env, json),
        Err(error) => new_jstring(&env, error_json(&format!("displayChoices: {error:#}"))),
    }
}

fn pocketpc_launch_options(
    game: &pocket_library::GameEntry,
    root: &std::path::Path,
) -> Option<serde_json::Value> {
    let advice = pocket_library::gpu_profile::ImportAdvice::for_game(game, root)?;
    Some(launch_options_json(game, &advice))
}
fn launch_options_json(
    game: &pocket_library::GameEntry,
    advice: &pocket_library::gpu_profile::ImportAdvice,
) -> serde_json::Value {
    let profiles = if advice.choose_gpu_profile {
        pocket_library::gpu_profile::GpuCompatibilityProfile::ALL
            .into_iter()
            .map(|profile| serde_json::json!({"id": profile, "label": profile.label()}))
            .collect()
    } else {
        Vec::new()
    };
    serde_json::json!({
        "id": game.id,
        "display_name": game.display_name,
        "message": advice.message(),
        // Resolve the list when the prompt opens, not once per queued title.
        "supports_arm_profile": advice.display.supports_arm_profile,
        "pocketpc_profile": game.settings.pocketpc_profile,
        "screens": screen_choices(advice.display),
        "current_screen": game.settings.screen,
        "profiles": profiles,
        "current_profile": game.settings.gpu_compatibility_profile,
    })
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_launchExecutables<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
    selected: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        initialize_profiles(&root);
        let id = jstring_to_string(&mut env, id).context("missing game id")?;
        let mut library = Library::open(&root)?;
        if let Some(path) = jstring_to_path(&mut env, selected) {
            library.switch_launch_executable(&id, &path)?;
            let options = pocketpc_launch_options(library.get(&id).context("Unknown game")?, &root);
            return Ok(serde_json::json!({"ok": true, "launch_options": options}).to_string());
        }
        let game = library.get(&id).context("unknown game")?;
        let launch = game.launch_path(&root);
        let current = launch
            .strip_prefix(root.join(game.relative_dir()))
            .unwrap_or(&launch);
        Ok(serde_json::json!({
            "ok": true,
            "current": current,
            "executables": library.launch_executables(&id)?,
        })
        .to_string())
    })();
    new_jstring(
        &env,
        result.unwrap_or_else(|error| error_json(&format!("{error:#}"))),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_readGameSettings<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
) -> jstring {
    init_logger();
    let root = match jstring_to_path(&mut env, library_root) {
        Some(p) => p,
        None => return new_jstring(&env, error_json("missing library root")),
    };
    let id = match jstring_to_string(&mut env, id) {
        Some(s) => s,
        None => return new_jstring(&env, error_json("missing game id")),
    };
    let result = (|| -> anyhow::Result<String> {
        // Android can restore a game or settings activity before the launcher.
        initialize_profiles(&root);
        let lib = Library::open(&root)?;
        let entry = lib
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("unknown game"))?;
        let mut settings = serde_json::to_value(&entry.settings)?;
        settings["is_windows_ce"] = entry.is_windows_ce().into();
        let profile = entry.effective_pocketpc_profile(&root);
        settings["effective_gpu_driver"] =
            serde_json::to_value(profile.driver(entry.settings.gpu_compatibility_profile))?;
        settings["support_libraries"] = pocket_library::analysis::support_libraries(entry).into();
        settings["presentation_rotation_degrees"] = entry
            .settings
            .presentation_rotation(pocket_library::is_gizmondo_game(entry, &root))
            .degrees()
            .into();
        Ok(settings.to_string())
    })();
    match result {
        Ok(j) => new_jstring(&env, j),
        Err(e) => new_jstring(&env, error_json(&format!("readGameSettings: {e:#}"))),
    }
}

// Archive bytes stay in a private staging file, outside the Java heap.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_importShaderArchive<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    path: JString<'a>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_string(&mut env, root).context("Missing root")?;
        let path = jstring_to_string(&mut env, path).context("Missing archive")?;
        pocket_session::shader_archive::import_zip(Path::new(&root), Path::new(&path))
    })();
    match result {
        Ok(name) => new_jstring(&env, name),
        Err(e) => {
            let _ = env.throw_new("java/lang/IllegalArgumentException", e.to_string());
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_exportShaderItem<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    name: JString<'a>,
    path: JString<'a>,
) {
    let result = (|| -> anyhow::Result<()> {
        let root = jstring_to_string(&mut env, root).context("Missing root")?;
        let name = jstring_to_string(&mut env, name).context("Missing file name")?;
        let path = jstring_to_string(&mut env, path).context("Missing destination")?;
        pocket_session::shader_archive::export_item(Path::new(&root), &name, Path::new(&path))
            .map_err(anyhow::Error::msg)
    })();
    if let Err(e) = result {
        let _ = env.throw_new("java/lang/IllegalArgumentException", e.to_string());
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_exportCompletePack<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    id: JString<'a>,
    stem: JString<'a>,
    path: JString<'a>,
) {
    let result = (|| -> anyhow::Result<()> {
        let root = jstring_to_path(&mut env, root).context("Missing root")?;
        let id = jstring_to_string(&mut env, id).context("Missing game")?;
        let stem = jstring_to_string(&mut env, stem).context("Missing pack name")?;
        let path = jstring_to_path(&mut env, path).context("Missing destination")?;
        let library = Library::open(&root)?;
        let settings = &library.get(&id).context("Unknown game")?.settings;
        pocket_session::shader_archive::export_complete(
            &root,
            &id,
            &settings.graphics_pack,
            &settings.display_shader,
            &settings.shader_parameters,
            &stem,
            &path,
        )
    })();
    if let Err(e) = result {
        let _ = env.throw_new("java/lang/IllegalArgumentException", e.to_string());
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_removeShaderItem<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    name: JString<'a>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, root).context("Missing root")?;
        let name = jstring_to_string(&mut env, name).context("Missing file name")?;
        let retained = pocket_session::shader_archive::remove(&mut Library::open(root)?, &name)
            .map_err(anyhow::Error::msg)?;
        Ok(retained
            .map(|p| p.display().to_string())
            .unwrap_or_default())
    })();
    shader_string(&mut env, result)
}

fn shader_string(env: &mut JNIEnv<'_>, result: anyhow::Result<String>) -> jstring {
    match result {
        Ok(value) => new_jstring(env, value),
        Err(e) => {
            let _ = env.throw_new("java/lang/IllegalArgumentException", e.to_string());
            std::ptr::null_mut()
        }
    }
}

// Merge against one catalogue revision so a tuning save cannot overwrite a
// newer shader selection or a filter/rotation change made from the keyboard.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_saveShaderParameters<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    id: JString<'a>,
    shader: JString<'a>,
    values: JString<'a>,
) {
    let result = (|| -> anyhow::Result<()> {
        let root = jstring_to_path(&mut env, root).context("Missing root")?;
        let id = jstring_to_string(&mut env, id).context("Missing game")?;
        let shader = jstring_to_string(&mut env, shader).context("Missing preset")?;
        let values = jstring_to_string(&mut env, values).context("Missing values")?;
        let mut library = Library::open(root)?;
        let mut settings = library.get(&id).context("Unknown game")?.settings.clone();
        anyhow::ensure!(
            !shader.is_empty() && settings.display_shader == shader,
            "Shader selection changed"
        );
        settings.shader_parameters = serde_json::from_str(&values)?;
        library.update_settings(&id, settings)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = env.throw_new("java/lang/IllegalArgumentException", e.to_string());
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_saveShaderPreset<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    source: JString<'a>,
    stem: JString<'a>,
    values: JString<'a>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_string(&mut env, root).context("Missing root")?;
        let source = jstring_to_string(&mut env, source).context("Missing preset")?;
        let stem = jstring_to_string(&mut env, stem).context("Missing name")?;
        let settings = jstring_to_string(&mut env, values).context("Missing values")?;
        let values = serde_json::from_str(&settings)?;
        pocket_session::shader_archive::save_preset(Path::new(&root), &source, &stem, &values)
            .map_err(anyhow::Error::msg)
    })();
    shader_string(&mut env, result)
}

/// Empty for invalid packs. The same parser runs again at game launch.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_graphicsPackTarget<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    bytes: jni::objects::JByteArray<'local>,
) -> jstring {
    let game = env
        .get_array_length(&bytes)
        .ok()
        .filter(|&n| n as usize <= pocket_core::winceapi::gles::pack::LIMIT)
        .and_then(|_| env.convert_byte_array(&bytes).ok())
        .and_then(|data| pocket_session::graphics_pack::target(&data).ok());
    new_jstring(&env, game.unwrap_or_default())
}

// Empty sources request the document list for Android's storage picker.
// A complete set validates parameters and produces the same plan as desktop.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_shaderPreset<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    name: JString<'local>,
    descriptor: jni::objects::JByteArray<'local>,
    sources: jni::objects::JObjectArray<'local>,
) -> jstring {
    use pocket_library::shader_preset::{Preset, MAX_DESCRIPTOR, MAX_SOURCE};
    let result = (|| -> anyhow::Result<String> {
        let name = jstring_to_string(&mut env, name).context("Missing preset name")?;
        anyhow::ensure!(
            env.get_array_length(&descriptor)? as usize <= MAX_DESCRIPTOR,
            "Preset too large"
        );
        let preset =
            Preset::parse(&env.convert_byte_array(&descriptor)?).map_err(anyhow::Error::msg)?;
        let count = env.get_array_length(&sources)?;
        if count == 0 {
            return Ok(serde_json::to_string(&preset)?);
        }
        anyhow::ensure!(count as usize == preset.passes.len(), "Incomplete preset");
        let mut bytes = Vec::new();
        for index in 0..count {
            let item =
                jni::objects::JByteArray::from(env.get_object_array_element(&sources, index)?);
            anyhow::ensure!(
                env.get_array_length(&item)? as usize <= MAX_SOURCE,
                "Pass too large"
            );
            bytes.push(env.convert_byte_array(&item)?);
        }
        let preset = preset.build(&bytes).map_err(anyhow::Error::msg)?;
        let mut json = serde_json::to_value(&preset)?;
        json["descriptor"] = preset.descriptor(&name).map_err(anyhow::Error::msg)?.into();
        Ok(json.to_string())
    })();
    new_jstring(&env, result.unwrap_or_else(|e| error_json(&e.to_string())))
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_validateShaderFile<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    bytes: jni::objects::JByteArray<'local>,
    pack: jni::sys::jboolean,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let limit = if pack != 0 {
            pocket_core::winceapi::gles::pack::LIMIT
        } else {
            pocket_library::shader_preset::MAX_DESCRIPTOR
        };
        anyhow::ensure!(
            env.get_array_length(&bytes)? as usize <= limit,
            "File exceeds {} KiB",
            limit / 1024
        );
        let data = env.convert_byte_array(&bytes)?;
        if pack != 0 {
            pocket_session::texture_pack::validate_standalone(&data).map_err(anyhow::Error::msg)?;
            Ok(String::new())
        } else {
            pocket_session::shader_archive::validate_effect(&data).map_err(anyhow::Error::msg)
        }
    })();
    shader_string(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_writeGameSettings<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
    settings_json: JString<'local>,
) -> jstring {
    init_logger();
    let root = match jstring_to_path(&mut env, library_root) {
        Some(p) => p,
        None => return new_jstring(&env, error_json("missing library root")),
    };
    let id = match jstring_to_string(&mut env, id) {
        Some(s) => s,
        None => return new_jstring(&env, error_json("missing game id")),
    };
    let body = match jstring_to_string(&mut env, settings_json) {
        Some(s) => s,
        None => return new_jstring(&env, error_json("missing settings json")),
    };
    let result = (|| -> anyhow::Result<()> {
        let mut lib = Library::open(&root)?;
        let new_settings: GameSettings = serde_json::from_str(&body)?;
        lib.update_settings(&id, new_settings)?;
        Ok(())
    })();
    match result {
        Ok(()) => new_jstring(&env, "{\"ok\":true}"),
        Err(e) => new_jstring(&env, error_json(&format!("writeGameSettings: {e:#}"))),
    }
}

fn jstring_to_string<'a>(env: &mut JNIEnv<'a>, value: JString<'a>) -> Option<String> {
    if value.is_null() {
        return None;
    }
    match env.get_string(&value) {
        Ok(s) => Some(s.into()),
        Err(e) => {
            log::error!("could not read jstring: {e}");
            None
        }
    }
}

fn jstring_to_path<'a>(env: &mut JNIEnv<'a>, value: JString<'a>) -> Option<PathBuf> {
    jstring_to_string(env, value).map(PathBuf::from)
}

fn new_jstring(env: &JNIEnv<'_>, body: impl AsRef<str>) -> jstring {
    match env.new_string(body.as_ref()) {
        Ok(s) => s.into_raw(),
        Err(e) => {
            log::error!("could not allocate JString: {e}");
            std::ptr::null_mut()
        }
    }
}

fn error_json(msg: &str) -> String {
    let escaped = msg
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("{{\"ok\":false,\"error\":\"{escaped}\"}}")
}

fn init_logger() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Trace)
                .with_tag("PocketHLE-Reborn")
                .format(|buffer, record| {
                    pocket_library::session_diagnostic::record(record);
                    write!(buffer, "{}", record.args())
                }),
        );
    });
}

// ---------------------------------------------------------------------------
// Session-based emulator API
//
// A worker streams images and accepts input while the guest is running.
//
//  * `nativeStartGameWithDiagnostic` returns JSON with an opaque session handle
//    on success or a startup diagnostic on failure.
//  * `nativePollFrame` returns the latest framebuffer that the worker has
//    produced since the last poll, as a flat `byte[]` with an 8-byte
//    little-endian header `(width: u32, height: u32)` followed by RGBA
//    pixels. Returning `null` means "no new frame", returning a zero-length
//    array means "session already ended".
//  * `nativeSendInput` pushes a virtual-key or stylus event into the
//    kernel's pending-input queue.
//  * `nativeRequestStop` asks the worker to stop at the next slice
//    boundary.
//  * `nativeFinishGame` joins the worker and frees the session, returning
//    a JSON session summary and optional diagnostic.
//
// The pointer is opaque to Kotlin and is consumed exactly once by
// `nativeFinishGame`. After that call the handle is invalid and Kotlin must
// not pass it back into any of the methods above.

/// `kind` ordinals exchanged with Kotlin. See `NativeBridge.kt`.
const INPUT_KIND_STYLUS_AIM: jint = 6;
const INPUT_KIND_KEY_DOWN: jint = 0;
const INPUT_KIND_KEY_UP: jint = 1;
const INPUT_KIND_POINTER_DOWN: jint = 2;
const INPUT_KIND_POINTER_UP: jint = 3;
const INPUT_KIND_POINTER_MOVE: jint = 4;
const INPUT_KIND_KEYBOARD_ROTATION: jint = 5;
const INPUT_KIND_TEXT: jint = 8;
const INPUT_KIND_RIGHT_DOWN: jint = 9;
const INPUT_KIND_RIGHT_UP: jint = 10;
const INPUT_KIND_MOUSE_WHEEL: jint = 11;
const INPUT_KIND_MOUSE_HOVER: jint = 12;

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeStartGameWithDiagnostic<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    id: JString<'local>,
    presentation: jlong,
) -> jstring {
    init_logger();
    let (result, log) = pocket_library::session_diagnostic::capture(|| -> Result<jlong, String> {
        if let Err(e) = bluetooth::install(&mut env, &_class) {
            return Err(format!("Cannot initialize Android Bluetooth bridge: {e}"));
        }
        if let Err(e) = internet::install(&mut env, &_class) {
            return Err(format!("Cannot initialize Android HTTP bridge: {e}"));
        }
        if let Err(e) = vibration::install(&mut env, &_class) {
            return Err(format!("Cannot initialize Android vibration bridge: {e}"));
        }
        if let Err(e) = power::install(&mut env, &_class) {
            return Err(format!("Cannot initialize Android battery bridge: {e}"));
        }
        if let Err(e) = gps::install(&mut env, &_class) {
            return Err(format!("Cannot initialize Android GPS bridge: {e}"));
        }
        if let Err(e) = camera::install(&mut env, &_class) {
            return Err(format!("Cannot initialize Android camera bridge: {e}"));
        }
        let root = match jstring_to_path(&mut env, library_root) {
            Some(p) => p,
            None => {
                return Err("missing library root".into());
            }
        };
        let id = match jstring_to_string(&mut env, id) {
            Some(s) => s,
            None => {
                return Err("missing game id".into());
            }
        };
        let mut sessions = LIBRARY_SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
        initialize_profiles(&root);
        match runner::start_with_presentation(root, id, graphics::get(presentation)) {
            Ok(session) => {
                *sessions += 1;
                Ok(Box::into_raw(Box::new(session)) as jlong)
            }
            Err(error) => Err(format!("{error:#}")),
        }
    });
    let body = match result {
        Ok(handle) => serde_json::json!({"handle": handle}),
        Err(reason) => {
            log::error!("nativeStartGameWithDiagnostic: {reason}");
            let diagnostic = pocket_library::session_diagnostic::startup_failure(reason, log);
            serde_json::json!({"diagnostic": diagnostic})
        }
    };
    new_jstring(&env, body.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativePublishedImageIps(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jni::sys::jfloat {
    session_from_handle(handle)
        .and_then(|session| session.published_image_ips())
        .unwrap_or(-1.0)
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeWaitCursor(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jint {
    session_from_handle(handle)
        .map(|session| i32::from(session.wait_cursor()))
        .unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeSystemMedia(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jstring {
    let Some(status) = session_from_handle(handle).and_then(Session::system_media) else {
        return std::ptr::null_mut();
    };
    let progress = (status.duration.is_finite() && status.duration > 0.0)
        .then(|| status.position() / status.duration);
    new_jstring(
        &env,
        serde_json::json!({
            "paused": status.paused,
            "progress": progress,
        })
        .to_string(),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeSystemMediaCommand(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
    command: jint,
) {
    use pocket_core::winceapi::SystemMediaCommand;
    let command = match command {
        0 => SystemMediaCommand::TogglePause,
        1 => SystemMediaCommand::Stop,
        2 => SystemMediaCommand::Rewind,
        3 => SystemMediaCommand::Forward,
        _ => return,
    };
    if let Some(session) = session_from_handle(handle) {
        session.send_input(InputCommand::SystemMedia(command));
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativePollFrame<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jbyteArray {
    let Some(session) = session_from_handle(handle) else {
        return std::ptr::null_mut();
    };
    let Some(frame) = session.poll_frame() else {
        // No new frame this tick — return null to let Kotlin keep
        // showing the previous content of the SurfaceView.
        return std::ptr::null_mut();
    };
    if frame.shared.is_some() {
        let Some(bridge) = session.presentation() else {
            return std::ptr::null_mut();
        };
        let words = [
            u32::MAX - 1,
            frame.width,
            frame.height,
            frame.texture_width,
            frame.texture_height,
        ];
        let mut header: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let token = bridge.publish(frame);
        header.extend_from_slice(&token.to_le_bytes());
        return env
            .byte_array_from_slice(&header)
            .map(|a| a.into_raw())
            .unwrap_or(std::ptr::null_mut());
    }
    // Native (1x) keeps the original eight-byte wire header. High resolution
    // has a negative marker, logical dimensions and physical texture dimensions.
    let words = if frame.rgb565 {
        vec![u32::MAX - 2, frame.width, frame.height, frame.backlight]
    } else if (frame.width, frame.height) == (frame.texture_width, frame.texture_height) {
        vec![frame.width, frame.height]
    } else {
        vec![
            u32::MAX,
            frame.width,
            frame.height,
            frame.texture_width,
            frame.texture_height,
        ]
    };
    let header: Vec<i8> = words
        .iter()
        .flat_map(|word| word.to_le_bytes().map(|byte| byte as i8))
        .collect();
    let total = header.len().saturating_add(frame.rgba.len());
    let Ok(total) = i32::try_from(total) else {
        return std::ptr::null_mut();
    };
    let array = match env.new_byte_array(total) {
        Ok(array) => array,
        Err(e) => {
            log::error!("could not allocate jbyteArray: {e}");
            return std::ptr::null_mut();
        }
    };
    let rgba =
        unsafe { std::slice::from_raw_parts(frame.rgba.as_ptr() as *const i8, frame.rgba.len()) };
    if env.set_byte_array_region(&array, 0, &header).is_err()
        || env
            .set_byte_array_region(&array, header.len() as i32, rgba)
            .is_err()
    {
        log::error!("could not fill jbyteArray");
        return std::ptr::null_mut();
    }
    array.into_raw()
}

/// `nativeAudioFormat` — the guest PCM format packed as
/// `(sample_rate << 16) | channels`, or `0` while the game has not
/// opened its `waveOut` device yet. Kotlin needs this to size its
/// `AudioTrack` before it starts pulling samples.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeAudioFormat<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jlong {
    let Some(session) = session_from_handle(handle) else {
        return 0;
    };
    match session.audio_format() {
        Some((rate, channels)) => ((rate as jlong) << 16) | channels as jlong,
        None => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativePollAudio<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    max_samples: jint,
) -> jshortArray {
    let Some(session) = session_from_handle(handle) else {
        return std::ptr::null_mut();
    };
    let count = (max_samples as usize).clamp(1, 16384);
    let mut samples = vec![0i16; count];
    let n = session.poll_audio(&mut samples);
    if n == 0 {
        return std::ptr::null_mut();
    }
    let Ok(array) = env.new_short_array(n as i32) else {
        return std::ptr::null_mut();
    };
    if env
        .set_short_array_region(&array, 0, &samples[..n])
        .is_err()
    {
        return std::ptr::null_mut();
    }
    array.into_raw()
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeIsRunning<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    match session_from_handle(handle) {
        Some(session) if session.is_running() => 1,
        _ => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativePollGpsNotice<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    let Some(position) = session_from_handle(handle).and_then(|s| s.poll_gps_notice()) else {
        return std::ptr::null_mut();
    };
    let message = format!(
        "Fake GPS position refreshed!\nLatitude: {:.6}\nLongitude: {:.6}",
        position.0, position.1
    );
    env.new_string(message)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeSetAccelerometer(
    _env: JNIEnv,
    _class: JClass,
    present: jni::sys::jboolean,
    x: jni::sys::jfloat,
    y: jni::sys::jfloat,
    z: jni::sys::jfloat,
) {
    let present = present != 0;
    pocket_core::kernel::accelerometer::publish(present, present.then_some([x, y, z]));
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeSendInput<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    kind: jint,
    a: jint,
    b: jint,
) -> jint {
    let Some(session) = session_from_handle(handle) else {
        return 0;
    };
    let event = match kind {
        7 => InputEvent::TouchSteeringPosition {
            x: a.clamp(-1000, 1000) as i16,
            y: b.clamp(-1000, 1000) as i16,
        },
        INPUT_KIND_STYLUS_AIM => InputEvent::StylusAim {
            x: a.clamp(-1200, 1200) as i16,
            y: b.clamp(-1200, 1200) as i16,
        },
        INPUT_KIND_KEYBOARD_ROTATION => InputEvent::KeyboardRotation {
            turns: (a as u8) % 4,
        },
        INPUT_KIND_KEY_DOWN => InputEvent::KeyDown { vk: a as u16 },
        INPUT_KIND_KEY_UP => InputEvent::KeyUp { vk: a as u16 },
        INPUT_KIND_POINTER_DOWN => InputEvent::PointerDown {
            x: clamp_u16(a),
            y: clamp_u16(b),
        },
        INPUT_KIND_POINTER_UP => InputEvent::PointerUp {
            x: clamp_u16(a),
            y: clamp_u16(b),
        },
        INPUT_KIND_POINTER_MOVE => InputEvent::PointerMove {
            x: clamp_u16(a),
            y: clamp_u16(b),
        },
        INPUT_KIND_TEXT => match char::from_u32(a as u32) {
            Some(character) if !character.is_control() => InputEvent::Text { character },
            _ => return 0,
        },
        INPUT_KIND_RIGHT_DOWN | INPUT_KIND_RIGHT_UP | INPUT_KIND_MOUSE_HOVER => {
            InputEvent::MouseMessage {
                message: match kind {
                    INPUT_KIND_RIGHT_DOWN => 0x0204,
                    INPUT_KIND_RIGHT_UP => 0x0205,
                    _ => 0x0200,
                },
                x: clamp_u16(a),
                y: clamp_u16(b),
                data: 0,
            }
        }
        INPUT_KIND_MOUSE_WHEEL => InputEvent::MouseMessage {
            message: 0x20a,
            x: a as u16,
            y: (a as u32 >> 16) as u16,
            data: b.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        },
        other => {
            log::warn!("nativeSendInput: unknown kind {other}");
            return 0;
        }
    };
    session.send_input(InputCommand::Input(event));
    1
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeRequestStop<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    if let Some(session) = session_from_handle(handle) {
        session.request_stop();
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeFinishGame<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    if handle == 0 {
        return new_jstring(&env, "(no session)");
    }
    // Reclaim ownership and join. The handle is now invalid for
    // any subsequent call from Kotlin.
    let session = unsafe { Box::from_raw(handle as *mut Session) };
    let summary = session.finish();
    let mut sessions = LIBRARY_SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    *sessions = sessions.saturating_sub(1);
    new_jstring(&env, summary)
}

/// Borrow the session pointer without consuming it.
fn session_from_handle<'a>(handle: jlong) -> Option<&'a Session> {
    if handle == 0 {
        return None;
    }
    // SAFETY: the handle was produced by `Box::into_raw` in
    // `nativeStartGameWithDiagnostic` and is freed exactly once by
    // `nativeFinishGame`. Kotlin guarantees the lifetime by treating
    // the handle as opaque and never passing a freed value back in.
    Some(unsafe { &*(handle as *const Session) })
}

fn clamp_u16(v: jint) -> u16 {
    v.clamp(0, u16::MAX as jint) as u16
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_renameGame<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
    name: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<()> {
        let root =
            jstring_to_path(&mut env, root).ok_or_else(|| anyhow::anyhow!("missing root"))?;
        let id: String = env.get_string(&id)?.into();
        let name: String = env.get_string(&name)?.into();
        Library::open(root)?.rename_game(&id, &name)?;
        Ok(())
    })();
    new_jstring(
        &env,
        match result {
            Ok(()) => "{\"ok\":true}".into(),
            Err(e) => error_json(&e.to_string()),
        },
    )
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_isGizmondoGame<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
) -> jni::sys::jboolean {
    let result = (|| -> anyhow::Result<bool> {
        let root =
            jstring_to_path(&mut env, root).ok_or_else(|| anyhow::anyhow!("missing root"))?;
        let id: String = env.get_string(&id)?.into();
        let lib = Library::open(&root)?;
        Ok(lib
            .games()
            .iter()
            .find(|e| e.id == id)
            .map(|e| pocket_library::is_gizmondo_game(e, &root))
            .unwrap_or(false))
    })();
    u8::from(result.unwrap_or(false))
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_isColorsGame<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
) -> jni::sys::jboolean {
    let result = (|| -> anyhow::Result<bool> {
        let root =
            jstring_to_path(&mut env, root).ok_or_else(|| anyhow::anyhow!("missing root"))?;
        let id: String = env.get_string(&id)?.into();
        let lib = Library::open(&root)?;
        Ok(lib
            .games()
            .iter()
            .find(|e| e.id == id)
            .map(|e| pocket_library::is_colors_game(e, &root))
            .unwrap_or(false))
    })();
    u8::from(result.unwrap_or(false))
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_upscaleXbrz<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    rgba: jni::objects::JByteArray<'local>,
    width: jint,
    height: jint,
) -> jbyteArray {
    if width <= 0 || height <= 0 || width > 2048 || height > 2048 {
        return std::ptr::null_mut();
    }
    let Ok(bytes) = env.convert_byte_array(rgba) else {
        return std::ptr::null_mut();
    };
    if bytes.len() != width as usize * height as usize * 4 {
        return std::ptr::null_mut();
    }
    let scaled = xbrz::scale_rgba(&bytes, width as usize, height as usize, 3);
    env.byte_array_from_slice(&scaled)
        .map(|a| a.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// Reuse the desktop's analyzer; never run the executable to inspect metadata.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_analyzeGame<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    game_id: JString<'local>,
) -> jstring {
    init_logger();
    let root = match jstring_to_path(&mut env, library_root) {
        Some(p) => p,
        None => return new_jstring(&env, error_json("missing library root")),
    };
    let id = match env.get_string(&game_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => return new_jstring(&env, error_json("missing game id")),
    };
    let result = (|| -> anyhow::Result<String> {
        let lib = Library::open(&root)?;
        let game = lib
            .games()
            .iter()
            .find(|game| game.id == id)
            .ok_or_else(|| anyhow::anyhow!("game not found: {id}"))?;
        let mut analysis = pocket_library::analyze_game(game, &root);
        if !pocket_library::is_gizmondo_game(game, &root) {
            analysis.dependencies =
                pocket_core::dependencies::information(&game.launch_path(&root), &root);
        }
        Ok(serde_json::to_string(&analysis)?)
    })();
    match result {
        Ok(json) => new_jstring(&env, json),
        Err(error) => new_jstring(&env, error_json(&format!("analyzeGame: {error:#}"))),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_isDemoCard<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
) -> jni::sys::jboolean {
    let Some(root) = jstring_to_path(&mut env, root) else {
        return 0;
    };
    let Some(id) = jstring_to_string(&mut env, id) else {
        return 0;
    };
    u8::from(Library::open(root).is_ok_and(|lib| lib.is_demo_card(&id)))
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_splitDemoCard<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
) -> jstring {
    let Some(root) = jstring_to_path(&mut env, root) else {
        return new_jstring(&env, error_json("missing library root"));
    };
    let Some(id) = jstring_to_string(&mut env, id) else {
        return new_jstring(&env, error_json("missing game ID"));
    };
    let result = (|| -> anyhow::Result<String> {
        let entries = Library::open(root)?.split_demo_card(&id)?;
        Ok(serde_json::to_string(&entries)?)
    })();
    new_jstring(&env, result.unwrap_or_else(|e| error_json(&e.to_string())))
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativePollDependencyNotice<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    let Some(message) = session_from_handle(handle).and_then(|s| s.poll_dependency_notice()) else {
        return std::ptr::null_mut();
    };
    env.new_string(message)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[cfg(feature = "unicorn")]
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeActiveSync<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    action: JString<'a>,
    local: JString<'a>,
    remote: JString<'a>,
) -> jstring {
    let result = (|| {
        let session = session_from_handle(handle)?;
        let action = jstring_to_string(&mut env, action)?;
        let path = jstring_to_string(&mut env, local)?;
        let guest = jstring_to_string(&mut env, remote)?;
        Some(session.active_sync(&action, path, guest))
    })()
    .unwrap_or_else(|| "Session unavailable".into());
    new_jstring(&env, result)
}

/// Snapshot UI commands are asynchronous; the worker owns all CPU/GL state.
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativeRequestSnapshot(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
    restore: jni::sys::jboolean,
) -> jni::sys::jboolean {
    session_from_handle(handle).is_some_and(|session| session.request_snapshot(restore != 0)) as _
}
#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_nativePollSnapshotNotice(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jstring {
    match session_from_handle(handle).and_then(|session| session.poll_snapshot_notice()) {
        Some(notice) => new_jstring(&env, notice),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_choosePreparedImportCeProfile<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    library_root: JString<'local>,
    token: jlong,
    game_id: JString<'local>,
    profile: JString<'local>,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let root = jstring_to_path(&mut env, library_root).context("missing library root")?;
        let id: String = env.get_string(&game_id)?.into();
        let profile: String = env.get_string(&profile)?.into();
        let profile: pocket_library::windows_ce::Profile =
            serde_json::from_value(serde_json::Value::String(profile))?;
        let mut imports = PREPARED_IMPORTS
            .lock()
            .map_err(|_| anyhow::anyhow!("Import state unavailable"))?;
        let (owner, pending) = imports
            .get_mut(&(token as u64))
            .context("Import no longer pending")?;
        anyhow::ensure!(*owner == root, "Import belongs to another library");
        anyhow::ensure!(
            pending.choose_ce_profile(&id, profile),
            "Invalid CE profile selection"
        );
        Ok(prepared_import_json(token as u64, pending))
    })();
    new_jstring(
        &env,
        result
            .unwrap_or_else(|e| serde_json::json!({"ok":false,"error":e.to_string()}).to_string()),
    )
}

#[test]
fn import_review_wire_contract_matches_android() {
    use pocket_library::ImportReview::*;
    for (review, step) in [
        (Cabinet, "cabinet"),
        (
            Platform {
                id: "game".into(),
                name: "Title".into(),
            },
            "platform",
        ),
        (
            CeProfile {
                id: "game".into(),
                name: "Title".into(),
            },
            "ce_profile",
        ),
        (Executable, "executable"),
        (Update, "update"),
        (Ready, "ready"),
    ] {
        let json = serde_json::to_value(review).unwrap();
        assert_eq!(json["step"], step);
        if matches!(step, "platform" | "ce_profile") {
            assert_eq!(json["id"], "game");
            assert_eq!(json["name"], "Title");
        }
    }
}
