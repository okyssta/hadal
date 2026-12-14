# Backup and restore

Hadal stores sessions, messages, memory, device hashes and settings in one
SQLite database (`$HADAL_HOME/hadal.db`). The CLI writes a consistent snapshot
with SQLite's `VACUUM INTO`, which is safe to run while the gateway is serving.

```bash
hadal backup
# backup: /root/.hadal/backups/hadal-1762524000.db
# size:   245760 bytes

hadal backup --out /srv/backups/hadal-before-upgrade.db
```

- Default destination: `$HADAL_HOME/backups/hadal-<unix-seconds>.db`.
- The destination must not exist; Hadal refuses to overwrite.
- Parent directories are created; the snapshot is chmod `0600` on Unix.
- The snapshot contains hashed device tokens and memory. Treat it as a secret,
  not as a shareable export.

## Restore

```bash
sudo systemctl stop hadal
sudo cp /srv/backups/hadal-before-upgrade.db /var/lib/hadal/hadal.db
sudo rm -f /var/lib/hadal/hadal.db-wal /var/lib/hadal/hadal.db-shm
sudo chown hadal:hadal /var/lib/hadal/hadal.db
sudo chmod 600 /var/lib/hadal/hadal.db
sudo systemctl start hadal
```

Restoring rolls back everything in the database, including paired devices and
memories created after the snapshot. Workspace files are **not** included; back
up `$HADAL_HOME/workspace` separately.

## Limits

- No built-in scheduler, retention policy, encryption or remote upload.
- The gateway keeps running during backup; sessions written during the snapshot
  are included up to the transaction boundary, not after it.
- No restore command — stop the service and replace the file.
