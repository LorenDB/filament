//! The tray icon: a StatusNotifierItem (KDE Plasma, and GNOME with the AppIndicator
//! extension) with a small dbusmenu.
//!
//! The item is registered under the connection's unique name rather than a
//! well-known `org.kde.StatusNotifierItem-*` name, which a Flatpak sandbox may not
//! own. The icon is sent as pixels, so it shows even where the app's icon is not
//! installed in the icon theme (`cargo run`).

use super::{APP_ID, DesktopEvent};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use zbus::blocking::Connection;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, StructureBuilder, Value};

const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";

/// ARGB32 (network byte order) icon images, as StatusNotifierItem sends them.
type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

pub struct Tray {
    conn: Connection,
    tooltip: Arc<Mutex<String>>,
    /// Whether a tray host shows the item: `HOST_UNKNOWN`, `HOST_ABSENT` or
    /// `HOST_PRESENT`. Checked off the UI thread.
    host: Arc<AtomicU8>,
    /// Cleared on drop, so the watcher thread stops re-registering a removed item.
    alive: Arc<AtomicBool>,
}

const HOST_UNKNOWN: u8 = 0;
const HOST_ABSENT: u8 = 1;
const HOST_PRESENT: u8 = 2;

impl Tray {
    /// Serves the item and its menu on `conn` and registers it with the tray host,
    /// again whenever the host restarts. Without a host (GNOME without the extension)
    /// the item waits unseen.
    pub fn start(conn: Connection, events: flume::Sender<DesktopEvent>) -> zbus::Result<Self> {
        let tooltip = Arc::new(Mutex::new(String::new()));
        conn.object_server().at(
            ITEM_PATH,
            Item {
                events: events.clone(),
                tooltip: tooltip.clone(),
                icon: icon_pixmaps(),
            },
        )?;
        conn.object_server().at(MENU_PATH, Menu { events })?;

        let host = Arc::new(AtomicU8::new(HOST_UNKNOWN));
        let alive = Arc::new(AtomicBool::new(true));
        let watch = conn.clone();
        let watch_host = host.clone();
        let watch_alive = alive.clone();
        let _ = std::thread::Builder::new()
            .name("tray-watch".into())
            .spawn(move || {
                let register = || watch_host.store(register(&watch), Ordering::Release);
                register();
                let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(&watch) else {
                    return;
                };
                let Ok(changes) = dbus.receive_name_owner_changed_with_args(&[(0, WATCHER)]) else {
                    return;
                };
                for change in changes {
                    if !watch_alive.load(Ordering::Acquire) {
                        return;
                    }
                    match change.args() {
                        Ok(a) if a.new_owner().is_some() => register(),
                        Ok(_) => watch_host.store(HOST_ABSENT, Ordering::Release),
                        Err(_) => {}
                    }
                }
            });
        Ok(Self {
            conn,
            tooltip,
            host,
            alive,
        })
    }

    /// Whether a tray host shows the item. `None` until it is known.
    pub fn host_present(&self) -> Option<bool> {
        match self.host.load(Ordering::Acquire) {
            HOST_PRESENT => Some(true),
            HOST_ABSENT => Some(false),
            _ => None,
        }
    }

