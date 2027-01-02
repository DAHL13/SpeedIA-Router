use super::*;

#[test]
fn version_banner_includes_app_and_network_versions() {
    let banner = formatted_version();
    assert!(banner.contains(APP_VERSION));
    assert!(banner.contains(NETWORK_VERSION));
}

#[test]
fn cli_parses_interactive_defaults_menu_and_lang_flag() {
    let bare = Cli::try_parse_from(["speedia-router"]).expect("bare invocation parses");
    assert!(bare.command.is_none());
    assert!(bare.lang.is_none());

    let bare_es = Cli::try_parse_from(["speedia-router", "--lang", "es"])
        .expect("bare invocation with --lang es parses");
    assert!(bare_es.command.is_none());
    assert!(matches!(bare_es.lang, Some(CliLang::Es)));

    let menu_en = Cli::try_parse_from(["speedia-router", "menu", "--lang", "en"])
        .expect("menu subcommand with --lang en parses");
    assert!(matches!(menu_en.command, Some(Commands::Menu)));
    assert!(matches!(menu_en.lang, Some(CliLang::En)));
}

#[test]
fn interactive_theme_and_i18n_cover_color_ascii_and_bilingual_labels() {
    use interactive::i18n::Lang;
    use interactive::theme::{Theme, Tone};
    use speedia_router_protocol::{NetVerdict, NodeRuntimeState, PeerStatus};

    assert_eq!(Lang::from_locale_tag("es-MX"), Lang::Es);
    assert_eq!(Lang::from_locale_tag("es_ES.UTF-8"), Lang::Es);
    assert_eq!(Lang::from_locale_tag("en-US"), Lang::En);
    assert_eq!(Lang::from_locale_tag("fr-FR"), Lang::En);
    assert_eq!(Lang::parse_override("ES"), Some(Lang::Es));
    assert_eq!(Lang::parse_override("en-GB"), Some(Lang::En));
    assert_eq!(Lang::parse_override("unknown"), None);
    assert_eq!(Lang::Es.toggle(), Lang::En);
    assert_eq!(Lang::En.toggle(), Lang::Es);

    // Ensure every enum label has non-empty ES and EN text.
    for lang in [Lang::Es, Lang::En] {
        assert!(!lang.mode_label(NodeMode::Worker).is_empty());
        assert!(!lang.mode_label(NodeMode::Coordinator).is_empty());
        assert!(!lang.mode_label(NodeMode::Both).is_empty());
        assert!(!lang.peer_status_label(PeerStatus::Active).is_empty());
        assert!(!lang.peer_status_label(PeerStatus::Paused).is_empty());
        assert!(!lang.peer_status_label(PeerStatus::Revoked).is_empty());
        assert!(!lang.runtime_state_label(NodeRuntimeState::Ready).is_empty());
        assert!(
            !lang
                .runtime_state_label(NodeRuntimeState::Paused)
                .is_empty()
        );
        assert!(!lang.preset_label(RoutingPreset::Balanced).is_empty());
        assert!(!lang.verdict_label(NetVerdict::Green).is_empty());
        assert!(!lang.verdict_label(NetVerdict::Yellow).is_empty());
        assert!(!lang.verdict_label(NetVerdict::Red).is_empty());
    }

    // Color Unicode Orbital-S logo produces 9 half-block lines with ANSI escapes.
    let color_theme = Theme {
        color: true,
        unicode: true,
    };
    let logo_color = color_theme.orbital_s_lines();
    assert_eq!(logo_color.len(), 9);
    assert!(
        logo_color
            .iter()
            .any(|l| l.contains('\u{2580}') || l.contains('\u{2588}'))
    );
    assert!(logo_color.iter().any(|l| l.contains("\x1b[")));

    // Plain ASCII / NO_COLOR theme emits zero ANSI escape bytes and open-right panels.
    let ascii = Theme::plain_ascii();
    let banner = ascii.render_banner(&[
        "SpeedIA Router CLI".to_owned(),
        "LAN: 192.168.1.42:4668".to_owned(),
    ]);
    assert!(
        !banner.contains("\x1b["),
        "NO_COLOR banner must emit zero ANSI escapes"
    );
    assert!(banner.contains("SpeedIA Router CLI"));

    let panel = ascii.render_panel(
        "Pair",
        &[
            ascii.badge(Tone::Ok, "Ready"),
            "  spdr-pair-v1:copyabletoken123".to_owned(),
        ],
    );
    assert!(!panel.contains("\x1b["));
    assert!(panel.contains("[OK] Ready"));
    assert!(
        panel
            .lines()
            .any(|l| l.ends_with("spdr-pair-v1:copyabletoken123")),
        "copyable token line must have no trailing right border character"
    );
}

