//! Windows: `Geolocator`. Whether Shodh may use it is read from the `location` capability,
//! which shows no question; asking for access shows Windows' own, once for each app, and
//! only from the UI thread. The waiting is done on the look's own.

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

struct Service {
    app: AppHandle,
}

pub(in crate::personality) fn system(app: &AppHandle) -> impl Locator {
    Service { app: app.clone() }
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
        let (tell, told) = mpsc::channel();
        let sent = self.app.run_on_main_thread(move || {
            // Nobody listens any more after the limit.
            let _ = tell.send(Geolocator::RequestAccessAsync());
        });
        let asked = sent
            .ok()
            .and_then(|()| told.recv_timeout(QUESTION_LIMIT).ok());
        let asked = match asked {
            Some(Ok(asked)) => asked,
            Some(Err(e)) => {
                tracing::debug!(error = %e, "Windows took no question for the location");
                return Look::Nowhere;
            }
            None => return Look::Unanswered,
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
