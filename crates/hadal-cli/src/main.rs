use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use async_trait::async_trait;
use clap::{Parser, Subcommand};
use hadal_core::agent::{Agent, ApprovalDecision, ApprovalRequest, Approver, AutoApprover};
use hadal_core::config::{expand_tilde, BotConfig, Config, Paths};
use hadal_core::events::AgentEvent;
use hadal_core::model::Role;
use hadal_core::provider::ProviderRegistry;
use hadal_core::skills::SkillRegistry;
use hadal_core::tools::{default_registry, ToolCtx};
use hadal_gateway::{generate_pairing_code, new_state, serve};
use hadal_store::SqliteStore;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::broadcast;
use uuid::Uuid;

mod tui;

static TUI_APPROVAL_TX: std::sync::OnceLock<tokio::sync::mpsc::Sender<tui::ApprovalItem>> = std::sync::OnceLock::new();

#[derive(Parser)]
#[command(name = "hadal", version, about = "Hadal — a local-first autonomous agent")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
    /// Print more logs.
    #[arg(long, global = true)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Create ~/.hadal, config.toml and the workspace.
    Init,
    /// Run the gateway (HTTP + WebSocket + web app).
    Serve {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        /// Trust requests from loopback without a device token.
        #[arg(long)]
        trust_loopback: bool,
        /// Fixed pairing code (defaults to a random one printed at startup).
        #[arg(long, env = "HADAL_PAIRING_CODE")]
        pairing_code: Option<String>,
    },
    /// Interactive terminal chat against the local agent core.
    Chat {
        /// Run a single prompt and exit.
        #[arg(short, long)]
        query: Option<String>,
        /// Resume an existing session id.
        #[arg(long)]
        session: Option<String>,
        /// Skip approval prompts (dangerous).
        #[arg(long)]
        yes: bool,
        /// Provider id for this chat (overrides agent.default_model).
        #[arg(long)]
        provider: Option<String>,
        /// Model id for this chat (requires --provider or a prefix).
        #[arg(long)]
        model: Option<String>,
    },
    /// Pufferfish TUI chat (Ratatui) against the local agent core.
    Tui {
        /// Resume an existing session id.
        #[arg(long)]
        session: Option<String>,
        /// Skip approval prompts (dangerous).
        #[arg(long)]
        yes: bool,
        /// Provider id (overrides agent.default_model).
        #[arg(long)]
        provider: Option<String>,
        /// Model id (requires --provider or a prefix).
        #[arg(long)]
        model: Option<String>,
    },
    /// Run one prompt through several bot profiles concurrently.
    Orchestrate {
        /// Prompt sent to every selected bot.
        #[arg(short, long)]
        prompt: String,
        /// Bot id to include; repeatable. Omit to use every configured bot.
        #[arg(short, long)]
        bot: Vec<String>,
        /// Skip approval prompts (dangerous).
        #[arg(long)]
        yes: bool,
        /// After the bots finish, run one coordinator turn over their answers.
        #[arg(long)]
        synthesize: bool,
    },
    /// Store a provider token in a 0600 file and point config at it.
    Auth {
        /// Provider id from config.toml.
        provider: String,
        /// Read the token from this environment variable instead of stdin.
        #[arg(long)]
        token_env: Option<String>,
    },
    /// Write a consistent SQLite snapshot of sessions, memory and settings.
    Backup {
        /// Destination file; defaults to <home>/backups/hadal-<epoch>.db.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// List every known provider (config presets + models.dev catalog) and
    /// which ones have credentials.
    Providers {
        /// Case-insensitive filter substring (e.g. `deepseek`).
        #[arg(long)]
        filter: Option<String>,
    },
    /// Check config, provider keys, database and workspace.
    Doctor,
    /// Print version and resolved paths.
    Version,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let filter = if cli.verbose {
        "hadal=debug,tower_http=debug"
    } else {
        "hadal=info"
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(filter)),
        )
        .init();

    let paths = Paths::discover()?;
    paths.ensure()?;
    let mut config = Config::load(&paths)?;

    match cli.command.unwrap_or(Commands::Tui {
        session: None,
        yes: false,
        provider: None,
        model: None,
    }) {
        Commands::Auth { provider, token_env } => {
            let mut token = token_env
                .as_deref()
                .and_then(|name| std::env::var(name).ok())
                .or_else(|| std::env::var("HADAL_TOKEN").ok())
                .unwrap_or_default();
            if token.trim().is_empty() {
                eprintln!("reading token from stdin (it is not echoed)");
                std::io::stdin()
                    .read_line(&mut token)
                    .context("read token from stdin")?;
            }
            let token = token.trim();
            if token.is_empty() {
                anyhow::bail!("no token supplied");
            }
            if !config.providers.contains_key(&provider)
                && hadal_core::provider::catalog::catalog_entry(&provider).is_none()
            {
                anyhow::bail!(
                    "provider '{provider}' is unknown — try `hadal providers` to list all"
                );
            }
            // OpenCode-style credential store: ~/.hadal/auth.json
            {
                let auth_path = paths.home.join("auth.json");
                let mut store: serde_json::Value = std::fs::read_to_string(&auth_path)
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or_else(|| serde_json::json!({}));
                if let Some(obj) = store.as_object_mut() {
                    obj.insert(
                        provider.clone(),
                        serde_json::json!({ "type": "api", "key": token }),
                    );
                }
                let text = serde_json::to_string_pretty(&store)?;
                std::fs::write(&auth_path, text)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&auth_path, std::fs::Permissions::from_mode(0o600));
                }
                println!("stored credential for '{provider}' in {}", auth_path.display());
                return Ok(());
            }
        }
        Commands::Init => {
            config.save(&paths)?;
            println!("Hadal home: {}", paths.home.display());
            println!("Config:     {}", paths.config_file.display());
            println!("Skills:     {}", paths.skills_dir.display());
            println!("Workspace:  {}", paths.workspace.display());
            println!("\nNext: add an API key to {} and run `hadal serve`.",
                paths.env_file.display());
        }
        Commands::Backup { out } => {
            let out = out.unwrap_or_else(|| {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                paths.home.join("backups").join(format!("hadal-{stamp}.db"))
            });
            let store = SqliteStore::open(&paths.db_file)?;
            store.backup(&out).await?;
            let size = std::fs::metadata(&out)?.len();
            println!("backup: {}", out.display());
            println!("size:   {size} bytes");
        }
        Commands::Providers { filter } => {
            let registry = ProviderRegistry::from_config(&config)?;
            let usable: std::collections::HashSet<String> =
                registry.ids().into_iter().collect();
            let needle = filter.as_deref().unwrap_or("").to_lowercase();
            let mut shown = 0usize;
            let mut total_models = 0usize;
            for e in hadal_core::provider::catalog_data::CATALOG {
                if !needle.is_empty() && !e.id.contains(&needle) && !e.default_model.contains(&needle) {
                    continue;
                }
                let has = usable.contains(e.id);
                total_models += e.models.len();
                println!(
                    "{}{:<28} {:<10} {}  ({} models)",
                    if has { "● " } else { "  " },
                    e.id,
                    e.kind,
                    e.default_model,
                    e.models.len()
                );
                shown += 1;
            }
            // Curated presets not in the catalog still count.
            for id in config.providers.keys() {
                if hadal_core::provider::catalog::catalog_entry(id).is_none()
                    && (needle.is_empty() || id.contains(&needle))
                {
                    println!("● {:<28} preset     {}", id, config.providers[id].default_model);
                    shown += 1;
                }
            }
            println!(
                "\n{} shown · {} catalog models · ● = credentials ready (env, auth.json, or no key needed)",
                shown, total_models
            );
            println!("add a key:  hadal auth <provider>   (stored in ~/.hadal/auth.json, 0600)");
            println!("use one:    hadal tui --provider <provider> --model <model>");
        }
        Commands::Doctor => doctor(&config, &paths).await?,
        Commands::Version => {
            println!("hadal {}", env!("CARGO_PKG_VERSION"));
            println!("home: {}", paths.home.display());
            println!("db:   {}", paths.db_file.display());
        }
        Commands::Serve {
            host,
            port,
            trust_loopback,
            pairing_code,
        } => {
            if let Some(h) = &host {
                config.server.host = h.clone();
            }
            if let Some(p) = port {
                config.server.port = p;
            }
            if trust_loopback {
                config.server.trust_loopback = true;
            }
            let is_loopback = matches!(config.server.host.as_str(), "127.0.0.1" | "localhost" | "::1");
            if !is_loopback && !trust_loopback {
                config.server.trust_loopback = false;
            }
            let code = pairing_code.unwrap_or_else(generate_pairing_code);
            let broker = Arc::new(hadal_gateway::ApprovalBroker::default());
            let state = build_state(
                config.clone(),
                &paths,
                broker.clone(),
                &code,
                broker,
            )
            .await?;
            let addr: std::net::SocketAddr = format!("{}:{}", config.server.host, config.server.port)
                .parse()
                .context("invalid host/port")?;
            print_startup(&config, &paths, &code, addr);
            serve(state, addr).await?;
        }
        Commands::Tui { session, yes, provider, model } => {
            if let Some(p) = provider {
                let default_model = config.providers.get(&p).map(|pc| pc.default_model.clone()).unwrap_or_else(|| "default".into());
                config.agent.default_model = format!("{p}/{}", model.unwrap_or(default_model));
            } else if let Some(m) = model {
                config.agent.default_model = m;
            }
            let (approval_tx, approval_rx) = tokio::sync::mpsc::channel::<tui::ApprovalItem>(16);
            let _ = TUI_APPROVAL_TX.set(approval_tx.clone());
            let (tui_approver, mode_handle) = tui::approver_with_mode(approval_tx);
            let approver: Arc<dyn Approver> = if yes { Arc::new(AutoApprover) } else { tui_approver };
            let state = build_state(config.clone(), &paths, approver, "", Arc::new(hadal_gateway::ApprovalBroker::default())).await?;
            let agent = state.agent.clone();
            let sid = match session { Some(s) => Uuid::parse_str(&s).context("invalid session id")?, None => agent.create_session("New chat").await?.id };
            tui::run_tui_with_rx(agent, state.bus.sender(sid), Some(sid), approval_rx, mode_handle).await?;
        }
        Commands::Orchestrate { prompt, bot, yes, synthesize } => {
            let selected = if bot.is_empty() {
                config.bots.clone()
            } else {
                let mut selected = Vec::new();
                for id in &bot {
                    let b = config
                        .bots
                        .iter()
                        .find(|b| &b.id == id)
                        .with_context(|| format!("unknown bot id '{id}'"))?;
                    selected.push(b.clone());
                }
                selected
            };
            anyhow::ensure!(!selected.is_empty(), "no bots configured");
            let approver: Arc<dyn Approver> = if yes {
                Arc::new(AutoApprover)
            } else {
                Arc::new(CliApprover)
            };
            let state = build_state(
                config.clone(),
                &paths,
                approver,
                "",
                Arc::new(hadal_gateway::ApprovalBroker::default()),
            )
            .await?;
            run_orchestrate(&state, &config, &selected, &prompt, synthesize).await?;
        }
        Commands::Chat { query, session, yes, provider, model } => {
            if let Some(p) = provider {
                let default_model = config
                    .providers
                    .get(&p)
                    .map(|pc| pc.default_model.clone())
                    .unwrap_or_else(|| "default".into());
                config.agent.default_model = format!("{p}/{}", model.unwrap_or(default_model));
            } else if let Some(m) = model {
                config.agent.default_model = m;
            }
            let approver: Arc<dyn Approver> = if yes {
                Arc::new(AutoApprover)
            } else {
                Arc::new(CliApprover)
            };
            let state = build_state(
                config.clone(),
                &paths,
                approver,
                "",
                Arc::new(hadal_gateway::ApprovalBroker::default()),
            )
            .await?;
            let agent = state.agent.clone();
            let sid = match session {
                Some(s) => Uuid::parse_str(&s).context("invalid session id")?,
                None => agent.create_session("New chat").await?.id,
            };
            match query {
                Some(q) => run_once(agent, sid, q, state.bus.sender(sid)).await?,
                None => repl(agent, sid, state.bus.sender(sid)).await?,
            }
        }
    }
    Ok(())
}

