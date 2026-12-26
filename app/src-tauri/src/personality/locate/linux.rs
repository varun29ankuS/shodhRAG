//! Linux: GeoClue2 on the system bus. The desktop may ask the user, by the name of Shodh's
//! desktop entry; GeoClue does not say beforehand whether it will.
//!
//! A city's accuracy would do, but GeoClue then only looks the internet address up, and that
//! is not believed. A street's lets it use the networks around.

use std::time::{Duration, Instant};

use tauri::AppHandle;
use zbus::blocking::{connection, Connection};
use zbus::message::Message;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

use super::{Access, Locator, Look, Position, POSITION_LIMIT, QUESTION_LIMIT};

const SERVICE: &str = "org.freedesktop.GeoClue2";
const MANAGER: &str = "/org/freedesktop/GeoClue2/Manager";
const MANAGER_INTERFACE: &str = "org.freedesktop.GeoClue2.Manager";
const CLIENT: &str = "org.freedesktop.GeoClue2.Client";
const LOCATION: &str = "org.freedesktop.GeoClue2.Location";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// The name of the desktop entry the packages install (`Shodh.desktop`).
const DESKTOP_ENTRY: &str = "Shodh";
/// GeoClue's accuracy level of a street.
const STREET: u32 = 6;
/// How often it is seen whether there is a position.
const GLANCE: Duration = Duration::from_millis(500);

struct Service;

pub(in crate::personality) fn system(_app: &AppHandle) -> impl Locator {
    Service
}

impl Locator for Service {
    fn access(&self) -> Access {
        Access::Unasked
    }

    fn look(&self) -> Look {
        match Session::open() {
            Ok(session) => session.look(),
            // No bus or no such service.
            Err(_) => Look::Nowhere,
        }
    }
}

/// A client of GeoClue; it goes with the connection.
struct Session {
    bus: Connection,
    client: OwnedObjectPath,
}

impl Session {
    fn open() -> zbus::Result<Self> {
        let bus = connection::Builder::system()?
            // Starting waits for the user's answer.
            .method_timeout(QUESTION_LIMIT)
            .build()?;
        let reply = bus.call_method(
            Some(SERVICE),
            MANAGER,
            Some(MANAGER_INTERFACE),
            "GetClient",
            &(),
        )?;
        let client = reply.body().deserialize()?;
        let session = Self { bus, client };
        session.set("DesktopId", Value::from(DESKTOP_ENTRY))?;
        session.set("RequestedAccuracyLevel", Value::from(STREET))?;
        Ok(session)
    }

    fn look(&self) -> Look {
        match self.call(self.client.as_str(), CLIENT, "Start", &()) {
            Ok(_) => {}
            Err(zbus::Error::MethodError(name, ..)) if name.as_str() == ACCESS_DENIED => {
                return Look::Refused;
            }
            Err(zbus::Error::InputOutput(e)) if e.kind() == std::io::ErrorKind::TimedOut => {
                return Look::Unanswered;
            }
            Err(_) => return Look::Nowhere,
        }
        let until = Instant::now() + POSITION_LIMIT;
        let mut look = Look::Nowhere;
        // The first position may be of the address, and a measured one follow.
        while Instant::now() < until {
            if let Ok(position) = self.position() {
                let measured = !position.from_address;
                look = Look::At(position);
                if measured {
                    break;
                }
            }
            std::thread::sleep(GLANCE);
        }
        // GeoClue lets go of it with the connection too.
        let _ = self.call(self.client.as_str(), CLIENT, "Stop", &());
        look
    }

    /// The position now; an error while there is none.
    fn position(&self) -> zbus::Result<Position> {
        let at: OwnedObjectPath = self.get(self.client.as_str(), CLIENT, "Location")?;
        let of = at.as_str();
        let description: String = self.get(of, LOCATION, "Description")?;
        Ok(Position {
            latitude: self.get(of, LOCATION, "Latitude")?,
            longitude: self.get(of, LOCATION, "Longitude")?,
            accuracy: self.get(of, LOCATION, "Accuracy")?,
            from_address: may_be_the_address(&description),
        })
    }

    fn call<B: serde::Serialize + DynamicType>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> zbus::Result<Message> {
        self.bus
            .call_method(Some(SERVICE), path, Some(interface), method, body)
    }

    fn get<T>(&self, path: &str, interface: &str, name: &str) -> zbus::Result<T>
    where
        T: TryFrom<OwnedValue, Error = zbus::zvariant::Error>,
    {
        let reply = self.call(path, PROPERTIES, "Get", &(interface, name))?;
        let value: OwnedValue = reply.body().deserialize()?;
        Ok(T::try_from(value)?)
    }

    fn set(&self, name: &str, value: Value<'_>) -> zbus::Result<()> {
        self.call(
            self.client.as_str(),
            PROPERTIES,
            "Set",
            &(CLIENT, name, value),
        )
        .map(|_| ())
    }
}

/// Whether GeoClue's description of a position's source is of the internet address ("GeoIP",
/// or "ipf fallback" where the networks around told it nothing), or says nothing.
fn may_be_the_address(description: &str) -> bool {
    let description = description.to_lowercase();
    description.trim().is_empty()
        || ["geoip", "ipf", "fallback"]
            .iter()
            .any(|of_address| description.contains(of_address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_of_the_address_is_known_by_its_description() {
        for description in ["GeoIP", "ipf fallback (from WiFi data)", "", " "] {
            assert!(may_be_the_address(description), "{description}");
        }
        for description in ["WiFi", "GPS NMEA", "3GPP"] {
            assert!(!may_be_the_address(description), "{description}");
        }
    }
}
