//! Device model (spec 14.5): HashMap of devices + snapshot builder and
//! signal application (spec 14.6).

use std::collections::HashMap;

use zbus::OwnedVariant;
use zbus::fdo::ManagedObjects;
use zbus::names::OwnedInterfaceName;

/// Minimal DeviceInfo (spec 14.5).
#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub path: String,
    pub address: String,
    pub name: String,
    pub alias: String,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    /// `org.bluez.MediaControl1` attached to this device.
    pub has_media_control: bool,
    /// Remote AVRCP player object path (MediaTransport/MediaPlayer), if any.
    pub player_path: Option<String>,
}

/// Snapshot + live updates. State is only mutated from the BT monitor task.
#[derive(Debug, Default)]
pub struct DeviceMap {
    pub devices: HashMap<String, DeviceInfo>,
    /// Active AVRCP player/device (spec 14.5: not a connected_index).
    pub active_player: Option<String>,
}

impl DeviceMap {
    pub fn connected(&self) -> Vec<&DeviceInfo> {
        self.devices.values().filter(|d| d.connected).collect()
    }

    /// The device owning the active player, if any.
    pub fn active_device(&self) -> Option<&DeviceInfo> {
        self.active_player.as_ref().and_then(|p| {
            let prefix = match p.rfind("/player") {
                Some(idx) => &p[..idx],
                None => p.as_str(),
            };
            self.devices.get(prefix)
        })
    }

    /// Apply `GetManagedObjects` output.
    pub fn apply_snapshot(&mut self, objects: &ManagedObjects) {
        self.devices.clear();
        self.active_player = None;
        for (path, interfaces) in objects {
            for (iface, props) in interfaces {
                let path_str = path.as_str();
                let iface_name = iface.as_ref().to_string();
                match iface_name.as_str() {
                    "org.bluez.Device1" => {
                        let info = self.devices.entry(path_str.to_string()).or_default();
                        info.path = path_str.to_string();
                        apply_device_props(info, props);
                    }
                    "org.bluez.MediaControl1" => {
                        let info = self.devices.entry(path_str.to_string()).or_default();
                        info.path = path_str.to_string();
                        let player = apply_media_control_props(info, props);
                        if let Some(player) = player {
                            self.active_player = Some(player);
                        }
                    }
                    "org.bluez.MediaPlayer1" => {
                        // Remote player attached under the device path.
                        if let Some(dev) = device_prefix(path_str) {
                            if let Some(info) = self.devices.get_mut(dev) {
                                info.player_path = Some(path_str.to_string());
                            }
                        }
                        self.active_player = Some(path_str.to_string());
                    }
                    _ => {}
                }
            }
        }
    }

    /// Apply InterfacesAdded / InterfacesRemoved / PropertiesChanged.
    pub fn apply_iface_added(
        &mut self,
        path: &str,
        interfaces: &HashMap<OwnedInterfaceName, HashMap<String, OwnedVariant>>,
    ) {
        let interfaces: HashMap<String, HashMap<String, OwnedVariant>> = interfaces
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        let interfaces = &interfaces;
        for (iface, props) in interfaces {
            match iface.as_str() {
                "org.bluez.Device1" => {
                    let info = self.devices.entry(path.to_string()).or_default();
                    info.path = path.to_string();
                    apply_device_props(info, props);
                }
                "org.bluez.MediaControl1" => {
                    let info = self.devices.entry(path.to_string()).or_default();
                    info.path = path.to_string();
                    let player = apply_media_control_props(info, props);
                    if let Some(player) = player {
                        self.active_player = Some(player);
                    }
                }
                "org.bluez.MediaPlayer1" => {
                    if let Some(dev) = device_prefix(path) {
                        if let Some(info) = self.devices.get_mut(dev) {
                            info.player_path = Some(path.to_string());
                        }
                    }
                    self.active_player = Some(path.to_string());
                }
                _ => {}
            }
        }
    }