async fn build_state(
    config: Config,
    paths: &Paths,
    approver: Arc<dyn Approver>,
    pairing_code: &str,
    approvals: Arc<hadal_gateway::ApprovalBroker>,
) -> Result<hadal_gateway::AppState> {
    let providers = Arc::new(ProviderRegistry::from_config(&config)?);
    let store = Arc::new(SqliteStore::open(&paths.db_file)?);
    let skills = Arc::new(SkillRegistry::load(&paths.skills_dir));

    let workspace = config.workspace_path();
    std::fs::create_dir_all(&workspace)?;
    let allowed_roots = config
        .tools
        .allowed_roots
        .iter()
        .map(|p| expand_tilde(p))
        .collect();
    let mut ctx = ToolCtx::new(
        workspace,
        allowed_roots,
        config.tools.output_cap_bytes,
        Duration::from_secs(config.tools.command_timeout_secs),
        config.tools.denied_commands.clone(),
    );
    ctx.memory = Some(store.clone());
    ctx.skills = Some(skills);

    let tools = {
        let mut registry = default_registry();
        registry = hadal_core::agui_client::register(registry, &config.agui_agents);
        for tool in hadal_core::mcp::connect_all(&config.mcp).await {
            registry = registry.register(tool);
        }
        if config.tools.screen_enabled {
            registry = hadal_core::tools::screen::register(
                registry,
                &paths.home,
                &config.tools.screen_geometry,
            )?;
        }
        if !config.tools.search_url.trim().is_empty() {
            registry = registry.register(Arc::new(
                hadal_core::tools::search::WebSearchTool::new(
                    &config.tools.search_url,
                    config.tools.search_results,
                ),
            ));
        }
        let mut plugin_hooks: Vec<Arc<dyn hadal_core::hooks::ToolHook>> = Vec::new();
        let (hermes_tools, hermes_hooks) =
            hadal_core::hermes::connect_all_with_hooks(&hadal_core::hermes::default_dir(&paths.home)).await;
        for tool in hermes_tools {
            registry = registry.register(tool);
        }
        plugin_hooks.extend(hermes_hooks);
        let (openclaw_tools, openclaw_hooks) = hadal_core::openclaw::connect_all_with_hooks(
            &hadal_core::openclaw::default_dir(&paths.home),
        )
        .await;
        for tool in openclaw_tools {
            registry = registry.register(tool);
        }
        plugin_hooks.extend(openclaw_hooks);
        (Arc::new(registry), plugin_hooks)
    };
    let (tools, plugin_hooks) = tools;
    let default_route = config.resolve_model(&config.agent.default_model)?;
    let agent = Agent::new(
        providers,
        store.clone(),
        tools,
        config.agent.clone(),
        ctx,
        approver,
        default_route,
    )
    .with_hooks(plugin_hooks);
    Ok(new_state(
        config,
        paths.home.clone(),
        store,
        agent,
        pairing_code.to_string(),
        approvals,
    )
    .await)
}

