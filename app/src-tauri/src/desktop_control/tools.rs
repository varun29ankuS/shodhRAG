//! The assistant's desktop control tools, and who is given them.
//!
//! They exist only for a chat whose message a person typed or spoke in this
//! app's own window: [`offered`] decides it when a session starts, and each
//! message says it again ([`RunScope::desktop_control`]), checked on every call.
//! None of them can turn control on, change its mode or allow an app.
//!
//! [`RunScope::desktop_control`]: shodh_rag::harness::tools::RunScope::desktop_control

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};
use shodh_rag::audit::{AuditEventType, AuditRecord, AuditScope};
use shodh_rag::harness::events::RiskTier;
use shodh_rag::harness::protocol::ToolLoadMode;
use shodh_rag::harness::tools::desktop::{DESKTOP_ACT, DESKTOP_OPEN, DESKTOP_READ};
use shodh_rag::harness::tools::{HostTool, ToolContext, ToolError, ToolOutput};
use tauri::{AppHandle, Emitter, Manager};

use super::session::{ControlState, DesktopControl, Host, Outcome, Rules, Session, MAX_WAIT_SECS};
use super::{shown, Action, ControlError, Direction, Key};
use crate::app_settings::{broadcast, AllowedApp, AppSettings, ControlMode, SettingsStore};
use crate::audit_commands::AuditState;

/// Tells the window what control is doing now ([`ControlState`]).
pub const STATE_EVENT: &str = "desktop_control_state";

/// The most apps "Always allow" keeps.
const MAX_ALLOWED_APPS: usize = 200;
/// The longest text one action types.
const MAX_TEXT_CHARS: usize = 4_000;

/// Where a message, or the start of a session, came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// This app's own window, at this computer.
    Desktop,
    /// A paired phone, an automation: anything else.
    Elsewhere,
}

/// What a session is, as far as control goes.
#[derive(Debug, Clone, Copy)]
pub struct Chat {
    pub origin: Origin,
    /// A side thread or a subagent of another conversation.
    pub side_thread: bool,
    pub automation: bool,
    /// Code or Creator mode.
    pub code: bool,
}

/// Whether a session gets the tools: a chat of this app's window, on a system
/// that has control, while the person has it on.
/// No built-in model has been tried on it yet, so a chat with one is not.
pub fn offered(chat: Chat, supported: bool, enabled: bool, built_in: bool) -> bool {
    supported && enabled && !built_in && may_control(chat)
}

/// Whether this kind of chat may ever control the desktop.
pub fn may_control(chat: Chat) -> bool {
    chat.origin == Origin::Desktop && !chat.side_thread && !chat.automation && !chat.code
}

/// Finds or begins the task of a call's run.
type Task =
    Arc<dyn Fn(&str, Option<AuditScope>) -> Result<Arc<Session>, ControlError> + Send + Sync>;

/// Where what the windows say goes, for the prompt: the chat's model, by its name.
pub fn text_goes_to(model: &str, on_this_computer: bool) -> String {
    let model = shown(model, 60);
    if on_this_computer {
        format!("Its text goes to {model}, on this computer.")
    } else {
        format!("Its text goes to {model}.")
    }
}

/// The tools of one chat; `goes_to` is [`text_goes_to`] of its model.
pub fn desktop_tools(
    app: &AppHandle,
    conversation_id: &str,
    goes_to: &str,
) -> Vec<Arc<dyn HostTool>> {
    let app = app.clone();
    let goes_to = goes_to.to_string();
    let conversation_id = conversation_id.to_string();
    tools_on(Arc::new(move |run_id: &str, scope: Option<AuditScope>| {
        let host = AppHost {
            app: app.clone(),
            run_id: run_id.to_string(),
            scope,
            goes_to: goes_to.clone(),
        };
        if !host.rules().control.enabled {
            return Err(ControlError::Off);
        }
        app.state::<DesktopControl>()
            .session(run_id, &conversation_id, || Box::new(host))
    }))
}

