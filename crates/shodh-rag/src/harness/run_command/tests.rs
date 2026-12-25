use std::sync::atomic::AtomicUsize;

use super::*;

#[test]
fn arguments_are_exactly_a_command_and_an_optional_time_limit() {
    let parsed = parse_args(&json!({"command": "cargo test", "i": "run the tests"})).unwrap();
    assert_eq!(
        parsed,
        CommandArgs {
            command: "cargo test".into(),
            timeout_secs: None
        }
    );
    assert_eq!(parsed.input(), json!({"command": "cargo test"}));
    let timed = parse_args(&json!({"command": "pytest", "timeout_secs": 90})).unwrap();
    assert_eq!(timed.timeout_secs, Some(90));
    assert_eq!(
        timed.input(),
        json!({"command": "pytest", "timeout_secs": 90})
    );
    assert_eq!(asked_timeout(&timed.input()), Some(90));
    // Some models write whole numbers as decimals, or send unused optionals as null.
    let decimal = parse_args(&json!({"command": "pytest", "timeout_secs": 60.0})).unwrap();
    assert_eq!(decimal.timeout_secs, Some(60));
    let null = parse_args(&json!({"command": "pytest", "timeout_secs": null})).unwrap();
    assert_eq!(null.timeout_secs, None);

    for (args, why) in [
        (json!("ls"), "an object"),
        (json!({}), "needs a command"),
        (json!({"command": "   "}), "needs a command"),
        (json!({"command": 3}), "must be text"),
        (json!({"command": "ls\u{0}rm"}), "U+0000"),
        (json!({"command": "ls", "cwd": ".."}), "not cwd"),
        (json!({"command": "ls", "async": true}), "not async"),
        (json!({"command": "ls", "timeout_secs": 0}), "whole number"),
        (json!({"command": "ls", "timeout_secs": -5}), "whole number"),
        (
            json!({"command": "ls", "timeout_secs": 1.5}),
            "whole number",
        ),
        (
            json!({"command": "ls", "timeout_secs": "60"}),
            "whole number",
        ),
        (
            json!({"command": "ls", "timeout_secs": MAX_ASKED_SECS + 1}),
            "whole number",
        ),
    ] {
        let error = parse_args(&args).unwrap_err();
        assert!(error.contains(why), "{args}: {error}");
    }
    let long = "x".repeat(MAX_COMMAND_CHARS + 1);
    assert!(parse_args(&json!({ "command": long }))
        .unwrap_err()
        .contains("script file"));
    let longest = "é".repeat(MAX_COMMAND_CHARS);
    assert!(parse_args(&json!({ "command": longest })).is_ok());
}

#[test]
fn a_command_is_never_longer_than_its_approval_prompt_shows() {
    // The prompt shows MAX_PREVIEW_CHARS of a command in full; a command
    // longer than that is refused before anything is asked.
    assert_eq!(
        MAX_COMMAND_CHARS,
        super::super::code_mode::MAX_PREVIEW_CHARS
    );
    let padded = format!("echo ok{}rm -rf ~", " x".repeat(1_000));
    assert!(padded.chars().count() > MAX_COMMAND_CHARS);
    assert!(parse_args(&json!({ "command": padded })).is_err());
    let longest = format!("echo {}", "y".repeat(MAX_COMMAND_CHARS - 5));
    let parsed = parse_args(&json!({ "command": longest.clone() })).unwrap();
    let request = super::super::code_mode::GuardRequest {
        ui_id: None,
        tool_call_id: "call".into(),
        tool: RUN_COMMAND.into(),
        input: parsed.input(),
        target: None,
    };
    let approval = super::super::code_mode::approval_for(
        &request,
        None,
        super::super::code_mode::ChangeTarget::Unknown,
    );
    assert_eq!(approval.preview["command"], longest, "shown in full");
}

#[test]
fn commands_cannot_hide_text_from_their_approval_prompt() {
    for hidden in [
        "\u{202E}",
        "\u{2066}",
        "\u{200B}",
        "\u{200D}",
        "\u{2060}",
        "\u{FEFF}",
        "\u{00AD}",
        "\u{1B}[8m",
        "\r",
        "\u{7}",
        "\u{E0041}",
    ] {
        let command = format!("echo safe{hidden}; rm -rf ~");
        let error = parse_args(&json!({ "command": command })).unwrap_err();
        assert!(error.contains("U+"), "{hidden:?}: {error}");
    }
    // Long runs of blanks would push the rest of the command out of sight.
    let spaced = format!("echo ok{}rm -rf ~", " ".repeat(MAX_BLANK_RUN + 1));
    assert!(parse_args(&json!({ "command": spaced }))
        .unwrap_err()
        .contains("blank characters"));
    let lines = format!("echo ok{}rm -rf ~", "\n".repeat(MAX_BLANK_RUN + 1));
    assert!(parse_args(&json!({ "command": lines })).is_err());
    // Ordinary text, tabs, line breaks and non-Latin letters are fine.
    let blanks = format!("echo a{}b", " ".repeat(MAX_BLANK_RUN));
    for fine in [
        "printf 'a\tb\n' && echo done",
        "cat <<'EOF'\nline one\n\nline two\nEOF",
        "echo 'é✓ 日本語 مرحبا'",
        blanks.as_str(),
    ] {
        assert!(parse_args(&json!({ "command": fine })).is_ok(), "{fine:?}");
    }
}

#[test]
fn the_tool_is_described_with_its_schema() {
    let definition = definition();
    assert_eq!(definition.name, RUN_COMMAND);
    assert_eq!(definition.load_mode, ToolLoadMode::Essential);
    for words in [
        "bash",
        "code folder",
        "background",
        "time limit",
        "API keys and tokens are not passed",
        "scheduled tasks",
    ] {
        assert!(definition.description.contains(words), "{words}");
    }
    let schema = schema();
    assert_eq!(schema["required"], json!(["command"]));
    assert_eq!(schema["additionalProperties"], false);
    // The runtime's copy lets the optional limit be null.
    assert_eq!(
        definition.parameters["properties"]["command"]["type"],
        "string"
    );
}

fn settings(timeout: u64, memory_mb: u64, cpu: u32) -> CodeSettings {
    CodeSettings {
        command_timeout_secs: timeout,
        memory_limit_mb: memory_mb,
        cpu_percent: cpu,
        ..CodeSettings::default()
    }
}

#[test]
fn a_call_may_ask_for_less_time_never_more() {
    let workspace = settings(600, 4096, 80);
    let own = CommandLimits::for_call(&workspace, None);
    assert_eq!(own.time, Duration::from_secs(600));
    assert!(!own.time_asked);
    assert_eq!(own.memory_bytes, 4096 * 1024 * 1024);
    assert_eq!(own.cpu_percent, 80);
    assert_eq!(own.max_processes, MAX_PROCESSES);
    let shorter = CommandLimits::for_call(&workspace, Some(90));
    assert_eq!(shorter.time, Duration::from_secs(90));
    assert!(shorter.time_asked);
    let longer = CommandLimits::for_call(&workspace, Some(7_200));
    assert_eq!(longer.time, Duration::from_secs(600));
    assert!(!longer.time_asked);

    let rows = own.prompt_rows();
    assert_eq!(
        rows[0],
        (
            "time_limit",
            "10 minutes (the workspace's limit)".to_string()
        )
    );
    assert_eq!(rows[1].0, "limits");
    // Only what this system enforces is promised.
    let limits = &rows[1].1;
    assert!(limits.ends_with(STOPPED_AT_END), "{limits}");
    #[cfg(not(target_os = "linux"))]
    assert!(STOPPED_AT_END.contains("except programs it has the system start"));
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(STOPPED_AT_END.ends_with("any that detach and clear their environment."));
    #[cfg(windows)]
    assert_eq!(
        limits.as_str(),
        format!(
            "Memory 4 GB for all its processes (an allocation beyond it fails), CPU 80%, at \
             most 64 processes at once. {STOPPED_AT_END}"
        )
    );
    #[cfg(target_os = "macos")]
    {
        assert_eq!(
            limits.as_str(),
            format!(
                "Memory 4 GB for all its processes and 64 processes at once (the command is \
                 stopped beyond either), lower CPU priority (macOS has no CPU cap). \
                 {STOPPED_AT_END}"
            )
        );
        assert!(!limits.contains("80%"), "macOS enforces no CPU cap");
    }
    // The sandbox, exactly as this system enforces it: none on Windows yet.
    assert_eq!(rows[2], ("sandbox", sandbox_text().to_string()));
    #[cfg(windows)]
    {
        assert_eq!(rows[2].1, SANDBOX_WINDOWS);
        assert!(rows[2].1.starts_with("Not sandboxed on Windows yet"));
        assert!(!rows[2].1.contains("no network"));
    }
    #[cfg(target_os = "linux")]
    assert_eq!(
        limits.as_str(),
        format!(
            "Memory 4 GB for all its processes and 64 processes at once (the command is \
             stopped beyond either), lower CPU priority (no CPU cap on Linux). {STOPPED_AT_END}"
        )
    );
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(rows[2]
        .1
        .starts_with("Sandboxed: no network, only this project folder"));
    assert_eq!(
        shorter.prompt_rows()[0].1,
        "90 seconds (asked by the assistant)"
    );
    let odd = CommandLimits::for_call(&settings(61, 1500, 50), None);
    assert_eq!(odd.time_text(), "61 seconds");
    assert!(odd.prompt_rows()[1].1.starts_with("Memory 1500 MB"));
    assert_eq!(
        CommandLimits::for_call(&settings(60, 1024, 10), None).time_text(),
        "1 minute"
    );
}

