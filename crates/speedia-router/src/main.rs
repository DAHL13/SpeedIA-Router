//! Unified `speedia-router` CLI and daemon entrypoint.
//!
//! Stage 0–3 exposes `--version`, `info`, `pair listen`, `pair join`, `peers list`,
//! `peers revoke`, `doctor`, `discover`, `worker`, `serve`, `agents`, and `status` with strict
//! private-LAN enforcement, loopback-only local engine connectors and OpenAI API, virtual-adapter
//! filtering, and fail-closed peer/agent storage.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod cli;
mod embedded_ui;

use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches};

pub use cli::{APP_VERSION, formatted_version};
use cli::{
    AgentsCommands, Cli, Commands, PairCommands, PeersCommands, agents, bench, info_status,
    interactive, pair, peers, resolve_paths, serve, version_banner,
};

fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let matches = Cli::command().version(version_banner()).get_matches();
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("{err}");
            interactive::pause_if_owned_windows_console(None);
            return ExitCode::from(2);
        }
    };

    let lang_override: Option<interactive::Lang> = cli.lang.map(Into::into);

    let paths = match resolve_paths(cli.data_dir.as_ref()) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("error: {msg}");
            interactive::pause_if_owned_windows_console(lang_override);
            return ExitCode::FAILURE;
        }
    };

    let command = match cli.command {
        Some(cmd) => cmd,
        None => {
            if interactive::is_interactive_tty() {
                Commands::Menu
            } else {
                let mut cmd = Cli::command().version(version_banner());
                eprintln!("{}", cmd.render_help());
                return ExitCode::from(2);
            }
        }
    };

    let result = match command {
        Commands::Menu => {
            if !interactive::is_interactive_tty() {
                Err(
                    "interactive menu requires an interactive TTY terminal (use subcommands such as `serve`, `pair`, `doctor`, or `status` in non-interactive scripts)"
                        .to_owned(),
                )
            } else {
                interactive::run_interactive(&paths, lang_override)
            }
        }
        Commands::Info { json } => info_status::run_info(&paths, json),
        Commands::Pair { command } => match command {
            PairCommands::Listen {
                bind,
                advertise,
                name,
                role,
                interface,
                no_mdns,
            } => pair::run_pair_listen(
                &paths,
                bind,
                advertise,
                name,
                role.into(),
                interface,
                no_mdns,
            ),
            PairCommands::Join {
                target,
                token,
                name,
                role,
            } => pair::run_pair_join(&paths, target, token, name, role.into()),
        },
        Commands::Peers { command } => match command {
            PeersCommands::List { json } => peers::run_peers_list(&paths, json),
            PeersCommands::Revoke { node_id, json } => {
                peers::run_peers_revoke(&paths, &node_id, json)
            }
        },
        Commands::Doctor {
            peer,
            llama_port,
            ollama_port,
            interface,
            no_mdns,
            desktop_dir,
            json,
        } => info_status::run_doctor_cmd(
            &paths,
            info_status::DoctorCliArgs {
                peer,
                llama_port,
                ollama_port,
                interface,
                no_mdns,
                desktop_dir,
                json,
            },
        ),
        Commands::Discover {
            timeout,
            interface,
            no_mdns,
            json,
        } => info_status::run_discover(timeout, interface, no_mdns, json),
        Commands::Worker {
            bind,
            name,
            llama_port,
            ollama_port,
            interface,
            no_mdns,
            desktop_dir,
        } => serve::run_worker(
            &paths,
            serve::WorkerCliArgs {
                bind,
                name,
                llama_port,
                ollama_port,
                interface,
                no_mdns,
                desktop_dir,
                parent_stdin_watchdog: false,
            },
        ),
        Commands::Serve {
            mode,
            openai_port,
            web_panel_port,
            bind,
            name,
            preset,
            preferred_node,
            allow_no_agent_key,
            llama_port,
            ollama_port,
            interface,
            no_mdns,
            desktop_dir,
            no_ui,
            open_panel,
            parent_stdin_watchdog,
        } => serve::run_serve(
            &paths,
            serve::ServeCliArgs {
                mode: mode.map(Into::into),
                openai_port,
                web_panel_port,
                bind,
                name,
                preset: preset.map(Into::into),
                preferred_node,
                allow_no_agent_key,
                llama_port,
                ollama_port,
                interface,
                no_mdns,
                desktop_dir,
                no_ui,
                open_panel,
                parent_stdin_watchdog,
            },
        ),
        Commands::Pause { node, json } => info_status::run_pause_resume(&paths, node, true, json),
        Commands::Resume { node, json } => info_status::run_pause_resume(&paths, node, false, json),
        Commands::Agents { command } => match command {
            AgentsCommands::Create {
                id,
                label,
                pinned_model,
                max_tokens,
                json,
            } => agents::run_agents_create(&paths, &id, label, pinned_model, max_tokens, json),
            AgentsCommands::List { json } => agents::run_agents_list(&paths, json),
            AgentsCommands::Rename {
                id,
                new_label,
                json,
            } => agents::run_agents_rename(&paths, &id, &new_label, json),
            AgentsCommands::Revoke { id, json } => agents::run_agents_revoke(&paths, &id, json),
            AgentsCommands::Delete { id, json } => agents::run_agents_delete(&paths, &id, json),
        },
        Commands::BenchNet { node, json } => bench::run_bench_net(&paths, node, json),
        Commands::Status {
            metrics,
            watch,
            interval,
            count,
            json,
        } => info_status::run_status(&paths, metrics, json, watch, interval, count),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            interactive::pause_if_owned_windows_console(lang_override);
            ExitCode::FAILURE
        }
    }
}
