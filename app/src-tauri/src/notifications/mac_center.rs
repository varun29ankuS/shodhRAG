//! macOS: `UNUserNotificationCenter`, with buttons and clicks.
//!
//! It works only for a program in an app bundle, and only when the system
//! lets this one use it. Shodh's releases are signed ad hoc, not by an Apple
//! developer account, and macOS versions differ in whether they accept that.
//! So each notification first asks for permission (macOS asks the user once
//! and answers from then on): when it is refused although the user never said
//! no, the notification goes through the plugin, title and body only.
//!
//! macOS sends a click to the program that runs, and starts Shodh for one
//! that outlived a crash; the next start removes what was left.

use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_foundation::{NSArray, NSBundle, NSError, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationAction, UNNotificationActionOptions, UNNotificationCategory,
    UNNotificationCategoryOptions, UNNotificationDefaultActionIdentifier,
    UNNotificationDismissActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNNotificationSettings, UNNotificationSound,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tauri::AppHandle;

use super::center::payload;
use super::{closed, if_wanted, Action, Allowed, Deliver, Offer, Plain, Toast};

/// Longest wait for macOS to say what the user allowed.
const SETTINGS_WAIT: Duration = Duration::from_secs(2);

/// Whether this program is Shodh's app bundle; without one macOS ends a
/// program that asks for the notification center.
pub fn bundled(identifier: &str) -> bool {
    let bundle = NSBundle::mainBundle();
    bundle.bundlePath().to_string().ends_with(".app")
        && bundle
            .bundleIdentifier()
            .is_some_and(|id| id.to_string() == identifier)
}

/// The name macOS knows a set of buttons by.
fn category_id(actions: &[Action]) -> String {
    let ids: Vec<&str> = actions.iter().map(|action| action.id()).collect();
    ids.join("-")
}

/// The buttons of `actions`. Only Review brings the window forward.
fn category(actions: &[Action]) -> Retained<UNNotificationCategory> {
    let buttons: Vec<Retained<UNNotificationAction>> = actions
        .iter()
        .map(|action| {
            UNNotificationAction::actionWithIdentifier_title_options(
                &NSString::from_str(action.id()),
                &NSString::from_str(action.label()),
                match action {
                    Action::Review => UNNotificationActionOptions::Foreground,
                    Action::Done | Action::Snooze => UNNotificationActionOptions::empty(),
                },
            )
        })
        .collect();
    UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        &NSString::from_str(&category_id(actions)),
        &NSArray::from_retained_slice(&buttons),
        &NSArray::from_retained_slice(&[]),
        UNNotificationCategoryOptions::empty(),
    )
}

fn error_text(error: *mut NSError) -> String {
    // SAFETY: a non-null error of a handler is valid for the call.
    match unsafe { error.as_ref() } {
        Some(error) => error.localizedDescription().to_string(),
        None => "no reason given".to_string(),
    }
}

/// Shodh's notifications in the notification center.
pub struct Banners {
    app: AppHandle,
    /// The center does not keep its delegate alive.
    _clicks: Retained<Clicks>,
}

impl Banners {
    /// Takes the clicks, names the buttons, and removes what a run that
    /// crashed left.
    pub fn start(app: &AppHandle) -> Self {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let clicks = Clicks::new(app.clone());
        center.setDelegate(Some(ProtocolObject::from_ref(&*clicks)));
        let task = Offer::Task {
            task_id: String::new(),
        };
        center.setNotificationCategories(&NSSet::setWithArray(&NSArray::from_retained_slice(&[
            category(task.actions()),
            category(Offer::Review.actions()),
        ])));
        center.removeAllDeliveredNotifications();
        Self {
            app: app.clone(),
            _clicks: clicks,
        }
    }
}

/// A notification on its way to the center, once macOS allowed it.
struct Banner {
    key: String,
    title: String,
    body: String,
    /// Empty without buttons.
    category: String,
}