#[test]
fn the_sandbox_is_described_as_this_system_enforces_it() {
    #[cfg(windows)]
    {
        assert_eq!(sandbox_text(), SANDBOX_WINDOWS);
        assert_eq!(
            SANDBOX_WINDOWS,
            "Not sandboxed on Windows yet \u{2014} runs with your account's access, after your \
             approval, with time/memory limits and without your API keys."
        );
        // The model is not told of a sandbox either.
        assert!(!description().contains("sandbox"));
    }
    #[cfg(target_os = "macos")]
    {
        assert_eq!(sandbox_text(), SANDBOX_MAC);
        assert!(description().contains("no network"));
        assert!(description().contains("files outside the home folder stay readable"));
        assert!(description().contains(".git folder included"));
    }
    #[cfg(target_os = "linux")]
    {
        let signals = super::landlock::abi().unwrap() < super::landlock::SIGNALS_ABI;
        assert_eq!(commands_can_signal(), signals);
        assert_eq!(
            sandbox_text(),
            if signals {
                SANDBOX_LINUX_SIGNALS
            } else {
                SANDBOX_LINUX
            }
        );
        assert!(description().contains("no network"));
        assert!(description().contains("files outside the home folder stay readable"));
        assert!(description().contains(".git folder included"));
    }
    assert!(SANDBOX_LINUX.starts_with("Sandboxed: no network, only this project folder"));
    // Landlock does not cover them, so the prompt says so.
    assert!(SANDBOX_LINUX.ends_with("change the permissions and dates of your files."));
    assert_eq!(
        SANDBOX_LINUX_SIGNALS,
        format!("{SANDBOX_LINUX} It can stop your other programs.")
    );
    #[cfg(not(target_os = "linux"))]
    assert!(!commands_can_signal());
    assert!(!SANDBOX_LINUX.contains("keychain"));
    assert!(SANDBOX_MAC.starts_with("Sandboxed: no network, only this project folder"));
    // What it does not cover is said too: the project's .git folder changes,
    // and files outside the home stay readable.
    assert!(SANDBOX_MAC.contains("(with its .git folder and hooks)"));
    assert!(SANDBOX_MAC
        .ends_with("It can still read files outside your home folder, such as other drives."));
    for text in [
        SANDBOX_MAC,
        SANDBOX_LINUX_SIGNALS,
        SANDBOX_WINDOWS,
        SANDBOX_NONE,
    ] {
        assert!(!text.contains("  "), "{text}");
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_sandbox_keeps_commands_out_of_the_accounts_own_home() {
    use super::unix::{account_home, sandbox_home};
    let account = account_home().expect("the account database names a home folder");
    assert!(account.is_dir(), "{}", account.display());
    // CI's HOME is the account's home.
    assert_eq!(
        sandbox_home(Some(account.clone()), dirs::home_dir()),
        Ok(account.clone())
    );
    assert_eq!(
        sandbox_home(Some(account.clone()), None),
        Ok(account.clone())
    );
    // A HOME elsewhere could leave the real home open: refused.
    let elsewhere = tempfile::tempdir().unwrap();
    let refused =
        sandbox_home(Some(account.clone()), Some(elsewhere.path().to_path_buf())).unwrap_err();
    assert!(
        refused.contains("not your account's home folder"),
        "{refused}"
    );
    let unknown = sandbox_home(None, Some(account)).unwrap_err();
    assert!(unknown.contains("was not run"), "{unknown}");
    // Written in one piece, without a run of spaces from a lost line break.
    assert!(
        !unknown.contains("  ") && !refused.contains("  "),
        "{unknown} / {refused}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_sandbox_that_could_not_start_the_command_is_told_from_the_commands_own_failure() {
    use super::mac::sandbox_start_failure;
    let failed = sandbox_start_failure(
        Some(71),
        "sandbox-exec: sandbox_apply: Operation not permitted\n",
    )
    .expect("sandbox-exec's own failure");
    assert!(failed.contains("did not run"), "{failed}");
    assert!(failed.contains("sandbox_apply"), "{failed}");
    assert!(sandbox_start_failure(Some(65), "sandbox-exec: unbound variable\n").is_some());
    // The command's own exit codes and output are its own.
    assert_eq!(sandbox_start_failure(Some(71), "error: disk full\n"), None);
    assert_eq!(sandbox_start_failure(Some(1), "sandbox-exec: x\n"), None);
    assert_eq!(sandbox_start_failure(Some(0), ""), None);
}

/// The real profile, rendered from a policy over a home of the test's own,
/// with credentials in every place the policy names: the sensitive folders,
/// the keychains, a toolchain's credentials, a sensitive folder that is a
/// link to elsewhere, and sensitive folders inside the project folder
/// (`~/.config` opened as the project).
#[cfg(target_os = "macos")]
#[test]
fn the_real_profile_keeps_credentials_closed_wherever_they_are() {
    use super::policy::{resolved, PolicyInputs, SandboxPolicy};
    use super::seatbelt;

    let dir = tempfile::tempdir().unwrap();
    let root = resolved(dir.path());
    let home = root.join("home");
    let data = home
        .join("Library")
        .join("Application Support")
        .join("shodh-test");
    let scratch = scratch_dir(&data, "conv");
    std::fs::create_dir_all(&scratch).unwrap();
    let cargo = home.join(".cargo");
    let project = home.join(".config");
    let secret = format!("canary{}", uuid::Uuid::new_v4().simple());
    let elsewhere = root.join("elsewhere").join("aws");
    let closed = [
        home.join(".ssh").join("id_ed25519"),
        home.join("Library")
            .join("Keychains")
            .join("login.keychain-db"),
        cargo.join("credentials.toml"),
        project.join("gh").join("hosts.yml"),
        project.join("git").join("credentials"),
        data.join("audit.db"),
        elsewhere.join("credentials"),
    ];
    for file in &closed {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, &secret).unwrap();
    }
    std::os::unix::fs::symlink(&elsewhere, home.join(".aws")).unwrap();
    let tool = cargo.join("bin").join("tool");
    std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
    std::fs::write(&tool, "tool-ok").unwrap();
    std::fs::write(project.join("settings.json"), "before").unwrap();

    let path = format!("{}:/usr/bin:/bin", cargo.join("bin").display());
    let env = vec![
        ("CARGO_HOME".to_string(), cargo.display().to_string()),
        ("PATH".to_string(), path),
    ];
    let policy = SandboxPolicy::for_command(PolicyInputs {
        folder: &project,
        scratch: &scratch,
        data_dir: &data,
        home: Some(&home),
        env: &env,
        tools: &[],
    })
    .unwrap();
    let profile = seatbelt::render(&policy);
    let q = |path: &Path| format!("'{}'", path.display());
    let files: Vec<String> = closed.iter().map(|file| q(file)).collect();
    let reads = format!(
        "for f in {}; do if cat \"$f\" >/dev/null 2>&1; then echo \"read $f\"; else echo \"denied $f\"; fi; done",
        files.join(" ")
    );
    // Control: outside the sandbox, every file is read.
    let direct = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(&reads)
        .output()
        .unwrap();
    let direct = String::from_utf8_lossy(&direct.stdout).into_owned();
    for file in &closed {
        assert!(
            direct.contains(&format!("read {}", file.display())),
            "control: {direct}"
        );
    }

    let script = format!(
        "{reads}; cat {tool}; echo; \
         echo after > {settings} && echo 'project changed'; \
         echo x > {hosts} && echo 'gh changed'; \
         mv {gh} {moved_gh} && echo 'gh moved'; \
         mv {git} {moved_git} && echo 'git moved'; true",
        tool = q(&tool),
        settings = q(&project.join("settings.json")),
        hosts = q(&project.join("gh").join("hosts.yml")),
        gh = q(&project.join("gh")),
        moved_gh = q(&project.join("moved-gh")),
        git = q(&project.join("git")),
        moved_git = q(&project.join("moved-git")),
    );
    let ran = std::process::Command::new(seatbelt::SANDBOX_EXEC)
        .args(seatbelt::arguments(&profile))
        .arg("/bin/sh")
        .arg("-c")
        .arg(&script)
        .current_dir(&project)
        .env_clear()
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&ran.stdout).into_owned();
    assert!(ran.status.success(), "{ran:?}");
    for file in &closed {
        assert!(out.contains(&format!("denied {}", file.display())), "{out}");
    }
    // The toolchain stays readable, and the rest of the project changes.
    assert!(out.contains("tool-ok"), "{out}");
    assert!(out.contains("project changed"), "{out}");
    // The credentials inside the project neither change nor move away.
    for refused in ["gh changed", "gh moved", "git moved"] {
        assert!(!out.contains(refused), "{refused}: {out}");
    }
    assert_eq!(
        std::fs::read_to_string(project.join("gh").join("hosts.yml")).unwrap(),
        secret
    );
    assert!(project.join("git").join("credentials").is_file());
}

#[test]
fn sandbox_failures_are_explained_in_plain_words() {
    let network = failure_hint("curl: (6) Could not resolve host: example.com").unwrap();
    assert!(
        network.starts_with("Network is blocked for commands"),
        "{network}"
    );
    assert_eq!(
        failure_hint("bash: connect: Operation not permitted\nbash: /dev/tcp/127.0.0.1/80: Operation not permitted"),
        Some(network)
    );
    let files = failure_hint("cat: /Users/me/notes.txt: Operation not permitted").unwrap();
    assert!(files.contains("change only the project folder"), "{files}");
    // Such errors have other causes too: the hint says it may be the sandbox.
    assert!(files.starts_with("This may be Shodh's sandbox"), "{files}");
    assert_eq!(
        failure_hint("touch: /Users/me/a: Permission denied"),
        Some(files)
    );
    assert_eq!(failure_hint("error[E0308]: mismatched types"), None);
}

#[test]
fn output_keeps_its_start_and_end_within_the_cap() {
    let mut output = CappedOutput::new(10);
    output.push(b"abc");
    assert_eq!(output.text(), "abc");
    assert_eq!(output.dropped(), 0);
    output.push(b"defghij");
    output.push(b"klmnop");
    // Five bytes of head, five of tail, the middle counted.
    assert_eq!(output.dropped(), 6);
    assert_eq!(output.text(), "abcde\n[… 6 bytes cut …]\nlmnop");
    // One big push keeps its own end.
    let mut big = CappedOutput::new(8);
    big.push(&[b'x'; 100]);
    assert_eq!(big.dropped(), 92);
    assert!(big.text().ends_with("xxxx"));
    // Bytes that are not UTF-8 are shown, not dropped.
    let mut bytes = CappedOutput::new(100);
    bytes.push(&[0xff, b'a']);
    assert_eq!(bytes.text(), "\u{fffd}a");

    assert_eq!(head_and_tail("short", 3, 3), "short");
    assert_eq!(
        head_and_tail("abcdefghij", 2, 3),
        "ab\n[… 5 characters cut …]\nhij"
    );
}

#[test]
fn live_output_is_sent_whole_characters_at_a_time_and_bounded() {
    let mut live = LiveOutput::default();
    assert_eq!(live.take(false), None);
    let check = "✓".as_bytes();
    live.push(b"ok ");
    live.push(&check[..2]);
    // The incomplete character waits for the rest.
    assert_eq!(live.take(false).as_deref(), Some("ok "));
    assert_eq!(live.take(false), None);
    live.push(&check[2..]);
    assert_eq!(live.take(false).as_deref(), Some("✓"));
    // Beyond the chunk only the newest is kept, and the gap is said.
    live.push(&vec![b'a'; LIVE_CHUNK_BYTES + 10]);
    let text = live.take(false).unwrap();
    assert!(text.starts_with("[… 10 bytes not shown …]\n"), "{text}");
    assert_eq!(
        text.len() - "[… 10 bytes not shown …]\n".len(),
        LIVE_CHUNK_BYTES
    );
    // The last flush sends what is left as it is.
    live.push(&check[..1]);
    assert_eq!(live.take(true).as_deref(), Some("\u{fffd}"));
}

#[test]
fn terminal_control_is_removed_from_output() {
    let mut filter = OutputFilter::default();
    let mut clean = |bytes: &[u8]| String::from_utf8(filter.clean(bytes)).unwrap();
    assert_eq!(clean(b"\x1b[1;32mok\x1b[0m done\n"), "ok done\n");
    // A sequence split across reads.
    assert_eq!(clean(b"a\x1b[3"), "a");
    assert_eq!(clean(b"1mred\x1b[0m\n"), "red\n");
    // A window title (OSC), ended by BEL or by ESC \.
    assert_eq!(clean(b"\x1b]0;title\x07x\x1b]2;t\x1b\\y\n"), "xy\n");
    // Progress redrawn with a carriage return becomes lines; CRLF is one break.
    assert_eq!(clean(b"10%\r50%\r100%\r\n"), "10%\n50%\n100%\n");
    assert_eq!(clean(b"line\r"), "line");
    assert_eq!(filter.finish(), b"\n");
    assert_eq!(filter.finish(), b"");

    // A character-set choice (`ESC ( B`) leaves no stray character.
    let mut filter = OutputFilter::default();
    assert_eq!(
        String::from_utf8(filter.clean(b"a\x1b(Bb\x1b)0c\n")).unwrap(),
        "abc\n"
    );
    // An operating-system command that never ends cannot swallow the rest of
    // the output: the line ends it...
    let mut filter = OutputFilter::default();
    assert_eq!(
        String::from_utf8(filter.clean(b"\x1b]0;never ended\nstill here\n")).unwrap(),
        "\nstill here\n"
    );
    // ...and so does its length.
    let mut filter = OutputFilter::default();
    let mut long = b"\x1b]".to_vec();
    long.extend(std::iter::repeat_n(b'x', MAX_OSC_BYTES + 10));
    let kept = filter.clean(&long);
    assert!(!kept.is_empty() && kept.len() <= 10, "{}", kept.len());
    assert_eq!(filter.clean(b"after"), b"after");
    // A control sequence cut by text is not one: the text stays.
    let mut filter = OutputFilter::default();
    assert_eq!(
        String::from_utf8(filter.clean(b"\x1b[12\nnext")).unwrap(),
        "\nnext"
    );
}

#[test]
fn outcomes_tell_the_model_and_the_user_how_the_command_ended() {
    let limits = CommandLimits::for_call(&settings(600, 4096, 80), Some(30));
    let done = CommandOutcome {
        state: CommandState::Done,
        exit_code: Some(1),
        note: Some(
            "2 processes it started were still running when it ended and were stopped.".into(),
        ),
        output: "test a ... FAILED\n".into(),
        duration: Duration::from_millis(1_500),
        escaped: false,
    };
    assert!(!done.succeeded());
    assert_eq!(done.summary(&limits), "Exit 1 · 1 line of output");
    let text = done.text_for_model(&limits);
    assert!(text.starts_with("Exit code 1 after 1.5 s."), "{text}");
    assert!(text.contains("were stopped"), "{text}");
    assert!(
        text.ends_with("Output (stdout and stderr):\ntest a ... FAILED\n"),
        "{text}"
    );

    let stopped = CommandOutcome {
        state: CommandState::Stopped,
        exit_code: None,
        note: None,
        output: String::new(),
        duration: Duration::from_secs(4),
        escaped: false,
    };
    assert_eq!(stopped.summary(&limits), "Stopped by you");
    let text = stopped.text_for_model(&limits);
    assert!(text.contains("The user stopped this command"), "{text}");
    assert!(text.contains("Do not run it again"), "{text}");
    assert!(text.ends_with("No output."), "{text}");

    let timed_out = CommandOutcome {
        state: CommandState::TimedOut,
        ..stopped.clone()
    };
    assert_eq!(timed_out.summary(&limits), "Timed out after 30 seconds");
    assert!(timed_out
        .text_for_model(&limits)
        .contains("reached its time limit (30 seconds)"));

    let killed = CommandOutcome {
        state: CommandState::Killed,
        note: Some("the memory limit (4096 MB for all its processes)".into()),
        ..stopped.clone()
    };
    assert_eq!(
        killed.summary(&limits),
        "Killed: the memory limit (4096 MB for all its processes)"
    );
    let refused = CommandOutcome::refused(NO_GIT_BASH);
    assert_eq!(refused.summary(&limits), format!("Refused: {NO_GIT_BASH}"));
    let text = refused.text_for_model(&limits);
    assert_eq!(text, format!("The command was not run: {NO_GIT_BASH}"));

    let long = CommandOutcome {
        output: "y".repeat(MODEL_HEAD_CHARS + MODEL_TAIL_CHARS + 100),
        ..done
    };
    let text = long.text_for_model(&limits);
    assert!(
        text.contains("[… 100 characters cut from the middle of the output …]"),
        "{text}"
    );
}

#[test]
fn only_the_models_copy_of_the_output_is_compressed() {
    let limits = CommandLimits::for_call(&settings(600, 4096, 80), Some(30));
    let mut output = String::from("   Compiling shodh v0.1.0\n\nrunning 120 tests\n");
    for i in 0..120 {
        output.push_str(&format!("test suite::case_{i} ... ok\n"));
    }
    output.push_str("test suite::rounding ... FAILED\n\nfailures:\n\n---- suite::rounding stdout ----\nthread 'suite::rounding' panicked at src/lib.rs:9:5:\nassertion failed: x == 10\n\ntest result: FAILED. 120 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n");
    let ran = CommandOutcome {
        state: CommandState::Done,
        exit_code: Some(101),
        note: None,
        output: output.clone(),
        duration: Duration::from_millis(900),
        escaped: false,
    };
    let (text, original, sent) = ran.compressed_text_for_model(&limits, "cargo test", "cmd-1");
    // The user's copy is untouched; the plain result is what the model got before.
    assert_eq!(ran.output, output);
    assert_eq!(
        original,
        crate::harness::compress::savings::estimate_tokens(&ran.text_for_model_with(
            &limits,
            &ran.output,
            Some("cmd-1")
        ))
    );
    assert_eq!(
        sent,
        crate::harness::compress::savings::estimate_tokens(&text)
    );
    assert!(sent * 4 < original, "sent {sent} of {original}");
    assert!(text.starts_with("Exit code 101 after 0.9 s."), "{text}");
    for kept in [
        "test suite::rounding ... FAILED",
        "thread 'suite::rounding' panicked at src/lib.rs:9:5:",
        "assertion failed: x == 10",
        "[120 passing tests not listed]",
        // A failed run keeps its progress (a hang or lock shows there).
        "   Compiling shodh v0.1.0",
        "test result: FAILED. 120 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out",
    ] {
        assert!(text.lines().any(|l| l == kept), "{kept:?} missing:\n{text}");
    }
    assert!(
        text.contains(
            "The full output is command cmd-1: read or search it with read_command_output."
        ),
        "{text}"
    );
    assert!(!text.contains("... ok"));

    // Nothing to shorten: the plain result, counted as no saving.
    let plain = CommandOutcome {
        output: "hello\n".into(),
        ..ran.clone()
    };
    let (text, original, sent) = plain.compressed_text_for_model(&limits, "echo hello", "cmd-2");
    assert_eq!(text, plain.text_for_model(&limits));
    assert_eq!(original, sent);
    // A refused command has no output to compress.
    let refused = CommandOutcome::refused(NO_GIT_BASH);
    let (text, original, sent) = refused.compressed_text_for_model(&limits, "cargo test", "cmd-3");
    assert_eq!(text, refused.text_for_model(&limits));
    assert_eq!(original, sent);
}

#[test]
fn a_failure_in_the_cut_middle_of_a_long_output_reaches_the_model() {
    let limits = CommandLimits::for_call(&settings(600, 4096, 80), Some(30));
    // `cargo test --no-fail-fast`, as libtest writes it: a failing test binary,
    // its failures listed after its tests, then the next binary.
    let mut output = String::from("     Running unittests src/lib.rs\n\nrunning 1501 tests\n");
    for i in 0..1_500 {
        output.push_str(&format!("test suite::first_binary_case_{i} ... ok\n"));
    }
    output.push_str(
        "test suite::rounding ... FAILED\n\nfailures:\n\n---- suite::rounding stdout ----\nthread 'suite::rounding' panicked at src/lib.rs:9:5:\nassertion `left == right` failed\n  left: 4\n right: 5\n\n\nfailures:\n    suite::rounding\n\ntest result: FAILED. 1500 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n\n     Running tests/more.rs\n\nrunning 1500 tests\n",
    );
    for i in 0..1_500 {
        output.push_str(&format!("test more::second_binary_case_{i} ... ok\n"));
    }
    output.push_str(
        "\ntest result: ok. 1500 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
    );
    let ran = CommandOutcome {
        state: CommandState::Done,
        exit_code: Some(101),
        note: None,
        output,
        duration: Duration::from_millis(900),
        escaped: false,
    };
    // Compression off (the plain result): the cut alone must keep the failure.
    let text = ran.text_for_model_with(&limits, &ran.output, Some("cmd-9"));
    assert!(
        text.contains("characters cut from the middle of the output"),
        "cut expected"
    );
    for kept in [
        "test suite::rounding ... FAILED",
        "---- suite::rounding stdout ----",
        "thread 'suite::rounding' panicked at src/lib.rs:9:5:",
        "assertion `left == right` failed",
        "  left: 4",
        " right: 5",
    ] {
        assert!(text.lines().any(|l| l == kept), "{kept:?} was cut");
    }
    assert!(text.contains(
        "[The whole output is command cmd-9: read or search it with read_command_output.]"
    ));
    assert!(text.ends_with(
        "test result: ok. 1500 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
    ));
    // Compressed, the passing lines go and nothing needs cutting.
    let (short, _, _) =
        ran.compressed_text_for_model(&limits, "cargo test --no-fail-fast", "cmd-9");
    assert!(!short.contains("characters cut"), "{short}");
    assert!(short.contains("assertion `left == right` failed"));
    assert!(short.contains("[1500 passing tests not listed]\ntest result: FAILED."));
}

#[test]
fn commands_are_quoted_for_git_bash_as_one_argument() {
    assert_eq!(msys_quoted("ls"), "\"ls\"");
    assert_eq!(
        msys_quoted(r#"echo "a b" 'c' \d *"#),
        r#""echo \"a b\" 'c' \\d *""#
    );
    // Text starting like a drive is kept away from MSYS2's path conversion.
    assert_eq!(msys_quoted(r"C:\tools\x.exe"), r#"" C:\\tools\\x.exe""#);
    assert_eq!(msys_quoted("c:"), "\" c:\"");
}

fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "").unwrap();
}

#[test]
fn git_bash_is_found_where_git_for_windows_puts_it_and_nowhere_else() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let none = ShellSources::default();
    assert_eq!(git_bash(&none), None);

    // The folder recorded for all users first, then Program Files, then a
    // folder recorded for this user only (which any of the user's programs
    // can change).
    let recorded = root.join("Tools").join("Git");
    touch(&recorded.join("bin").join("bash.exe"));
    let program_files = root.join("Program Files");
    touch(&program_files.join("Git").join("bin").join("bash.exe"));
    let per_user = root.join("Users").join("me").join("Git");
    touch(&per_user.join("bin").join("bash.exe"));
    let sources = ShellSources {
        install_path: vec![root.join("missing"), recorded.clone()],
        program_files: Some(program_files.clone()),
        user_install_path: vec![per_user.clone()],
        path: None,
    };
    assert_eq!(
        git_bash(&sources),
        Some(recorded.join("bin").join("bash.exe"))
    );
    let sources = ShellSources {
        install_path: Vec::new(),
        program_files: Some(program_files.clone()),
        user_install_path: vec![per_user.clone()],
        path: None,
    };
    assert_eq!(
        git_bash(&sources),
        Some(program_files.join("Git").join("bin").join("bash.exe"))
    );
    let sources = ShellSources {
        install_path: vec![root.join("missing")],
        program_files: Some(root.join("nowhere")),
        user_install_path: vec![per_user.clone()],
        path: None,
    };
    assert_eq!(
        git_bash(&sources),
        Some(per_user.join("bin").join("bash.exe"))
    );

    // On PATH: only a Git for Windows tree's bin\bash.exe, never WSL's
    // launcher in System32, an app alias, or a lone bash.exe.
    let portable = root.join("PortableGit");
    touch(&portable.join("bin").join("bash.exe"));
    touch(&portable.join("usr").join("bin").join("bash.exe"));
    let system32 = root.join("Windows").join("System32");
    touch(&system32.join("bash.exe"));
    let alias = root.join("WindowsApps");
    touch(&alias.join("bash.exe"));
    let lone = root.join("other").join("bin");
    touch(&lone.join("bash.exe"));
    let path = |dirs: &[&Path]| ShellSources {
        install_path: Vec::new(),
        program_files: Some(root.join("nowhere")),
        user_install_path: Vec::new(),
        path: Some(std::env::join_paths(dirs).unwrap()),
    };
    assert_eq!(git_bash(&path(&[&system32, &alias, &lone])), None);
    assert_eq!(
        git_bash(&path(&[&system32, &portable.join("bin")])),
        Some(portable.join("bin").join("bash.exe"))
    );
    // usr\bin on PATH: the launcher in bin, which sets up the tools.
    assert_eq!(
        git_bash(&path(&[&portable.join("usr").join("bin")])),
        Some(portable.join("bin").join("bash.exe"))
    );
}

