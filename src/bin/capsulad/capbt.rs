//! `capsulad capbt` — Bluetooth CLI (spec 17.5). One-shot system bus connections;
//! pairing via an ephemeral agent on a distinct object path.

use std::time::Duration;

use clap::Parser;
use zbus::ObjectPath;

use capsulad::bluetooth::dbus::{Adapter1Proxy, Device1Proxy};
use capsulad::bluetooth::devices::DeviceMap;
use capsulad::config::Config;

#[derive(Parser)]
#[command(name = "capsulad capbt", about = "Bluetooth control via BlueZ D-Bus")]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
    /// JSON output for list/status.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// List known devices.
    List,
    /// Power the adapter on/off (off is explicit-only, spec 14.2).
    On,
    Off,
    /// Discoverable on/off.
    Discoverable {
        state: String,
    },
    /// Scan for N seconds, then list what was found.
    Scan {
        seconds: u64,
    },
    /// Pair with a device MAC (or best-match alias). Uses an ephemeral agent.
    Pair {
        mac: String,
    },
    /// Trust a device (auto-reconnect after boot).
    Trust {
        mac: String,
    },
    Connect {
        target: String,
    },
    Disconnect {
        target: String,
    },
    /// AVRCP media commands to the active player.
    Play,
    Pause,
    Next,
    Prev,
    /// Adapter + device status.
    Status,
}

pub fn run(argv: Vec<std::ffi::OsString>) -> i32 {
    let args = Args::parse_from(argv);
    capsulad::logging::init("warn");
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("capbt: config error: {e}");
            return 2;
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match runtime.block_on(run_cmd(&cfg, args)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("capbt: {e}");
            1
        }
    }
}

