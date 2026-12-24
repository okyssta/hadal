use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use hadal_core::agent::{Agent, Approver, AutoApprover};
use hadal_core::config::{Config, Paths, expand_tilde};
use hadal_core::events::AgentEvent;
use hadal_core::provider::ProviderRegistry;
use hadal_core::skills::SkillRegistry;
use hadal_core::tools::{ToolCtx, default_registry};
use hadal_store::SqliteStore;
use tokio::sync::broadcast;
use uuid::Uuid;

mod creds;
mod palette;
mod picker;
mod tui;

#[derive(Parser)]
#[command(
    name = "hadal",
    version,
    about = "Hadal — a local-first autonomous agent"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
    /// Print more logs.
    #[arg(long, global = true)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Commands {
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
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let filter = if cli.verbose {
        "hadal=debug"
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
    // Sparse UI overlay wins over built-in defaults for new sessions.
    if let Some(effort) = config
        .ui
        .overrides
        .effort
        .as_deref()
        .and_then(hadal_core::model::Effort::parse)
    {
        config.agent.effort = effort;
    }
    if let Some(model) = config.ui.overrides.default_model.clone() {
        if !model.trim().is_empty() {
            config.agent.default_model = model;
        }
    }

    match cli.command.unwrap_or(Commands::Tui {
        session: None,
        yes: false,
        provider: None,
        model: None,
    }) {
        Commands::Tui {
            session,
            yes,
            provider,
            model,
        } => {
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
            let (approval_tx, approval_rx) = tokio::sync::mpsc::channel::<tui::ApprovalItem>(16);
            let (tui_approver, mode_handle) = tui::approver_with_mode(approval_tx);
            let approver: Arc<dyn Approver> = if yes {
                Arc::new(AutoApprover)
            } else {
                tui_approver
            };
            let agent = build_agent(config.clone(), &paths, approver).await?;
            let sid = match session {
                Some(s) => Some(Uuid::parse_str(&s).context("invalid session id")?),
                None => None,
            };
            let (bus, _) = broadcast::channel::<AgentEvent>(512);
            tui::run_tui_with_rx(agent, paths.clone(), bus, sid, approval_rx, mode_handle).await?;
        }
    }
    Ok(())
}

async fn build_agent(
    config: Config,
    paths: &Paths,
    approver: Arc<dyn Approver>,
) -> Result<Arc<Agent>> {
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
            registry = registry.register(Arc::new(hadal_core::tools::search::WebSearchTool::new(
                &config.tools.search_url,
                config.tools.search_results,
            )));
        }
        let mut plugin_hooks: Vec<Arc<dyn hadal_core::hooks::ToolHook>> = Vec::new();
        let (hermes_tools, hermes_hooks) = hadal_core::hermes::connect_all_with_hooks(
            &hadal_core::hermes::default_dir(&paths.home),
        )
        .await;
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
        registry.apply_config(&config.tools);
        (Arc::new(registry), plugin_hooks)
    };
    let (tools, plugin_hooks) = tools;
    let default_route = config.resolve_model(&config.agent.default_model)?;
    let agent = Agent::new(
        providers,
        store,
        tools,
        config.agent.clone(),
        ctx,
        approver,
        default_route,
    )
    .with_hooks(plugin_hooks);
    Ok(Arc::new(agent))
}
