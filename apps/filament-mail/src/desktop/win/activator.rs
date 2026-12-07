//! How a click on a toast reaches Mail once the toast has moved into the
//! notification center: Windows asks the app's registered *activator*, a COM
//! class (`INotificationActivationCallback`), with the toast's arguments. Mail
//! serves the class from its own process while it runs (`CoRegisterClassObject`)
//! and names it in the registry as the toasts' `CustomActivator`, with this
//! binary as its server, so a toast left behind by a run that crashed starts
//! Mail again.

use std::sync::Arc;
use windows::Win32::Foundation::CLASS_E_NOAGGREGATION;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CoRegisterClassObject, IClassFactory, IClassFactory_Impl,
    REGCLS_MULTIPLEUSE,
};
use windows::Win32::UI::Notifications::{
    INotificationActivationCallback, INotificationActivationCallback_Impl,
    NOTIFICATION_USER_INPUT_DATA,
};
use windows::core::{BOOL, GUID, IUnknown, Interface, PCWSTR, Ref, implement};

/// The activator's class. Never change it: registrations name it.
pub const CLSID: GUID = GUID::from_u128(0x4dfbfe3a_64da_4ca8_8c17_592a01503bf5);

/// What to do with an activation's arguments.
type OnActivate = Arc<dyn Fn(String) + Send + Sync>;

/// The class's `{…}` form, as the registry spells it.
pub fn clsid_string() -> String {
    format!("{{{CLSID:?}}}")
}

/// Serves the activator from this process; `on_activate` gets each toast's
/// arguments. The registration lasts as long as the process.
pub fn serve(on_activate: impl Fn(String) + Send + Sync + 'static) -> bool {
    let factory: IClassFactory = Factory {
        on_activate: Arc::new(on_activate),
    }
    .into();
    unsafe { CoRegisterClassObject(&CLSID, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) }
        .is_ok()
}

/// Names the activator in the registry: under the toasts' app ID
/// (`CustomActivator`), and as a class this binary serves.
pub fn register(app_key: &windows_registry::Key) {
    let clsid = clsid_string();
    let _ = app_key.set_string("CustomActivator", &clsid);
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Ok(server) = windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\CLSID\{clsid}\LocalServer32"))
    {
        let _ = server.set_string("", format!("\"{}\"", exe.display()));
    }
}

#[implement(IClassFactory)]
struct Factory {
    on_activate: OnActivate,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let activator: IUnknown = Activator {
            on_activate: self.on_activate.clone(),
        }
        .into();
        unsafe { activator.query(iid, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

#[implement(INotificationActivationCallback)]
struct Activator {
    on_activate: OnActivate,
}

impl INotificationActivationCallback_Impl for Activator_Impl {
    fn Activate(
        &self,
        _app_id: &PCWSTR,
        arguments: &PCWSTR,
        _data: *const NOTIFICATION_USER_INPUT_DATA,
        _count: u32,
    ) -> windows::core::Result<()> {
        let arguments = if arguments.is_null() {
            String::new()
        } else {
            unsafe { arguments.to_string() }.unwrap_or_default()
        };
        (self.on_activate)(arguments);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::core::HSTRING;

    #[test]
    fn the_class_id_is_spelled_as_the_registry_wants() {
        assert_eq!(clsid_string(), "{4DFBFE3A-64DA-4CA8-8C17-592A01503BF5}");
    }

    /// Activates the class the way the notification platform does, through COM
    /// from outside the object, and sees the arguments arrive.
    #[test]
    fn an_activation_reaches_the_app() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let (tx, rx) = flume::unbounded();
        assert!(serve(move |arguments| {
            let _ = tx.send(arguments);
        }));
        let callback: INotificationActivationCallback =
            unsafe { CoCreateInstance(&CLSID, None, CLSCTX_LOCAL_SERVER) }
                .expect("the activator, from this process");
        let app_id = HSTRING::from(super::super::super::APP_ID);
        let arguments = HSTRING::from("read 7");
        unsafe { callback.Activate(&app_id, &arguments, &[]).unwrap() };
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(5)),
            Ok("read 7".to_string())
        );
    }
}