fn print_startup(config: &Config, paths: &Paths, code: &str, addr: std::net::SocketAddr) {
    let display = if config.server.public_url.is_empty() {
        format!("http://{addr}")
    } else {
        config.server.public_url.clone()
    };
    println!("\n  Hadal gateway");
    println!("  ─────────────");
    println!("  Web app : {display}");
    println!("  Pairing : {code}   (one-time, keep it private)");
    println!("  Config  : {}", paths.config_file.display());
    println!("  DB      : {}", paths.db_file.display());
    println!("  Workspace: {}\n", config.tools.workspace);
}

fn bot_route(
    config: &Config,
    bot: &BotConfig,
    default_provider: &str,
    default_model: &str,
) -> (String, String) {
    let provider = if bot.provider.is_empty() {
        default_provider.to_string()
    } else {
        bot.provider.clone()
    };
    let model = if !bot.model.is_empty() {
        bot.model.clone()
    } else if !bot.provider.is_empty() {
        config
            .providers
            .get(&provider)
            .map(|p| p.default_model.clone())
            .unwrap_or_else(|| default_model.to_string())
    } else {
        default_model.to_string()
    };
    (provider, model)
}

async fn run_orchestrate(
    state: &hadal_gateway::AppState,
    config: &Config,
    bots: &[BotConfig],
    prompt: &str,
    synthesize: bool,
) -> Result<()> {
    let (default_provider, default_model) = config
        .agent
        .default_model
        .split_once('/')
        .map(|(p, m)| (p.to_string(), m.to_string()))
        .unwrap_or_else(|| (config.agent.default_model.clone(), "default".into()));

    let mut sessions = Vec::new();
    for b in bots {
        let (provider, model) = bot_route(config, b, &default_provider, &default_model);
        let session = state
            .agent
            .create_session_for(
                &format!("orchestrate · {}", b.name),
                &provider,
                &model,
                &b.system_extra,
                &b.allowed_tools,
            )
            .await?;
        sessions.push((b.name.clone(), session.id));
    }
    println!("\nOrchestrating {} bot(s)…\n", sessions.len());

    let tasks = sessions.into_iter().map(|(name, sid)| {
        let agent = state.agent.clone();
        let bus = state.bus.sender(sid);
        let prompt = prompt.to_string();
        async move {
            let result = agent.run_turn(sid, prompt, bus).await;
            let res = match result {
                Ok(_) => agent
                    .store
                    .list_messages(sid)
                    .await
                    .map(|msgs| {
                        msgs.into_iter()
                            .rev()
                            .find(|m| m.role == Role::Assistant)
                            .map(|m| m.content)
                            .unwrap_or_default()
                    })
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            (name, sid, res)
        }
    });
    let results = futures_util::future::join_all(tasks).await;
    let mut ok = 0;
    let mut answers: Vec<(String, String)> = Vec::new();
    for (name, sid, result) in results {
        match result {
            Ok(text) => {
                ok += 1;
                let text = if text.trim().is_empty() { "(no text)" } else { text.trim() };
                if text != "(no text)" {
                    answers.push((name.clone(), text.to_string()));
                }
                println!("── {name} · {sid} ──\n{text}\n");
            }
            Err(error) => println!("── {name} · failed ──\n{error}\n"),
        }
    }
    anyhow::ensure!(ok > 0, "every bot failed");
    if synthesize && !answers.is_empty() {
        // The coordinator writes prose only; no tools are advertised, so a
        // prompt-injected "make a file" in a bot answer cannot mutate anything.
        let no_tools = vec!["__no_tools__".to_string()];
        let session = state
            .agent
            .create_session_for(
                "orchestrate · synthesis",
                &default_provider,
                &default_model,
                "You are Hadal's coordinator. Combine the agents' answers into one response: preserve real disagreements, do not invent consensus, and state what is missing.",
                &no_tools,
            )
            .await?;
        println!("\n── synthesis · {} ──\n", session.id);
        run_once(
            state.agent.clone(),
            session.id,
            synthesis_prompt(prompt, &answers),
            state.bus.sender(session.id),
        )
        .await?;
    }
    Ok(())
}

fn synthesis_prompt(task: &str, answers: &[(String, String)]) -> String {
    let mut out = format!(
        "Task given to the team:\n{task}\n\nEach agent answered independently:\n"
    );
    for (name, text) in answers {
        let capped: String = text.chars().take(6000).collect();
        out.push_str(&format!("\n### {name}\n{capped}\n"));
    }
    out.push_str(
        "\nWrite one consolidated answer. Keep genuine disagreements visible, mark uncertain claims, and do not claim work that no agent reported doing.",
    );
    out
}

async fn run_once(
    agent: Arc<Agent>,
    session: Uuid,
    text: String,
    sender: broadcast::Sender<AgentEvent>,
) -> Result<()> {
    let mut rx = sender.subscribe();
    let task = tokio::spawn(async move { agent.run_turn(session, text, sender).await });
    loop {
        match rx.recv().await {
            Ok(ev) => {
                let done = matches!(ev, AgentEvent::TurnFinished { .. } | AgentEvent::Error { .. });
                render_event(&ev);
                if done {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
    task.await??;
    Ok(())
}

fn render_event(ev: &AgentEvent) {
    match ev {
        AgentEvent::Delta { text, .. } => {
            print!("{text}");
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
        AgentEvent::Reasoning { text, .. } => {
            print!("\x1b[2m{text}\x1b[0m");
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
        AgentEvent::ToolCall { name, arguments, .. } => {
            println!("\n\x1b[36m[tool]\x1b[0m {name} {}", truncate(&arguments.to_string(), 300));
        }
        AgentEvent::ToolResult { name, output, is_error, duration_ms, .. } => {
            let color = if *is_error { "\x1b[31m" } else { "\x1b[32m" };
            println!(
                "{color}[{name} {}ms]\x1b[0m {}",
                duration_ms,
                truncate(output.trim(), 600)
            );
        }
        AgentEvent::TurnFinished { duration_ms, steps, usage, .. } => {
            println!(
                "\n\x1b[2m({duration_ms} ms, {steps} steps, {} in / {} out tokens)\x1b[0m",
                usage.input_tokens, usage.output_tokens
            );
        }
        AgentEvent::Error { message, .. } => println!("\n\x1b[31merror:\x1b[0m {message}"),
        AgentEvent::Title { title, .. } => println!("\x1b[2m· {title}\x1b[0m"),
        _ => {}
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        let mut end = n;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &s[..end])
    }
}

async fn repl(
    agent: Arc<Agent>,
    session: Uuid,
    sender: broadcast::Sender<AgentEvent>,
) -> Result<()> {
    println!("Hadal chat — session {session}. Ctrl-D to exit.");
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        print!("\x1b[1m›\x1b[0m ");
        use std::io::Write;
        std::io::stdout().flush().ok();
        let Some(line) = lines.next_line().await? else {
            break;
        };
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        if text == "/exit" || text == "/quit" {
            break;
        }
        run_once(agent.clone(), session, text.to_string(), sender.clone()).await?;
        println!();
    }
    Ok(())
}

/// Interactive approval on the terminal. Reads stdin only while a tool is waiting.
struct CliApprover;

#[async_trait]
impl Approver for CliApprover {
    async fn approve(&self, req: ApprovalRequest) -> hadal_core::Result<ApprovalDecision> {
        println!(
            "\n\x1b[33mapprove?\x1b[0m {} {}\n  {} [y/N] ",
            req.name,
            truncate(&req.arguments.to_string(), 400),
            req.reason
        );
        use std::io::Write;
        std::io::stdout().flush().ok();
        let answer = tokio::task::spawn_blocking(|| {
            let mut s = String::new();
            std::io::stdin().read_line(&mut s).ok();
            s
        })
        .await
        .unwrap_or_default();
        if answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes") {
            Ok(ApprovalDecision::Allow)
        } else {
            Ok(ApprovalDecision::Deny)
        }
    }
}

async fn doctor(config: &Config, paths: &Paths) -> Result<()> {
    println!("hadal {}", env!("CARGO_PKG_VERSION"));
    println!("home:      {}", paths.home.display());
    println!("config:    {}", paths.config_file.display());
    println!("db:        {}", paths.db_file.display());
    println!("workspace: {}", config.workspace_path().display());
    println!("\nproviders:");
    let mut ready = 0;
    for (id, p) in &config.providers {
        let env_key = if p.api_key_env.is_empty() {
            false
        } else {
            std::env::var(&p.api_key_env)
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false)
        };
        let key = env_key
            || p.api_key
                .as_ref()
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false)
            || (!p.api_key_file.trim().is_empty()
                && std::path::Path::new(&p.api_key_file).exists());
        if key {
            ready += 1;
        }
        println!(
            "  {:<12} {:<10} key:{}  default: {}",
            id,
            format!("{:?}", p.kind).to_lowercase(),
            if key { "yes" } else { "no " },
            p.default_model
        );
    }
    println!("\n{ready} provider(s) with credentials");
    let (provider, model) = config.resolve_model(&config.agent.default_model)?;
    println!("default route: {provider}/{model}");
    let store = SqliteStore::open(&paths.db_file)?;
    println!("sqlite fts5: {}", if store.fts_enabled() { "yes" } else { "no" });
    let skills = SkillRegistry::load(&paths.skills_dir);
    println!("skills: {}", skills.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot(provider: &str, model: &str) -> BotConfig {
        BotConfig {
            id: "x".into(),
            name: "X".into(),
            emoji: String::new(),
            description: String::new(),
            system_extra: String::new(),
            provider: provider.into(),
            model: model.into(),
            allowed_tools: Vec::new(),
        }
    }

    #[test]
    fn bot_route_inherits_and_overrides() {
        let mut config = Config::default();
        config.providers.insert(
            "p".into(),
            hadal_core::config::ProviderConfig {
                default_model: "p-default".into(),
                ..Default::default()
            },
        );
        assert_eq!(
            bot_route(&config, &bot("", ""), "mock", "mock-1"),
            ("mock".into(), "mock-1".into())
        );
        assert_eq!(
            bot_route(&config, &bot("", "custom"), "mock", "mock-1"),
            ("mock".into(), "custom".into())
        );
        assert_eq!(
            bot_route(&config, &bot("p", ""), "mock", "mock-1"),
            ("p".into(), "p-default".into())
        );
        assert_eq!(
            bot_route(&config, &bot("p", "custom"), "mock", "mock-1"),
            ("p".into(), "custom".into())
        );
    }

    #[test]
    fn synthesis_prompt_includes_each_answer_and_the_task() {
        let prompt = synthesis_prompt(
            "review the plan",
            &[
                ("Writer".into(), "The plan is too long.".into()),
                ("Reviewer".into(), "The plan misses tests.".into()),
            ],
        );
        assert!(prompt.contains("review the plan"));
        assert!(prompt.contains("### Writer"));
        assert!(prompt.contains("too long"));
        assert!(prompt.contains("### Reviewer"));
        assert!(prompt.contains("misses tests"));
        assert!(prompt.contains("Keep genuine disagreements visible"));
    }
}
