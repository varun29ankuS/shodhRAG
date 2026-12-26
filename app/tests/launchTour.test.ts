/**
 * The launch test's views tour (`launch_probe.rs`, `views_tour`): the views it opens are
 * the app's own, in the sidebar's order, and the main window opens each as the sidebar does.
 * Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/launchTour.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { VIEW_TABS } from '../src/lib/viewTabs.ts';

const probe = readFileSync(new URL('../src-tauri/src/launch_probe.rs', import.meta.url), 'utf8');
const host = readFileSync(new URL('../src/features/launch/LaunchProbeHost.tsx', import.meta.url), 'utf8');

/** A `&[&str]` constant's strings, as written in the Rust source. */
function list(name: string): string[] {
  const body = new RegExp(String.raw`(?:pub )?const ${name}: &\[&str\] = &\[([^\]]*)\];`).exec(probe);
  assert.ok(body, `launch_probe.rs has ${name}`);
  return [...body[1].matchAll(/"([^"]+)"/g)].map(m => m[1]);
}

test('the tour opens every view of the app, in the sidebar order, in both themes', () => {
  assert.deepEqual(list('TOUR_VIEWS'), [...VIEW_TABS]);
  assert.deepEqual(list('TOUR_THEMES'), ['dark', 'light']);
});

