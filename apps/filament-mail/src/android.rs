use gpui::Modifiers;
use gpui::android_bridge::{self, AndroidCallbacks, AndroidInsets};
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JObject, JObjectArray, JString, JValue},
    sys::{jboolean, jfloat, jint, jlong},
};
use mail_core::secrets::SecretStore;
use std::{
    ffi::c_void,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
}

type FilePickCallback = Box<dyn FnOnce(Option<Vec<PathBuf>>) + Send>;

enum JniCall {
    OpenUrl(String),
    WriteClipboard(String),
    ReadClipboard(mpsc::SyncSender<Option<String>>),
    SetSoftKeyboard(bool),
    SetSystemBarsDark(bool),
    RequestVsync,
    FinishActivity,
    HapticFeedback,
    OpenFilePicker(bool),
    StoreSecret {
        key: String,
        value: String,
        reply: mpsc::SyncSender<bool>,
    },
    LoadSecret {
        key: String,
        reply: mpsc::SyncSender<Option<String>>,
    },
    DeleteSecret {
        key: String,
        reply: mpsc::SyncSender<()>,
    },
}

struct AndroidHost {
    jni_tx: flume::Sender<JniCall>,
    activity: Arc<Mutex<GlobalRef>>,
    pending_file_pick: Mutex<Option<FilePickCallback>>,
}

static HOST: OnceLock<Arc<AndroidHost>> = OnceLock::new();
static ENGINE_STARTED: AtomicBool = AtomicBool::new(false);

fn spawn_jni_bridge_thread(
    vm: JavaVM,
    activity: Arc<Mutex<GlobalRef>>,
    rx: flume::Receiver<JniCall>,
) {
    std::thread::Builder::new()
        .name("jni-bridge".to_string())
        .spawn(move || {
            // Dedicated OS thread that never uses `stacker` segmented stacks, so ART's
            // stack-bound checks always succeed for every outgoing JNI call.
            let mut env = match vm.attach_current_thread_permanently() {
                Ok(env) => env,
                Err(err) => {
                    log::error!("jni-bridge: attach_current_thread_permanently failed: {err}");
                    return;
                }
            };

            for call in rx {
                let act = activity.lock().unwrap().clone();
                let act_obj = act.as_obj();
                match call {
                    JniCall::OpenUrl(url) => {
                        if let Ok(jurl) = env.new_string(&url) {
                            let _ = env.call_method(
                                act_obj,
                                "openUrl",
                                "(Ljava/lang/String;)V",
                                &[JValue::Object(&jurl)],
                            );
                        }
                    }
                    JniCall::WriteClipboard(text) => {
                        if let Ok(jtext) = env.new_string(&text) {
                            let _ = env.call_method(
                                act_obj,
                                "writeClipboard",
                                "(Ljava/lang/String;)V",
                                &[JValue::Object(&jtext)],
                            );
                        }
                    }
                    JniCall::ReadClipboard(reply) => {
                        let out = env
                            .call_method(act_obj, "readClipboard", "()Ljava/lang/String;", &[])
                            .ok()
                            .and_then(|v| v.l().ok())
                            .and_then(|obj| {
                                if obj.is_null() {
                                    None
                                } else {
                                    let jstr = JString::from(obj);
                                    env.get_string(&jstr).ok().map(String::from)
                                }
                            });
                        let _ = reply.send(out);
                    }
                    JniCall::SetSoftKeyboard(visible) => {
                        let _ = env.call_method(
                            act_obj,
                            "setSoftKeyboardVisible",
                            "(Z)V",
                            &[JValue::Bool(u8::from(visible))],
                        );
                    }
                    JniCall::SetSystemBarsDark(dark) => {
                        let _ = env.call_method(
                            act_obj,
                            "setSystemBarsDark",
                            "(Z)V",
                            &[JValue::Bool(u8::from(dark))],
                        );
                    }
                    JniCall::RequestVsync => {
                        let _ = env.call_method(act_obj, "requestVsync", "()V", &[]);
                    }
                    JniCall::FinishActivity => {
                        let _ = env.call_method(act_obj, "moveToBackground", "()V", &[]);
                    }
                    JniCall::HapticFeedback => {
                        let _ = env.call_method(act_obj, "performHapticFeedback", "()V", &[]);
                    }
                    JniCall::OpenFilePicker(multiple) => {
                        let _ = env.call_method(
                            act_obj,
                            "openFilePicker",
                            "(Z)V",
                            &[JValue::Bool(u8::from(multiple))],
                        );
                    }
                    JniCall::StoreSecret { key, value, reply } => {
                        let ok = env
                            .new_string(&key)
                            .ok()
                            .zip(env.new_string(&value).ok())
                            .and_then(|(jkey, jval)| {
                                env.call_method(
                                    act_obj,
                                    "storeSecret",
                                    "(Ljava/lang/String;Ljava/lang/String;)Z",
                                    &[JValue::Object(&jkey), JValue::Object(&jval)],
                                )
                                .ok()
                            })
                            .and_then(|v| v.z().ok())
                            .unwrap_or(false);
                        let _ = reply.send(ok);
                    }
                    JniCall::LoadSecret { key, reply } => {
                        let val = env
                            .new_string(&key)
                            .ok()
                            .and_then(|jkey| {
                                env.call_method(
                                    act_obj,
                                    "loadSecret",
                                    "(Ljava/lang/String;)Ljava/lang/String;",
                                    &[JValue::Object(&jkey)],
                                )
                                .ok()
                            })
                            .and_then(|v| v.l().ok())
                            .and_then(|obj| {
                                if obj.is_null() {
                                    None
                                } else {
                                    let jstr = JString::from(obj);
                                    env.get_string(&jstr).ok().map(String::from)
                                }
                            });
                        let _ = reply.send(val);
                    }
                    JniCall::DeleteSecret { key, reply } => {
                        if let Ok(jkey) = env.new_string(&key) {
                            let _ = env.call_method(
                                act_obj,
                                "deleteSecret",
                                "(Ljava/lang/String;)V",
                                &[JValue::Object(&jkey)],
                            );
                        }
                        let _ = reply.send(());
                    }
                }
                if env.exception_check().unwrap_or(false) {
                    let _ = env.exception_describe();
                    let _ = env.exception_clear();
                }
            }
        })
        .expect("failed to spawn jni-bridge thread");
}

