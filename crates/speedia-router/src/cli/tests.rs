use super::*;

#[test]
fn version_banner_includes_app_and_network_versions() {
    let banner = formatted_version();
    assert!(banner.contains(APP_VERSION));
    assert!(banner.contains(NETWORK_VERSION));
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
        Commands::Pair {
            command: PairCommands::Listen {
                no_mdns: true,
                interface: Some(_),
                ..
            }
        }
    ));

    let parsed = Cli::try_parse_from(["speedia-router", "pair", "join", "192.168.1.25:4668"])
        .expect("parse pair join <ip:port>");
    assert!(matches!(
        parsed.command,
        Commands::Pair {
            command: PairCommands::Join {
                target: Some(_),
                token: None,
                ..
            }
        }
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
        Commands::Pair {
            command: PairCommands::Join {
                target: None,
                token: Some(_),
                ..
            }
        }
    ));

    let parsed =
        Cli::try_parse_from(["speedia-router", "peers", "list"]).expect("parse peers list");
    assert!(matches!(
        parsed.command,
        Commands::Peers {
            command: PeersCommands::List { .. }
        }
    ));

    let parsed = Cli::try_parse_from(["speedia-router", "peers", "revoke", "abcd1234ef567890"])
        .expect("parse peers revoke");
    assert!(matches!(
        parsed.command,
        Commands::Peers {
            command: PeersCommands::Revoke { .. }
        }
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
        Commands::Doctor {
            peer: Some(_),
            no_mdns: true,
            json: true,
            ..
        }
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
        Commands::Discover {
            timeout: 3,
            no_mdns: true,
            json: true,
            ..
        }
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
        Commands::Worker {
            llama_port: Some(8081),
            ollama_port: Some(11435),
            no_mdns: true,
            ..
        }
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
        Commands::Serve {
            mode: Some(CliMode::Both),
            openai_port: Some(4667),
            preset: Some(CliPreset::Fastest),
            no_mdns: true,
            no_ui: true,
            open_panel: false,
            parent_stdin_watchdog: false,
            ..
        }
    ));

    let parsed_open = Cli::try_parse_from(["speedia-router", "serve", "--open-panel"])
        .expect("parse serve --open-panel");
    assert!(matches!(
        parsed_open.command,
        Commands::Serve {
            no_ui: false,
            open_panel: true,
            ..
        }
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
        Commands::Agents {
            command: AgentsCommands::Create {
                max_tokens: Some(1024),
                json: true,
                ..
            }
        }
    ));

    let parsed = Cli::try_parse_from(["speedia-router", "status", "--json"]).expect("parse status");
    assert!(matches!(
        parsed.command,
        Commands::Status {
            metrics: false,
            watch: false,
            interval: 2,
            count: None,
            json: true
        }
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
        Commands::Status {
            metrics: true,
            watch: true,
            interval: 3,
            count: None,
            json: true
        }
    ));

    let parsed_pause =
        Cli::try_parse_from(["speedia-router", "pause", "--json"]).expect("parse pause");
    assert!(matches!(
        parsed_pause.command,
        Commands::Pause {
            node: None,
            json: true
        }
    ));

    let parsed_resume = Cli::try_parse_from(["speedia-router", "resume", "--node", "worker01"])
        .expect("parse resume");
    assert!(matches!(
        parsed_resume.command,
        Commands::Resume {
            node: Some(_),
            json: false
        }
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
        Commands::BenchNet {
            node: Some(_),
            json: true
        }
    ));
}