fn tools_on(task: Task) -> Vec<Arc<dyn HostTool>> {
    [Which::Open, Which::Read, Which::Act]
        .into_iter()
        .map(|which| {
            Arc::new(DesktopTool {
                which,
                task: task.clone(),
            }) as Arc<dyn HostTool>
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    Open,
    Read,
    Act,
}

struct DesktopTool {
    which: Which,
    task: Task,
}

/// One call, its arguments checked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Open(String),
    Read,
    Wait(u64),
    Act(String, Action),
}

fn invalid(tool: &str, reasons: impl Into<String>) -> ToolError {
    ToolError::InvalidArguments {
        tool: tool.to_string(),
        reasons: reasons.into(),
    }
}

fn parse(which: Which, args: &Value) -> Result<Call, ToolError> {
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    match which {
        Which::Open => text("app")
            .map(str::trim)
            .filter(|app| !app.is_empty())
            .map(|app| Call::Open(app.to_string()))
            .ok_or_else(|| invalid(DESKTOP_OPEN, "`app` is the app's name")),
        Which::Read => Ok(Call::Read),
        Which::Act => {
            let need = |key: &str, of: &str| {
                text(key).ok_or_else(|| invalid(DESKTOP_ACT, format!("{of} needs `{key}`")))
            };
            let action = match text("action") {
                Some("wait") => {
                    let seconds = args.get("seconds").and_then(Value::as_u64).unwrap_or(2);
                    return Ok(Call::Wait(seconds.clamp(1, MAX_WAIT_SECS)));
                }
                Some("press") => Action::Press,
                Some("set_text") => {
                    let typed = need("text", "set_text")?;
                    if typed.chars().count() > MAX_TEXT_CHARS {
                        return Err(invalid(
                            DESKTOP_ACT,
                            format!("`text` is at most {MAX_TEXT_CHARS} characters"),
                        ));
                    }
                    Action::SetText(typed.to_string())
                }
                Some("choose") => Action::Choose(text("option").map(str::to_string)),
                Some("scroll") => {
                    let named = need("direction", "scroll")?;
                    let found = Direction::ALL.iter().find(|(name, _)| *name == named);
                    Action::Scroll(
                        found
                            .map(|(_, direction)| *direction)
                            .ok_or_else(|| invalid(DESKTOP_ACT, "`direction` is not known"))?,
                    )
                }
                Some("key") => {
                    let named = need("key", "key")?;
                    let found = Key::ALL.iter().find(|(name, _)| *name == named);
                    Action::Key(
                        found
                            .map(|(_, key)| *key)
                            .ok_or_else(|| invalid(DESKTOP_ACT, "`key` is not one it may press"))?,
                    )
                }
                _ => return Err(invalid(DESKTOP_ACT, "`action` is not known")),
            };
            Ok(Call::Act(need("id", "This action")?.to_string(), action))
        }
    }
}

fn tool_error(error: ControlError) -> ToolError {
    let said = error.to_string();
    match error {
        ControlError::Declined(_) => ToolError::Declined(said),
        ControlError::Refused(_) | ControlError::Stopped(_) => ToolError::Forbidden(said),
        ControlError::Stale(_) => ToolError::NotFound(said),
        ControlError::Off | ControlError::Limit(_) => ToolError::Unavailable(said),
        ControlError::Failed(_) | ControlError::Uncertain(_) => ToolError::Failed(said),
    }
}

/// Tells the blocking work of a call that nobody waits for it any more.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl HostTool for DesktopTool {
    fn name(&self) -> &'static str {
        match self.which {
            Which::Open => DESKTOP_OPEN,
            Which::Read => DESKTOP_READ,
            Which::Act => DESKTOP_ACT,
        }
    }
    fn label(&self) -> &'static str {
        match self.which {
            Which::Open => "Open an app",
            Which::Read => "Read the app",
            Which::Act => "Act in the app",
        }
    }
    fn label_template(&self) -> &'static str {
        match self.which {
            Which::Open => "Opening {app}",
            Which::Read => "Reading the app",
            // Never the text being typed.
            Which::Act => "Working in the app",
        }
    }
    fn description(&self) -> &'static str {
        match self.which {
            Which::Open => {
                "Open an app on the user's computer by its name (\"Notepad\", \"Excel\") to work in \
                 it: its window comes to the front, or the app starts, and you get its elements \
                 with their ids. Use it only when the user's message asks for something to be done \
                 in an app. The app asks the user itself; you cannot give or widen a permission."
            }
            Which::Read => {
                "Read the elements of the app you opened again, with their ids. Needed after an id \
                 is refused as stale."
            }
            Which::Act => {
                "Do one thing in the app you opened, on one element by its id: `press` it, \
                 `set_text` (replaces the field's text), `choose` it or the `option` of that name \
                 inside it, `scroll` it in a `direction`, press a `key` in it, or `wait` some \
                 `seconds` for the app. You are told what changed. Use only ids from the latest \
                 read, one action per call. When something is declined or refused, do not try \
                 another way to the same end: say so. Password and one-time-code fields are the \
                 user's to fill in."
            }
        }
    }
    fn schema(&self) -> Value {
        match self.which {
            Which::Open => json!({
                "type": "object",
                "properties": {
                    "app": {"type": "string", "minLength": 1, "maxLength": 100}
                },
                "required": ["app"],
                "additionalProperties": false
            }),
            Which::Read => json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            Which::Act => {
                let keys: Vec<&str> = Key::ALL.iter().map(|(name, _)| *name).collect();
                let directions: Vec<&str> = Direction::ALL.iter().map(|(name, _)| *name).collect();
                json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["press", "set_text", "choose", "scroll", "key", "wait"]
                        },
                        "id": {"type": "string", "minLength": 1, "maxLength": 12},
                        "text": {"type": "string", "maxLength": MAX_TEXT_CHARS},
                        "option": {"type": "string", "minLength": 1, "maxLength": 200},
                        "direction": {"type": "string", "enum": directions},
                        "key": {"type": "string", "enum": keys},
                        "seconds": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECS}
                    },
                    "required": ["action"],
                    "additionalProperties": false
                })
            }
        }
    }
    /// It asks through a prompt of its own that only a person can answer, never
    /// through the chat's approvals.
    fn tier(&self) -> RiskTier {
        RiskTier::Read
    }
    fn changes_state(&self) -> bool {
        true
    }
    fn load_mode(&self) -> ToolLoadMode {
        ToolLoadMode::Essential
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        if !ctx.scope().desktop_control {
            return Err(ToolError::Forbidden(
                "Desktop control works only for a message the user typed or spoke in the Shodh \
                 window on this computer."
                    .to_string(),
            ));
        }
        let call = parse(self.which, &args)?;
        // What a window shows is private, and so are the names of open apps.
        ctx.mark_private();
        let cancelled = Arc::new(AtomicBool::new(false));
        let _cancel = CancelOnDrop(cancelled.clone());
        let task = self.task.clone();
        let run_id = ctx.run_id.clone();
        let scope = ctx.audit_scope().cloned();
        let words = ctx.user_words().unwrap_or_default().to_string();
        let outside = ctx.outside_content();
        let room = ctx.output_chars();
        // Counted before the window is read: a failure can carry its text too.
        ctx.mark_window();
        let Outcome { text, summary, .. } = tokio::task::spawn_blocking(move || {
            let session = task(&run_id, scope)?;
            session.told(&words, outside, room);
            let mut guard = session.guard(cancelled);
            match call {
                Call::Open(app) => session.open(&app, &mut guard),
                Call::Read => session.read(&mut guard),
                Call::Wait(seconds) => session.wait(seconds, &mut guard),
                Call::Act(id, action) => session.act(&id, &action, &mut guard),
            }
        })
        .await
        .map_err(|e| ToolError::Failed(format!("Desktop control failed: {e}")))?
        .map_err(tool_error)?;
        Ok(ToolOutput {
            text_for_model: text,
            summary_for_ui: shown(&summary, 160),
            detail: None,
        })
    }
}