    /// The tooltip's second line, e.g. "3 unread in Inbox".
    pub fn set_tooltip(&self, text: String) {
        if let Ok(mut t) = self.tooltip.lock() {
            if *t == text {
                return;
            }
            *t = text;
        }
        if let Ok(item) = self.conn.object_server().interface::<_, Item>(ITEM_PATH) {
            let _ = futures::executor::block_on(Item::new_tool_tip(item.signal_emitter()));
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let _ = self.conn.object_server().remove::<Item, _>(ITEM_PATH);
        let _ = self.conn.object_server().remove::<Menu, _>(MENU_PATH);
    }
}

/// Registers the item with the watcher; returns whether a tray host will show it.
fn register(conn: &Connection) -> u8 {
    let Some(name) = conn.unique_name() else {
        return HOST_UNKNOWN;
    };
    let registered = conn.call_method(
        Some(WATCHER),
        WATCHER_PATH,
        Some(WATCHER),
        "RegisterStatusNotifierItem",
        &(name.as_str(),),
    );
    if registered.is_err() {
        return HOST_ABSENT;
    }
    let host = zbus::blocking::Proxy::new(conn, WATCHER, WATCHER_PATH, WATCHER)
        .and_then(|p| p.get_property::<bool>("IsStatusNotifierHostRegistered"));
    match host {
        Ok(true) => HOST_PRESENT,
        Ok(false) => HOST_ABSENT,
        Err(_) => HOST_UNKNOWN,
    }
}

struct Item {
    events: flume::Sender<DesktopEvent>,
    tooltip: Arc<Mutex<String>>,
    icon: Pixmaps,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "Communications"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        APP_ID
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Filament Mail"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Pixmaps {
        self.icon.clone()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Pixmaps {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Pixmaps {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Pixmaps, String, String) {
        let text = self.tooltip.lock().map(|t| t.clone()).unwrap_or_default();
        (String::new(), Vec::new(), "Filament Mail".to_string(), text)
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(MENU_PATH).expect("valid object path")
    }

    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.events.send(DesktopEvent::ShowWindow);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.events.send(DesktopEvent::ShowWindow);
    }

    /// Hosts show the dbusmenu themselves; nothing to do here.
    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Menu entries: (id, label). Id 0 is the root; a `None` label is a separator.
const MENU: [(i32, Option<&str>); 6] = [
    (1, Some("Open Filament Mail")),
    (5, Some("New message")),
    (2, Some("Check for new mail")),
    (6, Some("About Filament Mail")),
    (3, None),
    (4, Some("Quit")),
];

fn menu_event(id: i32) -> Option<DesktopEvent> {
    match id {
        1 => Some(DesktopEvent::ShowWindow),
        2 => Some(DesktopEvent::SyncNow),
        4 => Some(DesktopEvent::Quit),
        5 => Some(DesktopEvent::Compose(String::new())),
        6 => Some(DesktopEvent::About),
        _ => None,
    }
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).expect("menu values hold no file descriptors")
}

fn item_props(id: i32) -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    if id == 0 {
        props.insert("children-display".into(), owned(Value::from("submenu")));
    } else if let Some((_, label)) = MENU.iter().find(|(i, _)| *i == id) {
        match label {
            Some(label) => props.insert("label".into(), owned(Value::from(*label))),
            None => props.insert("type".into(), owned(Value::from("separator"))),
        };
    }
    props
}

/// One menu entry as dbusmenu's `(ia{sv}av)`, wrapped in a variant for a parent's
/// children list.
fn layout_child(id: i32) -> OwnedValue {
    let structure = StructureBuilder::new()
        .add_field(id)
        .add_field(item_props(id))
        .add_field(Vec::<OwnedValue>::new())
        .build()
        .expect("non-empty structure");
    owned(Value::from(structure))
}

type Layout = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn layout(parent: i32) -> Layout {
    let children = if parent == 0 {
        MENU.iter().map(|(id, _)| layout_child(*id)).collect()
    } else {
        Vec::new()
    };
    (parent, item_props(parent), children)
}

struct Menu {
    events: flume::Sender<DesktopEvent>,
}

/// `com.canonical.dbusmenu`, as much as a fixed menu needs.
#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, Layout) {
        (1, layout(parent_id))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let ids = if ids.is_empty() {
            std::iter::once(0).chain(MENU.iter().map(|(id, _)| *id)).collect()
        } else {
            ids
        };
        ids.into_iter().map(|id| (id, item_props(id))).collect()
    }

    fn get_property(&self, id: i32, name: &str) -> zbus::fdo::Result<OwnedValue> {
        item_props(id)
            .remove(name)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no property {name}")))
    }

    fn event(&self, id: i32, event_id: &str, _data: OwnedValue, _timestamp: u32) {
        if event_id == "clicked"
            && let Some(event) = menu_event(id)
        {
            let _ = self.events.send(event);
        }
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        for (id, event_id, data, timestamp) in events {
            self.event(id, &event_id, data, timestamp);
        }
        Vec::new()
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(signal)]
    async fn layout_updated(emitter: &SignalEmitter<'_>, revision: u32, parent: i32)
    -> zbus::Result<()>;
}