test('the tour runs after every check, and only when asked for by name', () => {
  // It comes after the Creator finish, the last of the probe's checks.
  const run = probe.slice(probe.indexOf('async fn run('), probe.indexOf('pub const TOUR_ENV'));
  assert.match(run, /creator_finish\(app, &window, &data_dir, &creation\)\.await\?;\s*if tour_requested\(std::env::var_os\(TOUR_ENV\)\.as_deref\(\)\) \{\s*views_tour\(app, &data_dir\)\.await\?;/);
  assert.match(probe, /pub const TOUR_ENV: &str = "SHODH_LAUNCH_PROBE_TOUR";/);
  assert.match(probe, /env_value == Some\(OsStr::new\(TOUR_VIEWS_NAME\)\)/);
});

test('the main window opens a toured view as the sidebar does, in the theme asked for', () => {
  assert.match(host, /payload\.kind === 'show' && typeof payload\.view === 'string'/);
  // Only one of the app's own views, through the same event a click in the sidebar sends.
  assert.match(host, /const tab = normalizeViewTab\(payload\.view\);\s*if \(!tab\) return;/);
  assert.match(host, /window\.dispatchEvent\(new CustomEvent\('switchTab', \{ detail: tab \}\)\);/);
  // The findings pane of the check before it is closed, so the picture is of the view.
  assert.match(host, /reviewRef\.current\?\.close\(\);/);
  assert.match(host, /payload\.theme !== themeRef\.current\.theme\) \{\s*themeRef\.current\.toggleTheme\(\);/);
});

test('after the views, a scene: Ask with the sample conversation, the sidebar folded', () => {
  assert.deepEqual(list('TOUR_SCENES'), ['conversation', 'run-plan', 'run-progress', 'run-stopped', 'run-summary', 'build-card', 'control-working', 'settings-background', 'settings-review', 'settings-personality', 'settings-screen', 'settings-control', 'own-api-connected', 'own-api-sarvam', 'own-api-refused', 'sign-in-antigravity', 'sign-in-antigravity-warning', 'built-in-model', 'built-in-model-downloading', 'built-in-model-starting', 'built-in-model-preparing', 'built-in-model-ready', 'built-in-model-failed', 'inbox-sign-in-removed', 'library-sharing', 'library-sharing-connect', 'code-map', 'task-sheet', 'issues-my', 'issues-board', 'issue-page', 'projects-list', 'project-page', 'issue-status-popover', 'issues-palette', 'workspace-issue-key', 'issues-shodh-empty', 'chat-suggestions', 'chat-suggestion-edit', 'issue-provenance', 'review-strip', 'review-strip-model', 'review-empty', 'inbox-review', 'issue-history-review', 'inbox-brief', 'today-block', 'today-empty', 'email-setup', 'email-refused', 'email-connected', 'email-tiles', 'email-send', 'connector-calendar-setup', 'connector-calendar', 'connector-calendar-error', 'connector-zotero-setup', 'connector-zotero', 'connector-zotero-error', 'tally-setup', 'tally-refused', 'tally-connected', 'tally-tiles']);
  // The sample conversations are written before the first view, as a window saves one.
  const tour = probe.slice(probe.indexOf('async fn views_tour'), probe.indexOf('/// The event main'));
  // The sample project (a workspace with a chat) is there for every view, so each view's
  // chat check runs with a workspace group in the sidebar, as a user's has.
  assert.match(tour, /let run = sample_run\(\)\?;\s*write_sample_conversations\(app, data_dir, &run\)\?;[\s\S]*?write_code_scene\(app, data_dir\)\.await\?;\s*write_sample_task\(data_dir\)\?;\s*write_sample_issues\(data_dir\)\?;\s*write_sample_suggestions\(data_dir\)\?;\s*let mut clipped_total/);
  assert.doesNotMatch(probe, /remove_code_scene/);
  assert.match(probe, /\.write_turns\(&sample\.id, writes, &\[\], true\)\?/);
  assert.match(probe, /crate::conversation_commands::emit_changed\(app, &sample\.id\);/);
  assert.match(tour, /"conversation": conversation, "run": run_state/);
  // The window opens it as the sidebar's row does, folds the sidebar, and gives both back
  // to the next view.
  assert.match(host, /SCENES\.has\(payload\.view\) && typeof payload\.conversation === 'string'/);
  assert.match(host, /sidebarRef\.current\.setSidebarCollapsed\(true\);\s*const conversationId = payload\.conversation;\s*sessionRef\.current\.switchConversation\(conversationId\);/);
  assert.match(host, /const SCENES = new Set\(\['conversation', 'run-plan', 'run-progress', 'run-stopped', 'run-summary', 'build-card', 'control-working', 'code-map', 'chat-suggestions', 'chat-suggestion-edit', 'email-send'\]\);/);
  assert.match(host, /sidebarRef\.current\.setSidebarCollapsed\(before\.collapsed\);\s*if \(before\.conversationId\) sessionRef\.current\.switchConversation\(before\.conversationId\);/);
});

test('the Background part of Settings and the code map details have their scenes', () => {
  // Settings opens at its General section, scrolled to Background, as the section menu opens it.
  assert.match(host, /payload\.kind === 'show' && payload\.view === 'settings-background'/);
  assert.match(host, /requestSettingsSection\('general'\);\s*window\.dispatchEvent\(new CustomEvent\('switchTab', \{ detail: 'settings' \}\)\);/);
  assert.match(host, /\[data-testid="\$\{BACKGROUND_SETTINGS\}"\]`, part => part\.scrollIntoView\(\{ block: 'start' \}\)\)/);
  // The Screen part (the screen shortcut) the same way, for the screen context PR's picture.
  assert.match(host, /payload\.kind === 'show' && payload\.view === 'settings-screen'/);
  assert.match(host, /\[data-testid="\$\{SCREEN_SETTINGS\}"\]`, part => part\.scrollIntoView\(\{ block: 'start' \}\)\)/);
  // The code map scene opens the sample project's Code conversation, then its chip's details.
  assert.match(probe, /\} else if view == "code-map" \{\s*Some\(CODE_CONVERSATION_ID\)/);
  assert.match(probe, /record\.mode = Some\(crate::conversation_commands::ConversationMode::Code\);/);
  assert.match(host, /\[data-testid="\$\{CODE_MAP_CHIP\}"\]\[aria-expanded="false"\]`, chip => chip\.click\(\)\)/);
  // Its details say the nightly refresh ran at the last 02:00.
  assert.match(probe, /\.ran_nightly\(night\);/);
});

test('desktop control has its scenes, its sample settings and state only while they are shown', () => {
  assert.match(host, /payload\.kind === 'show' && payload\.view === 'settings-control'/);
  assert.match(host, /\[data-testid="\$\{CONTROL_SETTINGS\}"\]`, part => part\.scrollIntoView\(\{ block: 'start' \}\)\)/);
  const tour = probe.slice(probe.indexOf('async fn views_tour'), probe.indexOf('/// Shows (`on`)'));
  assert.match(tour, /set_sample_control\(app, data_dir, view, true\)\?;[\s\S]*captured\.exists\(\)[\s\S]*set_sample_control\(app, data_dir, view, false\)\?;/);
});

