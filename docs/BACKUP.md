# Backup and restore

Hadal stores sessions, messages, memory and settings in one SQLite database
(`$HADAL_HOME/hadal.db`). The TUI writes a consistent snapshot with SQLite's
`VACUUM INTO`, which is safe while a turn is running.

Use `/backup` in the TUI:

```
/backup
backup: /home/you/.hadal/backups/hadal-1762524000.db
```

- Default destination: `$HADAL_HOME/backups/hadal-<unix-seconds>.db`.
- The destination must not exist; Hadal refuses to overwrite.
- Parent directories are created; the snapshot is chmod `0600` on Unix.
- The snapshot contains memories and session content. Treat it as a secret, not
  as a shareable export.
- `/doctor` is the quick check that the database and FTS5 are healthy.

## Restore

Stop the TUI, then replace the database. Keep the old file until the new one has
opened successfully.

```bash
# with the TUI closed
cp "$HADAL_HOME/hadal.db" "$HADAL_HOME/hadal.db.before-restore"
cp /srv/backups/hadal-before-upgrade.db "$HADAL_HOME/hadal.db"
rm -f "$HADAL_HOME/hadal.db-wal" "$HADAL_HOME/hadal.db-shm"
chmod 600 "$HADAL_HOME/hadal.db"
```

Restoring rolls back everything in the database, including memories created after
the snapshot. Workspace files are **not** included; back up
`$HADAL_HOME/workspace` separately.

## Limits

- No built-in scheduler, retention policy, encryption or remote upload.
- The TUI keeps running during backup; sessions written during the snapshot are
  included up to the transaction boundary, not after it.
- No restore command; close the TUI and replace the file.