impl AndroidCallbacks for AndroidHost {
    fn open_url(&self, url: &str) {
        let _ = self.jni_tx.send(JniCall::OpenUrl(url.to_string()));
    }

    fn write_clipboard(&self, text: &str) {
        let _ = self.jni_tx.send(JniCall::WriteClipboard(text.to_string()));
    }

    fn read_clipboard(&self) -> Option<String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.jni_tx.send(JniCall::ReadClipboard(tx)).ok()?;
        rx.recv().ok().flatten()
    }

    fn set_soft_keyboard(&self, visible: bool) {
        let _ = self.jni_tx.send(JniCall::SetSoftKeyboard(visible));
    }

    fn set_system_bars_dark(&self, dark: bool) {
        let _ = self.jni_tx.send(JniCall::SetSystemBarsDark(dark));
    }

    fn request_vsync(&self) {
        let _ = self.jni_tx.send(JniCall::RequestVsync);
    }

    fn finish_activity(&self) {
        let _ = self.jni_tx.send(JniCall::FinishActivity);
    }

    fn haptic_feedback(&self) {
        let _ = self.jni_tx.send(JniCall::HapticFeedback);
    }

    fn prompt_open_files(&self, multiple: bool, callback: FilePickCallback) {
        *self.pending_file_pick.lock().unwrap() = Some(callback);
        let _ = self.jni_tx.send(JniCall::OpenFilePicker(multiple));
    }
}

struct JniSecretStore(Arc<AndroidHost>);