test('Settings → Model\'s "Your own API" cards have their scenes, the sample server only in its own', () => {
  // Each scene opens Settings at Model with the sidebar shown, its card opened by a click.
  assert.match(probe, /const SCENES_WITHOUT_CONVERSATION: &\[&str\] = &\[\s*"settings-background",\s*"settings-review",\s*"settings-personality",\s*"settings-screen",\s*"settings-control",\s*"own-api-connected",\s*"own-api-sarvam",\s*"own-api-refused",\s*"sign-in-antigravity",\s*"sign-in-antigravity-warning",\s*"built-in-model",\s*"built-in-model-downloading",\s*"built-in-model-starting",\s*"built-in-model-preparing",\s*"built-in-model-ready",\s*"built-in-model-failed",\s*"inbox-sign-in-removed",\s*"library-sharing",\s*"library-sharing-connect",\s*"task-sheet",\s*"inbox-review",\s*"inbox-brief",\s*"today-block",\s*"today-empty",\s*\];/);
  assert.match(host, /\['own-api-connected', 'custom'\],\s*\['own-api-sarvam', 'sarvam'\],\s*\['own-api-refused', 'custom'\],/);
  assert.match(host, /payload\.kind === 'show' && typeof payload\.view === 'string' && OWN_API_SCENES\.has\(payload\.view\)/);
  assert.match(host, /requestSettingsSection\('models'\);\s*window\.dispatchEvent\(new CustomEvent\('switchTab', \{ detail: 'settings' \}\)\);\s*announceModelChange\(\);/);
  assert.match(host, /if \(button\.getAttribute\('aria-expanded'\) !== 'true'\) button\.click\(\);/);
  // The refused scene sends plain http to a host name, which the address rule refuses before any request.
  assert.match(host, /const REFUSED_ADDRESS = 'http:\/\/gpu-box:8000\/v1';/);
  assert.match(host, /\?\.form\?\.requestSubmit\(\);/);
  // The sample server is saved before its scene is shown and removed after its picture, so
  // no other view, in either theme, shows it.
  const tour = probe.slice(probe.indexOf('async fn views_tour'), probe.indexOf('/// Puts the sample own server'));
  assert.match(tour, /let seeded = \*view == OWN_API_CONNECTED_SCENE;\s*if seeded \{\s*set_sample_endpoint\(app, data_dir, true\)\?;\s*\}/);
  assert.match(tour, /captured\.exists\(\)\s*\}\)\s*\.await\?;\s*if seeded \{\s*set_sample_endpoint\(app, data_dir, false\)\?;\s*\}/);
  assert.match(probe, /pub const OWN_API_CONNECTED_SCENE: &str = "own-api-connected";/);
  // A private address over plain http, with no key: the "Not encrypted" state.
  assert.match(probe, /"http:\/\/192\.168\.1\.20:8000\/v1"\.to_string\(\),\s*Some\("Lab vLLM"\.to_string\(\)\),\s*false,/);
});