pub(super) fn settings_store(app: &AppHandle) -> Result<SettingsStore, String> {
    crate::profile::app_data_dir(app)
        .map(|dir| SettingsStore::in_dir(&dir))
        .map_err(|e| format!("Failed to get app data directory: {e}"))
}

/// Records a changed setting and tells the windows. `via` is where the person
/// changed it: Settings (`ui`) or a prompt.
pub(super) fn settings_changed(
    app: &AppHandle,
    action: &str,
    old: Value,
    new: Value,
    via: &str,
    settings: &AppSettings,
) {
    if old != new {
        app.state::<AuditState>().record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({"action": action, "old": old, "new": new, "via": via}),
        ));
    }
    broadcast(app, settings);
}

/// The app around a task.
struct AppHost {
    app: AppHandle,
    run_id: String,
    scope: Option<AuditScope>,
    goes_to: String,
}

impl Host for AppHost {
    fn rules(&self) -> Rules {
        let loaded =
            settings_store(&self.app).and_then(|store| store.load().map_err(|e| e.to_string()));
        match loaded {
            Ok(settings) => Rules {
                control: settings.desktop_control,
                blocked: settings.screen.blocked_apps,
            },
            Err(e) => {
                tracing::warn!(target: "shodh::desktop", error = %e, "settings unreadable; desktop control is off");
                Rules::default()
            }
        }
    }

