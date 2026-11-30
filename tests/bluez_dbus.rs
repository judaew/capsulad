//! D-Bus integration tests (spec 20.4) against a private dbus-daemon session
//! bus: the MediaTransport1 client proxy property names and the Agent1
//! interface surface. The A2DP AAC `MediaEndpoint1` object server itself is
//! defined in `src/bluetooth/a2dp.rs`; these client-side tests skip when
//! dbus-daemon is not available on the build host.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use capsulad::bluetooth::avrcp::{Avrcp, AvrcpCommand};
use capsulad::bluetooth::devices::{DeviceInfo, DeviceMap};
use zbus::ObjectPath;

/// One private bus per test process (two daemons + env races hang the run).
fn spawn_private_bus() -> Option<String> {
    static BUS: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    BUS.get_or_init(spawn_private_bus_inner).clone()
}

fn spawn_private_bus_inner() -> Option<String> {
    // dbus-daemon --session --print-address (nofork, no pidfile). It prints
    // the address on ONE line and keeps running, so read exactly one line —
    // with a bounded wait, so a misconfigured build host cannot hang the run.
    let mut child = std::process::Command::new("dbus-daemon")
        .args(["--session", "--print-address", "--nofork", "--nopidfile"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut reader = std::io::BufReader::new(child.stdout.take()?);
    std::thread::spawn(move || {
        let mut line = String::new();
        let n = std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0);
        let _ = tx.send(if n == 0 { None } else { Some(line) });
    });
    let line = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .ok()
        .flatten()?;
    let addr = line.trim().to_string();
    if addr.is_empty() {
        return None;
    }
    // Leak the child intentionally: the bus must live for the whole test.
    std::mem::forget(child);
    // SAFETY: test harness is single-threaded per test process.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &addr) };
    Some(addr)
}

/// Mock MediaTransport1 server that mirrors BlueZ's exact property names
/// (UUID in caps, State PascalCase).
struct MockTransport;

#[zbus::interface(name = "org.bluez.MediaTransport1")]
impl MockTransport {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        "0000110b-0000-1000-8000-00805f9b34fb".to_string()
    }
    #[zbus(property, name = "State")]
    fn state(&self) -> String {
        "pending".to_string()
    }
}

/// Regression test (device report 2026-11-21): zbus derives D-Bus property
/// names from the Rust method name (`uuid` → `Uuid`), but BlueZ names the
/// property `UUID`. The mismatch made every transport State PropertiesChanged
/// get dropped by the UUID filter (`InvalidArgs: No such property 'Uuid'`)
/// and no A2DP state was ever mirrored. The client proxy must
/// talk to the exact BlueZ property names.
#[tokio::test(flavor = "current_thread")]
async fn transport_proxy_property_names_match_bluez() {
    if spawn_private_bus().is_none() {
        eprintln!("dbus-daemon not available; skipping");
        return;
    }
    let conn = Arc::new(
        zbus::connection::Builder::session()
            .name("org.capsula.transport.test")
            .build()
            .await
            .unwrap(),
    );
    let path = ObjectPath::from_static_str("/org/bluez/hci0/dev_test/fd0").unwrap();
    conn.object_server()
        .at(path.clone(), MockTransport)
        .await
        .unwrap();

    let proxy = capsulad::bluetooth::dbus::MediaTransport1Proxy::builder(&conn)
        .destination("org.capsula.transport.test")
        .path(&path)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .unwrap();
    // These reads go out as Properties.Get("org.bluez.MediaTransport1",
    // "<name>"): a wrong name yields InvalidArgs — exactly the device bug.
    assert_eq!(
        proxy.uuid().await.unwrap(),
        "0000110b-0000-1000-8000-00805f9b34fb"
    );
    assert_eq!(proxy.state().await.unwrap(), "pending");
}

