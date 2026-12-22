# rwv setup

## Purpose

Register rwv with a coding agent for this user. `rwv setup claude` adds rwv's
hooks to Claude Code's user settings, so every session starts with the
workspace context `rwv prime` prints and `claude --worktree <name>` creates and
removes a whole workweave.

## Invocation

```
rwv setup claude
rwv setup claude --uninstall
```

- `claude` registers `rwv prime` under `SessionStart` and `PreCompact`, and
  `rwv workweave --claude-hook` under `WorktreeCreate` and `WorktreeRemove`,
  in `~/.claude/settings.json`. It writes no hook scripts. Running it again
  changes nothing.
- The settings file must already exist, which it does once Claude Code has run;
  without it the verb refuses (`claude-settings-missing`).
- `--uninstall` removes rwv's hook entries, and any hook group, event or
  `hooks` object that removing them left empty, and leaves every other setting
  as it was: after `rwv setup claude`, it puts the settings back as they stood.
  It removes exactly the entries installing writes, each matched by its whole
  command under its own event, so a hook you registered by hand, `rwv prime
  --no-suppress` say, or `rwv prime` under another event, stays. With no settings file it prints
  `No settings.json found — nothing to do.` and exits 0, where installing
  refuses.
