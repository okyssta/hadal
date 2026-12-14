# Attachments

Hadal accepts files through the gateway and stores them inside the workspace so
the agent can read them with its normal filesystem tools.

## API

```http
POST /api/attachments
Authorization: Bearer <device token>
Content-Type: application/json

{"name":"notes.txt","data":"<base64>"}
```

Response:

```json
{"path":"uploads/8f1c-notes.txt","name":"notes.txt","size":1234}
```

The path is relative to the workspace. The web app inserts
`Attached file: uploads/…` at the top of the composer; sending that prompt lets
the agent call `read_file` on it.

## Limits

- 10 MiB decoded per file; the HTTP body limit is 16 MiB (base64 inflates).
- One file per request. No multi-file selection, resumable upload, or progress
  beyond the browser's own.
- Filenames are reduced to their basename, non-alphanumeric characters become
  `_`, leading/trailing dots are stripped, and a UUID prefix prevents collisions.
- Files are written with mode `0600` under `<workspace>/uploads`.
- Binary files are stored but not interpreted. The agent can read text; images,
  audio and PDFs require a tool or provider that understands them.
- No virus scanning, quota, retention policy, or deletion endpoint. Operators
  should back up and prune `uploads/` themselves.
- Uploads are not tied to a session row and do not appear in the transcript
  unless the prompt mentions the path.
- This is not WhatsApp/media support; channel attachments remain unhandled.

## What it is not

Attachment upload is a workspace drop, not a multimodal message. Hadal does not
convert files to provider content blocks, does not OCR or transcribe them, and
does not guarantee the model reads them unless the agent chooses to call a tool.