    fn allow_always(&self, allowed: AllowedApp) -> Result<(), String> {
        let name = allowed.name.clone();
        let (settings, _) = settings_store(&self.app)?
            .update(|s| {
                let apps = &mut s.desktop_control.allowed_apps;
                apps.retain(|a| a.key != allowed.key);
                apps.push(allowed);
                let over = apps.len().saturating_sub(MAX_ALLOWED_APPS);
                apps.drain(..over);
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        settings_changed(
            &self.app,
            "desktop_control_app",
            json!(null),
            json!(name),
            "prompt",
            &settings,
        );
        Ok(())
    }

    fn set_auto(&self) -> Result<(), String> {
        let (settings, before) = settings_store(&self.app)?
            .update(|s| {
                Ok(std::mem::replace(
                    &mut s.desktop_control.mode,
                    ControlMode::Auto,
                ))
            })
            .map_err(|e| e.to_string())?;
        settings_changed(
            &self.app,
            "desktop_control_mode",
            json!(before),
            json!(ControlMode::Auto),
            "prompt",
            &settings,
        );
        Ok(())
    }

    fn text_goes_to(&self) -> String {
        self.goes_to.clone()
    }

    fn changed(&self, state: &ControlState) {
        if let Err(e) = self.app.emit(STATE_EVENT, state) {
            tracing::warn!(target: "shodh::desktop", error = %e, "emitting the control state failed");
        }
    }

    fn record(&self, payload: Value) {
        let record = match &self.scope {
            Some(scope) => scope.record(&self.run_id, AuditEventType::ScreenControl, payload),
            None => {
                AuditRecord::new(AuditEventType::ScreenControl, payload).run(self.run_id.clone())
            }
        };
        self.app.state::<AuditState>().record(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::harness::modes::AgentMode;
    use shodh_rag::harness::profile::AgentProfile;
    use shodh_rag::harness::tools::{ApprovalGate, RunScope, ToolCall, ToolRegistry};
    use std::sync::atomic::AtomicUsize;

    const CHAT: Chat = Chat {
        origin: Origin::Desktop,
        side_thread: false,
        automation: false,
        code: false,
    };

    #[test]
    fn only_a_chat_of_this_window_is_offered_control() {
        assert!(offered(CHAT, true, true, false));
        assert!(
            !offered(CHAT, false, true, false),
            "a system without a platform"
        );
        assert!(!offered(CHAT, true, false, false), "turned off");
        assert!(!offered(CHAT, true, true, true), "a built-in model");
        for other in [
            Chat {
                origin: Origin::Elsewhere,
                ..CHAT
            },
            Chat {
                side_thread: true,
                ..CHAT
            },
            Chat {
                automation: true,
                ..CHAT
            },
            Chat { code: true, ..CHAT },
        ] {
            assert!(!offered(other, true, true, false), "{other:?}");
        }
    }

    /// Only the window's two commands say a message came from the desktop: the
    /// phone and automations say it did not, and nothing else builds the tools.
    #[test]
    fn no_other_caller_claims_the_desktop() {
        let sessions = include_str!("../agent_session_commands.rs");
        let production = sessions.split("\nmod tests").next().unwrap_or_default();
        assert_eq!(production.matches("Origin::Desktop,").count(), 2);
        for command in ["agent_start", "agent_send"] {
            let body = production
                .split(&format!("pub async fn {command}("))
                .nth(1)
                .and_then(|rest| rest.split("\n}\n").next())
                .unwrap_or_default();
            assert!(body.contains("Origin::Desktop,"), "{command}");
        }
        assert_eq!(production.matches("desktop_tools(").count(), 1);
        let phone = include_str!("../phone_link.rs");
        assert!(!phone.contains("Origin::Desktop"));
        assert_eq!(phone.matches("Origin::Elsewhere,").count(), 2);
        assert!(!phone.contains("agent_session_commands::agent_send("));
        assert!(!phone.contains("agent_session_commands::agent_start("));
        // Connectors, automations and library sharing build their tools from these.
        for source in [
            include_str!("../agent_tools/mod.rs"),
            include_str!("../automation_agent.rs"),
        ] {
            assert!(!source.contains("desktop_control::"));
            assert!(!source.contains("DESKTOP_"));
        }
    }

    fn counting(calls: Arc<AtomicUsize>) -> Vec<Arc<dyn HostTool>> {
        tools_on(Arc::new(move |_: &str, _: Option<AuditScope>| {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(ControlError::Off)
        }))
    }

    async fn dispatch(mode: AgentMode, scope: RunScope) -> (bool, String, usize) {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        let mut profile = AgentProfile::assistant();
        profile.mode = mode;
        for tool in counting(calls.clone()) {
            profile.allowed_tools.push(tool.name().to_string());
            registry.register(tool).unwrap();
        }
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = ToolContext::new("run-1", "step-1", tx).with_scope(Arc::new(scope));
        let outcome = registry
            .dispatch(
                ToolCall {
                    tool: DESKTOP_OPEN.into(),
                    args: json!({"app": "Notepad"}),
                    call_index: 1,
                },
                &profile,
                &ApprovalGate::default(),
                &ctx,
            )
            .await;
        (
            outcome.ok,
            outcome.text_for_model,
            calls.load(Ordering::SeqCst),
        )
    }

    /// The tools run only for a message the app itself said a person sent, and
    /// never in Plan.
    #[tokio::test]
    async fn a_run_that_is_not_the_persons_message_is_refused() {
        let (ok, said, reached) = dispatch(AgentMode::Ask, RunScope::default()).await;
        assert!(!ok && reached == 0, "{said}");
        assert!(said.contains("typed or spoke"), "{said}");
        let own = RunScope {
            desktop_control: true,
            ..RunScope::default()
        };
        let (_, said, reached) = dispatch(AgentMode::Ask, own.clone()).await;
        assert_eq!(reached, 1, "{said}");
        let (_, _, reached) = dispatch(AgentMode::Plan, own).await;
        assert_eq!(reached, 0, "Plan only reads");
    }

    #[test]
    fn the_prompt_names_the_model_and_whether_it_is_here() {
        assert_eq!(text_goes_to("gpt-5", false), "Its text goes to gpt-5.");
        assert_eq!(
            text_goes_to("qwen", true),
            "Its text goes to qwen, on this computer."
        );
    }

    #[test]
    fn a_call_names_one_action_with_what_it_needs() {
        let act = |args: Value| parse(Which::Act, &args);
        assert_eq!(
            act(json!({"action": "set_text", "id": "e1", "text": "Hi"})).unwrap(),
            Call::Act("e1".into(), Action::SetText("Hi".into()))
        );
        assert_eq!(
            act(json!({"action": "scroll", "id": "e1", "direction": "down"})).unwrap(),
            Call::Act("e1".into(), Action::Scroll(Direction::Down))
        );
        assert_eq!(
            act(json!({"action": "wait", "seconds": 600})).unwrap(),
            Call::Wait(MAX_WAIT_SECS)
        );
        for wrong in [
            json!({"action": "press"}),
            json!({"action": "set_text", "id": "e1"}),
            json!({"action": "key", "id": "e1", "key": "win+r"}),
            json!({"action": "dance", "id": "e1"}),
        ] {
            assert!(act(wrong.clone()).is_err(), "{wrong}");
        }
        assert!(parse(Which::Open, &json!({"app": "  "})).is_err());
    }
}
