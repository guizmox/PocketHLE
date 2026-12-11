use crate::{error_json, jstring_to_path, jstring_to_string, new_jstring};
use anyhow::{ensure, Context, Result};
use jni::{
    objects::{JByteArray, JClass, JString},
    sys::jstring,
    JNIEnv,
};
use pocket_library::{gizmondo_profile::Settings, GameEntry, Library};
use pocket_session::gizmondo_profile::user_data::{self, MAX_IMPORT_BYTES};

fn with_profile<'local>(
    mut env: JNIEnv<'local>,
    root: JString<'local>,
    id: JString<'local>,
    operation: impl FnOnce(&mut JNIEnv<'local>, &mut Library, GameEntry) -> Result<serde_json::Value>,
) -> jstring {
    let result = (|| {
        let root = jstring_to_path(&mut env, root).context("Missing library root")?;
        let id = jstring_to_string(&mut env, id).context("Missing profile ID")?;
        let mut library = Library::open(&root)?;
        let game = library
            .get(&id)
            .filter(|entry| entry.is_gizmondo_shell())
            .context("Unknown GTShell profile")?
            .clone();
        operation(&mut env, &mut library, game)
    })();
    match result {
        Ok(value) => new_jstring(&env, value.to_string()),
        Err(error) => new_jstring(&env, error_json(&format!("{error:#}"))),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_importGtshellCard<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
    source: JString<'local>,
    name: JString<'local>,
) -> jstring {
    let sessions = match crate::LIBRARY_SESSIONS.lock() {
        Ok(sessions) if *sessions == 0 => sessions,
        _ => {
            return new_jstring(
                &env,
                error_json("Stop the running game before importing an SD card"),
            )
        }
    };
    let result = with_profile(env, root, id, |env, library, game| {
        let source = jstring_to_path(env, source).context("Missing SD card file")?;
        let name = jstring_to_string(env, name).context("Missing SD card filename")?;
        pocket_library::add_data::import_gtshell_card(library, &game.id, &source, &name)?;
        Ok(serde_json::json!({"ok": true}))
    });
    drop(sessions);
    result
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_readGtshellOptions<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
) -> jstring {
    with_profile(env, root, id, |_, library, game| {
        let options = Settings::for_game(&game, library.config());
        let mut options = serde_json::to_value(options)?;
        options["host_radio_hint"] = pocket_library::gizmondo_profile::HOST_RADIO_HINT.into();
        options["sim_emulation_label"] =
            pocket_library::gizmondo_profile::SIM_EMULATION_LABEL.into();
        options["show_imsi_field"] = pocket_library::gizmondo_profile::SHOW_IMSI_FIELD.into();
        options["import_sd_card_label"] =
            pocket_library::gizmondo_profile::IMPORT_SD_CARD_LABEL.into();
        options["max_sim_number_len"] =
            pocket_core::kernel::device_status::SimulatedIdentity::MAX_NUMBER_LEN.into();
        options["max_contacts"] = serde_json::Value::from(user_data::MAX_CONTACTS);
        options["max_import_bytes"] = serde_json::Value::from(MAX_IMPORT_BYTES);
        Ok(options)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_writeGtshellOptions<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
    data: JString<'local>,
) -> jstring {
    with_profile(env, root, id, |env, library, game| {
        let options: Settings =
            serde_json::from_str(&jstring_to_string(env, data).context("Missing options")?)?;
        pocket_session::gizmondo_profile::save_options(library, &game.id, options)?;
        Ok(serde_json::json!({"ok": true}))
    })
}

#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_importGtshellData<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    root: JString<'local>,
    id: JString<'local>,
    kind: JString<'local>,
    data: JByteArray<'local>,
) -> jstring {
    with_profile(env, root, id, |env, library, game| {
        let kind = jstring_to_string(env, kind).context("Missing import type")?;
        ensure!(
            env.get_array_length(&data)? as usize <= MAX_IMPORT_BYTES,
            "Import file is too large"
        );
        let data = env.convert_byte_array(&data)?;
        let count = user_data::import_bytes(&game, library.root(), &kind, &data)?;
        Ok(serde_json::json!({"count": count}))
    })
}