    pub fn apply_iface_removed(&mut self, path: &str, interfaces: &[String]) {
        for iface in interfaces {
            match iface.as_str() {
                "org.bluez.Device1" => {
                    self.devices.remove(path);
                }
                "org.bluez.MediaControl1" => {
                    if let Some(info) = self.devices.get_mut(path) {
                        info.has_media_control = false;
                    }
                }
                "org.bluez.MediaPlayer1" => {
                    if self.active_player.as_deref() == Some(path) {
                        self.active_player = None;
                    }
                    if let Some(dev) = device_prefix(path) {
                        if let Some(info) = self.devices.get_mut(dev) {
                            info.player_path = None;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn apply_props_changed(
        &mut self,
        path: &str,
        iface: &str,
        props: &HashMap<String, OwnedVariant>,
    ) {
        match iface {
            "org.bluez.Device1" => {
                if let Some(info) = self.devices.get_mut(path) {
                    apply_device_props(info, props);
                }
            }
            "org.bluez.MediaControl1" => {
                let previous = self
                    .devices
                    .get(path)
                    .and_then(|info| info.player_path.clone());
                if let Some(info) = self.devices.get_mut(path) {
                    if let Some(player) = apply_media_control_props(info, props) {
                        self.active_player = Some(player);
                    } else if self.active_player.as_deref() == previous.as_deref() {
                        self.active_player = None;
                    }
                }
            }
            "org.bluez.MediaPlayer1" => {
                if let Some(v) = props
                    .get("Status")
                    .and_then(|v| v.downcast_ref::<String>().ok())
                {
                    tracing::trace!(path, status = v, "player status");
                }
            }
            _ => {}
        }
    }
}

/// Update the MediaControl1 mirror and return the AVRCP player object it
/// advertises. BlueZ 5.65 exposes the remote player both as a
/// `MediaPlayer1` object and as `MediaControl1.Player`; the latter is the
/// reliable discovery path when our signal stream misses `InterfacesAdded`.
fn apply_media_control_props(
    info: &mut DeviceInfo,
    props: &HashMap<String, OwnedVariant>,
) -> Option<String> {
    if let Some(v) = prop_bool(props, "Connected") {
        info.has_media_control = v;
    } else {
        info.has_media_control = true;
    }
    let connected = prop_bool(props, "Connected").unwrap_or(info.connected);
    if !connected {
        return None;
    }
    let path = props
        .get("Player")
        .and_then(|v| v.downcast_ref::<zbus::ObjectPath>().ok())?
        .as_str()
        .to_string();
    info.player_path = Some(path.clone());
    Some(path)
}

fn apply_device_props(info: &mut DeviceInfo, props: &HashMap<String, OwnedVariant>) {
    if let Some(v) = prop_bool(props, "Connected") {
        info.connected = v;
    }
    if let Some(v) = prop_bool(props, "Paired") {
        info.paired = v;
    }
    if let Some(v) = prop_bool(props, "Trusted") {
        info.trusted = v;
    }
    if let Some(v) = props
        .get("Name")
        .and_then(|v| v.downcast_ref::<String>().ok())
    {
        info.name = v;
    }
    if let Some(v) = props
        .get("Alias")
        .and_then(|v| v.downcast_ref::<String>().ok())
    {
        info.alias = v;
    }
    if let Some(v) = props
        .get("Address")
        .and_then(|v| v.downcast_ref::<String>().ok())
    {
        info.address = v;
    }
}

fn prop_bool(props: &HashMap<String, OwnedVariant>, key: &str) -> Option<bool> {
    props.get(key).and_then(|v| v.downcast_ref::<bool>().ok())
}

/// Device object path prefix of a player/transport path.
fn device_prefix(path: &str) -> Option<&str> {
    for marker in ["/player", "/sep", "/fd"] {
        if let Some(idx) = path.rfind(marker) {
            return Some(&path[..idx]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value_bool(b: bool) -> OwnedVariant {
        zbus::Variant::Bool(b).try_into().unwrap()
    }

    fn value_str(s: &str) -> OwnedVariant {
        zbus::Variant::Str(zbus::Str::from(s)).try_into().unwrap()
    }

    #[test]
    fn snapshot_and_updates() {
        let mut m = DeviceMap::default();
        let mut dev_props = HashMap::new();
        dev_props.insert("Connected".into(), value_bool(true));
        dev_props.insert("Paired".into(), value_bool(true));
        dev_props.insert("Name".into(), value_str("Phone"));
        let mut objs: ManagedObjects = HashMap::new();
        let mut ifaces: HashMap<zbus::names::OwnedInterfaceName, HashMap<String, OwnedVariant>> =
            HashMap::new();
        ifaces.insert(
            zbus::names::OwnedInterfaceName::try_from("org.bluez.Device1".to_string()).unwrap(),
            dev_props,
        );
        objs.insert(
            zbus::OwnedObjectPath::try_from("/org/bluez/hci0/dev_AA".to_string()).unwrap(),
            ifaces,
        );
        m.apply_snapshot(&objs);
        assert_eq!(m.devices.len(), 1);
        let d = m.devices.get("/org/bluez/hci0/dev_AA").unwrap();
        assert!(d.connected && d.paired);
        assert_eq!(d.name, "Phone");
    }

    #[test]
    fn player_prefix() {
        assert_eq!(
            device_prefix("/org/bluez/hci0/dev_AA/player1"),
            Some("/org/bluez/hci0/dev_AA")
        );
        assert_eq!(device_prefix("/org/bluez/hci0/dev_AA"), None);
    }

    #[test]
    fn iface_removed_clears_state() {
        let mut m = DeviceMap {
            active_player: Some("/org/bluez/hci0/dev_AA/player1".into()),
            ..Default::default()
        };
        m.apply_iface_removed(
            "/org/bluez/hci0/dev_AA/player1",
            &["org.bluez.MediaPlayer1".into()],
        );
        assert!(m.active_player.is_none());
    }
}