/// Local client proxy for our own Agent1 object (signature check + behavior).
#[zbus::proxy(
    interface = "org.bluez.Agent1",
    default_service = "org.capsula.agent.test"
)]
trait Agent1Local {
    fn request_confirmation(&self, device: ObjectPath<'_>, passkey: u32) -> zbus::Result<()>;
    fn request_authorization(&self, device: ObjectPath<'_>) -> zbus::Result<()>;
    fn authorize_service(&self, device: ObjectPath<'_>, uuid: &str) -> zbus::Result<()>;
}

#[tokio::test(flavor = "current_thread")]
async fn agent_serves_just_works_methods() {
    if spawn_private_bus().is_none() {
        eprintln!("dbus-daemon not available; skipping");
        return;
    }
    let conn = Arc::new(
        zbus::connection::Builder::session()
            .name("org.capsula.agent.test")
            .build()
            .await
            .unwrap(),
    );
    let window = Arc::new(capsulad::bluetooth::agent::PairingWindowState::default());
    conn.object_server()
        .at(
            ObjectPath::from_static_str(capsulad::bluetooth::agent::AGENT_PATH).unwrap(),
            capsulad::bluetooth::agent::Agent {
                window: window.clone(),
            },
        )
        .await
        .unwrap();

    let agent = Agent1LocalProxy::builder(&conn)
        // (no ObjectManager needed for direct method calls)
        .path(capsulad::bluetooth::agent::AGENT_PATH)
        .build()
        .await
        .unwrap();
    let device = ObjectPath::from_static_str("/org/bluez/hci0/dev_x").unwrap();

    // Outside the pairing window: auto-accept must be refused (spec 14.3).
    window.set_open(false);
    assert!(
        agent
            .request_confirmation(device.clone(), 123456)
            .await
            .is_err()
    );
    assert!(agent.request_authorization(device.clone()).await.is_err());

    // Inside the 120 s window: Just Works acceptance (spec 14.3/14.4).
    window.set_open(true);
    assert!(
        agent
            .request_confirmation(device.clone(), 123456)
            .await
            .is_ok()
    );
    assert!(agent.request_authorization(device.clone()).await.is_ok());
    // Service authorization is always allowed (paired device reconnects).
    assert!(
        agent
            .authorize_service(device.clone(), "0000110b-0000-1000-8000-00805f9b34fb")
            .await
            .is_ok()
    );

    // Window closed again: refused (no permanent Just Works mode).
    window.set_open(false);
    assert!(agent.request_confirmation(device, 123456).await.is_err());
}

/// A MediaPlayer1 that is present but stale: BlueZ 5.65 can leave it behind
/// after a reconnect while MediaControl1 still works.
struct StalePlayer;

#[zbus::interface(name = "org.bluez.MediaPlayer1")]
impl StalePlayer {
    fn play(&self) -> Result<(), zbus::fdo::Error> {
        Err(zbus::fdo::Error::Failed("stale MediaPlayer1".into()))
    }
    fn pause(&self) -> Result<(), zbus::fdo::Error> {
        Err(zbus::fdo::Error::Failed("stale MediaPlayer1".into()))
    }
    fn next(&self) -> Result<(), zbus::fdo::Error> {
        Err(zbus::fdo::Error::Failed("stale MediaPlayer1".into()))
    }
    fn previous(&self) -> Result<(), zbus::fdo::Error> {
        Err(zbus::fdo::Error::Failed("stale MediaPlayer1".into()))
    }
}

struct LegacyControl {
    played: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.bluez.MediaControl1")]
impl LegacyControl {
    #[zbus(property, name = "Connected")]
    fn connected(&self) -> bool {
        true
    }
    fn play(&self) {
        self.played.store(true, Ordering::SeqCst);
    }
    fn pause(&self) {
        self.played.store(true, Ordering::SeqCst);
    }
    fn next(&self) {
        self.played.store(true, Ordering::SeqCst);
    }
    fn previous(&self) {
        self.played.store(true, Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn avrcp_falls_through_to_media_control1() {
    if spawn_private_bus().is_none() {
        eprintln!("dbus-daemon not available; skipping");
        return;
    }
    let conn = Arc::new(
        zbus::connection::Builder::session()
            .name("org.bluez")
            .build()
            .await
            .unwrap(),
    );
    let stale_path = ObjectPath::from_static_str("/org/bluez/hci0/dev_stale/player0").unwrap();
    let legacy_path = ObjectPath::from_static_str("/org/bluez/hci0/dev_legacy").unwrap();
    conn.object_server()
        .at(stale_path.clone(), StalePlayer)
        .await
        .unwrap();
    let played = Arc::new(AtomicBool::new(false));
    conn.object_server()
        .at(
            legacy_path.clone(),
            LegacyControl {
                played: played.clone(),
            },
        )
        .await
        .unwrap();

    let mut devices = DeviceMap::default();
    devices.devices.insert(
        "/org/bluez/hci0/dev_stale".into(),
        DeviceInfo {
            path: "/org/bluez/hci0/dev_stale".into(),
            connected: true,
            has_media_control: false,
            ..Default::default()
        },
    );
    devices.devices.insert(
        "/org/bluez/hci0/dev_legacy".into(),
        DeviceInfo {
            path: "/org/bluez/hci0/dev_legacy".into(),
            connected: true,
            has_media_control: true,
            ..Default::default()
        },
    );
    devices.active_player = Some(stale_path.to_string());

    let avrcp = Avrcp::new(conn);
    // The failing MediaPlayer1 call must not be the end of the chain.
    assert!(avrcp.send(&devices, AvrcpCommand::Play).await.unwrap());
    assert!(
        played.swap(false, Ordering::SeqCst),
        "MediaControl1 must receive the command after MediaPlayer1 fails"
    );

    // Same for a disconnected active device: the legacy object still works.
    devices
        .devices
        .get_mut("/org/bluez/hci0/dev_stale")
        .unwrap()
        .connected = false;
    assert!(avrcp.send(&devices, AvrcpCommand::Play).await.unwrap());
    assert!(
        played.load(Ordering::SeqCst),
        "disconnected active player must not suppress MediaControl1"
    );
}
