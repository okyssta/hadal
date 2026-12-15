# Backup and restore

Hadal stores sessions, messages, memory and settings in one SQLite database
(`$HADAL_HOME/hadal.db`). The CLI writes a consistent snapshot with SQLite's
`VACUUM INTO`, which is safe while the TUI or another Hadal process is running.

```bash
hadal backup
# backup: /root/.hadal/backups/hadal-1762524000.db
# size:   245760 bytes

hadal backup --out /srv/backups/hadal-before-upgrade.db
```

- Default destination: `$HADAL_HOME/backups/hadal-<unix-seconds>.db`.
- The destination must not exist; Hadal refuses to overwrite.
- Parent directories are created; the snapshot is chmod `0600` on Unix.
- The snapshot contains memory and session history. Treat it as a secret, not
  as a shareable export.

## Restore

Close every running `hadal` process, then replace the database:

```bash
rm -f "$HADAL_HOME/hadal.db-wal" "$HADAL_HOME/hadal.db-shm"
cp /srv/backups/hadal-before-upgrade.db "$HADAL_HOME/hadal.db"
chmod 600 "$HADAL_HOME/hadal.db"
```

Restoring rolls back sessions, memories and settings stored in the database.
Workspace files are **not** included; back up `$HADAL_HOME/workspace`
separately.

## Limits

- No built-in scheduler, retention policy, encryption or remote upload.
- Sessions written during the snapshot are included up to the transaction
  boundary, not after it.
- No restore command; close Hadal and replace the file.
