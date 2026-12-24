//! Provider presets. Any OpenAI-compatible endpoint can be added in config.toml;
//! these are the ones that work out of the box once the env var is set.

use std::collections::BTreeMap;

use crate::config::{AuthMode, ProviderConfig, ProviderKind};

struct Preset {
    id: &'static str,
    kind: ProviderKind,
    base_url: &'static str,
    key_env: &'static str,
    default_model: &'static str,
    models: &'static [&'static str],
    local: bool,
    key_header: &'static str,
}

const PRESETS: &[Preset] = &[
    Preset {
        id: "openai",
        kind: ProviderKind::Openai,
        base_url: "https://api.openai.com/v1",
        key_env: "OPENAI_API_KEY",
        default_model: "gpt-4o-mini",
        models: &["gpt-4o-mini", "gpt-4o", "o3-mini", "o4-mini"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "anthropic",
        kind: ProviderKind::Anthropic,
        base_url: "https://api.anthropic.com",
        key_env: "ANTHROPIC_API_KEY",
        default_model: "claude-sonnet-4-5",
        models: &["claude-sonnet-4-5", "claude-opus-4-1", "claude-haiku-4-5"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "google",
        kind: ProviderKind::Gemini,
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        key_env: "GEMINI_API_KEY",
        default_model: "gemini-2.5-flash",
        models: &["gemini-2.5-flash", "gemini-2.5-pro"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "openrouter",
        kind: ProviderKind::Openai,
        base_url: "https://openrouter.ai/api/v1",
        key_env: "OPENROUTER_API_KEY",
        default_model: "anthropic/claude-sonnet-4.5",
        models: &[
            "anthropic/claude-sonnet-4.5",
            "openai/gpt-4o-mini",
            "google/gemini-2.5-flash",
            "deepseek/deepseek-chat",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "groq",
        kind: ProviderKind::Openai,
        base_url: "https://api.groq.com/openai/v1",
        key_env: "GROQ_API_KEY",
        default_model: "llama-3.3-70b-versatile",
        models: &["llama-3.3-70b-versatile", "llama-3.1-8b-instant"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "deepseek",
        kind: ProviderKind::Openai,
        base_url: "https://api.deepseek.com/v1",
        key_env: "DEEPSEEK_API_KEY",
        default_model: "deepseek-chat",
        models: &["deepseek-chat", "deepseek-reasoner"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "xai",
        kind: ProviderKind::Openai,
        base_url: "https://api.x.ai/v1",
        key_env: "XAI_API_KEY",
        default_model: "grok-3",
        models: &["grok-3", "grok-3-mini"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "mistral",
        kind: ProviderKind::Openai,
        base_url: "https://api.mistral.ai/v1",
        key_env: "MISTRAL_API_KEY",
        default_model: "mistral-large-latest",
        models: &["mistral-large-latest", "mistral-small-latest"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "together",
        kind: ProviderKind::Openai,
        base_url: "https://api.together.xyz/v1",
        key_env: "TOGETHER_API_KEY",
        default_model: "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        models: &["meta-llama/Llama-3.3-70B-Instruct-Turbo"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "fireworks",
        kind: ProviderKind::Openai,
        base_url: "https://api.fireworks.ai/inference/v1",
        key_env: "FIREWORKS_API_KEY",
        default_model: "accounts/fireworks/models/llama-v3p3-70b-instruct",
        models: &["accounts/fireworks/models/llama-v3p3-70b-instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "perplexity",
        kind: ProviderKind::Openai,
        base_url: "https://api.perplexity.ai",
        key_env: "PERPLEXITY_API_KEY",
        default_model: "sonar",
        models: &["sonar", "sonar-pro"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "cerebras",
        kind: ProviderKind::Openai,
        base_url: "https://api.cerebras.ai/v1",
        key_env: "CEREBRAS_API_KEY",
        default_model: "llama-3.3-70b",
        models: &["llama-3.3-70b"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "sambanova",
        kind: ProviderKind::Openai,
        base_url: "https://api.sambanova.ai/v1",
        key_env: "SAMBANOVA_API_KEY",
        default_model: "Meta-Llama-3.3-70B-Instruct",
        models: &["Meta-Llama-3.3-70B-Instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "nebius",
        kind: ProviderKind::Openai,
        base_url: "https://api.studio.nebius.com/v1",
        key_env: "NEBIUS_API_KEY",
        default_model: "meta-llama/Llama-3.3-70B-Instruct",
        models: &["meta-llama/Llama-3.3-70B-Instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "hyperbolic",
        kind: ProviderKind::Openai,
        base_url: "https://api.hyperbolic.xyz/v1",
        key_env: "HYPERBOLIC_API_KEY",
        default_model: "meta-llama/Llama-3.3-70B-Instruct",
        models: &["meta-llama/Llama-3.3-70B-Instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "github",
        kind: ProviderKind::Openai,
        base_url: "https://models.github.ai/inference",
        key_env: "GITHUB_TOKEN",
        default_model: "openai/gpt-4o-mini",
        models: &["openai/gpt-4o-mini", "openai/gpt-4o"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "ollama",
        kind: ProviderKind::Openai,
        base_url: "http://127.0.0.1:11434/v1",
        key_env: "OLLAMA_API_KEY",
        default_model: "llama3.2",
        models: &["llama3.2", "qwen2.5", "deepseek-r1"],
        local: true,
        key_header: "",
    },
    Preset {
        id: "lmstudio",
        kind: ProviderKind::Openai,
        base_url: "http://127.0.0.1:1234/v1",
        key_env: "LMSTUDIO_API_KEY",
        default_model: "local-model",
        models: &["local-model"],
        local: true,
        key_header: "",
    },
    Preset {
        id: "vllm",
        kind: ProviderKind::Openai,
        base_url: "http://127.0.0.1:8000/v1",
        key_env: "VLLM_API_KEY",
        default_model: "local-model",
        models: &["local-model"],
        local: true,
        key_header: "",
    },
    Preset {
        id: "zai",
        kind: ProviderKind::Openai,
        base_url: "https://api.z.ai/api/paas/v4",
        key_env: "ZAI_API_KEY",
        default_model: "glm-4.5",
        models: &["glm-4.5", "glm-4.5-air"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "kimi",
        kind: ProviderKind::Openai,
        base_url: "https://api.moonshot.ai/v1",
        key_env: "MOONSHOT_API_KEY",
        default_model: "kimi-k2",
        models: &["kimi-k2", "moonshot-v1-128k"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "minimax",
        kind: ProviderKind::Openai,
        base_url: "https://api.minimax.io/v1",
        key_env: "MINIMAX_API_KEY",
        default_model: "MiniMax-M2",
        models: &["MiniMax-M2", "MiniMax-Text-01"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "qwen",
        kind: ProviderKind::Openai,
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        key_env: "DASHSCOPE_API_KEY",
        default_model: "qwen3-max",
        models: &["qwen3-max", "qwen-plus", "qwen3-coder-plus"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "nous",
        kind: ProviderKind::Openai,
        base_url: "https://inference-api.nousresearch.com/v1",
        key_env: "NOUS_API_KEY",
        default_model: "Hermes-4-405B",
        models: &["Hermes-4-405B", "Hermes-4-70B"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "deepinfra",
        kind: ProviderKind::Openai,
        base_url: "https://api.deepinfra.com/v1/openai",
        key_env: "DEEPINFRA_API_KEY",
        default_model: "meta-llama/Llama-3.3-70B-Instruct",
        models: &["meta-llama/Llama-3.3-70B-Instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "huggingface",
        kind: ProviderKind::Openai,
        base_url: "https://router.huggingface.co/v1",
        key_env: "HF_TOKEN",
        default_model: "meta-llama/Llama-3.3-70B-Instruct",
        models: &["meta-llama/Llama-3.3-70B-Instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "nvidia",
        kind: ProviderKind::Openai,
        base_url: "https://integrate.api.nvidia.com/v1",
        key_env: "NVIDIA_API_KEY",
        default_model: "meta/llama-3.3-70b-instruct",
        models: &["meta/llama-3.3-70b-instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "novita",
        kind: ProviderKind::Openai,
        base_url: "https://api.novita.ai/v3/openai",
        key_env: "NOVITA_API_KEY",
        default_model: "meta-llama/llama-3.3-70b-instruct",
        models: &["meta-llama/llama-3.3-70b-instruct"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "stepfun",
        kind: ProviderKind::Openai,
        base_url: "https://api.stepfun.com/v1",
        key_env: "STEPFUN_API_KEY",
        default_model: "step-2-16k",
        models: &["step-2-16k"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "upstage",
        kind: ProviderKind::Openai,
        base_url: "https://api.upstage.ai/v1",
        key_env: "UPSTAGE_API_KEY",
        default_model: "solar-pro2",
        models: &["solar-pro2"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "azure-openai",
        kind: ProviderKind::Openai,
        base_url: "https://YOUR-RESOURCE.openai.azure.com/openai/deployments/YOUR-DEPLOYMENT",
        key_env: "AZURE_OPENAI_API_KEY",
        default_model: "gpt-4o-mini",
        models: &["gpt-4o-mini", "gpt-4o"],
        local: false,
        key_header: "api-key",
    },
    Preset {
        id: "openai-responses",
        kind: ProviderKind::Responses,
        base_url: "https://api.openai.com/v1",
        key_env: "OPENAI_API_KEY",
        default_model: "gpt-4.1",
        models: &["gpt-4.1", "gpt-4.1-mini", "o3", "o4-mini"],
        local: false,
        key_header: "",
    },
    // Signed in with a ChatGPT plan (`crate::oauth`).
    Preset {
        id: "chatgpt",
        kind: ProviderKind::Responses,
        base_url: "https://api.openai.com/v1",
        key_env: "",
        default_model: "gpt-6.2-sol",
        models: &["gpt-6.2-sol", "gpt-6.1-sol"],
        local: false,
        key_header: "",
    },
    // The user's own Claude Code CLI and login (`provider::claude_code`).
    Preset {
        id: "claude-code",
        kind: ProviderKind::Anthropic,
        base_url: "cli://claude",
        key_env: "",
        default_model: "sonnet",
        models: &["sonnet", "opus", "haiku", "fable"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "openai-codex",
        kind: ProviderKind::Responses,
        base_url: "https://chatgpt.com/backend-api/codex",
        key_env: "CHATGPT_ACCESS_TOKEN",
        default_model: "gpt-5.2-codex",
        models: &["gpt-5.2-codex", "gpt-5.1-codex", "gpt-5.1-codex-mini"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "claude-oauth",
        kind: ProviderKind::Anthropic,
        base_url: "https://api.anthropic.com",
        key_env: "ANTHROPIC_OAUTH_TOKEN",
        default_model: "claude-sonnet-4-5",
        models: &["claude-sonnet-4-5", "claude-opus-4-1", "claude-haiku-4-5"],
        local: false,
        key_header: "authorization",
    },
    Preset {
        id: "opencode-zen",
        kind: ProviderKind::Openai,
        base_url: "https://opencode.ai/zen/v1",
        key_env: "OPENCODE_ZEN_API_KEY",
        default_model: "kimi-k2.5",
        models: &[
            "kimi-k2.5",
            "kimi-k3",
            "gpt-5.2",
            "claude-sonnet-4-5",
            "gemini-3-flash",
            "glm-5",
            "deepseek-v4-flash",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "opencode-go",
        kind: ProviderKind::Openai,
        base_url: "https://opencode.ai/zen/go/v1",
        key_env: "OPENCODE_GO_API_KEY",
        default_model: "glm-5",
        models: &[
            "glm-5",
            "kimi-k2.5",
            "qwen3.8-max",
            "deepseek-v4-pro",
            "minimax-m3",
            "mimo-v2.5-pro",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "commandcode",
        kind: ProviderKind::Openai,
        base_url: "https://api.commandcode.ai/provider/v1",
        key_env: "COMMANDCODE_API_KEY",
        default_model: "deepseek/deepseek-v4.1-flash",
        models: &[
            "deepseek/deepseek-v4.1-flash",
            "deepseek/deepseek-v4-pro",
            "deepseek/deepseek-v4-flash",
            "Qwen/Qwen3.7-Max",
            "moonshotai/Kimi-K2.6",
            "zai-org/GLM-5.1",
            "MiniMaxAI/MiniMax-M2.7",
            "gpt-5.5",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "commandcode-anthropic",
        kind: ProviderKind::Anthropic,
        base_url: "https://api.commandcode.ai/provider/v1",
        key_env: "COMMANDCODE_API_KEY",
        default_model: "claude-sonnet-4-6",
        models: &[
            "claude-sonnet-4-6",
            "claude-opus-4-7",
            "claude-haiku-4-5-20251001",
        ],
        local: false,
        key_header: "authorization",
    },
    Preset {
        id: "kimi-coding",
        kind: ProviderKind::Openai,
        base_url: "https://api.kimi.com/coding/v1",
        key_env: "KIMI_CODING_API_KEY",
        default_model: "kimi-k2.5",
        models: &["kimi-k2.5", "kimi-k3", "kimi-k2.6"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "qwen-oauth",
        kind: ProviderKind::Openai,
        base_url: "https://portal.qwen.ai/v1",
        key_env: "QWEN_OAUTH_TOKEN",
        default_model: "qwen3.6-plus",
        models: &["qwen3.6-plus", "qwen3.5-plus", "qwen3.7-plus"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "alibaba",
        kind: ProviderKind::Openai,
        base_url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        key_env: "DASHSCOPE_API_KEY",
        default_model: "qwen3.8-max",
        models: &[
            "qwen3.8-max",
            "qwen3.7-max",
            "qwen3.6-plus",
            "qwen3-coder-plus",
            "kimi-k2.5",
            "glm-5",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "alibaba-coding-plan",
        kind: ProviderKind::Openai,
        base_url: "https://coding-intl.dashscope.aliyuncs.com/v1",
        key_env: "ALIBABA_CODING_PLAN_API_KEY",
        default_model: "qwen3.7-plus",
        models: &[
            "qwen3.7-plus",
            "qwen3.6-plus",
            "qwen3-coder-plus",
            "kimi-k2.5",
            "glm-5",
            "MiniMax-M2.5",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "alibaba-coding-plan-cn",
        kind: ProviderKind::Openai,
        base_url: "https://coding.dashscope.aliyuncs.com/v1",
        key_env: "ALIBABA_CODING_PLAN_CN_API_KEY",
        default_model: "qwen3.7-plus",
        models: &[
            "qwen3.7-plus",
            "qwen3.6-plus",
            "qwen3-coder-plus",
            "kimi-k2.5",
            "glm-5",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "xiaomi",
        kind: ProviderKind::Openai,
        base_url: "https://api.xiaomimimo.com/v1",
        key_env: "XIAOMI_API_KEY",
        default_model: "mimo-v2.5-pro",
        models: &[
            "mimo-v2.5-pro",
            "mimo-v2.5",
            "mimo-v2.6-pro",
            "mimo-v2.6-flash",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "arcee",
        kind: ProviderKind::Openai,
        base_url: "https://api.arcee.ai/api/v1",
        key_env: "ARCEE_API_KEY",
        default_model: "trinity-large-thinking",
        models: &[
            "trinity-large-thinking",
            "trinity-large-preview",
            "trinity-mini",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "ai-gateway",
        kind: ProviderKind::Openai,
        base_url: "https://ai-gateway.vercel.sh/v1",
        key_env: "AI_GATEWAY_API_KEY",
        default_model: "openai/gpt-5.4",
        models: &[
            "openai/gpt-5.4",
            "anthropic/claude-sonnet-4.6",
            "google/gemini-3-flash",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "gmi",
        kind: ProviderKind::Openai,
        base_url: "https://api.gmi-serving.com/v1",
        key_env: "GMI_API_KEY",
        default_model: "deepseek-ai/DeepSeek-V3.2",
        models: &[
            "deepseek-ai/DeepSeek-V3.2",
            "zai-org/GLM-5.1-FP8",
            "moonshotai/Kimi-K2.5",
            "openai/gpt-5.4",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "kilocode",
        kind: ProviderKind::Openai,
        base_url: "https://api.kilo.ai/api/gateway",
        key_env: "KILOCODE_API_KEY",
        default_model: "anthropic/claude-sonnet-4.6",
        models: &[
            "anthropic/claude-sonnet-4.6",
            "anthropic/claude-opus-4.6",
            "openai/gpt-5.4",
            "google/gemini-3-flash-preview",
        ],
        local: false,
        key_header: "",
    },
    Preset {
        id: "ollama-cloud",
        kind: ProviderKind::Openai,
        base_url: "https://ollama.com/v1",
        key_env: "OLLAMA_API_KEY",
        default_model: "gpt-oss:120b",
        models: &["gpt-oss:120b", "qwen3.5:397b"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "nebius-token-factory",
        kind: ProviderKind::Openai,
        base_url: "https://api.tokenfactory.nebius.com/v1",
        key_env: "NEBIUS_TOKEN_FACTORY_API_KEY",
        default_model: "deepseek-ai/DeepSeek-V3.2",
        models: &["deepseek-ai/DeepSeek-V3.2", "Qwen/Qwen3.5-397B-A17B"],
        local: false,
        key_header: "",
    },
    Preset {
        id: "tencent-tokenhub",
        kind: ProviderKind::Openai,
        base_url: "https://api.lkeap.cloud.tencent.com/v1",
        key_env: "TOKENHUB_API_KEY",
        default_model: "hy4-preview",
        models: &["hy4-preview", "hy3", "hy3-preview"],
        local: false,
        key_header: "",
    },
];

pub fn preset_base_url(id: &str) -> Option<&'static str> {
    PRESETS.iter().find(|p| p.id == id).map(|p| p.base_url)
}

fn preset_headers(id: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if id == "claude-oauth" {
        out.insert(
            "anthropic-beta".into(),
            "oauth-2025-04-20,claude-code-20250219".into(),
        );
    }
    out
}

pub fn default_providers() -> BTreeMap<String, ProviderConfig> {
    let mut out = BTreeMap::new();
    for p in PRESETS {
        out.insert(
            p.id.to_string(),
            ProviderConfig {
                kind: p.kind,
                custom: false,
                display_name: String::new(),
                auth_mode: AuthMode::Stored,
                model_map: BTreeMap::new(),
                base_url: p.base_url.to_string(),
                api_key_env: p.key_env.to_string(),
                api_key: if p.local { Some("local".into()) } else { None },
                api_key_file: String::new(),
                refresh_url: String::new(),
                client_id: String::new(),
                client_secret_env: String::new(),
                refresh_token_env: String::new(),
                refresh_token_file: String::new(),
                api_key_header: p.key_header.to_string(),
                default_model: p.default_model.to_string(),
                models: p.models.iter().map(|s| s.to_string()).collect(),
                headers: preset_headers(p.id),
                query: BTreeMap::new(),
                include_usage: true,
                enabled: true,
            },
        );
    }
    out
}

/// The preset list as JSON for the /api/providers endpoint.
/// Built-in catalog (models.dev) entry lookup.
/// ProviderConfig for any known provider id: curated preset first, then
/// the generated catalog. Used to (re)build a live provider after `/connect`.
pub fn catalog_provider_config_for(id: &str) -> Option<ProviderConfig> {
    let presets = default_providers();
    if let Some(pc) = presets.get(id) {
        return Some(pc.clone());
    }
    catalog_entry(id).map(|e| catalog_provider_config(e))
}

pub fn catalog_entry(id: &str) -> Option<&'static crate::provider::catalog_data::CatalogEntry> {
    crate::provider::catalog_data::CATALOG
        .iter()
        .find(|e| e.id == id)
}

/// True for local/on-device providers that need no key to be usable.
pub fn is_local(id: &str) -> bool {
    matches!(id, "ollama" | "lmstudio" | "vllm")
}

fn kind_of_str(k: &str) -> ProviderKind {
    match k {
        "anthropic" => ProviderKind::Anthropic,
        "gemini" => ProviderKind::Gemini,
        "responses" => ProviderKind::Responses,
        _ => ProviderKind::Openai,
    }
}

/// Build a ProviderConfig for a catalog entry. Credentials resolve in this
/// order (same idea as OpenCode/Pi): env var named by the catalog, then
/// ~/.hadal/auth.json (written by `hadal auth <provider>`), then a per-
/// provider token file under ~/.hadal/secrets.
pub fn catalog_provider_config(e: &crate::provider::catalog_data::CatalogEntry) -> ProviderConfig {
    let mut pc = ProviderConfig {
        kind: kind_of_str(e.kind),
        base_url: e.base_url.to_string(),
        api_key_env: e.key_env.to_string(),
        api_key: if is_local(e.id) {
            Some("local".into())
        } else {
            None
        },
        default_model: e.default_model.to_string(),
        models: e.models.iter().map(|m| m.to_string()).collect(),
        ..Default::default()
    };
    // Anthropic-native providers authenticate with x-api-key.
    if pc.kind == ProviderKind::Anthropic {
        pc.api_key_header = "x-api-key".into();
    }
    let auth_path = crate::config::hadal_home().join("auth.json");
    pc.api_key_file = auth_path.to_string_lossy().into_owned();
    pc
}

pub fn presets_json() -> serde_json::Value {
    serde_json::json!(
        PRESETS
            .iter()
            .map(|p| serde_json::json!({
                "id": p.id,
                "kind": match p.kind {
                    ProviderKind::Openai => "openai",
                    ProviderKind::Anthropic => "anthropic",
                    ProviderKind::Gemini => "gemini",
                    ProviderKind::Responses => "responses",
                },
                "base_url": p.base_url,
                "api_key_env": p.key_env,
                "default_model": p.default_model,
                "local": p.local,
            }))
            .collect::<Vec<_>>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_ids_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for p in PRESETS {
            assert!(seen.insert(p.id), "duplicate preset id: {}", p.id);
        }
        assert_eq!(seen.len(), 53);
    }

    #[test]
    fn subscription_presets_use_the_right_wire_and_auth() {
        let providers = default_providers();
        let codex = &providers["openai-codex"];
        assert_eq!(codex.kind, ProviderKind::Responses);
        assert!(codex.base_url.contains("chatgpt.com"));
        assert_eq!(codex.api_key_env, "CHATGPT_ACCESS_TOKEN");

        let claude = &providers["claude-oauth"];
        assert_eq!(claude.kind, ProviderKind::Anthropic);
        assert_eq!(claude.api_key_header, "authorization");
        assert!(claude.headers.contains_key("anthropic-beta"));

        let opencode = &providers["opencode-zen"];
        assert_eq!(opencode.kind, ProviderKind::Openai);
        assert!(opencode.base_url.contains("opencode.ai"));
    }
}
