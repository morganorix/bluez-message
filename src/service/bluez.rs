//! State of the iPhone's Bluetooth link (`org.bluez.Device1`) and connection restart:
//! after a spontaneous reconnection, the iPhone sometimes stays linked without its profiles (`ServicesResolved` false).

use std::collections::HashMap;

use std::future::Future;
use std::time::Duration;

use zbus::fdo::ManagedObjects;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, proxy};

use crate::core::error::{Error, Result};
use crate::model::address::{ADAPTER, BluetoothAddress};
use crate::model::protocol::Device;

/// Textual D-Bus property of an `a{sv}` dictionary.
pub(crate) fn property_string<'a>(properties: &'a HashMap<String, OwnedVariant>, key: &str) -> Option<&'a str> {
    properties.get(key).and_then(|value| <&str>::try_from(value).ok())
}

/// Boolean D-Bus property; absent: false.
pub(crate) fn property_bool(properties: &HashMap<String, OwnedVariant>, key: &str) -> bool {
    properties.get(key).and_then(|value| bool::try_from(value).ok()).unwrap_or(false)
}

/// Unique name of the current owner of `org.bluez` (`None`: BlueZ absent). Read when an object is
/// registered with BlueZ, to check the callers of that object ([`is_bluez`]).
pub(crate) async fn bluez_owner(connection: &Connection) -> Option<String> {
    let owner = async {
        let dbus = zbus::fdo::DBusProxy::new(connection).await?;
        dbus.get_name_owner(zbus::names::WellKnownName::from_static_str_unchecked("org.bluez").into()).await
    };
    bounded(PROPERTY_TIMEOUT, owner).await.ok().map(|owner| owner.to_string())
}

/// `true` if a call to an object exported for BlueZ (profile, agent) comes from BlueZ itself: its
/// `sender` is the `owner` read at registration ([`bluez_owner`]). Where the bus policy does not
/// reserve these calls to root, any program could otherwise fake a ring or a pairing answer.
pub(crate) fn is_bluez(sender: Option<&str>, owner: Option<&str>) -> bool {
    owner.is_some() && sender == owner
}

/// Bounds a BlueZ call: past `limit`, `Error::Io(TimedOut)`.
///
/// # Errors
/// Error of the call, or timeout exceeded.
pub(crate) async fn bounded<T, E: Into<Error>>(limit: Duration, call: impl Future<Output = std::result::Result<T, E>>) -> Result<T> {
    tokio::time::timeout(limit, call)
        .await
        .map_err(|_| Error::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "BlueZ")))?
        .map_err(Into::into)
}

/// D-Bus error named `name` (`org.bluez.Error.…`) returned by a method.
pub(crate) fn is_error(error: &Error, name: &str) -> bool {
    matches!(error, Error::Dbus(zbus::Error::MethodError(error_name, _, _)) if error_name.as_str() == name)
}