impl SecretStore for JniSecretStore {
    fn store(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.0
            .jni_tx
            .send(JniCall::StoreSecret {
                key: key.to_string(),
                value: value.to_string(),
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("JNI bridge unavailable"))?;
        if rx.recv().unwrap_or(false) {
            Ok(())
        } else {
            anyhow::bail!("Android KeyStore failed to store credential")
        }
    }

    fn load(&self, key: &str) -> anyhow::Result<Option<String>> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.0
            .jni_tx
            .send(JniCall::LoadSecret {
                key: key.to_string(),
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("JNI bridge unavailable"))?;
        Ok(rx.recv().ok().flatten())
    }

    fn delete(&self, key: &str) -> anyhow::Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = self.0.jni_tx.send(JniCall::DeleteSecret {
            key: key.to_string(),
            reply: tx,
        });
        let _ = rx.recv();
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeInit<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    activity: JObject<'local>,
    demo_mode: jboolean,
    dark_mode: jboolean,
) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("FilamentMail"),
    );

    std::panic::set_hook(Box::new(|info| {
        log::error!("FilamentMail PANIC: {info}");
    }));

    let Ok(global_activity) = env.new_global_ref(activity) else {
        log::error!("nativeInit: failed to create GlobalRef for MainActivity");
        return;
    };

    if let Some(host) = HOST.get() {
        *host.activity.lock().unwrap() = global_activity;
        android_bridge::send_appearance_changed(dark_mode != 0);
        return;
    }

    let Ok(vm) = env.get_java_vm() else {
        log::error!("nativeInit: failed to get JavaVM");
        return;
    };

    let (jni_tx, jni_rx) = flume::unbounded();
    let activity_arc = Arc::new(Mutex::new(global_activity));
    spawn_jni_bridge_thread(vm, Arc::clone(&activity_arc), jni_rx);

    let host = Arc::new(AndroidHost {
        jni_tx,
        activity: activity_arc,
        pending_file_pick: Mutex::new(None),
    });
    let _ = HOST.set(Arc::clone(&host));

    mail_core::imap_smtp::init_tls();
    android_bridge::set_initial_dark_mode(dark_mode != 0);
    let callbacks: Arc<dyn AndroidCallbacks> = Arc::clone(&host) as Arc<dyn AndroidCallbacks>;
    android_bridge::set_android_callbacks(callbacks);
    mail_core::secrets::set_android_secret_store(Arc::new(JniSecretStore(Arc::clone(&host))));
    let host_for_url = Arc::clone(&host);
    mail_core::oauth::set_url_opener(Arc::new(move |url: &str| {
        host_for_url.open_url(url);
        Ok(())
    }));

    if !ENGINE_STARTED.swap(true, Ordering::SeqCst) {
        let demo = demo_mode != 0;
        std::thread::Builder::new()
            .name("gpui-main".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                log::info!("FilamentMail GPUI engine starting (demo={demo})");
                crate::run_android(demo);
            })
            .expect("failed to spawn gpui-main thread");
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeSurfaceCreated<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    surface: JObject<'local>,
    width: jint,
    height: jint,
    density: jfloat,
) {
    let raw_nw = unsafe {
        ANativeWindow_fromSurface(
            env.get_raw() as *mut c_void,
            surface.as_raw() as *mut c_void,
        )
    };
    if raw_nw.is_null() {
        log::error!("nativeSurfaceCreated: ANativeWindow_fromSurface returned null");
        return;
    }
    log::info!(
        "nativeSurfaceCreated: {}x{} density={}",
        width,
        height,
        density
    );
    unsafe {
        android_bridge::send_surface_created(
            raw_nw,
            width.max(1) as u32,
            height.max(1) as u32,
            density,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeSurfaceChanged<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    width: jint,
    height: jint,
    density: jfloat,
) {
    android_bridge::send_surface_resized(width.max(1) as u32, height.max(1) as u32, density);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeSurfaceDestroyed<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    log::info!("nativeSurfaceDestroyed");
    android_bridge::send_surface_destroyed();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeTouch<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    action: jint,
    pointer_id: jint,
    x: jfloat,
    y: jfloat,
    event_time_ms: jlong,
) {
    android_bridge::send_touch(action as u8, pointer_id, x, y, event_time_ms);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeTextInput<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) {
    if let Ok(s) = env.get_string(&text) {
        let rust_str: String = s.into();
        if !rust_str.is_empty() {
            android_bridge::send_text_input(rust_str);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeKeyEvent<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    key: JString<'local>,
    key_char: JString<'local>,
    shift: jboolean,
    ctrl: jboolean,
    alt: jboolean,
) {
    let Ok(key_s) = env.get_string(&key) else {
        return;
    };
    let key_str: String = key_s.into();
    let key_char_opt = if key_char.is_null() {
        None
    } else {
        env.get_string(&key_char)
            .ok()
            .map(String::from)
            .filter(|s| !s.is_empty())
    };
    let modifiers = Modifiers {
        shift: shift != 0,
        control: ctrl != 0,
        alt: alt != 0,
        ..Modifiers::default()
    };
    android_bridge::send_key_event(key_str, key_char_opt, modifiers);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeBackPressed<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    android_bridge::send_back_pressed();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeInsetsChanged<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    top_dp: jfloat,
    bottom_dp: jfloat,
    left_dp: jfloat,
    right_dp: jfloat,
    ime_bottom_dp: jfloat,
) {
    android_bridge::send_insets(AndroidInsets {
        top: top_dp,
        bottom: bottom_dp,
        left: left_dp,
        right: right_dp,
        ime_bottom: ime_bottom_dp,
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeAppearanceChanged<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    dark: jboolean,
) {
    android_bridge::send_appearance_changed(dark != 0);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeAppLifecycle<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    resumed: jboolean,
) {
    android_bridge::send_app_lifecycle(resumed != 0);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeVsync<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    android_bridge::send_vsync();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_lorendb_filamentmail_NativeBridge_nativeFilesPicked<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    paths: JObjectArray<'local>,
) {
    let Some(host) = HOST.get() else { return };
    let Some(cb) = host.pending_file_pick.lock().unwrap().take() else {
        return;
    };
    if paths.is_null() {
        cb(None);
        return;
    }
    let len = env.get_array_length(&paths).unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..len {
        if let Ok(elem) = env.get_object_array_element(&paths, i) {
            if !elem.is_null() {
                let jstr = JString::from(elem);
                if let Ok(s) = env.get_string(&jstr) {
                    out.push(PathBuf::from(String::from(s)));
                }
            }
        }
    }
    cb(if out.is_empty() { None } else { Some(out) });
}