/// The app icon at the sizes trays use, from the drawings made for each size.
fn icon_pixmaps() -> Pixmaps {
    const FULL: &str = include_str!("../../../../assets/icons/filamentmail.svg");
    let sources: [(&str, u32); 7] = [
        (include_str!("../../../../assets/icons/filamentmail-16.svg"), 16),
        (include_str!("../../../../assets/icons/filamentmail-22.svg"), 22),
        (include_str!("../../../../assets/icons/filamentmail-24.svg"), 24),
        (include_str!("../../../../assets/icons/filamentmail-32.svg"), 32),
        (include_str!("../../../../assets/icons/filamentmail-48.svg"), 48),
        (FULL, 64),
        (FULL, 128),
    ];
    sources
        .into_iter()
        .filter_map(|(svg, size)| rasterize(svg, size))
        .collect()
}

fn rasterize(svg: &str, size: u32) -> Option<(i32, i32, Vec<u8>)> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
    let s = tree.size();
    let scale = size as f32 / s.width().max(s.height());
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let mut argb = Vec::with_capacity((size * size * 4) as usize);
    for px in pixmap.pixels() {
        let c = px.demultiply();
        argb.extend_from_slice(&[c.alpha(), c.red(), c.green(), c.blue()]);
    }
    Some((size as i32, size as i32, argb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{Structure, serialized::Context, to_bytes};

    #[test]
    fn icon_rasterizes_at_every_size() {
        let icons = icon_pixmaps();
        assert_eq!(icons.len(), 7);
        for (w, h, data) in icons {
            assert_eq!(data.len(), (w * h * 4) as usize);
            assert!(data.chunks(4).any(|p| p[0] > 0), "{w}px icon is empty");
        }
    }

    #[test]
    fn menu_layout_survives_the_dbus_wire_format() {
        let (tx, _rx) = flume::unbounded();
        let menu = Menu { events: tx };
        let reply = menu.get_layout(0, -1, Vec::new());
        let ctxt = Context::new_dbus(zbus::zvariant::LE, 0);
        let bytes = to_bytes(ctxt, &reply).unwrap();
        let ((_revision, (root, props, children)), _) =
            bytes.deserialize::<(u32, Layout)>().unwrap();
        assert_eq!(root, 0);
        assert!(props.contains_key("children-display"));
        assert_eq!(children.len(), MENU.len());

        let quit: Structure = children[5].try_clone().unwrap().try_into().unwrap();
        let fields = quit.fields();
        assert_eq!(fields[0], Value::from(4i32));
        let quit_props: HashMap<String, OwnedValue> = fields[1].try_clone().unwrap().try_into().unwrap();
        assert_eq!(String::try_from(quit_props["label"].try_clone().unwrap()).unwrap(), "Quit");
        let separator: Structure = children[4].try_clone().unwrap().try_into().unwrap();
        let separator_props: HashMap<String, OwnedValue> =
            separator.fields()[1].try_clone().unwrap().try_into().unwrap();
        assert_eq!(
            String::try_from(separator_props["type"].try_clone().unwrap()).unwrap(),
            "separator"
        );
    }

    #[test]
    fn menu_clicks_become_app_events() {
        let (tx, rx) = flume::unbounded();
        let menu = Menu { events: tx };
        let data = || OwnedValue::from(0i32);
        menu.event(1, "clicked", data(), 0);
        menu.event(5, "clicked", data(), 0);
        menu.event(2, "hovered", data(), 0);
        menu.event_group(vec![(2, "clicked".into(), data(), 0), (4, "clicked".into(), data(), 0)]);
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            got,
            [
                DesktopEvent::ShowWindow,
                DesktopEvent::Compose(String::new()),
                DesktopEvent::SyncNow,
                DesktopEvent::Quit
            ]
        );
    }
}