async fn run_cmd(cfg: &Config, args: Args) -> capsulad::error::CapResult<()> {
    use capsulad::error::CapError;
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| CapError::Bluez(format!("system bus: {e}")))?;
    let adapter_path = capsulad::bluetooth::adapter::find_adapter_path(&conn)
        .await
        .map_err(CapError::other)?
        .ok_or_else(|| CapError::Bluez("no adapter found".into()))?;
    let adapter = Adapter1Proxy::builder(&conn)
        .path(adapter_path.clone())
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(CapError::other)?;

    match args.cmd {
        Cmd::List | Cmd::Status => {
            let devices = snapshot(&conn).await?;
            if args.json {
                let list: Vec<_> = devices
                    .devices
                    .values()
                    .map(|d| {
                        serde_json::json!({
                            "path": d.path, "address": d.address, "name": d.name,
                            "paired": d.paired, "trusted": d.trusted, "connected": d.connected,
                            "media_control": d.has_media_control, "player": d.player_path,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                println!(
                    "adapter: {adapter_path} powered={} pairable={} discoverable={}",
                    adapter.powered().await.unwrap_or(false),
                    adapter.pairable().await.unwrap_or(false),
                    adapter.discoverable().await.unwrap_or(false)
                );
                for d in devices.devices.values() {
                    println!(
                        "{:<28} {:<17} {}{}{}{}",
                        d.name,
                        d.address,
                        if d.paired { "*" } else { " " },
                        if d.trusted { "T" } else { " " },
                        if d.connected { "C" } else { " " },
                        if d.player_path.is_some() || d.has_media_control {
                            "M"
                        } else {
                            " "
                        }
                    );
                }
            }
        }
        Cmd::On => {
            adapter.set_powered(true).await.map_err(CapError::other)?;
        }
        Cmd::Off => {
            adapter.set_powered(false).await.map_err(CapError::other)?;
        }
        Cmd::Discoverable { state } => {
            let on = match state.as_str() {
                "on" => true,
                "off" => false,
                other => {
                    return Err(CapError::Bluez(format!(
                        "discoverable: on|off, got '{other}'"
                    )));
                }
            };
            adapter
                .set_discoverable(on)
                .await
                .map_err(CapError::other)?;
        }
        Cmd::Scan { seconds } => {
            // Power on if needed (spec 14.8), StartDiscovery, sleep, guaranteed
            // StopDiscovery.
            let was_powered = adapter.powered().await.map_err(CapError::other)?;
            if !was_powered {
                adapter.set_powered(true).await.map_err(CapError::other)?;
            }
            adapter
                .start_discovery()
                .await
                .map_err(|e| CapError::Bluez(format!("StartDiscovery: {e}")))?;
            let guard = DiscoveryGuard { adapter: &adapter };
            tokio::time::sleep(Duration::from_secs(seconds.min(120))).await;
            guard.stop().await;
            if !was_powered && !cfg.bt_auto_power {
                adapter.set_powered(false).await.map_err(CapError::other)?;
            }
            let devices = snapshot(&conn).await?;
            for d in devices.devices.values() {
                println!("{:<28} {:<17} {}", d.name, d.address, d.paired);
            }
        }
        Cmd::Pair { mac } => {
            pair_with(&conn, &mac).await?;
        }
        Cmd::Trust { mac } => {
            let devices = snapshot(&conn).await?;
            let dev = resolve(&devices, &mac)?;
            Device1Proxy::builder(&conn)
                .path(dev.path.clone())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await
                .map_err(CapError::other)?
                .set_trusted(true)
                .await
                .map_err(CapError::other)?;
            println!("trusted {}", dev.address);
        }
        Cmd::Connect { target } => {
            let devices = snapshot(&conn).await?;
            let dev = resolve(&devices, &target)?.clone();
            Device1Proxy::builder(&conn)
                .path(dev.path.clone())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await
                .map_err(CapError::other)?
                .connect()
                .await
                .map_err(CapError::other)?;
            println!("connected {}", dev.address);
        }
        Cmd::Disconnect { target } => {
            let devices = snapshot(&conn).await?;
            let dev = resolve(&devices, &target)?.clone();
            Device1Proxy::builder(&conn)
                .path(dev.path.clone())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await
                .map_err(CapError::other)?
                .disconnect()
                .await
                .map_err(CapError::other)?;
            println!("disconnected {}", dev.address);
        }
        Cmd::Play | Cmd::Pause | Cmd::Next | Cmd::Prev => {
            let cmd = match args.cmd {
                Cmd::Play => capsulad::bluetooth::avrcp::AvrcpCommand::Play,
                Cmd::Pause => capsulad::bluetooth::avrcp::AvrcpCommand::Pause,
                Cmd::Next => capsulad::bluetooth::avrcp::AvrcpCommand::Next,
                _ => capsulad::bluetooth::avrcp::AvrcpCommand::Prev,
            };
            let devices = snapshot(&conn).await?;
            let avrcp = capsulad::bluetooth::avrcp::Avrcp::new(std::sync::Arc::new(conn.clone()));
            let delivered = avrcp.send(&devices, cmd).await.map_err(CapError::other)?;
            if !delivered {
                return Err(CapError::Bluez(
                    "no active AVRCP player; media commands have no target".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Guaranteed StopDiscovery on scope exit (spec 17.5).
struct DiscoveryGuard<'a> {
    adapter: &'a Adapter1Proxy<'static>,
}

impl DiscoveryGuard<'_> {
    async fn stop(&self) {
        let _ = self.adapter.stop_discovery().await;
    }
}

async fn snapshot(conn: &zbus::Connection) -> capsulad::error::CapResult<DeviceMap> {
    use zbus::fdo::ObjectManagerProxy;
    let om = ObjectManagerProxy::builder(conn)
        .destination("org.bluez")
        .path("/")
        .build()
        .await
        .map_err(capsulad::error::CapError::other)?;
    let objects = om
        .get_managed_objects()
        .await
        .map_err(capsulad::error::CapError::other)?;
    let mut map = DeviceMap::default();
    map.apply_snapshot(&objects);
    Ok(map)
}

fn resolve<'a>(
    devices: &'a DeviceMap,
    target: &str,
) -> capsulad::error::CapResult<&'a capsulad::bluetooth::DeviceInfo> {
    use capsulad::error::CapError;
    devices
        .devices
        .values()
        .find(|d| {
            d.address.eq_ignore_ascii_case(target)
                || d.path.eq_ignore_ascii_case(target)
                || d.name.eq_ignore_ascii_case(target)
                || d.alias.eq_ignore_ascii_case(target)
        })
        .ok_or_else(|| CapError::Bluez(format!("device '{target}' not found")))
}

/// Ephemeral agent pairing (spec 17.5): register an accept-everything agent
/// on /org/capsula/cli-agent, Pair, Trust, Unregister. If the daemon already
/// owns the agent slot, BlueZ allows multiple agents — but the daemon's
/// window policy governs acceptance; we tell the user about that instead of
/// silently fighting over it.
async fn pair_with(conn: &zbus::Connection, mac: &str) -> capsulad::error::CapResult<()> {
    use capsulad::error::CapError;
    use zbus::object_server::SignalEmitter;

    const CLI_AGENT_PATH: &str = "/org/capsula/cli-agent";

    struct CliAgent;

    #[zbus::interface(name = "org.bluez.Agent1")]
    impl CliAgent {
        fn release(&self) {}
        fn cancel(&self) {}
        fn request_pin_code(&self, _device: zbus::ObjectPath<'_>) -> zbus::fdo::Result<String> {
            Ok("0000".into())
        }
        fn request_passkey(&self, _device: zbus::ObjectPath<'_>) -> zbus::fdo::Result<u32> {
            Ok(0)
        }
        fn display_pin_code(&self, _d: zbus::ObjectPath<'_>, _p: String) -> zbus::fdo::Result<()> {
            Ok(())
        }
        fn display_passkey(
            &self,
            _d: zbus::ObjectPath<'_>,
            _p: u32,
            _e: u16,
        ) -> zbus::fdo::Result<()> {
            Ok(())
        }
        fn request_confirmation(&self, _d: zbus::ObjectPath<'_>, _p: u32) -> zbus::fdo::Result<()> {
            Ok(())
        }
        fn request_authorization(&self, _d: zbus::ObjectPath<'_>) -> zbus::fdo::Result<()> {
            Ok(())
        }
        fn authorize_service(&self, _d: zbus::ObjectPath<'_>, _u: &str) -> zbus::fdo::Result<()> {
            Ok(())
        }
        #[zbus(signal)]
        async fn noop(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }

    let devices = snapshot(conn).await?;
    let dev = resolve(&devices, mac)?.clone();
    if dev.paired {
        println!("already paired {}", dev.address);
        return Ok(());
    }

    // If a daemon is active, its agent governs the pairing window; BlueZ uses
    // the default agent. Register ours as a fallback only.
    let agent_manager = capsulad::bluetooth::dbus::AgentManager1Proxy::builder(conn)
        .build()
        .await
        .map_err(CapError::other)?;
    conn.object_server()
        .at(ObjectPath::from_static_str(CLI_AGENT_PATH)?, CliAgent)
        .await
        .map_err(capsulad::error::CapError::other)?;
    agent_manager
        .register_agent(
            ObjectPath::from_static_str(CLI_AGENT_PATH)?,
            "NoInputNoOutput",
        )
        .await
        .map_err(|e| {
            CapError::Bluez(format!(
                "RegisterAgent: {e}; if capsulad is running, run pairing through it \
                 (triple-tap) — a second default agent would conflict"
            ))
        })?;

    let dev_proxy = Device1Proxy::builder(conn)
        .path(dev.path.clone())
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(CapError::other)?;
    let result = dev_proxy.pair().await;
    // Always unregister the ephemeral agent (clean cleanup path).
    let _ = agent_manager
        .unregister_agent(ObjectPath::from_static_str(CLI_AGENT_PATH)?)
        .await;
    let _ = conn
        .object_server()
        .remove::<CliAgent, _>(ObjectPath::from_static_str(CLI_AGENT_PATH)?)
        .await;
    result.map_err(|e| CapError::Bluez(format!("Pair: {e}")))?;

    // Trust immediately so the phone can reconnect (spec 14.2 policy).
    let _ = dev_proxy.set_trusted(true).await;
    println!("paired {}", dev.address);
    Ok(())
}