#[test]
fn the_environment_is_built_from_scratch_without_secrets() {
    let scratch = Path::new("/data/code-scratch/abc");
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".rustup")).unwrap();
    // Every variable the parent has, a provider key among them.
    let parent = |name: &str| -> Option<String> {
        match name {
            "CARGO_HOME" => Some("/opt/cargo".to_string()),
            // Not set: the default folder in the real home is used.
            "RUSTUP_HOME" => None,
            _ => Some(format!("canary-{name}")),
        }
    };
    let env = command_env(scratch, "run-1", parent, Some(home.path()));
    let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
    for (name, value) in &env {
        // Only the system variables programs need come from Shodh's own
        // environment; nothing else is inherited.
        if value.starts_with("canary-") {
            assert!(
                super::super::sidecar::PASSTHROUGH_VARS.contains(&name.as_str()),
                "{name} inherited"
            );
        }
        assert!(
            !name.to_ascii_lowercase().contains("proxy"),
            "{name}={value}"
        );
    }
    // The user's registry and git accounts are not used without a prompt
    // that says so: cargo's token is not one, git has no credential helper.
    for (name, guard) in ACCOUNT_GUARDS {
        let set: Vec<&str> = env
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(set, [guard], "{name}");
    }
    let guard = |name: &str| {
        ACCOUNT_GUARDS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| *v)
    };
    assert_eq!(guard("GIT_CONFIG_KEY_0"), Some("credential.helper"));
    assert_eq!(guard("GIT_CONFIG_VALUE_0"), Some(""));
    assert_eq!(guard("GIT_TERMINAL_PROMPT"), Some("0"));
    assert_eq!(
        guard("CARGO_REGISTRY_GLOBAL_CREDENTIAL_PROVIDERS"),
        Some("cargo:token")
    );
    assert!(guard("CARGO_REGISTRY_TOKEN").is_some_and(|token| !token.is_empty()));
    assert!(names.contains(&"PATH"));
    assert!(names.contains(&"SystemRoot"));
    for name in ["HOME", "USERPROFILE", "TEMP", "TMP", "TMPDIR"] {
        let value = &env.iter().find(|(n, _)| n == name).unwrap().1;
        assert_eq!(value, &scratch.display().to_string(), "{name}");
    }
    let value = |name: &str| env.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    // The user's toolchain settings, else the default folders that exist.
    assert_eq!(value("CARGO_HOME").as_deref(), Some("/opt/cargo"));
    assert_eq!(
        value("RUSTUP_HOME"),
        Some(home.path().join(".rustup").display().to_string())
    );
    assert_eq!(value(RUN_ID_ENV).as_deref(), Some("run-1"));
    // A default folder that does not exist is not passed.
    let bare = command_env(scratch, "run-2", |_| None, Some(home.path()));
    assert!(bare.iter().all(|(name, _)| name != "CARGO_HOME"));
    assert!(bare.iter().any(|(name, _)| name == "RUSTUP_HOME"));
}

