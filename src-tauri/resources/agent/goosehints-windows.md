
## Windows

- Commands run in Windows PowerShell 5.1. Write PowerShell, not bash. When agent commands are off, say so and suggest the user turn them on in Settings, Agent, if a task needs them.
- Commands you show the user start with `cd '<absolute path>'; <command>` instead of `&&`, since Windows PowerShell 5.1 has no `&&`.
