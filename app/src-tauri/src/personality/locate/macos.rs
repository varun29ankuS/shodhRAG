//! macOS: Core Location. Its manager calls back on the thread that made it, which needs a run
//! loop, so it lives on the main thread; the look waits for it on its own.
//!
//! macOS asks the user only with the texts of `Info.plist` in the app bundle, and answers a
//! hardened app only with the location entitlement (`Entitlements.plist`).

use std::cell::RefCell;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_core_location::{
    kCLLocationAccuracyThreeKilometers, CLAuthorizationStatus, CLError, CLLocation,
    CLLocationManager, CLLocationManagerDelegate,
};
use objc2_foundation::{NSArray, NSError};
use tauri::AppHandle;

use super::{Access, Locator, Look, Position, POSITION_LIMIT, QUESTION_LIMIT};

/// The longest wait for the main thread to say what is allowed.
const STATUS_LIMIT: Duration = Duration::from_secs(5);

thread_local! {
    /// The manager and its delegate, which it does not keep alive; on the main thread, for
    /// as long as a look takes.
    static LOOKING: RefCell<Option<(Retained<CLLocationManager>, Retained<Told>)>> =
        const { RefCell::new(None) };
}

struct Service {
    app: AppHandle,
}

pub(in crate::personality) fn system(app: &AppHandle) -> impl Locator {
    Service { app: app.clone() }
}

fn access_of(status: CLAuthorizationStatus) -> Access {
    match status {
        CLAuthorizationStatus::NotDetermined => Access::Unasked,
        CLAuthorizationStatus::Denied | CLAuthorizationStatus::Restricted => Access::Refused,
        _ => Access::Allowed,
    }
}

impl Locator for Service {
    fn access(&self) -> Access {
        // SAFETY: a class method without conditions; it may wait, so not on the main thread.
        if !unsafe { CLLocationManager::locationServicesEnabled_class() } {
            return Access::Refused;
        }
        let (tell, told) = mpsc::channel();
        let asked = self.app.run_on_main_thread(move || {
            // SAFETY: made, read and dropped on the main thread.
            let status = unsafe { CLLocationManager::new().authorizationStatus() };
            // Nobody listens any more after the wait.
            let _ = tell.send(access_of(status));
        });
        asked
            .ok()
            .and_then(|()| told.recv_timeout(STATUS_LIMIT).ok())
            .unwrap_or(Access::Unasked)
    }

    fn look(&self) -> Look {
        let (tell, told) = mpsc::channel();
        if self.app.run_on_main_thread(move || start(tell)).is_err() {
            return Look::Nowhere;
        }
        let answer = match told.recv_timeout(QUESTION_LIMIT) {
            Ok(Step::Allowed) => loop {
                match told.recv_timeout(POSITION_LIMIT) {
                    Ok(Step::Allowed) => {}
                    Ok(Step::Over(look)) => break look,
                    Err(_) => break Look::Nowhere,
                }
            },
            Ok(Step::Over(look)) => look,
            Err(_) => Look::Unanswered,
        };
        if let Err(e) = self.app.run_on_main_thread(stop) {
            tracing::debug!(error = %e, "the location manager was not let go");
        }
        answer
    }
}

/// How far a look is.
enum Step {
    Allowed,
    Over(Look),
}

/// Begins a look; on the main thread. macOS tells a new delegate what is allowed, and the
/// rest follows from that.
fn start(tell: Sender<Step>) {
    let delegate = Told::new(tell);
    // SAFETY: on the main thread, where the callbacks come too; the delegate is kept with
    // the manager until `stop`.
    let manager = unsafe {
        let manager = CLLocationManager::new();
        manager.setDesiredAccuracy(kCLLocationAccuracyThreeKilometers);
        manager
    };
    LOOKING.with(|looking| {
        *looking.borrow_mut() = Some((manager.clone(), delegate.clone()));
    });
    // SAFETY: as above.
    unsafe { manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
}

/// Ends a look; on the main thread.
fn stop() {
    let ended = LOOKING.with(|looking| looking.borrow_mut().take());
    if let Some((manager, _delegate)) = ended {
        // SAFETY: on the main thread, which made it.
        unsafe {
            manager.stopUpdatingLocation();
            manager.setDelegate(None);
        }
    }
}

define_class!(
    // SAFETY:
    // - NSObject has no subclassing requirements.
    // - `Told` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "ShodhLocationTold"]
    #[ivars = Sender<Step>]
    struct Told;

    unsafe impl NSObjectProtocol for Told {}

    unsafe impl CLLocationManagerDelegate for Told {
        /// Called once for a new delegate, and when the user answers.
        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn allowed(&self, manager: &CLLocationManager) {
            // SAFETY: on the thread that made the manager.
            unsafe {
                match access_of(manager.authorizationStatus()) {
                    Access::Unasked => manager.requestWhenInUseAuthorization(),
                    Access::Refused => self.tell(Step::Over(Look::Refused)),
                    Access::Allowed => {
                        self.tell(Step::Allowed);
                        manager.requestLocation();
                    }
                }
            }
        }

        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn found(&self, _manager: &CLLocationManager, locations: &NSArray<CLLocation>) {
            let look = locations.lastObject().map_or(Look::Nowhere, |location| {
                // SAFETY: a location does not change.
                let (at, accuracy) =
                    unsafe { (location.coordinate(), location.horizontalAccuracy()) };
                Look::At(Position {
                    latitude: at.latitude,
                    longitude: at.longitude,
                    accuracy,
                    // macOS does not name the source: a guess from the address shows in how
                    // far off it may be.
                    from_address: false,
                })
            });
            self.tell(Step::Over(look));
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn failed(&self, _manager: &CLLocationManager, error: &NSError) {
            let look = if error.code() == CLError::Denied.0 {
                Look::Refused
            } else {
                Look::Nowhere
            };
            self.tell(Step::Over(look));
        }
    }
);

impl Told {
    fn new(tell: Sender<Step>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(tell);
        // SAFETY: NSObject's `init`.
        unsafe { msg_send![super(this), init] }
    }

    fn tell(&self, step: Step) {
        // Nobody listens any more after the limit.
        let _ = self.ivars().send(step);
    }
}