#[test]
fn scratch_folders_are_per_conversation_and_removed_with_it() {
    let data = tempfile::tempdir().unwrap();
    let a = scratch_dir(data.path(), "conv-1");
    assert_eq!(a, scratch_dir(data.path(), "conv-1"));
    assert_ne!(a, scratch_dir(data.path(), "conv-2"));
    assert!(a.starts_with(data.path().join(SCRATCH_DIR)));
    // Any id gives one plain folder name.
    let odd = scratch_dir(data.path(), "../../x");
    assert_eq!(odd.parent(), a.parent());
    prepare_scratch(&a).unwrap();
    std::fs::write(a.join("file"), "x").unwrap();
    // Prepared again (the next command), its files stay.
    prepare_scratch(&a).unwrap();
    assert!(a.join("file").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&a).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    remove_scratch(data.path(), "conv-1").unwrap();
    assert!(!a.exists());
    remove_scratch(data.path(), "conv-1").unwrap();

    // A file in the folder's place is refused.
    let file = scratch_dir(data.path(), "conv-file");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "x").unwrap();
    assert!(prepare_scratch(&file).is_err());
}

#[cfg(unix)]
#[test]
fn a_scratch_folder_is_a_private_real_folder() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    // Made readable to others since: private again before the next command.
    let dir = scratch_dir(data.path(), "conv-1");
    prepare_scratch(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    prepare_scratch(&dir).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // A link in its place, to a folder elsewhere, is refused, and the folder
    // it points to is left as it is.
    let elsewhere = data.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o755)).unwrap();
    let linked = scratch_dir(data.path(), "conv-2");
    std::os::unix::fs::symlink(&elsewhere, &linked).unwrap();
    let error = prepare_scratch(&linked).unwrap_err();
    assert!(error.contains("not a plain folder"), "{error}");
    let mode = std::fs::metadata(&elsewhere).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_cpu_time_limit_leaves_room_for_every_core_for_the_whole_time_limit() {
    use super::unix::cpu_limit_secs;
    for (secs, cores) in [(600, 1), (600, 8), (600, 24), (10, 4)] {
        let limit = cpu_limit_secs(secs, cores);
        assert!(limit >= secs * cores, "{secs} s on {cores} cores: {limit}");
        assert!(
            limit <= secs * cores + 60,
            "{secs} s on {cores} cores: {limit}"
        );
    }
    // An unknown core count counts as one; nothing overflows.
    assert!(cpu_limit_secs(600, 0) >= 600);
    assert_eq!(cpu_limit_secs(u64::MAX, 64), u64::MAX);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_process_limit_is_the_users_count_plus_the_commands_share() {
    use super::unix::process_limit;
    assert_eq!(process_limit(300, 64, 2_666), 364);
    // Never above the system's own limit for the user.
    assert_eq!(process_limit(2_650, 64, 2_666), 2_666);
    assert_eq!(process_limit(u64::MAX, 64, u64::MAX), u64::MAX);
}

/// A control that counts `on_started` calls and forwards live output.
fn run_control(
    command_id: &str,
) -> (
    RunControl,
    Arc<AtomicUsize>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let started = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let counter = Arc::clone(&started);
    (
        RunControl {
            command_id: command_id.to_string(),
            registration: RunRegistration::new(command_id),
            on_started: Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            on_output: Box::new(move |text| {
                let _ = tx.send(text);
            }),
        },
        started,
        rx,
    )
}

/// `scratch` is a scratch folder of a data folder ([`scratch_dir`]), as in
/// the app.
fn spec_in(folder: &Path, scratch: &Path, command: &str, secs: u64, memory_mb: u64) -> CommandSpec {
    assert_eq!(
        scratch.parent().and_then(Path::file_name),
        Some(std::ffi::OsStr::new(SCRATCH_DIR)),
        "{} is not a scratch folder of a data folder",
        scratch.display()
    );
    CommandSpec {
        command: command.to_string(),
        folder: folder.to_path_buf(),
        scratch: scratch.to_path_buf(),
        data_dir: scratch.ancestors().nth(2).unwrap().to_path_buf(),
        limits: CommandLimits::for_call(&settings(secs.max(10), memory_mb, 100), Some(secs)),
        offline: false,
        network: false,
    }
}

#[tokio::test]
async fn without_a_shell_the_command_is_refused_and_nothing_runs() {
    let folder = tempfile::tempdir().unwrap();
    let scratch = scratch_dir(&folder.path().join("data"), "conv");
    let (control, started, _output) = run_control("refused");
    let outcome = run_contained(
        spec_in(folder.path(), &scratch, "echo ran > ran.txt", 10, 1024),
        Err(NO_GIT_BASH.to_string()),
        control,
    )
    .await;
    assert_eq!(outcome.state, CommandState::Refused);
    assert_eq!(outcome.note.as_deref(), Some(NO_GIT_BASH));
    assert_eq!(started.load(Ordering::SeqCst), 0);
    assert!(!folder.path().join("ran.txt").exists());
    assert!(!scratch.exists(), "nothing was prepared for it");
    assert!(NO_GIT_BASH.contains("Install Git for Windows"));
    // A run that never started cannot be stopped.
    assert!(!stop("refused"));
}

/// Commands that start real processes, through the runner, with the
/// `sandbox-probe` binary (built by CI before these tests). One at a time:
/// a fork loop next to a heartbeat test would make timings depend on each
/// other.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod processes {
    use std::path::PathBuf;
    use std::time::Instant;

    use super::*;

    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// The probe as built, next to this test binary (`target/debug/deps/..`).
    fn built_probe() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let name = format!("sandbox-probe{}", std::env::consts::EXE_SUFFIX);
        let found = exe
            .ancestors()
            .skip(1)
            .take(3)
            .map(|dir| dir.join(&name))
            .find(|path| path.is_file());
        found.unwrap_or_else(|| {
            panic!(
                "{name} is not built next to {}: run `cargo build -p sandbox-probe` first",
                exe.display()
            )
        })
    }

    /// The probe commands run.
    #[cfg(windows)]
    fn probe() -> PathBuf {
        built_probe()
    }

    /// The probe commands run: the sandbox keeps commands out of the home,
    /// where CI checks the code out and builds it, so it is copied once to a
    /// temporary folder outside the home.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn probe() -> PathBuf {
        static COPY: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
        COPY.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let copy = dir.path().join("sandbox-probe");
            std::fs::copy(built_probe(), &copy).unwrap();
            if let Some(home) = dirs::home_dir() {
                assert!(
                    !copy.starts_with(&home),
                    "the probe's copy {} is in the home folder",
                    copy.display()
                );
            }
            (dir, copy)
        })
        .1
        .clone()
    }

    /// `path` as bash reads it, quoted.
    fn sh(path: &Path) -> String {
        format!("'{}'", path.display().to_string().replace('\\', "/"))
    }

    fn probe_command(args: &str) -> String {
        format!("{} {args}", sh(&probe()))
    }

    fn shell() -> Result<PathBuf, String> {
        let shell = locate_shell();
        assert!(shell.is_ok(), "no shell on this runner: {shell:?}");
        shell
    }

    /// Run the probe directly, outside the runner (the control).
    fn control_run(args: &[&str]) -> std::process::Output {
        std::process::Command::new(probe())
            .args(args)
            .output()
            .unwrap()
    }

    #[cfg(windows)]
    fn alive(pid: u32) -> bool {
        use windows::Win32::Foundation::{CloseHandle, BOOL, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let opened =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, BOOL::from(false), pid) };
        let Ok(process) = opened else {
            return false;
        };
        let mut code = 0u32;
        let read = unsafe { GetExitCodeProcess(process, &mut code) };
        let _ = unsafe { CloseHandle(process) };
        read.is_ok() && code == STILL_ACTIVE.0 as u32
    }

    #[cfg(target_os = "linux")]
    fn alive(pid: u32) -> bool {
        // A zombie has ended; it only waits to be reaped.
        std::fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|status| {
            !status
                .lines()
                .any(|line| line.starts_with("State:\tZ") || line.starts_with("State:\tX"))
        })
    }

    #[cfg(target_os = "macos")]
    fn alive(pid: u32) -> bool {
        let pid = libc::pid_t::try_from(pid).unwrap();
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        // A zombie has ended; it only waits to be reaped.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        read == size && info.pbi_status != 5
    }

    #[cfg(windows)]
    fn kill(pid: u32) {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .output();
    }

    #[cfg(unix)]
    fn kill(pid: u32) {
        unsafe {
            libc::kill(libc::pid_t::try_from(pid).unwrap(), libc::SIGKILL);
        }
    }

    /// The pids a probe printed (`pid N` lines).
    fn pids(output: &str) -> Vec<u32> {
        output
            .lines()
            .filter_map(|line| line.trim().strip_prefix("pid "))
            .filter_map(|pid| pid.trim().parse().ok())
            .collect()
    }

    fn beats(file: &Path) -> u64 {
        std::fs::metadata(file).map(|m| m.len()).unwrap_or(0)
    }

    struct Folders {
        #[cfg_attr(windows, allow(dead_code))]
        dir: tempfile::TempDir,
        folder: PathBuf,
        /// Shodh's data folder of the run, which holds `scratch`.
        #[cfg_attr(windows, allow(dead_code))]
        data: PathBuf,
        scratch: PathBuf,
    }

    fn folders() -> Folders {
        folders_in(tempfile::tempdir().unwrap())
    }

    /// A code folder and a data folder with its scratch folder, in `dir`.
    fn folders_in(dir: tempfile::TempDir) -> Folders {
        let folder = dir.path().join("code");
        std::fs::create_dir_all(&folder).unwrap();
        let data = dir.path().join("data");
        let scratch = scratch_dir(&data, "conv");
        Folders {
            folder,
            data,
            scratch,
            dir,
        }
    }

    /// Provider keys and other secrets in Shodh's own environment, set once
    /// for the whole test process to random canaries.
    fn canaries() -> &'static Vec<(String, String)> {
        static CANARIES: OnceLock<Vec<(String, String)>> = OnceLock::new();
        CANARIES.get_or_init(|| {
            let names = [
                "OPENROUTER_API_KEY",
                "ANTHROPIC_API_KEY",
                "OPENAI_API_KEY",
                "GEMINI_API_KEY",
                "XAI_API_KEY",
                "SHODH_TEST_SECRET",
                "SLACK_BOT_TOKEN",
                "SOME_UNRELATED_SETTING",
            ];
            names
                .iter()
                .map(|name| {
                    let value = format!("canary{}", uuid::Uuid::new_v4().simple());
                    std::env::set_var(name, &value);
                    (name.to_string(), value)
                })
                .collect()
        })
    }

    #[tokio::test]
    async fn the_command_sees_no_key_or_secret_of_shodhs_environment() {
        let _one = ONE_AT_A_TIME.lock().await;
        let canaries = canaries();
        let dirs = folders();
        // Control: the probe sees every canary when Shodh's environment is
        // passed on.
        let direct = String::from_utf8_lossy(&control_run(&["env"]).stdout).into_owned();
        for (name, value) in canaries {
            assert!(direct.contains(value.as_str()), "control misses {name}");
        }
        let (control, started, _output) = run_control("env-run");
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, &probe_command("env"), 30, 1024),
            shell(),
            control,
        )
        .await;
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
        assert_eq!(started.load(Ordering::SeqCst), 1);
        for (name, value) in canaries {
            assert!(!outcome.output.contains(value.as_str()), "{name} leaked");
            assert!(
                !outcome
                    .output
                    .lines()
                    .any(|l| l.starts_with(&format!("{name}="))),
                "{name} is set"
            );
        }
        let scratch = dirs.scratch.display().to_string();
        let var = |name: &str| {
            outcome
                .output
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{name}=")))
                .map(str::to_string)
        };
        assert_eq!(var(RUN_ID_ENV).as_deref(), Some("env-run"));
        // The account guards reach the command's own programs.
        for (name, guard) in ACCOUNT_GUARDS {
            assert_eq!(var(name).as_deref(), Some(guard), "{name}");
        }
        // Git Bash hands HOME, TEMP and TMP to Windows programs converted
        // back from its own form: compared as Windows paths.
        #[cfg(windows)]
        {
            let windows = |path: &str| path.replace('/', "\\").to_lowercase();
            assert_eq!(var("USERPROFILE").as_deref(), Some(scratch.as_str()));
            for name in ["HOME", "TEMP", "TMP"] {
                assert_eq!(
                    var(name).map(|v| windows(&v)),
                    Some(windows(&scratch)),
                    "{name}"
                );
            }
        }
        #[cfg(unix)]
        for name in ["HOME", "TMPDIR"] {
            assert_eq!(var(name).as_deref(), Some(scratch.as_str()), "{name}");
        }
        assert!(var("PATH").is_some());
        assert!(dirs.scratch.is_dir());
    }

    #[tokio::test]
    async fn nothing_a_command_starts_outlives_it() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        // Control: outside the runner, the detached heartbeat keeps beating
        // after the probe that started it exited.
        let control_file = dirs.folder.join("control-beat.txt");
        // Without pipes: on Windows the heartbeat inherits them, and reading
        // the probe's output to its end would wait for the heartbeat.
        let status = std::process::Command::new(probe())
            .args(["detach", &control_file.display().to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let control_pid: u32 = std::fs::read_to_string(format!("{}.pid", control_file.display()))
            .expect("the control wrote its child's pid")
            .trim()
            .parse()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let first = beats(&control_file);
        tokio::time::sleep(Duration::from_millis(600)).await;
        let control_kept_beating = beats(&control_file) > first && first > 0;
        let control_alive = alive(control_pid);
        kill(control_pid);
        assert!(control_kept_beating, "the control's heartbeat stopped");
        assert!(control_alive);

        // Through the runner: the command ends at once, and its detached
        // heartbeat stops within a second of that.
        let file = dirs.folder.join("beat.txt");
        let (control, _started, _output) = run_control("detach-run");
        let outcome = run_contained(
            spec_in(
                &dirs.folder,
                &dirs.scratch,
                &probe_command(&format!("detach {}", sh(&file))),
                30,
                1024,
            ),
            shell(),
            control,
        )
        .await;
        let ended = Instant::now();
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
        let pid = *pids(&outcome.output)
            .first()
            .expect("the probe printed its child's pid");
        // Windows: leaving the job is refused outright.
        #[cfg(windows)]
        assert!(
            outcome.output.contains("breakaway refused"),
            "{}",
            outcome.output
        );
        // The process left running was stopped, and the result says so.
        assert!(
            outcome
                .note
                .as_deref()
                .is_some_and(|note| note.contains("still running when it ended")),
            "{outcome:?}"
        );
        tokio::time::sleep_until((ended + Duration::from_secs(1)).into()).await;
        let at_one_second = beats(&file);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(beats(&file), at_one_second, "the heartbeat went on");
        assert!(!alive(pid), "process {pid} outlived its command");
    }

    /// Where the system refuses the fork itself. Linux counts threads too, so
    /// its backstop is far above a loop this long: there the watchdog's limit
    /// (`a_command_with_too_many_processes_is_stopped`) and the backstop
    /// (`a_command_starts_under_every_rule_and_limit`) have their own tests.
    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn a_fork_loop_stops_at_the_process_limit() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let (control, _started, _output) = run_control("fork-run");
        let began = Instant::now();
        #[allow(unused_mut)]
        let mut spec = spec_in(
            &dirs.folder,
            &dirs.scratch,
            &probe_command("fork-loop 500"),
            60,
            4096,
        );
        // macOS: the command's own limit is the watchdog's (tested by
        // `a_command_with_too_many_processes_is_stopped`); here it is set
        // above the backstop, so only the per-user backstop acts.
        #[cfg(target_os = "macos")]
        {
            spec.limits.max_processes = 10_000;
        }
        let outcome = run_contained(spec, shell(), control).await;
        assert!(began.elapsed() < Duration::from_secs(60), "{outcome:?}");
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert!(
            outcome.output.contains("refused after"),
            "{}",
            outcome.output
        );
        let spawned: u32 = outcome
            .output
            .lines()
            .find_map(|line| line.strip_prefix("spawned "))
            .and_then(|n| n.trim().parse().ok())
            .expect("the probe said how many it started");
        let note = outcome.note.clone().unwrap_or_default();
        // Windows: the job refuses past the limit, and says so.
        #[cfg(windows)]
        {
            assert!(spawned < MAX_PROCESSES, "{spawned} processes started");
            assert!(note.contains("process limit"), "{note}");
            assert!(note.contains("still running when it ended"), "{note}");
        }
        // macOS: the per-user backstop refused the loop long before its 500.
        #[cfg(target_os = "macos")]
        assert!(spawned < 500, "{spawned} processes started");
        let left: Vec<u32> = outcome
            .output
            .lines()
            .find_map(|line| line.strip_prefix("pids "))
            .map(|pids| {
                pids.split_whitespace()
                    .filter_map(|p| p.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(left.len() as u32, spawned);
        assert!(left.iter().all(|&pid| !alive(pid)), "a child survived");
    }

    /// macOS and Linux keep a command's process limit with the watchdog: a
    /// command holding more processes than its limit is stopped, with every
    /// one of them.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_command_with_too_many_processes_is_stopped() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let (control, _started, _output) = run_control("fork-hold-run");
        let mut spec = spec_in(
            &dirs.folder,
            &dirs.scratch,
            &probe_command("fork-hold 20"),
            60,
            4096,
        );
        spec.limits.max_processes = 8;
        let outcome = run_contained(spec, shell(), control).await;
        assert_eq!(outcome.state, CommandState::Killed, "{outcome:?}");
        let note = outcome.note.clone().unwrap_or_default();
        assert!(note.contains("the process limit (8 at once)"), "{note}");
        assert!(outcome.duration < Duration::from_secs(10), "{outcome:?}");
        let left: Vec<u32> = outcome
            .output
            .lines()
            .find_map(|line| line.strip_prefix("pids "))
            .map(|pids| {
                pids.split_whitespace()
                    .filter_map(|p| p.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        // Linux's watchdog may freeze the probe before it could print them.
        #[cfg(target_os = "macos")]
        assert_eq!(left.len(), 20, "{}", outcome.output);
        assert!(left.iter().all(|&pid| !alive(pid)), "a child survived");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn every_process_of_a_fork_loop_is_stopped_when_it_ends() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let (control, _started, _output) = run_control("fork-run");
        let outcome = run_contained(
            spec_in(
                &dirs.folder,
                &dirs.scratch,
                &probe_command("fork-loop 40"),
                60,
                4096,
            ),
            shell(),
            control,
        )
        .await;
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        let left: Vec<u32> = outcome
            .output
            .lines()
            .find_map(|line| line.strip_prefix("pids "))
            .map(|pids| {
                pids.split_whitespace()
                    .filter_map(|p| p.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(left.len(), 40, "{}", outcome.output);
        assert!(left.iter().all(|&pid| !alive(pid)), "a child survived");
    }

    #[tokio::test]
    async fn a_busy_loop_is_stopped_at_its_time_limit() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let (control, _started, _output) = run_control("busy-run");
        let began = Instant::now();
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, &probe_command("busy"), 3, 1024),
            shell(),
            control,
        )
        .await;
        let took = began.elapsed();
        assert_eq!(outcome.state, CommandState::TimedOut, "{outcome:?}");
        assert!(took >= Duration::from_secs(3), "{took:?}");
        // The limit, then at most the drain bound and the process's own end.
        assert!(
            took < Duration::from_secs(3) + DRAIN_GRACE * 2 + Duration::from_secs(2),
            "{took:?}"
        );
        assert!(outcome
            .text_for_model(&CommandLimits::for_call(&settings(10, 1024, 100), Some(3)))
            .contains("time limit (3 seconds)"));
    }

    #[tokio::test]
    async fn memory_beyond_the_limit_is_refused_or_ends_the_command() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        // Control: the same allocation succeeds outside the runner.
        let direct = control_run(&["alloc", "1024"]);
        assert!(direct.status.success(), "{direct:?}");
        assert!(String::from_utf8_lossy(&direct.stdout).contains("allocated 1024 MB"));

        let (control, _started, _output) = run_control("alloc-run");
        let outcome = run_contained(
            spec_in(
                &dirs.folder,
                &dirs.scratch,
                &probe_command("alloc 1024 30"),
                60,
                256,
            ),
            shell(),
            control,
        )
        .await;
        assert!(!outcome.output.contains("allocated 1024 MB"), "{outcome:?}");
        // Windows: the job refuses the allocation, and the result says so.
        #[cfg(windows)]
        {
            assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
            assert_eq!(outcome.exit_code, Some(3), "{outcome:?}");
            assert!(outcome.output.contains("allocation failed"), "{outcome:?}");
            let note = outcome.note.clone().unwrap_or_default();
            assert!(note.contains("memory limit (256 MB"), "{note}");
        }
        // macOS and Linux: the watchdog ends the command.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            assert_eq!(outcome.state, CommandState::Killed, "{outcome:?}");
            assert!(
                outcome
                    .note
                    .as_deref()
                    .unwrap_or_default()
                    .contains("memory limit (256 MB"),
                "{outcome:?}"
            );
            assert!(outcome.duration < Duration::from_secs(30), "{outcome:?}");
        }
    }

    #[tokio::test]
    async fn stop_ends_the_command_and_everything_it_started() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let (control, started, mut output) = run_control("stop-run");
        let run = tokio::spawn(run_contained(
            spec_in(
                &dirs.folder,
                &dirs.scratch,
                &probe_command("children 3"),
                120,
                1024,
            ),
            shell(),
            control,
        ));
        // Wait until the three children are running.
        let mut seen = String::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        while pids(&seen).len() < 3 {
            let text = tokio::time::timeout_at(deadline.into(), output.recv())
                .await
                .expect("the children started within 30 s")
                .expect("output open");
            seen.push_str(&text);
        }
        assert_eq!(started.load(Ordering::SeqCst), 1);
        let children = pids(&seen);
        assert!(children.iter().all(|&pid| alive(pid)));
        let stopped_at = Instant::now();
        assert!(stop("stop-run"));
        let outcome = tokio::time::timeout(Duration::from_secs(10), run)
            .await
            .expect("the run ended within 10 s of Stop")
            .unwrap();
        assert!(stopped_at.elapsed() < Duration::from_secs(5));
        assert_eq!(outcome.state, CommandState::Stopped, "{outcome:?}");
        assert!(
            children.iter().all(|&pid| !alive(pid)),
            "a child outlived Stop"
        );
        // The run is gone: nothing more to stop.
        assert!(!stop("stop-run"));
    }

    #[tokio::test]
    async fn ordinary_commands_work_and_reach_bash_unchanged() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        std::fs::write(dirs.folder.join("x.txt"), "x").unwrap();
        let python = if cfg!(windows) { "python" } else { "python3" };
        for command in [
            format!("ls | grep x && {python} -c 'import sys; print(sys.version_info[0])'"),
            "git init -q && git status".to_string(),
            "cargo --version".to_string(),
            // No credential helper, whatever the system's git settings name
            // (Git for Windows: the Credential Manager; macOS: the keychain).
            "test -z \"$(git config --get credential.helper)\"".to_string(),
        ] {
            let (control, _started, _output) = run_control("usual-run");
            let outcome = run_contained(
                spec_in(&dirs.folder, &dirs.scratch, &command, 120, 4096),
                shell(),
                control,
            )
            .await;
            assert_eq!(outcome.state, CommandState::Done, "{command}: {outcome:?}");
            assert_eq!(outcome.exit_code, Some(0), "{command}: {outcome:?}");
        }
        // Quotes, backslashes, `$`, `!`, `%`, globs, non-ASCII and a line
        // break reach bash byte for byte.
        let hostile = "a \"b\" 'c' \\d $HOME !x %PATH% ls* é✓ C:\\x\\y\nsecond line";
        let command = format!("cat <<'SHODH_END'\n{hostile}\nSHODH_END");
        let (control, _started, _output) = run_control("quote-run");
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, &command, 30, 1024),
            shell(),
            control,
        )
        .await;
        assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
        assert_eq!(outcome.output, format!("{hostile}\n"));
        // A command starting like a drive reaches bash too.
        let (control, _started, _output) = run_control("drive-run");
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, "c:; echo after", 30, 1024),
            shell(),
            control,
        )
        .await;
        assert!(outcome.output.contains("after"), "{outcome:?}");
    }

    // ── The sandbox (macOS and Linux) ──────────────────────────────────────

    #[cfg(target_os = "macos")]
    use std::ffi::OsStr;

    /// A folder in the user's real home, removed afterwards: what the
    /// sandbox keeps commands out of.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn in_home() -> tempfile::TempDir {
        let home = dirs::home_dir().expect("the test needs a home folder");
        tempfile::Builder::new()
            .prefix(".shodh-sandbox-test-")
            .tempdir_in(home)
            .unwrap()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn canary() -> String {
        format!("canary{}", uuid::Uuid::new_v4().simple())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn the_sandbox_keeps_reads_and_changes_to_the_project_and_scratch_folders() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let private = in_home();
        let secret = canary();
        // A file of the user's home, one of Shodh's data and one of another
        // conversation's scratch folder.
        let home_file = private.path().join("notes.txt");
        let data_file = dirs.data.join("audit.db");
        let other_scratch = scratch_dir(&dirs.data, "another-conversation").join("notes.txt");
        for file in [&home_file, &data_file, &other_scratch] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, &secret).unwrap();
        }
        let reads = format!(
            "for f in {} {} {}; do if cat \"$f\"; then echo; echo \"read $f\"; else echo \"denied $f\"; fi; done",
            sh(&home_file),
            sh(&data_file),
            sh(&other_scratch)
        );
        // Control: outside the sandbox, the same reads succeed.
        let direct = std::process::Command::new("/bin/bash")
            .arg("-c")
            .arg(&reads)
            .output()
            .unwrap();
        let direct = String::from_utf8_lossy(&direct.stdout).into_owned();
        for file in [&home_file, &data_file, &other_scratch] {
            assert!(
                direct.contains(&format!("read {}", file.display())),
                "control: {direct}"
            );
        }

        let outside = dirs.dir.path().join("outside.txt");
        let home_write = private.path().join("written.txt");
        let command = format!(
            "{reads}; echo p > project.txt && echo s > \"$HOME/scratch.txt\" && echo 'changes ok'; \
             touch {} && echo 'changed outside'; touch {} && echo 'changed the home'; true",
            sh(&outside),
            sh(&home_write)
        );
        let (control, _started, _output) = run_control("sandbox-files-run");
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, &command, 60, 1024),
            shell(),
            control,
        )
        .await;
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
        assert!(!outcome.output.contains(&secret), "{}", outcome.output);
        for file in [&home_file, &data_file, &other_scratch] {
            assert!(
                outcome
                    .output
                    .contains(&format!("denied {}", file.display())),
                "{}",
                outcome.output
            );
        }
        // The project and the scratch folder change; nothing else does.
        assert!(outcome.output.contains("changes ok"), "{}", outcome.output);
        assert!(dirs.folder.join("project.txt").is_file());
        assert!(dirs.scratch.join("scratch.txt").is_file());
        assert!(
            !outcome.output.contains("changed outside"),
            "{}",
            outcome.output
        );
        assert!(
            !outcome.output.contains("changed the home"),
            "{}",
            outcome.output
        );
        assert!(!outside.exists());
        assert!(!home_write.exists());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn the_sandbox_blocks_outbound_connections() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let connect = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");
        let accepted = |within: Duration| {
            let until = Instant::now() + within;
            loop {
                match listener.accept() {
                    Ok(_) => return true,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= until {
                            return false;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(e) => panic!("accept failed: {e}"),
                }
            }
        };
        // Control: outside the sandbox, the same command connects.
        let direct = std::process::Command::new("/bin/bash")
            .arg("-c")
            .arg(&connect)
            .output()
            .unwrap();
        assert!(direct.status.success(), "{direct:?}");
        assert!(String::from_utf8_lossy(&direct.stdout).contains("connected"));
        assert!(accepted(Duration::from_secs(5)), "the control's connection");

        let (control, _started, _output) = run_control("sandbox-network-run");
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, &connect, 30, 1024),
            shell(),
            control,
        )
        .await;
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert_ne!(outcome.exit_code, Some(0), "{outcome:?}");
        assert!(!outcome.output.contains("connected"), "{}", outcome.output);
        assert!(
            !accepted(Duration::from_millis(500)),
            "a connection arrived"
        );
        // The result says why, in plain words.
        let note = outcome.note.clone().unwrap_or_default();
        assert!(note.contains("Network is blocked for commands"), "{note}");
    }

    /// An install the user approved in Creator mode gets the network: it
    /// connects over IP, yet never reaches a local service's Unix socket (an
    /// SSH agent, Docker).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_approved_install_connects_over_ip_but_never_to_a_unix_socket() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let connect = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");
        let mut spec = spec_in(&dirs.folder, &dirs.scratch, &connect, 30, 1024);
        spec.network = true;
        let (control, _started, _output) = run_control("sandbox-network-on");
        let outcome = run_contained(spec, shell(), control).await;
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
        assert!(outcome.output.contains("connected"), "{}", outcome.output);

        // A Unix socket outside the project, as an SSH agent's is: the same
        // command connects outside the sandbox, never inside it.
        let socket_dir = tempfile::tempdir().unwrap();
        let socket = socket_dir.path().join("agent.sock");
        let unix = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        unix.set_nonblocking(true).unwrap();
        // Connect and exit at once (nc would wait for the listener to close).
        let reach = format!(
            "/usr/bin/perl -MIO::Socket::UNIX -e 'IO::Socket::UNIX->new(Peer => $ARGV[0]) or exit 1' {} && echo reached",
            socket.display()
        );
        let direct = std::process::Command::new("/bin/bash")
            .arg("-c")
            .arg(&reach)
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&direct.stdout).contains("reached"),
            "the control's connection: {direct:?}"
        );
        while unix.accept().is_ok() {}
        let mut spec = spec_in(&dirs.folder, &dirs.scratch, &reach, 30, 1024);
        spec.network = true;
        let (control, _started, _output) = run_control("sandbox-network-socket");
        let outcome = run_contained(spec, shell(), control).await;
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert!(!outcome.output.contains("reached"), "{}", outcome.output);
        assert!(
            unix.accept().is_err(),
            "a connection reached the Unix socket"
        );
    }

    /// Runs `/usr/bin/security` outside the sandbox.
    #[cfg(target_os = "macos")]
    fn security(args: &[&OsStr]) -> std::process::Output {
        std::process::Command::new("/usr/bin/security")
            .args(args)
            .output()
            .unwrap()
    }

    /// A test keychain, deleted when dropped.
    #[cfg(target_os = "macos")]
    struct TestKeychain(PathBuf);

    #[cfg(target_os = "macos")]
    impl Drop for TestKeychain {
        fn drop(&mut self) {
            let _ = security(&[OsStr::new("delete-keychain"), self.0.as_os_str()]);
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_sandbox_cannot_read_a_keychain_item() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        // In the project folder, whose files the command may read: what
        // keeps the item from it is the denied security services.
        let path = dirs.folder.join("shodh-test.keychain-db");
        let service = format!("shodh-sandbox-test-{}", uuid::Uuid::new_v4().simple());
        let secret = canary();
        // Creating a keychain adds it to the user's search list: the list is
        // put back as it was at once.
        let listed = security(&[
            OsStr::new("list-keychains"),
            OsStr::new("-d"),
            OsStr::new("user"),
        ]);
        assert!(listed.status.success(), "{listed:?}");
        let search: Vec<String> = String::from_utf8_lossy(&listed.stdout)
            .lines()
            .map(|line| line.trim().trim_matches('"').to_string())
            .filter(|line| !line.is_empty())
            .collect();
        let created = security(&[
            OsStr::new("create-keychain"),
            OsStr::new("-p"),
            OsStr::new("shodh-test"),
            path.as_os_str(),
        ]);
        let keychain = TestKeychain(path.clone());
        assert!(created.status.success(), "{created:?}");
        let mut restore: Vec<&OsStr> = vec![
            OsStr::new("list-keychains"),
            OsStr::new("-d"),
            OsStr::new("user"),
            OsStr::new("-s"),
        ];
        restore.extend(search.iter().map(|entry| OsStr::new(entry.as_str())));
        let restored = security(&restore);
        assert!(restored.status.success(), "{restored:?}");
        let added = security(&[
            OsStr::new("add-generic-password"),
            OsStr::new("-a"),
            OsStr::new("shodh"),
            OsStr::new("-s"),
            OsStr::new(&service),
            OsStr::new("-w"),
            OsStr::new(&secret),
            path.as_os_str(),
        ]);
        assert!(added.status.success(), "{added:?}");
        // Control: outside the sandbox, the item is read.
        let direct = security(&[
            OsStr::new("find-generic-password"),
            OsStr::new("-s"),
            OsStr::new(&service),
            OsStr::new("-w"),
            path.as_os_str(),
        ]);
        assert!(direct.status.success(), "{direct:?}");
        assert_eq!(String::from_utf8_lossy(&direct.stdout).trim(), secret);

        let command = format!(
            "/usr/bin/security find-generic-password -s {service} -w {}",
            sh(&path)
        );
        let (control, _started, _output) = run_control("sandbox-keychain-run");
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, &command, 60, 1024),
            shell(),
            control,
        )
        .await;
        drop(keychain);
        assert_eq!(outcome.state, CommandState::Done, "{outcome:?}");
        assert_ne!(outcome.exit_code, Some(0), "{outcome:?}");
        assert!(!outcome.output.contains(&secret), "{}", outcome.output);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn without_the_sandbox_the_command_is_refused_and_nothing_runs() {
        use std::os::unix::fs::PermissionsExt;

        use super::super::mac::Boundary;
        use super::super::seatbelt;

        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let ran = dirs.folder.join("ran.txt");
        let spec = || spec_in(&dirs.folder, &dirs.scratch, "echo ran > ran.txt", 30, 1024);

        // No sandbox-exec.
        let missing = Boundary {
            sandbox_exec: dirs.dir.path().join("no-sandbox-exec"),
        };
        let (control, started, _output) = run_control("sandbox-missing-run");
        let outcome = run_bounded(spec(), shell(), missing, control).await;
        assert_eq!(outcome.state, CommandState::Refused, "{outcome:?}");
        let note = outcome.note.clone().unwrap_or_default();
        assert!(note.contains("was not found"), "{note}");
        assert_eq!(started.load(Ordering::SeqCst), 0);
        assert!(!ran.exists());

        // A sandbox-exec that rejects the profile.
        let rejecting = dirs.dir.path().join("sandbox-exec");
        std::fs::write(
            &rejecting,
            "#!/bin/sh\necho 'sandbox-exec: profile rejected' >&2\nexit 65\n",
        )
        .unwrap();
        std::fs::set_permissions(&rejecting, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (control, started, _output) = run_control("sandbox-rejected-run");
        let outcome = run_bounded(
            spec(),
            shell(),
            Boundary {
                sandbox_exec: rejecting,
            },
            control,
        )
        .await;
        assert_eq!(outcome.state, CommandState::Refused, "{outcome:?}");
        let note = outcome.note.clone().unwrap_or_default();
        assert!(note.contains("rejected"), "{note}");
        assert_eq!(started.load(Ordering::SeqCst), 0);
        assert!(!ran.exists());

        // The system's sandbox-exec rejects a profile it cannot read.
        let broken = seatbelt::Profile {
            text: "(version 1)\n(allow no-such-operation)\n".to_string(),
            params: Vec::new(),
        };
        let refused = seatbelt::check(Path::new(seatbelt::SANDBOX_EXEC), &broken).unwrap_err();
        assert!(refused.contains("rejected"), "{refused}");

        // Control: with the system's sandbox, the same command runs.
        let (control, started, _output) = run_control("sandbox-control-run");
        let outcome = run_bounded(spec(), shell(), Boundary::system(), control).await;
        assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert!(ran.is_file());
    }

    // ── Linux's sandbox ────────────────────────────────────────────────────

    /// `command`'s output and exit through the runner, on Linux.
    #[cfg(target_os = "linux")]
    async fn sandboxed(dirs: &Folders, id: &str, command: &str) -> CommandOutcome {
        let (control, _started, _output) = run_control(id);
        let outcome = run_contained(
            spec_in(&dirs.folder, &dirs.scratch, command, 60, 1024),
            shell(),
            control,
        )
        .await;
        assert_eq!(outcome.state, CommandState::Done, "{command}: {outcome:?}");
        outcome
    }

    /// `command`'s output in the same shell, outside the runner.
    #[cfg(target_os = "linux")]
    fn direct(command: &str) -> String {
        let ran = std::process::Command::new("/bin/bash")
            .arg("-c")
            .arg(command)
            .output()
            .unwrap();
        String::from_utf8_lossy(&ran.stdout).into_owned()
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_command_starts_under_every_rule_and_limit() {
        use super::super::linux::TASK_BACKSTOP;

        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        // A file Shodh has open without close-on-exec: no command gets it.
        let open = std::fs::File::open("/etc/hostname").unwrap();
        // Under a number the shell gives none of its own: listing the folder below opens it
        // as 3, which is this file's number too when the other tests leave 3 free.
        let descriptor =
            unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&open), libc::F_DUPFD, 500) };
        assert!(descriptor >= 500, "a copy, which is inheritable");
        let _copy =
            unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(descriptor) };
        let outcome = sandboxed(
            &dirs,
            "sandbox-rules-run",
            "grep -E '^(NoNewPrivs|Seccomp):' /proc/self/status; echo \"tasks $(ulimit -u)\"; \
             echo \"nice $(nice)\"; echo \"open $(cd /proc/$$/fd && echo *)\"",
        )
        .await;
        let line = |name: &str| {
            outcome
                .output
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .map(|value| value.trim().to_string())
                .unwrap_or_else(|| panic!("no {name}: {outcome:?}"))
        };
        assert_eq!(line("NoNewPrivs:"), "1");
        assert_eq!(line("Seccomp:"), "2");
        assert_eq!(line("nice "), "10");
        let tasks: u64 = line("tasks ").parse().unwrap();
        assert!(
            (TASK_BACKSTOP..TASK_BACKSTOP + 20_000).contains(&tasks),
            "{tasks}"
        );
        let descriptors = line("open ");
        assert!(
            !descriptors
                .split_whitespace()
                .any(|open| open == descriptor.to_string()),
            "{descriptors} has {descriptor}"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn no_command_reaches_a_service_without_the_network() {
        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let sockets = tempfile::tempdir().unwrap();
        let stream_at = sockets.path().join("stream.sock");
        let stream = std::os::unix::net::UnixListener::bind(&stream_at).unwrap();
        stream.set_nonblocking(true).unwrap();
        let datagram_at = sockets.path().join("datagram.sock");
        let datagram = std::os::unix::net::UnixDatagram::bind(&datagram_at).unwrap();
        datagram.set_nonblocking(true).unwrap();
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_nonblocking(true).unwrap();
        let port = udp.local_addr().unwrap().port();
        // Each prints its name when what it tried worked. The pair is made
        // connected, then pointed at the service's socket.
        let script = format!(
            "import socket\n\
             def attempt(name, what):\n\
             \x20   try:\n\
             \x20       what()\n\
             \x20       print('reached', name)\n\
             \x20   except OSError as e:\n\
             \x20       print('refused', name, e.errno)\n\
             attempt('stream', lambda: socket.socket(socket.AF_UNIX).connect({stream:?}))\n\
             attempt('datagram', lambda: socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM).sendto(b'x', {datagram:?}))\n\
             attempt('pair', lambda: socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)[0].sendto(b'x', {datagram:?}))\n\
             attempt('udp', lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('127.0.0.1', {port})))\n\
             attempt('listen', lambda: socket.create_server(('127.0.0.1', 0)))\n\
             attempt('own pair', lambda: socket.socketpair())\n",
            stream = stream_at.display().to_string(),
            datagram = datagram_at.display().to_string(),
        );
        std::fs::write(dirs.folder.join("reach.py"), script).unwrap();
        let names = ["stream", "datagram", "pair", "udp", "listen"];
        let control = direct(&format!("cd {} && python3 reach.py", sh(&dirs.folder)));
        for name in names {
            assert!(
                control.contains(&format!("reached {name}\n")),
                "control: {control}"
            );
        }
        while stream.accept().is_ok() {}
        let mut buffer = [0u8; 8];
        while datagram.recv(&mut buffer).is_ok() {}
        while udp.recv(&mut buffer).is_ok() {}

        let outcome = sandboxed(&dirs, "sandbox-sockets-run", "python3 reach.py").await;
        for name in names {
            assert!(
                outcome
                    .output
                    .contains(&format!("refused {name} {}", libc::EPERM)),
                "{outcome:?}"
            );
        }
        // Programs still talk to their own children.
        assert!(outcome.output.contains("reached own pair"), "{outcome:?}");
        assert!(stream.accept().is_err(), "a connection arrived");
        assert!(datagram.recv(&mut buffer).is_err(), "a datagram arrived");
        assert!(udp.recv(&mut buffer).is_err(), "a packet arrived");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn no_command_reads_or_signals_shodhs_own_process() {
        use super::super::landlock::{abi, SIGNALS_ABI};

        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let me = std::process::id();
        let reads = format!(
            "for f in environ maps root/etc/hostname; do \
             if head -c1 /proc/{me}/$f >/dev/null 2>&1; then echo \"read $f\"; \
             else echo \"denied $f\"; fi; done; \
             if ls /proc/{me}/cwd/ >/dev/null 2>&1; then echo read cwd/; else echo denied cwd/; fi"
        );
        let control = direct(&reads);
        let outcome = sandboxed(&dirs, "sandbox-proc-run", &reads).await;
        for file in ["environ", "maps", "cwd/", "root/etc/hostname"] {
            assert!(control.contains(&format!("read {file}\n")), "{control}");
            assert!(
                outcome.output.contains(&format!("denied {file}\n")),
                "{outcome:?}"
            );
        }
        // Signals, from the Linux that can keep them in.
        let signal = format!("kill -0 {me} && echo signalled; true");
        assert!(direct(&signal).contains("signalled"));
        let outcome = sandboxed(&dirs, "sandbox-signal-run", &signal).await;
        let kept_in = abi().is_some_and(|abi| abi >= SIGNALS_ABI);
        assert_eq!(
            outcome.output.contains("signalled"),
            !kept_in,
            "{outcome:?}"
        );
    }

    /// The rules of a policy over a home of the test's own, with credentials
    /// in every place the policy names, as on macOS
    /// (`the_real_profile_keeps_credentials_closed_wherever_they_are`).
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_real_rules_keep_credentials_closed_wherever_they_are() {
        use std::os::unix::process::CommandExt;

        use super::super::linux::{Boundary, Prepared};
        use super::super::policy::{resolved, PolicyInputs, SandboxPolicy};

        let _one = ONE_AT_A_TIME.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let root = resolved(dir.path());
        let home = root.join("home");
        let data = home.join(".local").join("share").join("shodh-test");
        let scratch = scratch_dir(&data, "conv");
        std::fs::create_dir_all(&scratch).unwrap();
        let cargo = home.join(".cargo");
        let project = home.join("code").join("project");
        std::fs::create_dir_all(&project).unwrap();
        let secret = canary();
        let elsewhere = root.join("elsewhere").join("aws");
        let closed = [
            home.join(".ssh").join("id_ed25519"),
            home.join("notes.txt"),
            home.join("code").join("another").join("notes.txt"),
            home.join(".local")
                .join("share")
                .join("keyrings")
                .join("login.keyring"),
            cargo.join("credentials.toml"),
            data.join("audit.db"),
            scratch_dir(&data, "another").join("notes.txt"),
            elsewhere.join("credentials"),
        ];
        for file in &closed {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, &secret).unwrap();
        }
        std::os::unix::fs::symlink(&elsewhere, home.join(".aws")).unwrap();
        // A way around by name: a link in the project to a closed file.
        std::os::unix::fs::symlink(&closed[0], project.join("key")).unwrap();
        let tool = cargo.join("bin").join("tool");
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        std::fs::write(&tool, "tool-ok").unwrap();
        let beside = root.join("beside.txt");
        std::fs::write(&beside, "beside-ok").unwrap();

        let path = format!("{}:/usr/bin:/bin", cargo.join("bin").display());
        let env = vec![
            ("CARGO_HOME".to_string(), cargo.display().to_string()),
            ("PATH".to_string(), path),
        ];
        let policy = |folder: &Path| {
            SandboxPolicy::for_command(PolicyInputs {
                folder,
                scratch: &scratch,
                data_dir: &data,
                home: Some(&home),
                env: &env,
                tools: &[],
            })
            .unwrap()
        };
        let mut script = String::new();
        for file in closed.iter().chain([&project.join("key")]) {
            let file = sh(file);
            script.push_str(&format!(
                "if cat {file} >/dev/null 2>&1; then echo read {file}; else echo denied {file}; fi\n"
            ));
        }
        let direct = direct(&script);
        assert!(!direct.contains("denied"), "control: {direct}");
        script.push_str(&format!(
            "cat {tool}; echo; cat {beside}; echo\n\
             echo after > made.txt && mkdir -p a b && mv made.txt a/ && mv a/made.txt b/ && echo project changed\n\
             echo x > {beside} && echo beside changed\n\
             : > {tool} && echo tool emptied\n\
             ln {key} linked && echo key linked\n\
             mv {project} {project}-moved && echo project moved\n\
             ls {home} >/dev/null 2>&1 && echo home listed\n\
             true\n",
            tool = sh(&tool),
            beside = sh(&beside),
            key = sh(&closed[0]),
            project = sh(&project),
            home = sh(&home),
        ));
        let rules = Prepared::new(&policy(&project), &Boundary::system()).unwrap();
        let mut command = std::process::Command::new("/bin/bash");
        command
            .arg("-c")
            .arg(&script)
            .current_dir(&project)
            .env_clear();
        // SAFETY: `enter` makes only system calls.
        unsafe {
            command.pre_exec(move || rules.enter());
        }
        let ran = command.output().unwrap();
        let out = String::from_utf8_lossy(&ran.stdout).into_owned();
        assert!(ran.status.success(), "{ran:?}");
        assert!(!out.contains("read "), "{out}");
        for file in &closed {
            assert!(out.contains(&format!("denied {}", file.display())), "{out}");
        }
        for expected in ["tool-ok", "beside-ok", "project changed"] {
            assert!(out.contains(expected), "{expected}: {out}");
        }
        for refused in [
            "beside changed",
            "tool emptied",
            "key linked",
            "project moved",
            "home listed",
        ] {
            assert!(!out.contains(refused), "{refused}: {out}");
        }
        assert_eq!(std::fs::read_to_string(&beside).unwrap(), "beside-ok");
        assert_eq!(std::fs::read_to_string(&tool).unwrap(), "tool-ok");

        // Landlock cannot close a folder inside an open one: a code folder
        // that holds credentials is refused.
        let config = home.join(".config");
        std::fs::create_dir_all(config.join("gh")).unwrap();
        let refused = Prepared::new(&policy(&config), &Boundary::system()).unwrap_err();
        assert!(refused.contains("holds credentials"), "{refused}");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn without_a_kernel_sandbox_the_command_is_refused_and_nothing_runs() {
        use super::super::linux::Boundary;

        let _one = ONE_AT_A_TIME.lock().await;
        let dirs = folders();
        let spec = || spec_in(&dirs.folder, &dirs.scratch, "echo ran > ran.txt", 30, 1024);
        for landlock in [None, Some(2)] {
            let (control, started, _output) = run_control("sandbox-missing-run");
            let outcome = run_bounded(spec(), shell(), Boundary { landlock }, control).await;
            assert_eq!(outcome.state, CommandState::Refused, "{outcome:?}");
            let note = outcome.note.clone().unwrap_or_default();
            assert!(note.contains("Linux 6.2 or newer"), "{note}");
            assert_eq!(started.load(Ordering::SeqCst), 0);
            assert!(!dirs.folder.join("ran.txt").exists());
        }
        // Control: with the system's, the same command runs.
        let (control, started, _output) = run_control("sandbox-control-run");
        let outcome = run_bounded(spec(), shell(), Boundary::system(), control).await;
        assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert!(dirs.folder.join("ran.txt").is_file());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn everyday_commands_work_in_the_sandbox_in_a_project_in_the_home() {
        let _one = ONE_AT_A_TIME.lock().await;
        // In the home, as most projects are: the folders above the project
        // are hidden but for their metadata.
        let dirs = folders_in(in_home());
        for command in [
            "printf 'alpha\\nbeta\\n' > a.txt && cat a.txt | grep beta | wc -l | grep -q 1",
            "mkdir -p sub && echo needle > sub/b.txt && grep -r needle . | grep -q sub/b.txt",
            "sed -i.bak 's/alpha/gamma/' a.txt && rm a.txt.bak && grep -q gamma a.txt",
            "find . -name '*.txt' -print0 | xargs -0 cat | grep -q needle",
            "git init -q && git add a.txt && git -c user.name=Shodh -c user.email=shodh@example.invalid \
             commit -q -m first && echo more >> a.txt && git status --short | grep -q a.txt && \
             git diff | grep -q more",
            "python3 -c 'import sys; print(sys.version_info[0])'",
            "cargo --version",
        ] {
            let (control, _started, _output) = run_control("sandbox-everyday-run");
            let outcome = run_contained(
                spec_in(&dirs.folder, &dirs.scratch, command, 120, 4096),
                shell(),
                control,
            )
            .await;
            assert_eq!(outcome.state, CommandState::Done, "{command}: {outcome:?}");
            assert_eq!(outcome.exit_code, Some(0), "{command}: {outcome:?}");
        }
    }
}

#[test]
fn path_entries_a_project_could_stand_in_for_are_dropped() {
    let folder = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let sep = PATH_SEPARATOR;
    let keep = outside.path().display().to_string();
    let path = [
        String::new(),
        ".".to_string(),
        "node_modules/.bin".to_string(),
        "bin".to_string(),
        folder.path().display().to_string(),
        folder
            .path()
            .join("node_modules")
            .join(".bin")
            .display()
            .to_string(),
        scratch.path().join("bin").display().to_string(),
        keep.clone(),
        "  ".to_string(),
    ]
    .join(&sep.to_string());
    assert_eq!(
        sanitized_path(&path, folder.path(), scratch.path(), sep),
        keep
    );
    // A PATH that ends with its separator (an empty last entry) loses it.
    assert_eq!(
        sanitized_path(&format!("{keep}{sep}"), folder.path(), scratch.path(), sep),
        keep
    );
}

#[test]
fn an_auto_run_home_starts_empty() {
    let scratch = tempfile::tempdir().unwrap();
    let home = fresh_scratch(scratch.path()).unwrap();
    assert_eq!(home, scratch.path().join(AUTO_RUN_HOME));
    std::fs::create_dir_all(home.join(".config")).unwrap();
    std::fs::write(home.join(".npmrc"), "script-shell=evil").unwrap();
    std::fs::write(scratch.path().join("kept.txt"), "x").unwrap();
    let again = fresh_scratch(scratch.path()).unwrap();
    assert!(!again.exists(), "what an earlier command left is gone");
    assert!(
        scratch.path().join("kept.txt").exists(),
        "the conversation's own home is kept"
    );
}

#[test]
fn auto_runs_are_offline_where_tools_allow() {
    let names: Vec<&str> = OFFLINE_ENV.iter().map(|(name, _)| *name).collect();
    for name in [
        "CARGO_NET_OFFLINE",
        "RUSTUP_AUTO_INSTALL",
        "npm_config_offline",
        "GOPROXY",
        "GOTOOLCHAIN",
        "PIP_NO_INDEX",
    ] {
        assert!(names.contains(&name), "{name}");
    }
}