#[test]
fn cli_parses_stage_1_and_stage_2_subcommands() {
    let parsed = Cli::try_parse_from([
        "speedia-router",
        "pair",
        "listen",
        "--no-mdns",
        "--interface",
        "Ethernet",
    ])
    .expect("parse pair listen");
    assert!(matches!(
        parsed.command,
        Some(Commands::Pair {
            command: PairCommands::Listen {
                no_mdns: true,
                interface: Some(_),
                ..
            }
        })
    ));

    let parsed = Cli::try_parse_from(["speedia-router", "pair", "join", "192.168.1.25:4668"])
        .expect("parse pair join <ip:port>");
    assert!(matches!(
        parsed.command,
        Some(Commands::Pair {
            command: PairCommands::Join {
                target: Some(_),
                token: None,
                ..
            }
        })
    ));

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "pair",
        "join",
        "--token",
        "spdr-pair-v1:abc",
    ])
    .expect("parse pair join --token");
    assert!(matches!(
        parsed.command,
        Some(Commands::Pair {
            command: PairCommands::Join {
                target: None,
                token: Some(_),
                ..
            }
        })
    ));

    let parsed =
        Cli::try_parse_from(["speedia-router", "peers", "list"]).expect("parse peers list");
    assert!(matches!(
        parsed.command,
        Some(Commands::Peers {
            command: PeersCommands::List { .. }
        })
    ));

    let parsed = Cli::try_parse_from(["speedia-router", "peers", "revoke", "abcd1234ef567890"])
        .expect("parse peers revoke");
    assert!(matches!(
        parsed.command,
        Some(Commands::Peers {
            command: PeersCommands::Revoke { .. }
        })
    ));

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "doctor",
        "--peer",
        "192.168.1.25:4668",
        "--no-mdns",
        "--json",
    ])
    .expect("parse doctor");
    assert!(matches!(
        parsed.command,
        Some(Commands::Doctor {
            peer: Some(_),
            no_mdns: true,
            json: true,
            ..
        })
    ));

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "discover",
        "--timeout",
        "3",
        "--no-mdns",
        "--json",
    ])
    .expect("parse discover");
    assert!(matches!(
        parsed.command,
        Some(Commands::Discover {
            timeout: 3,
            no_mdns: true,
            json: true,
            ..
        })
    ));

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "worker",
        "--llama-port",
        "8081",
        "--ollama-port",
        "11435",
        "--no-mdns",
    ])
    .expect("parse worker");
    assert!(matches!(
        parsed.command,
        Some(Commands::Worker {
            llama_port: Some(8081),
            ollama_port: Some(11435),
            no_mdns: true,
            ..
        })
    ));

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "serve",
        "--mode",
        "both",
        "--openai-port",
        "4667",
        "--preset",
        "fastest",
        "--no-mdns",
        "--no-ui",
    ])
    .expect("parse serve");
    assert!(matches!(
        parsed.command,
        Some(Commands::Serve {
            mode: Some(CliMode::Both),
            openai_port: Some(4667),
            preset: Some(CliPreset::Fastest),
            no_mdns: true,
            no_ui: true,
            open_panel: false,
            parent_stdin_watchdog: false,
            ..
        })
    ));

    let parsed_open = Cli::try_parse_from(["speedia-router", "serve", "--open-panel"])
        .expect("parse serve --open-panel");
    assert!(matches!(
        parsed_open.command,
        Some(Commands::Serve {
            no_ui: false,
            open_panel: true,
            ..
        })
    ));

    assert!(
        Cli::try_parse_from(["speedia-router", "serve", "--open-panel", "--no-ui"]).is_err(),
        "--open-panel must conflict with --no-ui"
    );
    assert!(
        Cli::try_parse_from(["speedia-router", "serve", "--no-ui", "--open-panel"]).is_err(),
        "--no-ui must conflict with --open-panel"
    );

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "agents",
        "create",
        "opencode",
        "--max-tokens",
        "1024",
        "--json",
    ])
    .expect("parse agents create");
    assert!(matches!(
        parsed.command,
        Some(Commands::Agents {
            command: AgentsCommands::Create {
                max_tokens: Some(1024),
                json: true,
                ..
            }
        })
    ));

    let parsed = Cli::try_parse_from(["speedia-router", "status", "--json"]).expect("parse status");
    assert!(matches!(
        parsed.command,
        Some(Commands::Status {
            metrics: false,
            watch: false,
            interval: 2,
            count: None,
            json: true
        })
    ));

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "status",
        "--metrics",
        "--watch",
        "--interval",
        "3",
        "--json",
    ])
    .expect("parse status --metrics --watch");
    assert!(matches!(
        parsed.command,
        Some(Commands::Status {
            metrics: true,
            watch: true,
            interval: 3,
            count: None,
            json: true
        })
    ));

    let parsed_pause =
        Cli::try_parse_from(["speedia-router", "pause", "--json"]).expect("parse pause");
    assert!(matches!(
        parsed_pause.command,
        Some(Commands::Pause {
            node: None,
            json: true
        })
    ));

    let parsed_resume = Cli::try_parse_from(["speedia-router", "resume", "--node", "worker01"])
        .expect("parse resume");
    assert!(matches!(
        parsed_resume.command,
        Some(Commands::Resume {
            node: Some(_),
            json: false
        })
    ));

    let parsed = Cli::try_parse_from([
        "speedia-router",
        "bench-net",
        "--node",
        "worker01",
        "--json",
    ])
    .expect("parse bench-net");
    assert!(matches!(
        parsed.command,
        Some(Commands::BenchNet {
            node: Some(_),
            json: true
        })
    ));
}