impl Banner {
    fn add(&self, app: &AppHandle) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&self.title));
        content.setBody(&NSString::from_str(&self.body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        if !self.category.is_empty() {
            content.setCategoryIdentifier(&NSString::from_str(&self.category));
        }
        // The same identifier replaces the notification shown.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&self.key),
            &content,
            None,
        );
        let (app, key) = (app.clone(), self.key.clone());
        let added = RcBlock::new(move |error: *mut NSError| {
            if !error.is_null() {
                closed(&app, &key);
                tracing::warn!(target: "shodh::notify", error = %error_text(error), "desktop notification not shown");
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&added));
    }

    /// macOS refused: silent when the user said no, else through the plugin.
    fn refused(&self, app: &AppHandle, status: UNAuthorizationStatus) {
        if status == UNAuthorizationStatus::Denied {
            closed(app, &self.key);
            return;
        }
        let shown = Plain(app.clone()).show(&Toast {
            key: &self.key,
            title: &self.title,
            body: &self.body,
            actions: &[],
        });
        if let Err(e) = shown {
            closed(app, &self.key);
            tracing::warn!(target: "shodh::notify", error = %e, "desktop notification not shown");
        }
    }
}

/// Runs `then` with what the user allowed, on a queue of macOS's.
fn with_status(then: impl Fn(UNAuthorizationStatus) + 'static) {
    let answered = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: valid for the handler's call.
        then(unsafe { settings.as_ref() }.authorizationStatus());
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .getNotificationSettingsWithCompletionHandler(&answered);
}

impl Deliver for Banners {
    /// Returns before the notification is shown: macOS answers later, and the
    /// first time only when the user does.
    fn show(&self, toast: &Toast<'_>) -> Result<(), String> {
        let app = self.app.clone();
        let banner = std::sync::Arc::new(Banner {
            key: toast.key.to_string(),
            title: toast.title.to_string(),
            body: toast.body.to_string(),
            category: category_id(toast.actions),
        });
        let answered = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            if granted.as_bool() {
                if_wanted(&app, &banner.key, || banner.add(&app));
                return;
            }
            tracing::debug!(target: "shodh::notify", error = %error_text(error), "macOS does not allow notifications");
            let (app, banner) = (app.clone(), banner.clone());
            with_status(move |status| {
                if_wanted(&app, &banner.key, || banner.refused(&app, status));
            });
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &answered,
            );
        Ok(())
    }

    fn buttons(&self) -> bool {
        true
    }

    fn withdraw(&self, keys: &[String]) {
        let keys: Vec<Retained<NSString>> =
            keys.iter().map(|key| NSString::from_str(key)).collect();
        let keys = NSArray::from_retained_slice(&keys);
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removePendingNotificationRequestsWithIdentifiers(&keys);
        center.removeDeliveredNotificationsWithIdentifiers(&keys);
    }

    fn allowed(&self) -> Allowed {
        let (tell, told) = mpsc::channel();
        with_status(move |status| {
            // Nobody listens any more after the wait.
            let _ = tell.send(status);
        });
        match told.recv_timeout(SETTINGS_WAIT) {
            Ok(UNAuthorizationStatus::Denied) => Allowed::Off,
            Ok(UNAuthorizationStatus::NotDetermined) | Err(_) => Allowed::Unknown,
            Ok(_) => Allowed::On,
        }
    }
}

define_class!(
    // SAFETY:
    // - NSObject has no subclassing requirements.
    // - `Clicks` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "ShodhNotificationClicks"]
    #[ivars = AppHandle]
    struct Clicks;

    unsafe impl NSObjectProtocol for Clicks {}

    unsafe impl UNUserNotificationCenterDelegate for Clicks {
        /// Shodh decided to show it (`should_alert`): macOS would hide it
        /// while Shodh is the active app, as with its window minimized.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            present: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            present.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let key = response.notification().request().identifier().to_string();
            let action = response.actionIdentifier();
            // SAFETY: constants of the framework.
            let (opened, dismissed) = unsafe {
                (
                    UNNotificationDefaultActionIdentifier,
                    UNNotificationDismissActionIdentifier,
                )
            };
            if *action == *opened {
                super::pressed(self.ivars(), &payload(&key, None));
            } else if *action != *dismissed {
                super::pressed(self.ivars(), &payload(&key, Some(&action.to_string())));
            }
            done.call(());
        }
    }
);

impl Clicks {
    fn new(app: AppHandle) -> Retained<Self> {
        let this = Self::alloc().set_ivars(app);
        // SAFETY: NSObject's `init`.
        unsafe { msg_send![super(this), init] }
    }
}
