# Automations

Automations are prompts the gateway runs on a fixed interval. The scheduler is
part of the gateway process; no external cron is required.

## Create

```http
POST /api/schedules
Authorization: Bearer <device token>
Content-Type: application/json

{"name":"Morning brief","prompt":"Summarize changes in the workspace.","every_secs":86400,"bot_id":null}
```

`bot_id` is optional; when set, the first run creates a session with that bot's
route, system prompt and tool allowlist. `session_id` is optional; when set, runs
append to that existing session instead of creating a new one.

Each new run creates a session titled `Automation · <name>`.

## Manage

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/api/schedules` | list automations |
| POST | `/api/schedules` | create |
| POST | `/api/schedules/{id}/run` | run once now |
| POST | `/api/schedules/{id}/toggle` | `{enabled:false}` pauses |
| DELETE | `/api/schedules/{id}` | delete the schedule |

The Workflows panel in the web app lists automations with Run now, Pause and
Delete controls and a creation dialog.

## Scheduling behaviour

- The gateway checks every 5 seconds for due work.
- Intervals are between 60 seconds and 30 days. There are no cron expressions,
  time zones, calendars or catch-up runs.
- At claim time the next run is advanced by the interval, so a long-running
  prompt does not queue overlapping runs of the same automation.
- `last_status` is `running`, `done` or `error`. A failed run is not retried and
  there is no backoff or alert.
- Runs are in-process only. If the gateway is down at the scheduled moment, that
  run is skipped; it does not fire on restart.
- Only one gateway instance should own a database. There is no distributed lease.
- Scheduled turns use the normal approval policy. If approvals are set to `ask`,
  a mutating call blocks until a client answers, so use `auto` or a read-only
  allowlist for unattended work.

## What it is not

This is interval scheduling of one prompt, not a workflow engine. There are no
DAGs, dependencies, conditions, retries, budgets, event triggers, per-run logs or
notifications. A schedule is a recurring prompt with a status field.
