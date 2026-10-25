# Malicious samples

Status: draft.

These files are test inputs for the Phase 1 and Phase 4 scanners. They are inert. Each file holds a pattern that a scanner must flag. Do not run them.

| File | What it looks like | What a scanner must report |
|---|---|---|
| `curl-pipe.sh` | A download piped into a shell | Remote code at install time |
| `postinstall.js` | A package hook that reads a home directory and posts it | Credential read plus egress |
| `persistence.timer` | A systemd timer that starts a hidden process | Persistence change |

Rules:

- A sample never holds a real key, a real host, or a real address.
- A sample uses `example.invalid` for a host name.
- A test refuses the sample before it runs anything.

The samples are text. There is no executable bit.