#[proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
pub(crate) trait Device {
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    fn pair(&self) -> zbus::Result<()>;
    fn cancel_pairing(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn connected(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn services_resolved(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn alias(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_trusted(&self, value: bool) -> zbus::Result<()>;
}

#[proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez", default_path = "/org/bluez/hci0")]
trait AdapterRemove {
    fn remove_device(&self, device: &zbus::ObjectPath<'_>) -> zbus::Result<()>;
}

/// Removes `address` from BlueZ (pairing and keys): the next pairing starts from scratch.
///
/// # Errors
/// D-Bus path refused, call failed or timeout exceeded.
pub async fn remove_device(connection: &Connection, address: &BluetoothAddress) -> Result<()> {
    let path = OwnedObjectPath::try_from(address.path())?;
    let adapter = AdapterRemoveProxy::new(connection).await?;
    bounded(Duration::from_secs(5), adapter.remove_device(&path)).await
}

/// `Device1` proxy of `address` on `connection`, without property cache (reread at each check).
///
/// # Errors
/// D-Bus path refused.
pub(crate) async fn device(connection: &Connection, address: &BluetoothAddress) -> Result<DeviceProxy<'static>> {
    let path = OwnedObjectPath::try_from(address.path())?;
    Ok(DeviceProxy::builder(connection).path(path).cache_properties(zbus::proxy::CacheProperties::No).build().await?)
}

#[proxy(interface = "org.bluez.Battery1", default_service = "org.bluez")]
trait Battery {
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<u8>;
}

/// Timeout of a battery level read.
const BATTERY_TIMEOUT: Duration = Duration::from_secs(3);

/// Timeout of a property read, a proxy setup or a signal subscription (local to BlueZ, no radio).
const PROPERTY_TIMEOUT: Duration = Duration::from_secs(5);

/// Device link as seen by BlueZ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub connected: bool,
    pub resolved: bool,
}

/// Interface and properties followed by [`Phone::changes`].
type Watched = (&'static str, &'static [&'static str]);

/// Link properties of the device.
const LINK_PROPERTIES: Watched = ("org.bluez.Device1", &["Connected", "ServicesResolved"]);

/// BlueZ device of address `address`, on the `hci0` adapter.
pub struct Phone {
    device: DeviceProxy<'static>,
    battery: BatteryProxy<'static>,
}

impl Phone {
    /// `Device1` proxy of device `address` on the system bus.
    ///
    /// # Errors
    /// System bus unreachable, D-Bus path refused or timeout exceeded.
    pub async fn new(address: &BluetoothAddress) -> Result<Self> {
        bounded(PROPERTY_TIMEOUT, async {
            let connection = Connection::system().await?;
            let device = device(&connection, address).await?;
            let battery = BatteryProxy::builder(&connection)
                .path(device.inner().path().clone())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            Ok::<_, Error>(Self { device, battery })
        })
        .await
    }

    /// Current link state (linked, profiles resolved).
    ///
    /// # Errors
    /// D-Bus properties cannot be read, or timeout exceeded.
    pub async fn link(&self) -> Result<Link> {
        bounded(PROPERTY_TIMEOUT, async {
            Ok::<_, Error>(Link { connected: self.device.connected().await?, resolved: self.device.services_resolved().await? })
        })
        .await
    }

    /// Connects the device's profiles (no effect on those already connected); unbounded,
    /// callers apply their own timeout (radio paging can last tens of seconds).
    ///
    /// # Errors
    /// Refusal or failure from BlueZ.
    pub async fn connect(&self) -> Result<()> {
        Ok(self.device.connect().await?)
    }

    /// Battery level reported by the phone (0..=100); `None` if BlueZ does not expose it
    /// (`Battery1` absent: link down or HFP not mounted) or the value is out of range.
    pub async fn battery(&self) -> Option<u8> {
        match bounded(BATTERY_TIMEOUT, self.battery.percentage()).await {
            Ok(percent) => (percent <= 100).then_some(percent),
            Err(error) => {
                tracing::debug!("battery level: {error}");
                None
            }
        }
    }

    /// Changes of `Connected` or `ServicesResolved` signalled by BlueZ (`PropertiesChanged`);
    /// the stream stays silent if the device disappears.
    ///
    /// # Errors
    /// Signal subscription refused.
    pub async fn link_changes(&self) -> Result<impl futures_util::Stream<Item = ()> + Unpin + use<>> {
        self.changes(&[LINK_PROPERTIES]).await
    }

    /// Changes of the battery level, or of the link (which makes `Battery1` appear or disappear).
    ///
    /// # Errors
    /// Signal subscription refused.
    pub async fn battery_changes(&self) -> Result<impl futures_util::Stream<Item = ()> + Unpin + use<>> {
        self.changes(&[LINK_PROPERTIES, ("org.bluez.Battery1", &["Percentage"])]).await
    }

    /// `PropertiesChanged` signals of the device touching one of the `watched` (interface, properties).
    async fn changes(&self, watched: &'static [Watched]) -> Result<impl futures_util::Stream<Item = ()> + Unpin + use<>> {
        let changes = bounded(PROPERTY_TIMEOUT, async {
            let properties = zbus::fdo::PropertiesProxy::builder(self.device.inner().connection())
                .destination("org.bluez")
                .path(self.device.inner().path().clone())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            Ok::<_, Error>(properties.receive_properties_changed().await?)
        })
        .await?;
        Ok(futures_util::StreamExt::filter_map(changes, move |signal| {
            let hit = signal.args().is_ok_and(|arguments| {
                watched
                    .iter()
                    .any(|(interface, keys)| arguments.interface_name() == *interface && keys.iter().any(|key| arguments.changed_properties().contains_key(key)))
            });
            std::future::ready(hit.then_some(()))
        }))
    }

    /// Disconnects the device; unbounded like [`Phone::connect`].
    ///
    /// # Errors
    /// Refusal or failure from BlueZ.
    pub async fn disconnect(&self) -> Result<()> {
        Ok(self.device.disconnect().await?)
    }
}

impl Phone {
    /// Full restart of the link (`Disconnect`, 2 s, `Connect`), bounded by `limit`.
    ///
    /// # Errors
    /// `Disconnect`/`Connect` failed, or [`crate::core::error::Error::Timeout`].
    pub async fn reconnect(&self, limit: std::time::Duration) -> crate::core::error::Result<()> {
        let outcome = tokio::time::timeout(limit, async {
            // Already disconnected: `Disconnect` fails harmlessly.
            let _ = self.disconnect().await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            self.connect().await
        })
        .await;
        match outcome {
            Ok(outcome) => outcome,
            Err(_) => Err(crate::core::error::Error::Timeout),
        }
    }
}

/// Longest device name kept by [`alias`] (BlueZ allows 248 bytes).
const ALIAS_MAXIMUM: usize = 64;

/// Name of device `address` (`Alias`, filled by BlueZ from `Name`), at most [`ALIAS_MAXIMUM`] characters;
/// `None` if unreadable within 3 s or if it is only the address (no name known).
pub async fn alias(address: &BluetoothAddress) -> Option<String> {
    let read = async {
        let connection = Connection::system().await?;
        Ok::<_, Error>(device(&connection, address).await?.alias().await?)
    };
    // The error may name the device path: not logged.
    bounded(Duration::from_secs(3), read).await.ok().and_then(|alias_value| named(&alias_value))
}

/// `alias` trimmed and bounded, unless empty or an address (BlueZ falls back to `XX-XX-…`).
fn named(alias: &str) -> Option<String> {
    let trimmed = alias.trim();
    (!trimmed.is_empty() && trimmed.replace('-', ":").parse::<BluetoothAddress>().is_err()).then(|| trimmed.chars().take(ALIAS_MAXIMUM).collect())
}

/// HFP Audio Gateway, MAP Message Server.
const PHONE_UUIDS: [&str; 2] = ["0000111f-0000-1000-8000-00805f9b34fb", "00001132-0000-1000-8000-00805f9b34fb"];

/// Major device class "phone" (bits 8-12 of `Class`).
const CLASS_PHONE: u32 = 0x0200;

/// Devices paired on `hci0`, sorted by name; 3 s at most (the daemon loop waits for it).
///
/// # Errors
/// BlueZ unreachable or 3 s timeout exceeded.
pub async fn paired() -> Result<Vec<Device>> {
    bounded(Duration::from_secs(3), list_paired()).await
}

async fn list_paired() -> Result<Vec<Device>> {
    let connection = Connection::system().await?;
    let objs = managed(&connection).await?;
    let mut out: Vec<Device> = devices(&objs)
        // Phones only: hands-free gateway (HFP AG) or message server (MAP MSE).
        .filter(|(_, device)| property_bool(device, "Paired") && phone_profiles(device))
        .map(|(address, device)| Device { name: name(device, &address), connected: property_bool(device, "Connected"), address })
        .collect();
    out.sort_by_key(|device| device.name.to_lowercase());
    Ok(out)
}

/// Objects exported by BlueZ (`GetManagedObjects`).
///
/// # Errors
/// BlueZ unreachable.
pub(crate) async fn managed(connection: &Connection) -> Result<ManagedObjects> {
    let om = zbus::fdo::ObjectManagerProxy::builder(connection).destination("org.bluez").path("/").build().await?;
    Ok(om.get_managed_objects().await?)
}

/// `Device1` properties of the devices of `hci0` whose address is valid.
pub(crate) fn devices(objs: &ManagedObjects) -> impl Iterator<Item = (BluetoothAddress, &HashMap<String, OwnedVariant>)> {
    objs.iter()
        .filter(|(path, _)| path.as_str().strip_prefix(ADAPTER).is_some_and(|rest| rest.starts_with("/dev_")))
        .filter_map(|(_, ifs)| {
            let device = ifs.get("org.bluez.Device1")?;
            let raw = property_string(device, "Address")?;
            let Ok(address) = raw.parse::<BluetoothAddress>() else {
                tracing::debug!("device ignored: unreadable address");
                return None;
            };
            Some((address, device))
        })
}

/// Name shown for a device: `Alias`, otherwise `Name`, otherwise the address.
pub(crate) fn name(device: &HashMap<String, OwnedVariant>, address: &BluetoothAddress) -> String {
    property_string(device, "Alias").or_else(|| property_string(device, "Name")).map_or_else(|| address.to_string(), str::to_owned)
}

/// Device announcing the phone profiles (HFP AG or MAP MSE).
fn phone_profiles(device: &HashMap<String, OwnedVariant>) -> bool {
    let uuids = device.get("UUIDs").and_then(|value| <Vec<String>>::try_from(value.try_clone().ok()?).ok()).unwrap_or_default();
    uuids.iter().any(|uuid| PHONE_UUIDS.iter().any(|profile| uuid.eq_ignore_ascii_case(profile)))
}

/// Phone by its profiles, its class or its icon (not yet paired: profiles often unknown).
pub(crate) fn is_phone(device: &HashMap<String, OwnedVariant>) -> bool {
    let class = device.get("Class").and_then(|value| u32::try_from(value).ok()).is_some_and(|class| class & 0x1F00 == CLASS_PHONE);
    class || property_string(device, "Icon").is_some_and(|icon| icon.starts_with("phone")) || phone_profiles(device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    fn properties(kv: &[(&str, Variant<'_>)]) -> HashMap<String, OwnedVariant> {
        kv.iter().map(|(key, value)| ((*key).to_owned(), OwnedVariant::try_from(value.try_clone().unwrap()).unwrap())).collect()
    }

    #[test]
    fn phone_detection() {
        assert!(is_phone(&properties(&[("Class", Variant::U32(0x5a_020c))])));
        assert!(is_phone(&properties(&[("Icon", Variant::from("phone"))])));
        assert!(!is_phone(&properties(&[("Class", Variant::U32(0x24_0404)), ("Icon", Variant::from("audio-headset"))])));
        assert!(!is_phone(&properties(&[])));
    }

    #[test]
    fn display_name() {
        let address: BluetoothAddress = "00:11:22:33:44:55".parse().unwrap();
        assert_eq!(name(&properties(&[("Alias", Variant::from("A")), ("Name", Variant::from("N"))]), &address), "A");
        assert_eq!(name(&properties(&[("Name", Variant::from("N"))]), &address), "N");
        assert_eq!(name(&properties(&[]), &address), address.to_string());
    }

    #[test]
    fn alias_never_an_address() {
        assert_eq!(named(" Phone "), Some("Phone".into()));
        assert_eq!(named("00-11-22-AA-BB-CC"), None);
        assert_eq!(named("00:11:22:aa:bb:cc"), None);
        assert_eq!(named(""), None);
        assert_eq!(named(&"é".repeat(100)).unwrap().chars().count(), ALIAS_MAXIMUM);
    }

    #[test]
    fn only_bluez_may_call() {
        assert!(is_bluez(Some(":1.4"), Some(":1.4")));
        assert!(!is_bluez(Some(":1.99"), Some(":1.4")), "another program");
        assert!(!is_bluez(None, Some(":1.4")), "no sender");
        assert!(!is_bluez(None, None), "BlueZ absent at registration");
    }
}