test("the Antigravity sign-in, its warning and the removed sign-ins' notice have their scenes", () => {
  // Settings → Model at the sign-ins, Antigravity's row in view; its warning shown by a click on
  // its "Sign in", never continued past, and closed again for the row's own scene.
  assert.match(host, /const SIGN_IN_SCENES = new Set\(\['sign-in-antigravity', 'sign-in-antigravity-warning'\]\);/);
  assert.match(host, /\[data-connect-target="antigravity-sub"\]'/);
  assert.match(host, /\[data-sign-in-button="antigravity-sub"\]:not\(\[disabled\]\)', button => button\.click\(\)\)/);
  assert.match(host, /warning\?\.querySelector<HTMLButtonElement>\('button:last-child'\)\?\.click\(\);/);
  assert.doesNotMatch(host, /Continue/);
  // The Inbox opened as the palette opens it, and closed by the scene after it.
  assert.match(host, /const INBOX_SCENE = 'inbox-sign-in-removed';/);
  assert.match(host, /window\.dispatchEvent\(new Event\(OPEN_INBOX_EVENT\)\)/);
  assert.match(host, /if \(payload\.kind === 'show' && payload\.view !== INBOX_SCENE\) \{\s*document\.querySelector<HTMLButtonElement>\(OPEN_INBOX_BELL\)\?\.click\(\);/);
});

test('the Library sharing card has its scenes, sharing on only while they show', () => {
  const scenes = ['library-sharing', 'library-sharing-connect'];
  assert.deepEqual(list('LIBRARY_SHARING_SCENES'), scenes);
  for (const scene of scenes) assert.ok(list('TOUR_SCENES').includes(scene), scene);
  assert.match(host, /const LIBRARY_SHARING_SCENES = new Set\(\['library-sharing', 'library-sharing-connect'\]\);/);
  assert.match(host, /requestSettingsSection\('tools'\);/);
  // On before the scene is asked for and off after its picture.
  const tour = probe.slice(probe.indexOf('async fn views_tour'), probe.indexOf('/// Puts the sample own server'));
  assert.match(tour, /if sharing \{\s*set_sample_sharing\(app, data_dir, true\)\?;/);
  // The app it lists is the one the probe itself connected, through the installed program.
  assert.match(probe, /library_bridge\(app, &data_dir\)\.await\?;\s*creator_finish\(/);
  assert.match(tour, /if sharing \{\s*set_sample_sharing\(app, data_dir, false\)\?;/);
});

test("a task's sheet has its scene, with its id and History", () => {
  assert.match(probe, /pub const SAMPLE_TASK_ID: &str = "launch-probe-task";/);
  assert.match(host, /const SAMPLE_TASK = 'launch-probe-task';/);
  assert.match(host, /payload\.kind === 'show' && payload\.view === 'task-sheet'/);
  assert.match(host, /openInTasks\(\{ taskId: SAMPLE_TASK \}\);/);
  // Made and then changed, so its History has rows.
  assert.match(probe, /status: Some\("in_progress"\.to_string\(\)\),/);
  // Written once before the first view, so its id is the same in both themes.
  assert.match(probe, /write_code_scene\(app, data_dir\)\.await\?;\s*write_sample_task\(data_dir\)\?;\s*write_sample_issues\(data_dir\)\?;\s*write_sample_suggestions\(data_dir\)\?;\s*let mut clipped_total/);
  assert.doesNotMatch(probe, /remove_sample_task/);
});

test('the issue views have their scenes, on sample issues written once, with the sidebar checked', () => {
  const scenes = ["issues-my","issues-board","issue-page","projects-list","project-page","issue-status-popover","issues-palette","workspace-issue-key","issues-shodh-empty","issue-provenance","review-strip","review-strip-model","review-empty","issue-history-review"];
  assert.deepEqual(list('ISSUE_SCENES'), scenes);
  for (const scene of scenes) assert.ok(list('TOUR_SCENES').includes(scene), scene);
  // None opens a conversation, and each keeps the sidebar, whose chats are checked.
  assert.match(probe, /SCENES_WITHOUT_CONVERSATION\.contains\(&view\)\s*\|\| ISSUE_SCENES\.contains\(&view\)/);
  assert.match(probe, /if without_conversation\(view\) \{\s*None/);
  assert.match(probe, /let sidebar = !scene \|\| without_conversation\(view\);\s*if sidebar && !chats_have_room\(fit\.chats\)/);
  // Fixed ids, inserted only when absent, and changed only when first made.
  assert.match(probe, /pub const SAMPLE_ISSUE_ID: &str = "launch-probe-issue-01";/);
  assert.match(host, /const SAMPLE_ISSUE = 'launch-probe-issue-01';/);
  assert.match(probe, /d\.insert_task_if_absent\(\s*sample\.id,/);
  assert.match(probe, /if !made \{\s*continue;\s*\}/);
  // No sample issue is Shodh's, so Shodh's issues show their empty state.
  assert.doesNotMatch(probe.slice(probe.indexOf('const SAMPLE_ISSUES'), probe.indexOf('const SAMPLE_BLOCKER_ID')), /Shodh/);
  // The window shows each through the issue views' own requests, keys and palette.
  assert.match(host, /ISSUE_SCENES\.has\(payload\.view\)/);
  assert.match(host, /requestIssues\(/);
  assert.match(host, /new KeyboardEvent\('keydown', \{ key: 's', code: 'KeyS', bubbles: true \}\)/);
  assert.match(host, /new KeyboardEvent\('keydown', \{ key: 'k', code: 'KeyK', ctrlKey: !IS_MAC_PLATFORM, metaKey: IS_MAC_PLATFORM, bubbles: true \}\)/);
});

test('Shodh\'s suggestions have their scenes: the cards, a card in edit, and the saved task\'s page', () => {
  assert.deepEqual(list('SUGGEST_SCENES'), ['chat-suggestions', 'chat-suggestion-edit']);
  for (const scene of [...list('SUGGEST_SCENES'), 'issue-provenance']) assert.ok(list('TOUR_SCENES').includes(scene), scene);
  // Ask on the suggestion conversation, as the other conversation scenes open theirs.
  assert.match(probe, /else if SUGGEST_SCENES\.contains\(&view\) \{\s*Some\(SUGGEST_CONVERSATION_ID\)/);
  assert.match(host, /const SCENES = new Set\(\[[^\]]*'chat-suggestions', 'chat-suggestion-edit', 'email-send'\]\);/);
  // The task is saved by Save's own code, so its card and its page are the real ones.
  assert.match(probe, /let task = save_task\(&store, &item, None\)/);
  // The page the scene opens is that task's: the same id on both sides.
  const id = /pub const SAMPLE_SUGGESTED_TASK_ID: &str = "([^"]+)";/.exec(probe);
  assert.ok(id);
  assert.match(host, new RegExp(`const SUGGESTED_TASK = '${id[1]}';`));
  // The edit row is opened by a click on Edit, as a person opens it.
  assert.match(host, /\[data-proposal-edit\]:not\(\[disabled\]\)`, edit => \{\s*edit\.click\(\);/);
});

test('the daily review has its scenes: the strip, nothing to fix, its Inbox item, and an issue it changed', () => {
  for (const scene of ['review-strip', 'review-strip-model', 'review-empty', 'inbox-review', 'issue-history-review']) {
    assert.ok(list('TOUR_SCENES').includes(scene), scene);
    // None opens a conversation.
    assert.ok([...list('ISSUE_SCENES'), ...list('SCENES_WITHOUT_CONVERSATION')].includes(scene), scene);
  }
  // The strip is asked for as a click asks for it, so each scene reads the review as it is then.
  assert.match(host, /case 'review-strip':\s*case 'review-empty': return \{ place: mine, [^}]*filters: \{\}, review: true \};/);
  assert.match(host, /const REVIEW_STRIP = '\[data-testid="review-strip"\]';/);
  const strip = readFileSync(new URL('../src/features/issues/ReviewStrip.tsx', import.meta.url), 'utf8');
  assert.match(strip, /export const REVIEW_STRIP = 'review-strip';/);
  assert.match(strip, /data-testid=\{REVIEW_STRIP\}\s*data-review-state=\{view\.kind\}\s*data-review-expanded=\{view\.expanded\}/);
  // The Inbox opened on Attention, and closed by the scene after it as the other Inbox scene is.
  assert.match(host, /payload\.view === INBOX_REVIEW_SCENE\) \{[^}]*window\.dispatchEvent\(new Event\(OPEN_INBOX_EVENT\)\);/);
  // The issue whose History shows the review's change: the same id on both sides, its History in view.
  const id = /const REVIEWED_ISSUE = '([^']+)';/.exec(host);
  assert.ok(id);
  assert.match(host, /case 'issue-history-review': return \{[^}]*filters: \{\}, taskId: REVIEWED_ISSUE \};/);
  assert.match(host, /whenShown\(TASK_HISTORY, history => history\.scrollIntoView/);
  assert.ok(probe.includes(`"${id[1]}"`), `launch_probe.rs seeds ${id[1]}`);
});

test("the daily review's model help has its scenes: the setting on, and the strip with a model's words", () => {
  assert.match(host, /payload\.kind === 'show' && payload\.view === 'settings-review'/);
  assert.match(host, /\[data-testid="\$\{REVIEW_SETTINGS\}"\]`, part => part\.scrollIntoView\(\{ block: 'start' \}\)\)/);
  assert.match(host, /case 'review-strip-model': return \{ place: mine, [^}]*filters: \{\}, review: true \};/);
  // The setting is on for its own scene only, and the answer is written, never asked for.
  const tour = probe.slice(probe.indexOf('async fn views_tour'), probe.indexOf('/// Shows (`on`)'));
  assert.match(tour, /set_sample_help\(app, data_dir, view, true\)\?;[\s\S]*captured\.exists\(\)[\s\S]*set_sample_help\(app, data_dir, view, false\)\?;/);
  assert.match(probe, /if view != "settings-review" \{\s*return Ok\(\(\)\);/);
  assert.match(probe, /sample::add_help\(&engine, &dir, &SAMPLE_HELP\)\?;/);
});

test('the personality has its scenes: its part of Settings, and a brief with its line', () => {
  for (const scene of ['settings-personality', 'inbox-brief']) {
    assert.ok(list('TOUR_SCENES').includes(scene), scene);
    assert.ok(list('SCENES_WITHOUT_CONVERSATION').includes(scene), scene);
  }
  assert.match(host, /payload\.kind === 'show' && payload\.view === 'settings-personality'/);
  assert.match(host, /\[data-testid="\$\{PERSONALITY_SETTINGS\}"\]`, part => part\.scrollIntoView\(\{ block: 'start' \}\)\)/);
  assert.match(host, /const INBOX_BRIEF_SCENE = 'inbox-brief';/);
  // Each sample is there for its own scene only.
  const tour = probe.slice(probe.indexOf('async fn views_tour'), probe.indexOf('/// Shows (`on`)'));
  assert.match(tour, /set_sample_personality\(app, data_dir, view, true\)\.await\?;[\s\S]*captured\.exists\(\)[\s\S]*set_sample_personality\(app, data_dir, view, false\)\.await\?;/);
});

test('the start screen has its scenes: Today with rows, and the offer of a new install', () => {
  assert.deepEqual(list('TODAY_SCENES'), ['today-block', 'today-empty']);
  assert.match(host, /const TODAY_SCENES = new Set\(\['today-block', 'today-empty'\]\);/);
  // A new chat, made as New chat makes it, unless an empty one is already shown.
  assert.match(host, /TODAY_SCENES\.has\(payload\.view\)/);
  assert.match(host, /sessionRef\.current\.createConversation\(\);/);
  // Every scene and view sets it, so only `today-empty` is drawn as a new install.
  assert.match(host, /if \(payload\.kind === 'show'\) showTodayAsNew\(payload\.view === 'today-empty'\);/);
  // The chat to go on with is written once; the new files are there for the one scene only.
  const tour = probe.slice(probe.indexOf('async fn views_tour'), probe.indexOf('/// Shows (`on`)'));
  assert.match(tour, /write_sample_stopped\(app, data_dir\)\?;/);
  assert.match(tour, /let new_files = \*view == "today-block";\s*if new_files \{\s*set_sample_files\(app, data_dir, true\)\.await\?;[\s\S]*captured\.exists\(\)[\s\S]*if new_files \{\s*set_sample_files\(app, data_dir, false\)\.await\?;/);
});

test('the built-in model scenes show the card from the sample the probe sends, and only there', () => {
  const scenes = list('BUILT_IN_SCENES');
  assert.ok(scenes.length > 0 && scenes.every(scene => list('TOUR_SCENES').includes(scene)));
  assert.ok(host.includes(`const BUILT_IN_SCENES = new Set([${scenes.map(s => `'${s}'`).join(', ')}]);`));
  // Every scene and view sets it, so the next one shows this computer's own status again.
  assert.match(host, /if \(payload\.kind === 'show'\) showSampleStatus\(isRecord\(payload\.builtIn\) \? [^:]+ : null\);/);
});

test('the email connector has its scenes, from a sample no other scene shows', () => {
  const scenes = list('EMAIL_SCENES');
  assert.deepEqual(scenes, ['email-setup', 'email-refused', 'email-connected', 'email-tiles']);
  assert.ok(host.includes(`const EMAIL_SCENES = new Set([${scenes.map(s => `'${s}'`).join(', ')}]);`));
  assert.match(probe, /pub const EMAIL_SEND_SCENE: &str = "email-send";/);
  // Every view sets both samples, so the next one shows this computer's own mailbox again.
  assert.match(host, /showSampleEmail\(email && isRecord\(email\.status\) \? [^:]+ : null\);/);
  assert.match(host, /showSampleApproval\(email && isRecord\(email\.approval\) \? [^:]+ : null\);/);
  // The tiles come last, so Connectors is back at them for the next theme's view.
  assert.equal(scenes.at(-1), 'email-tiles');
  // No real address in the samples.
  const sample = probe.slice(probe.indexOf('fn sample_email'), probe.indexOf('/// Whether a scene shows no conversation'));
  for (const [address] of sample.matchAll(/[\w.]+@[\w.]+/g)) assert.match(address, /@example\.(com|org)$/);
});

test('the connector scenes open a page on the sample the probe sends, and only there', () => {
  const scenes = list('CONNECTOR_SCENES');
  assert.ok(scenes.length > 0 && scenes.every(scene => list('TOUR_SCENES').includes(scene)));
  const opened = /const CONNECTOR_SCENES = new Map<string, ConnectorId>\(\[([\s\S]*?)\]\);/.exec(host);
  assert.ok(opened);
  assert.deepEqual([...opened[1].matchAll(/\['([^']+)', '([^']+)'\]/g)].map(m => m[1]), scenes);
  // Every scene and view sets the samples, so the next one shows this computer's own again.
  assert.match(host, /if \(payload\.kind === 'show'\) \{\s*showSampleStatuses\(isRecord\(payload\.connectors\) \? payload\.connectors : \{\}\);\s*rememberConnectorPage\(null\);/);
});

test('the Tally connector has its scenes, from a sample no other scene shows', () => {
  const scenes = list('TALLY_SCENES');
  assert.deepEqual(scenes, ['tally-setup', 'tally-refused', 'tally-connected', 'tally-tiles']);
  assert.ok(host.includes(`const TALLY_SCENES = new Set([${scenes.map(s => `'${s}'`).join(', ')}]);`));
  // Every view sets the sample, so the next one shows this computer's own connection again.
  assert.match(host, /if \(payload\.kind === 'show'\) showSampleTally\(isRecord\(payload\.tally\) \? [^:]+ : null\);/);
  // The tiles come last, so Connectors is back at them for the next theme's view.
  assert.equal(scenes.at(-1), 'tally-tiles');
});
