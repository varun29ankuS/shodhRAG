//! Windows: `Geolocator`. Whether Shodh may use it is read from the `location` capability,
//! which shows no question; asking for access shows Windows' own, once for each app.

use std::sync::mpsc;
use std::time::Duration;

use tauri::AppHandle;
use windows::core::{RuntimeType, HSTRING};
use windows::Devices::Geolocation::{
    GeolocationAccessStatus, Geolocator, PositionAccuracy, PositionSource,
};
use windows::Foundation::{AsyncOperationCompletedHandler, IAsyncOperation, TimeSpan};
use windows::Security::Authorization::AppCapabilityAccess::{
    AppCapability, AppCapabilityAccessStatus,
};

use super::{Access, Locator, Look, Position, POSITION_LIMIT, QUESTION_LIMIT};

/// A position Windows knows already will do when it is no older than this.
const RECENT: Duration = Duration::from_secs(60 * 60);

struct Service;

pub(in crate::personality) fn system(_app: &AppHandle) -> impl Locator {
    Service
}

impl Locator for Service {
    fn access(&self) -> Access {
        let status = AppCapability::Create(&HSTRING::from("location"))
            .and_then(|capability| capability.CheckAccess());
        match status {
            Ok(AppCapabilityAccessStatus::Allowed) => Access::Allowed,
            Ok(
                AppCapabilityAccessStatus::DeniedByUser | AppCapabilityAccessStatus::DeniedBySystem,
            ) => Access::Refused,
            // Not asked yet, or a Windows that does not say.
            _ => Access::Unasked,
        }
    }

    fn look(&self) -> Look {
        let Ok(asked) = Geolocator::RequestAccessAsync() else {
            return Look::Nowhere;
        };
        match finished(&asked, QUESTION_LIMIT) {
            Some(GeolocationAccessStatus::Allowed) => {}
            Some(GeolocationAccessStatus::Denied) => return Look::Refused,
            _ => return Look::Unanswered,
        }
        position().map_or(Look::Nowhere, Look::At)
    }
}

/// Where Windows says the computer is; none without an answer in time.
fn position() -> Option<Position> {
    let locator = Geolocator::new().ok()?;
    locator.SetDesiredAccuracy(PositionAccuracy::Default).ok()?;
    let asked = locator
        .GetGeopositionAsyncWithAgeAndTimeout(
            TimeSpan::from(RECENT),
            TimeSpan::from(POSITION_LIMIT),
        )
        .ok()?;
    let found = finished(&asked, POSITION_LIMIT)?.Coordinate().ok()?;
    let point = found.Point().ok()?.Position().ok()?;
    // The address, a place the user set for the computer, a blurred position and an unknown
    // source are no measurement.
    let measured = matches!(
        found.PositionSource(),
        Ok(PositionSource::Cellular | PositionSource::Satellite | PositionSource::WiFi)
    );
    Some(Position {
        latitude: point.Latitude,
        longitude: point.Longitude,
        accuracy: found.Accuracy().ok()?,
        from_address: !measured,
    })
}

/// What `operation` gives, if it ends within `limit`; it is cancelled when it does not.
fn finished<T: RuntimeType + 'static>(
    operation: &IAsyncOperation<T>,
    limit: Duration,
) -> Option<T> {
    let (tell, told) = mpsc::channel();
    let ended = AsyncOperationCompletedHandler::new(move |_, _| {
        // Nobody listens any more after the limit.
        let _ = tell.send(());
        Ok(())
    });
    operation.SetCompleted(&ended).ok()?;
    if told.recv_timeout(limit).is_err() {
        let _ = operation.Cancel();
        return None;
    }
    operation.GetResults().ok()
}
