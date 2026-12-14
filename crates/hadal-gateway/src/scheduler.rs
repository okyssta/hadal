use std::time::Duration;

use chrono::Utc;
use hadal_core::store::{ConversationStore, Schedule};
use tokio::time::{interval, MissedTickBehavior};

use crate::AppState;

/// Start the periodic scheduler. Called once from `serve`; tests drive
/// `run_schedule` directly instead.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut tick = interval(Duration::from_secs(5));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            loop {
                match state.store.claim_due_schedule(Utc::now()).await {
                    Ok(Some(schedule)) => spawn_one(state.clone(), schedule),
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!("scheduler could not claim due work: {e}");
                        break;
                    }
                }
            }
        }
    });
}

/// Run one schedule immediately, without changing its next-run time.
pub fn spawn_one(state: AppState, schedule: Schedule) {
    tokio::spawn(async move {
        let id = schedule.id;
        match run_schedule(&state, &schedule).await {
            Ok(()) => {
                let _ = state.store.finish_schedule(id, "done").await;
            }
            Err(e) => {
                tracing::warn!("scheduled run {} failed: {e}", schedule.name);
                let _ = state.store.finish_schedule(id, "error").await;
            }
        }
    });
}

async fn run_schedule(state: &AppState, schedule: &Schedule) -> anyhow::Result<()> {
    let session_id = match schedule.session_id {
        Some(id) if state.store.get_session(id).await?.is_some() => id,
        _ => {
            let title = format!("Automation · {}", schedule.name);
            let bot = match schedule.bot_id.as_deref() {
                Some(id) => {
                    let bots = state.bots.read().await;
                    Some(
                        bots.iter()
                            .find(|b| b.id == id)
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("unknown bot '{id}'"))?,
                    )
                }
                None => None,
            };
            let (provider, model) = match bot.as_ref() {
                Some(b) if !b.provider.is_empty() => {
                    let model = if b.model.is_empty() {
                        state
                            .config
                            .providers
                            .get(&b.provider)
                            .map(|p| p.default_model.clone())
                            .unwrap_or_else(|| "default".into())
                    } else {
                        b.model.clone()
                    };
                    (b.provider.clone(), model)
                }
                _ => state.config.resolve_model(&state.config.agent.default_model)?,
            };
            state
                .agent
                .create_session_for(
                    &title,
                    &provider,
                    &model,
                    bot.as_ref().map(|b| b.system_extra.as_str()).unwrap_or(""),
                    bot.as_ref()
                        .map(|b| b.allowed_tools.as_slice())
                        .unwrap_or(&[]),
                )
                .await?
                .id
        }
    };

    let turn = state
        .store
        .enqueue_turn(session_id, &schedule.prompt, None)
        .await?;
    if turn.status != "queued" {
        anyhow::bail!("turn was already claimed ({})", turn.status);
    }
    if !state.store.claim_turn(turn.id).await? {
        anyhow::bail!("turn claim lost");
    }
    let sender = state.bus.sender(session_id);
    let outcome = state
        .agent
        .run_turn(session_id, schedule.prompt.clone(), sender)
        .await;
    let (status, error) = match &outcome {
        Ok(_) => ("done", None),
        Err(e) => ("error", Some(e.to_string())),
    };
    state
        .store
        .finish_turn(turn.id, status, error.as_deref())
        .await?;
    state.bus.sweep();
    outcome?;
    Ok(())
}
